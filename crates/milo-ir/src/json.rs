//! Core IR as JSON, for tools outside of the compiler. Nothing but the places in the source is left
//! out.
//!
//! An expression is an array of its kind and what `IrExprKind` has, in the same order: `x + 1` is
//! `["Binary","Add",["Local",0],["Int",1]]`. The cells of a list are together in
//! `["List",[…items],rest]`, because each inside of the one before would be too deep for many
//! readers. Floats are strings, because JSON has no `inf` and no `-0.0`.

use crate::{CaptureSource, IrExpr, IrExprKind, IrFn, IrGlobal, IrPat, IrPatFieldKind, IrStmt, CTOR_CONS};
use std::fmt::Write;

/// `s` between quotes.
pub fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).expect("a string takes everything"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What is in `items`, between brackets.
pub fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// `body` has an `effects` next to it if they are known.
pub fn function(f: &IrFn, effects: Option<&mut dyn Iterator<Item = &'static str>>) -> String {
    let effects = effects.map(|e| format!("\"effects\":{},", array(e.map(text)))).unwrap_or_default();
    format!("{{\"id\":{},\"name\":{},\"arity\":{},\"locals\":{},{effects}\"body\":{}}}", f.id.0, text(&f.name), f.arity, f.num_locals, expr(&f.body))
}

pub fn global(g: &IrGlobal) -> String {
    let function = g.fn_id.map_or("null".to_string(), |id| id.0.to_string());
    let init = g.init.as_ref().map_or("null".to_string(), expr);
    format!("{{\"slot\":{},\"name\":{},\"function\":{function},\"init\":{init}}}", g.slot, text(&g.name))
}

fn node(kind: &str, parts: impl IntoIterator<Item = String>) -> String {
    array([text(kind)].into_iter().chain(parts))
}

fn all<'a>(es: impl IntoIterator<Item = &'a IrExpr>) -> String {
    array(es.into_iter().map(expr))
}

fn or_null(e: Option<String>) -> String {
    e.unwrap_or_else(|| "null".into())
}

pub fn expr(e: &IrExpr) -> String {
    let id = |n: u32| n.to_string();
    let slot = |n: u16| n.to_string();
    match &e.kind {
        IrExprKind::Int(n) => node("Int", [n.to_string()]),
        IrExprKind::Float(x) => node("Float", [text(&format!("{x:?}"))]),
        IrExprKind::Bool(b) => node("Bool", [b.to_string()]),
        IrExprKind::String(s) => node("String", [text(s)]),
        IrExprKind::Atom(a) => node("Atom", [text(a)]),
        IrExprKind::Unit => node("Unit", []),
        IrExprKind::Local(s) => node("Local", [slot(*s)]),
        IrExprKind::Capture(c) => node("Capture", [slot(*c)]),
        IrExprKind::Sibling(f) => node("Sibling", [id(f.0)]),
        IrExprKind::Global(g) => node("Global", [slot(*g)]),
        IrExprKind::Builtin(b) => node("Builtin", [text(b.name())]),
        IrExprKind::MakeClosure { fn_id, captures } => {
            let captures = captures.iter().map(|c| match c {
                CaptureSource::Local(s) => node("Local", [slot(*s)]),
                CaptureSource::Capture(c) => node("Capture", [slot(*c)]),
                CaptureSource::Sibling(f) => node("Sibling", [id(f.0)]),
            });
            node("MakeClosure", [id(fn_id.0), array(captures)])
        }
        IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args } if args.len() == 2 => {
            let (mut items, mut e) = (Vec::new(), e);
            while let IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args } = &e.kind {
                let [head, tail] = &args[..] else { break };
                items.push(expr(head));
                e = tail;
            }
            node("List", [array(items), expr(e)])
        }
        IrExprKind::MakeCtor { ctor_id, args } => node("MakeCtor", [id(ctor_id.0), all(args)]),
        IrExprKind::CtorFn(c) => node("CtorFn", [id(c.0)]),
        IrExprKind::ConcatAll(es) => node("ConcatAll", [all(es)]),
        IrExprKind::Range { inclusive, start, end } => node("Range", [inclusive.to_string(), expr(start), expr(end)]),
        IrExprKind::For { pat, source, body } => node("For", [pattern(pat), expr(source), expr(body)]),
        IrExprKind::Loop { slot: s, init, body } => node("Loop", [slot(*s), expr(init), expr(body)]),
        IrExprKind::Case { scrutinee, branches, pass_through } => {
            let branches = branches.iter().map(|b| array([pattern(&b.pat), or_null(b.guard.as_ref().map(expr)), expr(&b.body)]));
            node("Case", [expr(scrutinee), array(branches), pass_through.to_string()])
        }
        IrExprKind::Tuple(es) => node("Tuple", [all(es)]),
        IrExprKind::TupleGet { tuple, index } => node("TupleGet", [expr(tuple), slot(*index)]),
        IrExprKind::MakeModule(fields) => {
            let fields = fields.iter().map(|f| array([text(&f.name), expr(&f.value), f.if_present.to_string()]));
            node("MakeModule", [array(fields)])
        }
        IrExprKind::GetField { module, name } => node("GetField", [expr(module), text(name)]),
        IrExprKind::Unary { op, expr: e } => node("Unary", [text(&format!("{op:?}")), expr(e)]),
        IrExprKind::Binary { op, lhs, rhs } => node("Binary", [text(&format!("{op:?}")), expr(lhs), expr(rhs)]),
        IrExprKind::If { cond, then_branch, else_branch } => node("If", [expr(cond), expr(then_branch), expr(else_branch)]),
        IrExprKind::Block { id: block, stmts, result } => {
            let stmts = stmts.iter().map(|s| match s {
                IrStmt::StoreLocal { slot: s, value } => node("StoreLocal", [slot(*s), expr(value)]),
                IrStmt::Expr(e) => node("Expr", [expr(e)]),
            });
            node("Block", [id(block.0), array(stmts), expr(result)])
        }
        IrExprKind::Call { callee, args, is_tail } => node("Call", [expr(callee), all(args), is_tail.to_string()]),
        IrExprKind::Todo(e) => node("Todo", [or_null(e.as_ref().map(|e| expr(e)))]),
        IrExprKind::Attempt { fast, slow } => node("Attempt", [expr(fast), expr(slow)]),
        IrExprKind::EarlyReturn { target, value } => node("EarlyReturn", [or_null(target.map(|b| b.0.to_string())), expr(value)]),
    }
}

/// The type of a test is the text of its `IrTypeTag`.
fn pattern(p: &IrPat) -> String {
    let all = |ps: &[IrPat]| array(ps.iter().map(pattern));
    match p {
        IrPat::Wild => node("Wild", []),
        IrPat::Bind(s) => node("Bind", [s.to_string()]),
        IrPat::Int(n) => node("Int", [n.to_string()]),
        IrPat::Float(x) => node("Float", [text(&format!("{x:?}"))]),
        IrPat::Bool(b) => node("Bool", [b.to_string()]),
        IrPat::String(s) => node("String", [text(s)]),
        IrPat::Atom(a) => node("Atom", [text(a)]),
        IrPat::Unit => node("Unit", []),
        IrPat::Tuple(ps) => node("Tuple", [all(ps)]),
        IrPat::Ctor { ctor_id, args } => node("Ctor", [ctor_id.0.to_string(), all(args)]),
        IrPat::TypeTest { pat, tag } => node("TypeTest", [pattern(pat), text(&format!("{tag:?}"))]),
        IrPat::Range { inclusive, start, end } => node("Range", [inclusive.to_string(), expr(start), expr(end)]),
        IrPat::Or(ps) => node("Or", [all(ps)]),
        IrPat::As { pat, slot } => node("As", [pattern(pat), slot.to_string()]),
        IrPat::Module(fields) => {
            let fields = fields.iter().map(|f| {
                let tag = or_null(f.tag.as_ref().map(|t| text(&format!("{t:?}"))));
                let kind = match &f.kind {
                    IrPatFieldKind::Required => node("Required", []),
                    IrPatFieldKind::Optional => node("Optional", []),
                    IrPatFieldKind::Default(e) => node("Default", [expr(e)]),
                };
                array([text(&f.name), f.slot.to_string(), tag, kind])
            });
            node("Module", [array(fields)])
        }
    }
}
