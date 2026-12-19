use std::fmt;

/// Compact identifier for a source file in a `SourceDb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct FileId(pub u32);

/// Byte-offset span within a single source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    pub const fn dummy() -> Self {
        Self {
            file: FileId(0),
            start: 0,
            end: 0,
        }
    }

    /// Merge two spans from the same file into a span covering both.
    pub fn merge(self, other: Span) -> Span {
        debug_assert_eq!(self.file, other.file);
        Span {
            file: self.file,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// 1-based line and column coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// 0-based line and UTF-16 code unit offset (matching LSP `Position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Utf16Pos {
    pub line: u32,
    pub character: u32,
}

/// 0-based UTF-16 range (matching LSP `Range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Utf16Range {
    pub start: Utf16Pos,
    pub end: Utf16Pos,
}

/// Precomputed line-start byte offsets for fast offset -> line/column lookup.
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self { line_starts }
    }

    pub fn line_col(&self, offset: u32) -> LineCol {
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        LineCol {
            line: (line_idx + 1) as u32,
            col: (offset - line_start + 1),
        }
    }

    /// Converts a UTF-8 byte offset into a 0-based LSP UTF-16 position.
    pub fn utf16_pos(&self, src: &str, byte_offset: u32) -> Utf16Pos {
        let clamped = (byte_offset as usize).min(src.len());
        let clamped_u32 = clamped as u32;
        let line_idx = match self.line_starts.binary_search(&clamped_u32) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx] as usize;
        // Walk back to a char boundary if a caller passes a mid-char byte offset.
        let mut end = clamped;
        while end > line_start && !src.is_char_boundary(end) {
            end -= 1;
        }
        let character: u32 = src[line_start..end]
            .chars()
            .map(|c| c.len_utf16() as u32)
            .sum();
        Utf16Pos {
            line: line_idx as u32,
            character,
        }
    }

    /// Converts a `Span` into a 0-based LSP UTF-16 range.
    pub fn utf16_range(&self, src: &str, span: Span) -> Utf16Range {
        Utf16Range {
            start: self.utf16_pos(src, span.start),
            end: self.utf16_pos(src, span.end),
        }
    }

    /// Converts a 0-based LSP UTF-16 position back to a UTF-8 byte offset.
    /// Positions past the end of a line clamp to the end of that line (before `\r`/`\n`).
    pub fn byte_offset_from_utf16(&self, src: &str, pos: Utf16Pos) -> u32 {
        let line_idx = pos.line as usize;
        if line_idx >= self.line_starts.len() {
            return src.len() as u32;
        }
        let line_start = self.line_starts[line_idx] as usize;
        let line_end = if line_idx + 1 < self.line_starts.len() {
            self.line_starts[line_idx + 1] as usize
        } else {
            src.len()
        };
        let line_slice = src[line_start..line_end].trim_end_matches(['\r', '\n']);
        let mut utf16_col: u32 = 0;
        for (rel_byte, ch) in line_slice.char_indices() {
            if utf16_col >= pos.character {
                return (line_start + rel_byte) as u32;
            }
            utf16_col += ch.len_utf16() as u32;
        }
        (line_start + line_slice.len()) as u32
    }

    /// Returns the source slice of the 1-based `line` (without trailing `\r`/`\n`).
    pub fn line_text<'a>(&self, src: &'a str, line: u32) -> &'a str {
        let idx = (line.saturating_sub(1)) as usize;
        if idx >= self.line_starts.len() {
            return "";
        }
        let start = self.line_starts[idx] as usize;
        let end = if idx + 1 < self.line_starts.len() {
            self.line_starts[idx + 1] as usize
        } else {
            src.len()
        };
        src[start..end].trim_end_matches(['\r', '\n'])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_roundtrip_ascii_bmp_and_surrogate_pairs() {
        // Line 0: ASCII
        // Line 1: BMP multi-byte (`·` is 2 UTF-8 bytes, 1 UTF-16 unit; `→` is 3 UTF-8 bytes, 1 UTF-16 unit)
        // Line 2: Surrogate pair (`😀` is 4 UTF-8 bytes, 2 UTF-16 units)
        let src = "hello\na·b→c\nx😀y\n";
        let idx = LineIndex::new(src);

        // `hello` -> line 0, char 5 at byte 5
        assert_eq!(idx.utf16_pos(src, 5), Utf16Pos { line: 0, character: 5 });
        assert_eq!(idx.byte_offset_from_utf16(src, Utf16Pos { line: 0, character: 5 }), 5);

        // `b` on line 1 is after `a` (1 byte) + `·` (2 bytes) = line_start(6) + 3 = byte 9
        // In UTF-16: `a` (1) + `·` (1) = character 2
        let b_byte = src.find('b').unwrap() as u32;
        assert_eq!(idx.utf16_pos(src, b_byte), Utf16Pos { line: 1, character: 2 });
        assert_eq!(idx.byte_offset_from_utf16(src, Utf16Pos { line: 1, character: 2 }), b_byte);

        // `c` on line 1: after `a·b→` -> 4 UTF-16 units
        let c_byte = src.find('c').unwrap() as u32;
        assert_eq!(idx.utf16_pos(src, c_byte), Utf16Pos { line: 1, character: 4 });
        assert_eq!(idx.byte_offset_from_utf16(src, Utf16Pos { line: 1, character: 4 }), c_byte);

        // `y` on line 2: after `x` (1 UTF-16) + `😀` (2 UTF-16) = character 3
        let y_byte = src.find('y').unwrap() as u32;
        assert_eq!(idx.utf16_pos(src, y_byte), Utf16Pos { line: 2, character: 3 });
        assert_eq!(idx.byte_offset_from_utf16(src, Utf16Pos { line: 2, character: 3 }), y_byte);

        // Clamping past end of line stays before `\n`
        assert_eq!(
            idx.byte_offset_from_utf16(src, Utf16Pos { line: 0, character: 999 }),
            5
        );
    }
}
