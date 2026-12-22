use crate::span::{FileId, LineIndex, Span};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Severity::Error => write!(f, "error"),
            Severity::Warning => write!(f, "warning"),
            Severity::Info => write!(f, "info"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelStyle {
    Primary,
    Secondary,
}

/// An annotated source span attached to a `Diagnostic` (can point to the same
/// file or another file, such as a previous declaration or expected signature).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: Option<String>,
    pub style: LabelStyle,
}

/// A machine-applicable code fix suggestion — rendered as an inline diff preview
/// in the terminal and exposed directly as an LSP Code Action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub span: Span,
    pub replacement: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RenderConfig {
    pub color: bool,
}

/// Compiler diagnostic with an atom code (e.g. `$syntaxError`, `$unboundConstructor`)
/// matching Milo's `@expect_error = $code` protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub primary_label: Option<String>,
    pub labels: Vec<Label>,
    pub help: Vec<String>,
    pub notes: Vec<String>,
    pub suggestions: Vec<Suggestion>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            message: message.into(),
            span,
            primary_label: None,
            labels: Vec::new(),
            help: Vec::new(),
            notes: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            message: message.into(),
            span,
            primary_label: None,
            labels: Vec::new(),
            help: Vec::new(),
            notes: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    /// Inline message shown directly next to the primary `^^^` underline.
    pub fn with_label(mut self, message: impl Into<String>) -> Self {
        self.primary_label = Some(message.into());
        self
    }

    /// Additional secondary span (`---`) pointing to a related location.
    pub fn with_secondary(mut self, span: Span, message: impl Into<String>) -> Self {
        self.labels.push(Label {
            span,
            message: Some(message.into()),
            style: LabelStyle::Secondary,
        });
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help.push(help.into());
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Machine-applicable suggestion rendered with a patched line preview.
    pub fn with_suggestion(
        mut self,
        span: Span,
        replacement: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        self.suggestions.push(Suggestion {
            span,
            replacement: replacement.into(),
            message: message.into(),
        });
        self
    }

    /// Render a single-file monochrome diagnostic snippet (ideal for golden tests).
    pub fn render(&self, file_name: &str, src: &str) -> String {
        self.render_with(RenderConfig { color: false }, |_| (file_name, src))
    }

    /// Render a full Rust-style multi-span diagnostic with optional ANSI colors.
    pub fn render_with<'a, F>(&self, config: RenderConfig, lookup: F) -> String
    where
        F: Fn(FileId) -> (&'a str, &'a str),
    {
        let p = Palette::new(config.color);
        let (primary_file, primary_src) = lookup(self.span.file);
        let primary_idx = LineIndex::new(primary_src);
        let primary_start = primary_idx.line_col(self.span.start);

        // Gather all labels (primary + secondary)
        let mut all_labels = Vec::with_capacity(1 + self.labels.len());
        all_labels.push(Label {
            span: self.span,
            message: self.primary_label.clone(),
            style: LabelStyle::Primary,
        });
        all_labels.extend(self.labels.iter().cloned());

        // Compute max line-number width across all labels & suggestions for clean gutter alignment
        let mut max_line: u32 = primary_start.line;
        for lbl in &all_labels {
            let (_, s) = lookup(lbl.span.file);
            let idx = LineIndex::new(s);
            max_line = max_line.max(idx.line_col(lbl.span.start).line);
            max_line = max_line.max(idx.line_col(lbl.span.end.max(lbl.span.start)).line);
        }
        for sug in &self.suggestions {
            let (_, s) = lookup(sug.span.file);
            let idx = LineIndex::new(s);
            max_line = max_line.max(idx.line_col(sug.span.start).line);
        }
        let gutter_width = max_line.to_string().len();
        let gutter = " ".repeat(gutter_width);

        let mut out = String::new();

        // Header: `error[$code]: message`
        let sev_color = match self.severity {
            Severity::Error => p.red_bold,
            Severity::Warning => p.yellow_bold,
            Severity::Info => p.cyan_bold,
        };
        out.push_str(&format!(
            "{sev_color}{}[{}]{}: {}{}{}\n",
            self.severity, self.code, p.reset, p.bold, self.message, p.reset
        ));

        // Group labels by FileId, primary file first
        let mut file_order: Vec<FileId> = vec![self.span.file];
        for lbl in &all_labels {
            if !file_order.contains(&lbl.span.file) {
                file_order.push(lbl.span.file);
            }
        }

        for (file_pos, fid) in file_order.into_iter().enumerate() {
            let (fname, fsrc) = lookup(fid);
            let idx = LineIndex::new(fsrc);

            let mut file_labels: Vec<&Label> =
                all_labels.iter().filter(|l| l.span.file == fid).collect();
            file_labels.sort_by_key(|l| (l.span.start, l.span.end));

            if file_pos == 0 {
                out.push_str(&format!(
                    "{gutter} {}-->{} {fname}:{primary_start}\n",
                    p.blue_bold, p.reset
                ));
            } else {
                let first_lc = idx.line_col(file_labels[0].span.start);
                out.push_str(&format!(
                    "{gutter} {}:::{} {fname}:{first_lc}\n",
                    p.blue_bold, p.reset
                ));
            }
            out.push_str(&format!("{gutter} {}|{}\n", p.blue_bold, p.reset));

            // Group labels by starting line number within this file
            let mut by_line: BTreeMap<u32, Vec<&Label>> = BTreeMap::new();
            for lbl in file_labels {
                let line = idx.line_col(lbl.span.start).line;
                by_line.entry(line).or_default().push(lbl);
            }

            let mut prev_line: Option<u32> = None;
            for (line, line_labels) in by_line {
                if let Some(prev) = prev_line {
                    if line > prev + 1 {
                        if line == prev + 2 {
                            // Show single bridging line rather than `...`
                            let mid = prev + 1;
                            let mid_text = idx.line_text(fsrc, mid);
                            out.push_str(&format!(
                                "{}{:>gutter_width$} |{} {mid_text}\n",
                                p.blue_bold, mid, p.reset
                            ));
                        } else {
                            out.push_str(&format!("{}...{}\n", p.blue_bold, p.reset));
                        }
                    }
                }

                let line_text = idx.line_text(fsrc, line);
                out.push_str(&format!(
                    "{}{:>gutter_width$} |{} {line_text}\n",
                    p.blue_bold, line, p.reset
                ));

                for lbl in line_labels {
                    let start_lc = idx.line_col(lbl.span.start);
                    let end_lc = idx.line_col(lbl.span.end.max(lbl.span.start));
                    let caret_len = if end_lc.line == start_lc.line && end_lc.col > start_lc.col {
                        (end_lc.col - start_lc.col) as usize
                    } else if end_lc.line > start_lc.line {
                        // Highlight to the end of the starting line for multi-line spans
                        let rest = line_text.len().saturating_sub(start_lc.col.saturating_sub(1) as usize);
                        rest.max(1)
                    } else {
                        1
                    };
                    let pad = " ".repeat(start_lc.col.saturating_sub(1) as usize);
                    let (ch, col) = match lbl.style {
                        LabelStyle::Primary => ('^', sev_color),
                        LabelStyle::Secondary => ('-', p.blue_bold),
                    };
                    let mark: String = std::iter::repeat_n(ch, caret_len).collect();
                    if let Some(msg) = &lbl.message {
                        out.push_str(&format!(
                            "{gutter} {}|{} {pad}{col}{mark} {msg}{}\n",
                            p.blue_bold, p.reset, p.reset
                        ));
                    } else {
                        out.push_str(&format!(
                            "{gutter} {}|{} {pad}{col}{mark}{}\n",
                            p.blue_bold, p.reset, p.reset
                        ));
                    }
                }
                prev_line = Some(line);
            }
        }

        // Trailing gutter spacer before footer notes/helps/suggestions when any exist
        let has_footer =
            !self.help.is_empty() || !self.notes.is_empty() || !self.suggestions.is_empty();
        if has_footer {
            out.push_str(&format!("{gutter} {}|{}\n", p.blue_bold, p.reset));
        }

        for help in &self.help {
            out.push_str(&format!(
                "{gutter} {}={} {}help{}: {help}\n",
                p.blue_bold, p.reset, p.green_bold, p.reset
            ));
        }

        for sug in &self.suggestions {
            let (_, ssrc) = lookup(sug.span.file);
            let sidx = LineIndex::new(ssrc);
            let slc = sidx.line_col(sug.span.start);
            let elc = sidx.line_col(sug.span.end.max(sug.span.start));
            out.push_str(&format!(
                "{gutter} {}={} {}help{}: {}\n",
                p.blue_bold, p.reset, p.green_bold, p.reset, sug.message
            ));
            if slc.line == elc.line {
                let orig = sidx.line_text(ssrc, slc.line);
                let col0 = (slc.col.saturating_sub(1) as usize).min(orig.len());
                let col1 = (elc.col.saturating_sub(1) as usize).min(orig.len()).max(col0);
                if orig.is_char_boundary(col0) && orig.is_char_boundary(col1) {
                    let prefix = &orig[..col0];
                    let suffix = &orig[col1..];
                    let patched = format!("{prefix}{}{suffix}", sug.replacement);
                    let pad = " ".repeat(col0);
                    let tildes = "~".repeat(sug.replacement.len());
                    out.push_str(&format!("{gutter} {}|{}\n", p.blue_bold, p.reset));
                    out.push_str(&format!(
                        "{}{:>gutter_width$} |{} {patched}\n",
                        p.blue_bold, slc.line, p.reset
                    ));
                    // Nothing to underline when the fix only removes something.
                    if !tildes.is_empty() {
                        out.push_str(&format!(
                            "{gutter} {}|{} {pad}{}{tildes}{}\n",
                            p.blue_bold, p.reset, p.green_bold, p.reset
                        ));
                    }
                }
            }
        }

        for note in &self.notes {
            out.push_str(&format!(
                "{gutter} {}={} {}note{}: {note}\n",
                p.blue_bold, p.reset, p.cyan_bold, p.reset
            ));
        }

        let _ = primary_file;
        out
    }
}

struct Palette {
    reset: &'static str,
    bold: &'static str,
    red_bold: &'static str,
    yellow_bold: &'static str,
    blue_bold: &'static str,
    cyan_bold: &'static str,
    green_bold: &'static str,
}

impl Palette {
    const fn new(color: bool) -> Self {
        if color {
            Self {
                reset: "\x1b[0m",
                bold: "\x1b[1m",
                red_bold: "\x1b[1;31m",
                yellow_bold: "\x1b[1;33m",
                blue_bold: "\x1b[1;34m",
                cyan_bold: "\x1b[1;36m",
                green_bold: "\x1b[1;32m",
            }
        } else {
            Self {
                reset: "",
                bold: "",
                red_bold: "",
                yellow_bold: "",
                blue_bold: "",
                cyan_bold: "",
                green_bold: "",
            }
        }
    }
}

/// Optimal string alignment (Damerau-Levenshtein) distance: treats single-char
/// insertion, deletion, substitution, and adjacent transposition (`Circel` <-> `Circle`) as cost 1.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }

    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }

    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

/// Finds the closest candidate to `needle` for "did you mean ...?" hints.
pub fn closest_match<'a, I>(needle: &str, candidates: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    if needle.is_empty() {
        return None;
    }
    let max_dist = match needle.len() {
        // Any one letter is one edit away from any other.
        0..=1 => 0,
        2..=3 => 1,
        4..=5 => 2,
        _ => 3,
    };

    let needle_lower = needle.to_ascii_lowercase();
    let mut best: Option<(&'a str, usize, bool)> = None;

    for cand in candidates {
        if cand == needle || cand.starts_with("__") {
            continue;
        }
        let case_only = cand.to_ascii_lowercase() == needle_lower;
        let dist = if case_only {
            1
        } else {
            damerau_levenshtein(needle, cand)
        };
        if dist <= max_dist || case_only {
            let is_better = match best {
                None => true,
                Some((prev, prev_dist, prev_case)) => {
                    (dist < prev_dist)
                        || (dist == prev_dist && case_only && !prev_case)
                        || (dist == prev_dist && case_only == prev_case && cand < prev)
                }
            };
            if is_better {
                best = Some((cand, dist, case_only));
            }
        }
    }

    best.map(|(s, _, _)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damerau_levenshtein_handles_transpositions() {
        assert_eq!(damerau_levenshtein("Circel", "Circle"), 1);
        assert_eq!(damerau_levenshtein("printl", "println"), 1);
        assert_eq!(damerau_levenshtein("Strng", "String"), 1);
    }

    #[test]
    fn closest_match_of_one_letter_is_only_the_other_case() {
        assert_eq!(closest_match("z", ["x", "y"]), None);
        assert_eq!(closest_match("x", ["a", "X"]), Some("X"));
    }

    #[test]
    fn closest_match_picks_best_candidate() {
        let ctors = ["Circle", "Rect", "Some", "None"];
        assert_eq!(closest_match("Circel", ctors), Some("Circle"));
        assert_eq!(closest_match("circle", ctors), Some("Circle"));
        assert_eq!(closest_match("XyzzyPlugh", ctors), None);
    }

    #[test]
    fn multi_span_and_suggestion_render_cleanly() {
        let src = "Shape ::= Circle Float | Rect Float Float\n\narea s := case s of\n    | Circel r => r\n";
        let circle_start = src.find("Circle").unwrap() as u32;
        let circel_start = src.find("Circel").unwrap() as u32;
        let diag = Diagnostic::error(
            "$unboundConstructor",
            "unknown constructor `Circel` in pattern",
            Span::new(FileId(0), circel_start, circel_start + 6),
        )
        .with_label("not found in this scope")
        .with_secondary(
            Span::new(FileId(0), circle_start, circle_start + 6),
            "a constructor with a similar name is declared here",
        )
        .with_suggestion(
            Span::new(FileId(0), circel_start, circel_start + 6),
            "Circle",
            "did you mean `Circle`?",
        )
        .with_note(
            "uppercase identifiers are always constructors; only lowercase names bind variables in patterns",
        );

        let rendered = diag.render("shapes.milo", src);
        assert!(rendered.contains("error[$unboundConstructor]: unknown constructor `Circel` in pattern"));
        assert!(rendered.contains("a constructor with a similar name is declared here"));
        assert!(rendered.contains("^^^^^^ not found in this scope"));
        assert!(rendered.contains("|     | Circle r => r"));
        assert!(rendered.contains("~~~~~~"));
        assert!(rendered.contains("only lowercase names bind variables in patterns"));
    }
}
