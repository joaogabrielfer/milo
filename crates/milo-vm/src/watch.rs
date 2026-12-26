//! What functions were called with and what they gave, for tools that learn from programs. Only the
//! chunks of watched functions have the instructions for it, so no other program is slower.
//!
//! Values are written as the expressions that make them.

use crate::value::Value;
use milo_ir::{IrExpr, IrExprKind, IrField, CTOR_CONS};
use milo_syntax::Span;

/// A call that ended.
#[derive(Debug, Clone)]
pub struct Call {
    pub function: usize,
    pub args: Vec<IrExpr>,
    /// What the closure that was called has. Most functions have none.
    pub captures: Vec<IrExpr>,
    /// The result, or the error that stopped the program.
    pub result: Result<IrExpr, String>,
}

/// A call that hasn't ended yet, and how many others waited when it began.
#[derive(Debug)]
struct Started {
    depth: usize,
    function: usize,
    args: Vec<IrExpr>,
    captures: Vec<IrExpr>,
}

#[derive(Debug, Default)]
pub struct Watch {
    /// How often each function was called, and how many of its calls were small enough to keep.
    counts: Vec<(u64, u64)>,
    started: Vec<Started>,
    calls: Vec<Call>,
}

/// The first calls of a function are kept, and then fewer and fewer: a loop has millions.
const FIRST: u64 = 16;
/// As long as fewer are kept, because the values were too large, one of this many is tried.
const AGAIN: u64 = 64;
/// How many expressions the arguments of a call, or its result, can have together.
const LARGEST: usize = 256;

impl Watch {
    pub fn new(functions: usize) -> Self {
        Self { counts: vec![(0, 0); functions], ..Self::default() }
    }

    /// `function` begins, while `depth` calls wait.
    pub fn enter(&mut self, function: usize, depth: usize, args: &[Value], captures: &[Value]) {
        let (count, kept) = &mut self.counts[function];
        *count += 1;
        if *count > FIRST && !count.is_power_of_two() && (*kept >= FIRST || *count % AGAIN != 0) {
            return;
        }
        let mut left = LARGEST;
        if let (Some(args), Some(captures)) = (all(args, &mut left), all(captures, &mut left)) {
            *kept += 1;
            self.started.push(Started { depth, function, args, captures });
        }
    }

    /// A function gives `value` back, while `depth` calls wait. That is also the result of those
    /// whose last call was this one.
    pub fn leave(&mut self, depth: usize, value: &Value) {
        if self.started.last().is_none_or(|s| s.depth < depth) {
            return;
        }
        let result = literal(value, &mut { LARGEST });
        while let Some(s) = self.started.pop_if(|s| s.depth >= depth) {
            if let Some(result) = &result {
                self.calls.push(Call { function: s.function, args: s.args, captures: s.captures, result: Ok(result.clone()) });
            }
        }
    }

    /// The program stopped. `says_why` is whether the calls that didn't end would stop in the same
    /// way anywhere else.
    pub fn stop(&mut self, error: &str, says_why: bool) {
        for s in self.started.drain(..).rev().filter(|_| says_why) {
            self.calls.push(Call { function: s.function, args: s.args, captures: s.captures, result: Err(error.into()) });
        }
    }

    pub fn into_calls(self) -> Vec<Call> {
        self.calls
    }
}

fn all(vs: &[Value], left: &mut usize) -> Option<Vec<IrExpr>> {
    vs.iter().map(|v| literal(v, left)).collect()
}

/// `v` as an expression, unless it has more than `left` parts or a function with captures, whose
/// values belong to where it was made.
fn literal(v: &Value, left: &mut usize) -> Option<IrExpr> {
    let mut items = Vec::new();
    let mut v = v;
    // A list, whose cells would be inside each other.
    while let Some((CTOR_CONS, [head, tail])) = v.as_ctor() {
        items.push(literal(head, left)?);
        v = tail;
    }
    *left = left.checked_sub(1)?;
    let end = match v {
        Value::Unit => IrExprKind::Unit,
        Value::Int(n) => IrExprKind::Int(*n),
        Value::Float(x) => IrExprKind::Float(*x),
        Value::Bool(b) => IrExprKind::Bool(*b),
        Value::Atom(a) => IrExprKind::Atom(a.text().to_string()),
        Value::CtorFn(tag, _) => IrExprKind::CtorFn(tag.id()),
        Value::Builtin(b) => IrExprKind::Builtin(*b),
        // No longer than a value can be.
        Value::String(s) => (s.len() <= 16 * LARGEST).then(|| IrExprKind::String(s.to_string()))?,
        Value::Range(r) => {
            let bound = |n| Box::new(IrExprKind::Int(n).at(Span::default()));
            IrExprKind::Range { inclusive: r.inclusive, start: bound(r.start), end: bound(r.end) }
        }
        Value::Module(m) => {
            let field = |(name, v): (&crate::value::Name, &Value)| {
                Some(IrField { name: name.text().to_string(), value: literal(v, left)?, if_present: false })
            };
            IrExprKind::MakeModule(m.shape.names.iter().zip(&m.values.0).map(field).collect::<Option<_>>()?)
        }
        Value::Closure(c) if c.captures.is_none() => IrExprKind::MakeClosure { fn_id: c.fn_id, captures: Vec::new() },
        Value::Closure(_) | Value::Internal(_) => return None,
        _ => match (v.as_ctor(), v.as_tuple()) {
            (Some((id, fields)), _) => IrExprKind::MakeCtor { ctor_id: id, args: all(fields, left)? },
            (_, Some(fields)) => IrExprKind::Tuple(all(fields, left)?),
            _ => return None,
        },
    };
    let end = end.at(Span::default());
    Some(items.into_iter().rfold(end, |tail, head| IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args: vec![head, tail] }.at(Span::default())))
}
