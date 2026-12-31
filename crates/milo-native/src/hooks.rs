//! Optional hooks into Cranelift: JSONL dumps of the emitted CLIF and CLIF rewrites.
//!
//! Everything here is self-contained (including SHA-256 and JSON): the compiler crates don't
//! depend on `serde`.

use cranelift_codegen::ir::{Function, UserExternalNameRef};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// The first 16 lowercase hex digits of SHA-256 over `data`.
pub fn sha256_16(data: &[u8]) -> String {
    let [h0, h1, ..] = sha256(data);
    format!("{h0:08x}{h1:08x}")
}

/// A JSON string literal (with its quotes) for `s`.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One line of a `--dump-clif` file.
pub fn dump_line(
    fn_id: usize,
    name: &str,
    clif_hash: &str,
    clif_ir: &str,
    num_insts: usize,
    code_bytes: usize,
) -> String {
    format!(
        "{{\"fn_id\": {fn_id}, \"name\": {}, \"clif_hash\": {}, \"clif_ir\": {}, \"num_insts\": {num_insts}, \"code_bytes\": {code_bytes}}}\n",
        json_string(name),
        json_string(clif_hash),
        json_string(clif_ir),
    )
}

/// Replacement CLIF bodies loaded from a JSONL file (`--clif-rewrites`).
#[derive(Debug, Clone, Default)]
pub struct ClifRewrites {
    /// Keyed by function name and then hash, so a rewrite can target one of several functions
    /// with the same CLIF.
    by_name: HashMap<String, HashMap<String, String>>,
    /// Keyed by hash alone.
    by_hash: HashMap<String, String>,
}

impl ClifRewrites {
    /// Reads a JSONL file of `{"clif_hash": ..., "clif_ir": ..., "name": ...}` lines.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("could not read `{}`: {e}", path.display()))?;
        Self::from_jsonl(&text).map_err(|e| format!("invalid rewrite file `{}`: {e}", path.display()))
    }

    /// Parses JSONL text. Blank lines are ignored; unknown fields are skipped.
    pub fn from_jsonl(text: &str) -> Result<Self, String> {
        let mut rewrites = Self::default();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let entry = parse_rewrite_line(line).map_err(|e| format!("line {}: {e}", i + 1))?;
            if let Some(name) = entry.name {
                rewrites.by_name.entry(name).or_default().insert(entry.clif_hash.clone(), entry.clif_ir.clone());
            }
            rewrites.by_hash.insert(entry.clif_hash, entry.clif_ir);
        }
        Ok(rewrites)
    }

    /// Looks up `(name, hash)` first, then `hash` alone.
    pub fn lookup(&self, name: &str, hash: &str) -> Option<&str> {
        if let Some(found) = self.by_name.get(name).and_then(|by_hash| by_hash.get(hash)) {
            return Some(found);
        }
        self.by_hash.get(hash).map(String::as_str)
    }
}

struct RewriteLine {
    clif_hash: String,
    clif_ir: String,
    name: Option<String>,
}

fn parse_rewrite_line(line: &str) -> Result<RewriteLine, String> {
    let mut p = JsonParser::new(line);
    let mut clif_hash = None;
    let mut clif_ir = None;
    let mut name = None;
    p.parse_object(|key, p| match key {
        "clif_hash" => {
            if !p.try_null() {
                clif_hash = Some(p.parse_string()?);
            }
            Ok(())
        }
        "clif_ir" => {
            if !p.try_null() {
                clif_ir = Some(p.parse_string()?);
            }
            Ok(())
        }
        "name" => {
            if !p.try_null() {
                name = Some(p.parse_string()?);
            }
            Ok(())
        }
        _ => p.skip_value(),
    })?;
    p.finish()?;
    Ok(RewriteLine {
        clif_hash: clif_hash.ok_or_else(|| "missing `clif_hash` string".to_string())?,
        clif_ir: clif_ir.ok_or_else(|| "missing `clif_ir` string".to_string())?,
        name,
    })
}

/// Re-encodes `userextnameN` references in printed CLIF as `u<namespace>:<index>`.
///
/// Cranelift's writer prints function declarations in `uN:M` form (which the reader resolves into
/// a fresh user-name table) but global value symbols in `userextnameN` form (which the reader
/// takes as a raw index into that table). The emitted table is only in the original `Function`,
/// so we substitute the names before parsing. Everything then lives in one consistent table.
pub fn expand_user_names(text: &str, original: &Function) -> String {
    let names = original.params.user_named_funcs();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(found) = text[at..].find("userextname") {
        let start = at + found;
        let after_prefix = start + "userextname".len();
        let mut end = after_prefix;
        let bytes = text.as_bytes();
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let before_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if end > after_prefix && before_ok && after_ok {
            if let Ok(index) = text[after_prefix..end].parse::<u32>() {
                if let Some(name) = names.get(UserExternalNameRef::from_u32(index)) {
                    out.push_str(&text[copied..start]);
                    let _ = write!(out, "u{}:{}", name.namespace, name.index);
                    copied = end;
                    at = end;
                    continue;
                }
            }
        }
        at = start + 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Parses one replacement function and gives it the original function's name.
pub(crate) fn parse_replacement(text: &str, original: &Function) -> Result<Function, String> {
    let expanded = expand_user_names(text, original);
    let mut funcs = cranelift_reader::parse_functions(&expanded).map_err(|e| format!("could not parse CLIF: {e}"))?;
    if funcs.len() != 1 {
        return Err(format!("expected exactly one function, found {}", funcs.len()));
    }
    let mut parsed = funcs.pop().expect("one function");
    parsed.name = original.name.clone();
    Ok(parsed)
}

// ---- Minimal JSON parser -----------------------------------------------------------------------

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self { bytes: text.as_bytes(), pos: 0 }
    }

    fn err(&self, msg: impl Into<String>) -> String {
        format!("{} at byte {}", msg.into(), self.pos)
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, want: u8) -> Result<(), String> {
        self.skip_ws();
        match self.bytes.get(self.pos) {
            Some(&b) if b == want => {
                self.pos += 1;
                Ok(())
            }
            Some(&b) => Err(self.err(format!("expected `{}` but got `{}`", want as char, b as char))),
            None => Err(self.err(format!("unexpected end of input, expected `{}`", want as char))),
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        self.skip_ws();
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(self.err("unexpected trailing characters"))
        }
    }

    fn try_null(&mut self) -> bool {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            true
        } else {
            false
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(&esc) = self.bytes.get(self.pos) else {
                        return Err(self.err("unterminated escape"));
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xd800..=0xdbff).contains(&code) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(self.err("unpaired UTF-16 high surrogate"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(self.err("invalid UTF-16 low surrogate"));
                                }
                                let scalar = 0x10000 + (((code as u32 - 0xd800) << 10) | (low as u32 - 0xdc00));
                                out.push(char::from_u32(scalar).ok_or_else(|| self.err("invalid unicode scalar"))?);
                            } else {
                                out.push(char::from_u32(code as u32).ok_or_else(|| self.err("invalid unicode escape"))?);
                            }
                        }
                        other => return Err(self.err(format!("unknown string escape `\\{}`", other as char))),
                    }
                }
                b if b < 0x20 => return Err(self.err("unescaped control character in string")),
                b if b < 0x80 => out.push(b as char),
                _ => {
                    let start = self.pos - 1;
                    let tail = std::str::from_utf8(&self.bytes[start..]).map_err(|_| self.err("invalid utf-8 in string"))?;
                    let ch = tail.chars().next().ok_or_else(|| self.err("invalid utf-8 in string"))?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(self.err("unterminated string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| self.err("short unicode escape"))?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).map_err(|_| self.err("invalid unicode escape"))?;
        u16::from_str_radix(s, 16).map_err(|_| self.err(format!("invalid unicode escape `\\u{s}`")))
    }

    fn parse_object(&mut self, mut on_field: impl FnMut(&str, &mut Self) -> Result<(), String>) -> Result<(), String> {
        self.expect(b'{')?;
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let key = self.parse_string()?;
            self.expect(b':')?;
            on_field(&key, self)?;
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(self.err("expected `,` or `}` in object")),
            }
        }
    }

    fn skip_string(&mut self) -> Result<(), String> {
        self.expect(b'"')?;
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            match b {
                b'"' => return Ok(()),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(self.err("unterminated escape"));
                    }
                    self.pos += 1;
                }
                b if b < 0x20 => return Err(self.err("unescaped control character in string")),
                _ => {}
            }
        }
        Err(self.err("unterminated string"))
    }

    fn skip_number(&mut self) -> Result<(), String> {
        self.skip_ws();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(self.err("expected number"));
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(self.err("expected digits after decimal point"));
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(self.err("expected exponent digits"));
            }
        }
        if self.pos == start {
            return Err(self.err("expected number"));
        }
        Ok(())
    }

    fn skip_value(&mut self) -> Result<(), String> {
        match self.peek() {
            Some(b'"') => self.skip_string(),
            Some(b'{') => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_string()?;
                    self.expect(b':')?;
                    self.skip_value()?;
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(self.err("expected `,` or `}` in object")),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(self.err("expected `,` or `]` in array")),
                    }
                }
            }
            Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(())
            }
            Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(())
            }
            Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(())
            }
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            Some(b) => Err(self.err(format!("unexpected character `{}`", b as char))),
            None => Err(self.err("unexpected end of input")),
        }
    }
}

// ---- SHA-256 (FIPS 180-4) ----------------------------------------------------------------------

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(msg: &[u8]) -> [u32; 8] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((msg.len() + 9 + 63) & !63);
    padded.extend_from_slice(msg);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::ir::UserFuncName;
    use cranelift_frontend::FunctionBuilderContext;

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(sha256_16(b""), "e3b0c44298fc1c14");
        assert_eq!(sha256_16(b"abc"), "ba7816bf8f01cfea");
        assert_eq!(sha256_16(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8");
    }

    #[test]
    fn json_string_escapes_special_characters() {
        assert_eq!(json_string("a\"b\\c\n\r\t"), "\"a\\\"b\\\\c\\n\\r\\t\"");
        assert_eq!(json_string("\u{0001}\u{001f}"), "\"\\u0001\\u001f\"");
        assert_eq!(json_string("plain é"), "\"plain é\"");
    }

    #[test]
    fn parses_rewrites_and_prefers_name() {
        let text = "\n  \n\
            {\"clif_hash\": \"aaaa\", \"clif_ir\": \"one\\nline\", \"name\": \"f\", \"fn_id\": 0, \"extra\": [1, true, null]}\n\
            {\"clif_hash\": \"aaaa\", \"clif_ir\": \"by hash\"}\n\
            {\"clif_hash\": \"bbbb\", \"clif_ir\": \"for f\", \"name\": \"f\"}\n";
        let rewrites = ClifRewrites::from_jsonl(text).unwrap();
        assert_eq!(rewrites.lookup("f", "aaaa"), Some("one\nline"));
        assert_eq!(rewrites.lookup("g", "aaaa"), Some("by hash"));
        assert_eq!(rewrites.lookup("f", "bbbb"), Some("for f"));
        assert_eq!(rewrites.lookup("f", "cccc"), None);

        assert!(ClifRewrites::from_jsonl(r#"{"clif_hash": "aaaa"}"#).is_err());
        assert!(ClifRewrites::from_jsonl(r#"{"clif_ir": "x"}"#).is_err());
        assert!(ClifRewrites::from_jsonl(r#"{"clif_hash": "a", "clif_ir": 1}"#).is_err());
        assert!(ClifRewrites::from_jsonl(r#"{"clif_hash": "a", "clif_ir": "x"} trailing"#).is_err());
    }

    #[test]
    fn emits_parses_verifies_round_trip() {
        let mut db = milo_driver::InMemoryDb::new();
        let file = db.add_file(
            "test.milo",
            "fib n := if n < 2 then n else fib (n - 1) + fib (n - 2)\ntwice f x := f (f x)\nmain () := (for i in 1..=4 => println (show (fib i)); add := \\x => x + 10; println (show (twice add 3)))\n",
        );
        let compiled = milo_driver::compile_file(&db, file);
        let mut program = compiled.program.unwrap_or_else(|| panic!("compiles: {:?}", compiled.diagnostics));
        milo_opt::optimize(&mut program, &milo_opt::Passes::default());

        let info = milo_vm::compile::Program::new(&program);
        let mut chunks: Vec<milo_vm::code::Chunk> = program
            .functions
            .iter()
            .map(|f| milo_vm::compile::compile(&info, &f.name, f.arity, &f.body))
            .collect();
        let mut values = Vec::new();
        for &slot in &program.init_order {
            let g = &program.globals[slot as usize];
            values.push((slot, chunks.len()));
            chunks.push(milo_vm::compile::compile(&info, &g.name, 0, g.init.as_ref().unwrap()));
        }
        let roots: Vec<u32> = program.main_fn.iter().map(|id| id.0).collect();
        let facts = crate::kinds::Facts::find(
            &crate::kinds::Code { chunks: &chunks, roots, functions: &info.functions, values: &values },
            &info.ctors,
        );
        let borrow = crate::borrow::BorrowPlan::find(&chunks, &facts);
        let returns = crate::unbox_ret::ReturnPlan::find(&chunks, &info.functions, program.functions.len(), &facts, &borrow);
        let isa = crate::machine("speed", "backtracking", false);
        let config = isa.frontend_config();
        let env = crate::emit::Env {
            facts: &facts,
            borrow: &borrow,
            returns: &returns,
            chunks: &chunks,
            functions: &info.functions,
            config,
        };
        let mut builder = FunctionBuilderContext::new();
        let mut checked = 0;
        for i in 0..chunks.len() {
            if !facts.used[i] {
                continue;
            }
            let mut func = Function::with_name_signature(
                UserFuncName::user(crate::emit::FUNCTIONS, i as u32),
                crate::emit::signature(chunks[i].arity.into(), returns.ret_arity[i]),
            );
            crate::emit::emit(&env, i, &mut func, &mut builder);
            let text = func.to_string();
            let parsed = parse_replacement(&text, &func).unwrap_or_else(|e| panic!("{e}\n{text}"));
            assert_eq!(parsed.signature, func.signature);
            assert_eq!(parsed.name, func.name);
            let mut expected: Vec<_> = func.params.user_named_funcs().values().map(|n| (n.namespace, n.index)).collect();
            let mut got: Vec<_> = parsed.params.user_named_funcs().values().map(|n| (n.namespace, n.index)).collect();
            expected.sort_unstable();
            got.sort_unstable();
            assert_eq!(got, expected, "user names for chunk {i}:\n{text}");
            cranelift_codegen::verify_function(&parsed, &*isa).unwrap_or_else(|e| panic!("{e}\n{text}"));
            checked += 1;
        }
        assert!(checked >= 3, "checked {checked} functions");
    }
}
