//! Per-function hints for the optimizer, loaded from a `pass_plan.json` file (`--pass-plan`).
//!
//! Only profitability gates are controlled (`allow_specialize`, `allow_fuse`, `allow_unbox`,
//! `inline_limit`, `inline_calls`, and defaults), so any plan preserves program semantics: every
//! pass still runs under `milo_opt::check`.

use milo_ir::{json, IrExpr, IrFn};
use std::collections::HashMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;

/// The default expression budget for inlining a callee, matching `inline::SMALL`.
pub const DEFAULT_INLINE_LIMIT: usize = 12;
/// The default expression budget added to a single caller, matching `inline::MOST_ADDED`.
pub const DEFAULT_INLINE_MAX_ADDED: usize = 400;

/// Per-function overrides in a [`PassPlan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FnPlan {
    pub allow_specialize: Option<bool>,
    pub allow_fuse: Option<bool>,
    pub allow_unbox: Option<bool>,
    pub inline_limit: Option<usize>,
}

/// Optimizer hints keyed by canonical IR body hash (`by_hash`), function name (`by_name`),
/// and optional callsite-level inline overrides (`inline_calls`: `caller -> callee -> bool`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassPlan {
    pub default_inline_limit: usize,
    pub default_inline_max_added: usize,
    pub default_allow_specialize: bool,
    pub default_allow_fuse: bool,
    pub default_allow_unbox: bool,
    pub by_hash: HashMap<String, FnPlan>,
    pub by_name: HashMap<String, FnPlan>,
    /// Per-callsite inline overrides: outer key is caller (hash or name), inner key is callee
    /// (hash or name). `true` forces inlining at that caller->callee edge (up to `inline_max_added`,
    /// even if the callee's own `inline_limit` is smaller or `0`); `false` forbids inlining there.
    pub inline_calls: HashMap<String, HashMap<String, bool>>,
}

impl Default for PassPlan {
    fn default() -> Self {
        Self {
            default_inline_limit: DEFAULT_INLINE_LIMIT,
            default_inline_max_added: DEFAULT_INLINE_MAX_ADDED,
            default_allow_specialize: true,
            default_allow_fuse: true,
            default_allow_unbox: true,
            by_hash: HashMap::new(),
            by_name: HashMap::new(),
            inline_calls: HashMap::new(),
        }
    }
}

impl PassPlan {
    /// Reads and parses a `pass_plan.json` file from disk.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("could not read `{}`: {e}", path.display()))?;
        Self::from_json(&text).map_err(|e| format!("invalid pass plan `{}`: {e}", path.display()))
    }

    /// Parses a `pass_plan.json` document.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let mut p = Parser::new(text);
        let mut plan = Self::default();
        p.parse_object(|key, p| match key {
            "defaults" => p.parse_object(|k, p| match k {
                "inline_small_limit" => {
                    if !p.try_null() {
                        plan.default_inline_limit = p.parse_usize()?;
                    }
                    Ok(())
                }
                "inline_max_added" => {
                    if !p.try_null() {
                        plan.default_inline_max_added = p.parse_usize()?;
                    }
                    Ok(())
                }
                "allow_specialize" => {
                    if !p.try_null() {
                        plan.default_allow_specialize = p.parse_bool()?;
                    }
                    Ok(())
                }
                "allow_fuse" => {
                    if !p.try_null() {
                        plan.default_allow_fuse = p.parse_bool()?;
                    }
                    Ok(())
                }
                "allow_unbox" => {
                    if !p.try_null() {
                        plan.default_allow_unbox = p.parse_bool()?;
                    }
                    Ok(())
                }
                _ => p.skip_value(),
            }),
            "by_hash" => {
                if p.try_null() {
                    return Ok(());
                }
                p.parse_object(|hash, p| {
                    let entry = parse_fn_plan(p)?;
                    plan.by_hash.insert(hash.to_string(), entry);
                    Ok(())
                })
            }
            "by_name" => {
                if p.try_null() {
                    return Ok(());
                }
                p.parse_object(|name, p| {
                    let entry = parse_fn_plan(p)?;
                    plan.by_name.insert(name.to_string(), entry);
                    Ok(())
                })
            }
            "inline_calls" => {
                if p.try_null() {
                    return Ok(());
                }
                p.parse_object(|caller, p| {
                    let mut callees = HashMap::new();
                    p.parse_object(|callee, p| {
                        if !p.try_null() {
                            callees.insert(callee.to_string(), p.parse_bool()?);
                        }
                        Ok(())
                    })?;
                    plan.inline_calls.insert(caller.to_string(), callees);
                    Ok(())
                })
            }
            _ => p.skip_value(),
        })?;
        p.finish()?;
        Ok(plan)
    }

    /// Looks up the plan entry for `f`, preferring `by_hash` over `by_name`.
    pub fn entry_for(&self, f: &IrFn) -> Option<&FnPlan> {
        if !self.by_hash.is_empty() {
            let hash = body_hash(&f.body);
            if let Some(entry) = self.by_hash.get(&hash) {
                return Some(entry);
            }
        }
        if !f.name.is_empty() {
            if let Some(entry) = self.by_name.get(&f.name) {
                return Some(entry);
            }
        }
        None
    }

    /// Whether `specialize` may clone `f` for known arguments.
    pub fn allow_specialize(&self, f: &IrFn) -> bool {
        self.entry_for(f).and_then(|e| e.allow_specialize).unwrap_or(self.default_allow_specialize)
    }

    /// Whether `fuse` may fuse list pipelines inside `f`.
    pub fn allow_fuse(&self, f: &IrFn) -> bool {
        self.entry_for(f).and_then(|e| e.allow_fuse).unwrap_or(self.default_allow_fuse)
    }

    /// Whether `unbox` may run local SROA and loop-carried unboxing on `f`.
    pub fn allow_unbox(&self, f: &IrFn) -> bool {
        self.entry_for(f).and_then(|e| e.allow_unbox).unwrap_or(self.default_allow_unbox)
    }

    /// Expression-count limit for inlining `f` into callers (`0` forbids inlining `f`).
    pub fn inline_limit(&self, f: &IrFn) -> usize {
        self.entry_for(f).and_then(|e| e.inline_limit).unwrap_or(self.default_inline_limit)
    }

    /// Maximum expressions added by inlining into one caller.
    pub fn inline_max_added(&self) -> usize {
        self.default_inline_max_added
    }

    /// Callsite-level inline hint for `(caller_hash, caller_name) -> (callee_hash, callee_name)`.
    /// Hash matches take precedence over name matches at both caller and callee levels.
    pub fn inline_call(&self, caller_hash: &str, caller_name: &str, callee_hash: &str, callee_name: &str) -> Option<bool> {
        if self.inline_calls.is_empty() {
            return None;
        }
        let lookup = |map: &HashMap<String, bool>| {
            if !callee_hash.is_empty() {
                if let Some(&v) = map.get(callee_hash) {
                    return Some(v);
                }
            }
            if !callee_name.is_empty() {
                if let Some(&v) = map.get(callee_name) {
                    return Some(v);
                }
            }
            None
        };
        if !caller_hash.is_empty() {
            if let Some(map) = self.inline_calls.get(caller_hash) {
                if let Some(v) = lookup(map) {
                    return Some(v);
                }
            }
        }
        if !caller_name.is_empty() {
            if let Some(map) = self.inline_calls.get(caller_name) {
                if let Some(v) = lookup(map) {
                    return Some(v);
                }
            }
        }
        None
    }
}

/// First 16 lowercase hex digits of SHA-256 over the canonical compact JSON of `e`,
/// matching Python's `hashlib.sha256(json.dumps(body, sort_keys=True, separators=(",", ":")).encode()).hexdigest()[:16]`.
pub fn body_hash(e: &IrExpr) -> String {
    let raw = json::expr(e);
    let canonical = canonical_ascii_json(&raw);
    let [h0, h1, ..] = sha256(canonical.as_bytes());
    format!("{h0:08x}{h1:08x}")
}

/// Adjusts `milo_ir::json::expr` string escapes to match Python's `json.dumps(..., ensure_ascii=True)`.
fn canonical_ascii_json(raw: &str) -> String {
    if raw.is_ascii() && !raw.contains("\\u000") {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if !in_string {
            if c == '"' {
                in_string = true;
            }
            out.push(c);
            continue;
        }
        match c {
            '"' => {
                in_string = false;
                out.push('"');
            }
            '\\' => match chars.next() {
                Some('u') => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        if let Some(h) = chars.next() {
                            hex.push(h);
                        }
                    }
                    match hex.as_str() {
                        "0008" => out.push_str("\\b"),
                        "0009" => out.push_str("\\t"),
                        "000c" => out.push_str("\\f"),
                        "000d" => out.push_str("\\r"),
                        _ => {
                            out.push_str("\\u");
                            out.push_str(&hex);
                        }
                    }
                }
                Some(esc) => {
                    out.push('\\');
                    out.push(esc);
                }
                None => out.push('\\'),
            },
            c if !c.is_ascii() => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn parse_fn_plan(p: &mut Parser<'_>) -> Result<FnPlan, String> {
    let mut entry = FnPlan::default();
    p.parse_object(|key, p| match key {
        "allow_specialize" => {
            if !p.try_null() {
                entry.allow_specialize = Some(p.parse_bool()?);
            }
            Ok(())
        }
        "allow_fuse" => {
            if !p.try_null() {
                entry.allow_fuse = Some(p.parse_bool()?);
            }
            Ok(())
        }
        "allow_unbox" => {
            if !p.try_null() {
                entry.allow_unbox = Some(p.parse_bool()?);
            }
            Ok(())
        }
        "inline_limit" => {
            if !p.try_null() {
                entry.inline_limit = Some(p.parse_usize()?);
            }
            Ok(())
        }
        _ => p.skip_value(),
    })?;
    Ok(entry)
}

// ---- Streaming JSON parser ---------------------------------------------------------------------

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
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

    fn parse_bool(&mut self) -> Result<bool, String> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(self.err("expected boolean"))
        }
    }

    fn parse_usize(&mut self) -> Result<usize, String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(self.err("expected non-negative integer"));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| self.err("invalid utf-8"))?;
        s.parse::<usize>().map_err(|_| self.err(format!("invalid integer `{s}`")))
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
                    // Multi-byte UTF-8 sequence starting at `self.pos - 1`.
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
    use milo_ir::{FnId, IrBinOp, IrExprKind};
    use milo_syntax::Span;

    fn sha_hex(s: &str) -> String {
        let h = sha256(s.as_bytes());
        let mut out = String::with_capacity(64);
        for w in h {
            let _ = write!(out, "{w:08x}");
        }
        out
    }

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(sha_hex(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn canonical_ascii_json_escapes_tabs_and_unicode() {
        let e = IrExprKind::String("a\tb\r\né".into()).at(Span::dummy());
        let raw = json::expr(&e);
        assert_eq!(canonical_ascii_json(&raw), r#"["String","a\tb\r\n\u00e9"]"#);
    }

    #[test]
    fn parses_plan_and_prefers_hash_over_name() {
        let body = IrExprKind::Binary {
            op: IrBinOp::Mul,
            lhs: Box::new(IrExprKind::Local(0).at(Span::dummy())),
            rhs: Box::new(IrExprKind::Int(2).at(Span::dummy())),
        }
        .at(Span::dummy());
        let hash = body_hash(&body);
        let f = IrFn { id: FnId(0), name: "double".into(), arity: 1, num_locals: 1, body, span: Span::dummy() };

        let text = format!(
            r#"{{
              "schema_version": 1,
              "summary": {{"num_functions": 1, "elapsed_s": 0.12e-1}},
              "defaults": {{"inline_small_limit": 10, "inline_max_added": 250, "allow_specialize": true, "allow_fuse": false, "allow_unbox": true}},
              "by_hash": {{
                "{hash}": {{"name": "double", "allow_specialize": false, "allow_fuse": true, "allow_unbox": false, "inline_limit": 36, "pred_ns": 0.5, "pass_probs": {{"inline": 0.8}}}}
              }},
              "by_name": {{
                "double": {{"allow_specialize": true, "allow_fuse": false, "allow_unbox": true, "inline_limit": 0}},
                "other": {{"allow_specialize": false, "allow_fuse": null, "allow_unbox": false, "inline_limit": 24}}
              }}
            }}"#
        );
        let plan = PassPlan::from_json(&text).unwrap();
        assert_eq!(plan.default_inline_limit, 10);
        assert_eq!(plan.inline_max_added(), 250);
        assert!(!plan.allow_specialize(&f));
        assert!(plan.allow_fuse(&f));
        assert!(!plan.allow_unbox(&f));
        assert_eq!(plan.inline_limit(&f), 36);

        let other = IrFn { id: FnId(1), name: "other".into(), arity: 0, num_locals: 0, body: IrExprKind::Unit.at(Span::dummy()), span: Span::dummy() };
        assert!(!plan.allow_specialize(&other));
        assert!(!plan.allow_fuse(&other));
        assert!(!plan.allow_unbox(&other));
        assert_eq!(plan.inline_limit(&other), 24);

        let unknown = IrFn { id: FnId(2), name: "unknown".into(), arity: 0, num_locals: 0, body: IrExprKind::Unit.at(Span::dummy()), span: Span::dummy() };
        assert!(plan.allow_specialize(&unknown));
        assert!(!plan.allow_fuse(&unknown));
        assert!(plan.allow_unbox(&unknown));
        assert_eq!(plan.inline_limit(&unknown), 10);
    }

    #[test]
    fn rejects_invalid_plan_json() {
        assert!(PassPlan::from_json("{").is_err());
        assert!(PassPlan::from_json(r#"{"by_name": {"f": {"inline_limit": -1}}}"#).is_err());
        assert!(PassPlan::from_json(r#"{"by_name": {"f": {"allow_specialize": "yes"}}}"#).is_err());
        assert!(PassPlan::from_json(r#"{"by_name": {"f": {"allow_fuse": 1}}}"#).is_err());
        assert!(PassPlan::from_json(r#"{"by_name": {"f": {"allow_unbox": "no"}}}"#).is_err());
        assert!(PassPlan::from_json(r#"{"inline_calls": {"f": {"g": 1}}}"#).is_err());
        assert!(PassPlan::from_json(r#"{} trailing"#).is_err());
    }

    #[test]
    fn parses_inline_calls_with_hash_precedence() {
        let text = r#"{
            "inline_calls": {
                "hot": {"helper": true, "cold_h": false},
                "aaaa1111bbbb2222": {"helper": false, "cccc3333dddd4444": true}
            }
        }"#;
        let plan = PassPlan::from_json(text).unwrap();
        assert_eq!(plan.inline_call("other", "hot", "x", "helper"), Some(true));
        assert_eq!(plan.inline_call("other", "hot", "x", "cold_h"), Some(false));
        assert_eq!(plan.inline_call("other", "hot", "x", "missing"), None);
        // Caller hash overrides caller name; callee hash overrides callee name.
        assert_eq!(plan.inline_call("aaaa1111bbbb2222", "hot", "x", "helper"), Some(false));
        assert_eq!(plan.inline_call("aaaa1111bbbb2222", "hot", "cccc3333dddd4444", "helper"), Some(true));
    }
}
