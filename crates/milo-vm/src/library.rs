//! The functions of the runtime that only `std` uses, which it declares with `@builtin`. Each takes
//! one argument, which is a tuple for the ones that need more.

use crate::machine::{fail, first_piece, Result};
use crate::value::{list, Tag, Value, NIL};
use milo_ir::{BuiltinId, CTOR_NONE, CTOR_SOME};

pub fn run(b: BuiltinId, arg: &Value) -> Result<Value> {
    use BuiltinId::*;
    let args = arg.as_tuple().unwrap_or_else(|| std::slice::from_ref(arg));
    Ok(match (b, args) {
        (TextLength, [Value::String(s)]) => Value::Int(pieces(s).count() as i64),
        (TextChars, [Value::String(s)]) => texts(pieces(s)),
        (TextLines, [Value::String(s)]) => texts(s.lines()),
        (TextTrim, [Value::String(s)]) => same_or(s, s.trim(), arg),
        (TextLower, [Value::String(s)]) => Value::string(s.to_lowercase()),
        (TextUpper, [Value::String(s)]) => Value::string(s.to_uppercase()),
        (TextSplit, [Value::String(s), Value::String(by)]) => texts(s.split(by.as_str())),
        (TextSplitFirst, [Value::String(s), Value::String(by)]) => {
            option(s.split_once(by.as_str()).map(|(a, b)| Value::tuple([Value::string(a), Value::string(b)].into_iter())))
        }
        (TextSplitChars, [text @ Value::String(s), Value::Int(n)]) => {
            let at = usize::try_from(*n).map_or(0, |n| pieces(s).take(n).map(str::len).sum());
            let (a, b) = s.split_at(at);
            Value::tuple([same_or(s, a, text), same_or(s, b, text)].into_iter())
        }
        (TextReplace, [text @ Value::String(s), Value::String(old), Value::String(new)]) => {
            if old.is_empty() || !s.contains(old.as_str()) { text.clone() } else { Value::string(s.replace(old.as_str(), new)) }
        }
        (TextHas, [Value::String(s), Value::String(part)]) => Value::Bool(s.contains(part.as_str())),
        (TextCutStart, [Value::String(s), Value::String(start)]) => option(s.strip_prefix(start.as_str()).map(Value::string)),
        (TextCutEnd, [Value::String(s), Value::String(end)]) => option(s.strip_suffix(end.as_str()).map(Value::string)),
        (IntParse, [Value::String(s)]) => option(s.parse().ok().map(Value::Int)),
        (FloatParse, [Value::String(s)]) => option(parsed_float(s).map(Value::Float)),
        (FloatFromInt, [Value::Int(n)]) => Value::Float(*n as f64),
        (FloatToInt, [Value::Float(x)]) => {
            // 2^63 is the first one that doesn't fit, and -2^63 the last one that does.
            let fits = *x >= -9_223_372_036_854_775_808.0 && *x < 9_223_372_036_854_775_808.0;
            option(fits.then_some(Value::Int(*x as i64)))
        }
        (FloatFloor, [Value::Float(x)]) => Value::Float(x.floor()),
        (FloatCeil, [Value::Float(x)]) => Value::Float(x.ceil()),
        (FloatRound, [Value::Float(x)]) => Value::Float(x.round()),
        (FloatSqrt, [Value::Float(x)]) => Value::Float(x.sqrt()),
        (FloatSin, [Value::Float(x)]) => Value::Float(x.sin()),
        (FloatCos, [Value::Float(x)]) => Value::Float(x.cos()),
        (FloatTan, [Value::Float(x)]) => Value::Float(x.tan()),
        (FloatAsin, [Value::Float(x)]) => Value::Float(x.asin()),
        (FloatAcos, [Value::Float(x)]) => Value::Float(x.acos()),
        (FloatAtan, [Value::Float(x)]) => Value::Float(x.atan()),
        (FloatExp, [Value::Float(x)]) => Value::Float(x.exp()),
        (FloatLn, [Value::Float(x)]) => Value::Float(x.ln()),
        (FloatLog2, [Value::Float(x)]) => Value::Float(x.log2()),
        (FloatLog10, [Value::Float(x)]) => Value::Float(x.log10()),
        (FloatAtan2, [Value::Float(y), Value::Float(x)]) => Value::Float(y.atan2(*x)),
        (FloatPow, [Value::Float(x), Value::Float(y)]) => Value::Float(x.powf(*y)),
        (FloatHypot, [Value::Float(x), Value::Float(y)]) => Value::Float(x.hypot(*y)),
        (AtomName, [Value::Atom(a)]) => Value::string(&*a.text()),
        _ => return fail(format!("`{}` can't take {arg}", b.name())),
    })
}

/// What a reader sees as characters.
fn pieces(mut s: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let (piece, rest) = s.split_at(if s.is_empty() { return None } else { first_piece(s) });
        s = rest;
        Some(piece)
    })
}

/// `part`, without a copy if it is all of `text`, which `whole` is.
fn same_or(text: &str, part: &str, whole: &Value) -> Value {
    if part.len() == text.len() { whole.clone() } else { Value::string(part) }
}

/// A number as the source writes one, or with a sign, or without a fraction. Rust reads `inf` too.
fn parsed_float(s: &str) -> Option<f64> {
    let digits = s.trim_start_matches(['-', '+']);
    let is_number = digits.starts_with(|c: char| c.is_ascii_digit()) && !digits.ends_with('.');
    if is_number { s.parse().ok() } else { None }
}

fn option(v: Option<Value>) -> Value {
    match v {
        Some(v) => Value::ctor(Tag::new(CTOR_SOME, "Some"), [v].into_iter()),
        None => Value::ctor(Tag::new(CTOR_NONE, "None"), [].into_iter()),
    }
}

fn texts<'a>(parts: impl Iterator<Item = &'a str>) -> Value {
    let parts: Vec<Value> = parts.map(Value::string).collect();
    list(parts, Value::Ctor0(NIL))
}
