//! Evaluates what only depends on constants. An operation that would stop the program (an
//! overflow, a division by zero) stays, and stops it when it runs.

use crate::{bottom_up, each_body};
use milo_ir::{BuiltinId, IrBinOp, IrExpr, IrExprKind, IrProgram, IrUnaryOp};
use std::cmp::Ordering;

pub(crate) fn run(program: &mut IrProgram) {
    each_body(program, &mut fold);
}

pub(crate) fn fold(e: &mut IrExpr) {
    bottom_up(e, &mut fold_one);
}

/// The expressions that are their own value, and as cheap to copy as to refer to.
pub(crate) fn is_constant(e: &IrExprKind) -> bool {
    /// Longer texts are only worth having once.
    const LONG: usize = 64;
    match e {
        IrExprKind::Int(_) | IrExprKind::Float(_) | IrExprKind::Bool(_) | IrExprKind::Atom(_) | IrExprKind::Unit => true,
        IrExprKind::String(s) => s.len() <= LONG,
        IrExprKind::MakeCtor { args, .. } => args.is_empty(),
        _ => false,
    }
}

fn fold_one(e: &mut IrExpr) {
    let new = match &mut e.kind {
        IrExprKind::Binary { op, lhs, rhs } => binary(*op, &lhs.kind, &rhs.kind),
        IrExprKind::Unary { op, expr } => match (op, &expr.kind) {
            (IrUnaryOp::Neg, IrExprKind::Int(n)) => n.checked_neg().map(IrExprKind::Int),
            (IrUnaryOp::Neg, IrExprKind::Float(x)) => Some(IrExprKind::Float(-x)),
            (IrUnaryOp::Not, IrExprKind::Bool(b)) => Some(IrExprKind::Bool(!b)),
            _ => None,
        },
        IrExprKind::If { cond, then_branch, else_branch } => match cond.kind {
            IrExprKind::Bool(b) => {
                let taken = if b { then_branch } else { else_branch };
                Some(std::mem::replace(&mut taken.kind, IrExprKind::Unit))
            }
            _ => None,
        },
        IrExprKind::Call { callee, args, is_tail: _ } => match (&callee.kind, &mut args[..]) {
            (IrExprKind::Builtin(BuiltinId::Show), [arg]) => match shown(&arg.kind) {
                Some(text) => Some(IrExprKind::String(text)),
                // `show` of a text is that text: `"$(show x)"`.
                None if is_show(&arg.kind) => Some(std::mem::replace(&mut arg.kind, IrExprKind::Unit)),
                None => None,
            },
            _ => None,
        },
        IrExprKind::ConcatAll(parts) => {
            join(parts);
            match &mut parts[..] {
                [IrExpr { kind: IrExprKind::String(s), .. }] => Some(IrExprKind::String(std::mem::take(s))),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(kind) = new {
        e.kind = kind;
    }
}

fn binary(op: IrBinOp, a: &IrExprKind, b: &IrExprKind) -> Option<IrExprKind> {
    use IrExprKind::{Bool, Float, Int, String};
    let order = |o: Ordering| {
        Some(Bool(match op {
            IrBinOp::Lt => o.is_lt(),
            IrBinOp::Le => o.is_le(),
            IrBinOp::Gt => o.is_gt(),
            IrBinOp::Ge => o.is_ge(),
            _ => return None,
        }))
    };
    if let IrBinOp::Eq | IrBinOp::Ne = op {
        return equal(a, b).map(|same| Bool(same == (op == IrBinOp::Eq)));
    }
    match (a, b) {
        (Int(x), Int(y)) => match op {
            IrBinOp::Add => x.checked_add(*y).map(Int),
            IrBinOp::Sub => x.checked_sub(*y).map(Int),
            IrBinOp::Mul => x.checked_mul(*y).map(Int),
            IrBinOp::Div => x.checked_div(*y).map(Int),
            IrBinOp::Rem => x.checked_rem(*y).map(Int),
            IrBinOp::Bits(op) => Some(Int(op.of(*x, *y))),
            _ => order(x.cmp(y)),
        },
        (Float(x), Float(y)) => match op {
            IrBinOp::Add => Some(Float(x + y)),
            IrBinOp::Sub => Some(Float(x - y)),
            IrBinOp::Mul => Some(Float(x * y)),
            IrBinOp::Div => Some(Float(x / y)),
            IrBinOp::Rem => Some(Float(x % y)),
            // The VM decides what it means for a NaN.
            _ => order(x.partial_cmp(y)?),
        },
        (String(x), String(y)) => match op {
            IrBinOp::Concat => Some(String(format!("{x}{y}"))),
            _ => order(x.cmp(y)),
        },
        _ => None,
    }
}

fn equal(a: &IrExprKind, b: &IrExprKind) -> Option<bool> {
    use IrExprKind::{Atom, Bool, Float, Int, String, Unit};
    Some(match (a, b) {
        (Int(x), Int(y)) => x == y,
        (Float(x), Float(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (String(x), String(y)) | (Atom(x), Atom(y)) => x == y,
        (Unit, Unit) => true,
        _ => return None,
    })
}

fn is_show(e: &IrExprKind) -> bool {
    matches!(e, IrExprKind::Call { callee, args, .. } if args.len() == 1 && matches!(callee.kind, IrExprKind::Builtin(BuiltinId::Show)))
}

/// What `show` gives for a constant.
fn shown(e: &IrExprKind) -> Option<String> {
    Some(match e {
        IrExprKind::Int(n) => n.to_string(),
        IrExprKind::String(s) => s.clone(),
        IrExprKind::Bool(b) => if *b { "True" } else { "False" }.into(),
        _ => return None,
    })
}

/// Joins the texts that are next to each other in an interpolation.
fn join(parts: &mut Vec<IrExpr>) {
    let mut joined: Vec<IrExpr> = Vec::with_capacity(parts.len());
    for p in parts.drain(..) {
        if let IrExprKind::String(s) = &p.kind {
            if let Some(IrExpr { kind: IrExprKind::String(before), .. }) = joined.last_mut() {
                before.push_str(s);
                continue;
            }
        }
        joined.push(p);
    }
    *parts = joined;
}
