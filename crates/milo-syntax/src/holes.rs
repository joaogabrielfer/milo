//! `add 2 _` and `_ * 2 + 1` as lambdas (`docs/01`, "Partial application holes").
//!
//! A hole belongs to the application that it is an argument of, or else to the whole chain of
//! operators that it is in. What is fixed there is evaluated once, before the lambda is made:
//! `add (cost x) _` is `case cost x of | fixed => \hole => add fixed hole`. A `case` isn't a block,
//! so a `?` in `cost x` leaves the same block as it would outside.

use crate::ast::*;

/// Whether `op` is part of a chain that a hole takes as a whole.
fn chains(op: BinOp) -> bool {
    !matches!(op, BinOp::PipeRight | BinOp::PipeLeft | BinOp::ComposeRight | BinOp::ComposeLeft | BinOp::Coalesce)
}

fn is_hole(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Hole)
}

/// Whether `e` is an operand with a hole in its part of the chain.
fn chain_has_hole(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Hole => true,
        ExprKind::Binary { op, lhs, rhs } if chains(*op) => chain_has_hole(lhs) || chain_has_hole(rhs),
        ExprKind::Unary { expr, .. } => chain_has_hole(expr),
        _ => false,
    }
}

/// Whether `e` is a function because of the holes that belong to it.
fn has_holes(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::App { args, .. } => args.iter().any(is_hole),
        ExprKind::Binary { op: BinOp::Coalesce, lhs, rhs } => is_hole(lhs) || is_hole(rhs),
        ExprKind::Binary { .. } | ExprKind::Unary { .. } => chain_has_hole(e),
        _ => false,
    }
}

/// Whether evaluating `e` again gives the same, does nothing else, and costs nothing.
fn is_simple(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Paren(e) | ExprKind::Field { target: e, .. } | ExprKind::Ascribe { expr: e, .. } => is_simple(e),
        ExprKind::ImplicitApp { target, args } => {
            let is_name = |a: &ImplicitArg| match a {
                ImplicitArg::Positional(e) | ImplicitArg::Named { value: e, .. } => is_simple(e),
                ImplicitArg::Pun(..) => true,
            };
            is_simple(target) && args.iter().all(is_name)
        }
        ExprKind::Unary { op: UnaryOp::Neg, expr } => matches!(expr.kind, ExprKind::Int(_) | ExprKind::Float(_)),
        ExprKind::String(parts) => parts.iter().all(|p| !matches!(p, StrPart::Interp(_))),
        ExprKind::Tuple(xs) => xs.iter().all(is_simple),
        ExprKind::List { items, rest } => items.iter().chain(rest.as_deref()).all(is_simple),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Atom(_)
        | ExprKind::Unit
        | ExprKind::Ident(_)
        | ExprKind::UpperIdent(_)
        | ExprKind::OpRef(_)
        | ExprKind::Hole
        | ExprKind::Import(_)
        | ExprKind::Lambda { .. }
        | ExprKind::MultiLambda(_)
        | ExprKind::Todo(_)
        | ExprKind::Error => true,
        // The parameter that it is for says what its members are, so it stays where it is.
        ExprKind::Module { .. } => true,
        _ => false,
    }
}

/// The lambda that `e` is, if it has holes. `fresh` gives names that nothing else has.
pub fn fill_holes(e: &Expr, fresh: &mut dyn FnMut(&str) -> String) -> Option<Expr> {
    if !has_holes(e) {
        return None;
    }
    let mut f = Filler { fresh, params: Vec::new(), fixed: Vec::new() };
    let body = f.fill(e);
    let lambda = Expr { kind: ExprKind::Lambda { implicits: Vec::new(), params: f.params, ret: None, body: Box::new(body) }, span: e.span };
    // The first one is evaluated first.
    Some(f.fixed.into_iter().rev().fold(lambda, |body, (name, value)| {
        let pat = Pat { kind: PatKind::Bind(name), span: value.span };
        let branch = Branch { patterns: vec![pat], as_name: None, guard: None, body, span: e.span };
        Expr { kind: ExprKind::Case { scrutinee: Box::new(value), branches: vec![branch] }, span: e.span }
    }))
}

/// Whether `e` is a lambda and nothing else: nothing has to be evaluated before.
pub fn only_holes(e: &Expr) -> bool {
    let mut n = 0;
    let mut fresh = |_: &str| {
        n += 1;
        n.to_string()
    };
    fill_holes(e, &mut fresh).is_some_and(|e| matches!(e.kind, ExprKind::Lambda { .. }))
}

struct Filler<'a> {
    fresh: &'a mut dyn FnMut(&str) -> String,
    params: Vec<Pat>,
    fixed: Vec<(String, Expr)>,
}

impl Filler<'_> {
    fn fill(&mut self, e: &Expr) -> Expr {
        let kind = match &e.kind {
            ExprKind::App { callee, args } => {
                let callee = Box::new(self.fix(callee));
                ExprKind::App { callee, args: args.iter().map(|a| self.operand(a, false)).collect() }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let chain = *op != BinOp::Coalesce;
                let lhs = Box::new(self.operand(lhs, chain));
                // The right side of these may not be evaluated at all.
                let rhs = match op {
                    BinOp::And | BinOp::Or | BinOp::Coalesce if !chain_has_hole(rhs) => rhs.clone(),
                    _ => Box::new(self.operand(rhs, chain)),
                };
                ExprKind::Binary { op: *op, lhs, rhs }
            }
            ExprKind::Unary { op, expr } => ExprKind::Unary { op: *op, expr: Box::new(self.operand(expr, true)) },
            kind => kind.clone(),
        };
        Expr { kind, span: e.span }
    }

    fn operand(&mut self, e: &Expr, chain: bool) -> Expr {
        if is_hole(e) {
            let name = (self.fresh)("hole");
            self.params.push(Pat { kind: PatKind::Bind(name.clone()), span: e.span });
            return Expr { kind: ExprKind::Ident(name), span: e.span };
        }
        if chain && chain_has_hole(e) { self.fill(e) } else { self.fix(e) }
    }

    /// Evaluates `e` before the lambda, if that can make a difference.
    fn fix(&mut self, e: &Expr) -> Expr {
        if is_simple(e) {
            return e.clone();
        }
        let kind = match &e.kind {
            // What these are for says what is in them.
            ExprKind::List { items, rest } => {
                let items = items.iter().map(|x| self.fix(x)).collect();
                ExprKind::List { items, rest: rest.as_ref().map(|x| Box::new(self.fix(x))) }
            }
            ExprKind::Tuple(xs) => ExprKind::Tuple(xs.iter().map(|x| self.fix(x)).collect()),
            _ => {
                let name = (self.fresh)("fixed");
                // The value and its name are at two places where that is possible, because what
                // the types say is by place.
                let value = if let ExprKind::Paren(inner) = &e.kind { &**inner } else { e };
                self.fixed.push((name.clone(), value.clone()));
                ExprKind::Ident(name)
            }
        };
        Expr { kind, span: e.span }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse, FileId};

    /// How many holes and fixed parts the value of `x` has.
    fn parts(src: &str) -> Option<(usize, usize)> {
        let parsed = parse(FileId(0), &format!("x := {src}"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let ItemKind::Def(def) = &parsed.file.items[0].kind else { panic!("a definition") };
        let mut names = 0;
        let mut e = fill_holes(&def.body, &mut |p| {
            names += 1;
            format!("{p}{names}")
        })?;
        let mut fixed = 0;
        while let ExprKind::Case { mut branches, .. } = e.kind {
            fixed += 1;
            e = branches.remove(0).body;
        }
        let ExprKind::Lambda { params, .. } = e.kind else { panic!("a lambda") };
        Some((params.len(), fixed))
    }

    #[test]
    fn a_hole_takes_its_application_or_its_chain() {
        for (src, found) in [
            ("add 2 _", Some((1, 0))),
            ("f _ 10 _", Some((2, 0))),
            ("_ % 2 == 0", Some((1, 0))),
            ("0 < _ and not _ or _ == 1", Some((3, 0))),
            ("-_ + 1", Some((1, 0))),
            ("_ ?? 0", Some((1, 0))),
            // These aren't its own.
            ("f (g _)", None),
            ("f _ > 2", None),
            ("(_ + 1) * 2", None),
            ("xs |> map _", None),
            ("(_ + 1) >> f", None),
        ] {
            assert_eq!(parts(src), found, "{src}");
        }
    }

    #[test]
    fn what_is_fixed_is_evaluated_first() {
        for (src, fixed) in [
            ("f (g 1) _", 1),
            ("(f 1) (g 1) _", 2),
            ("_ + a * b", 1),
            ("_ + g 1 - h 2", 2),
            ("f [g 1, 2] _", 1),
            ("f (\\x => g x) m.x \"a\" (-1) _", 0),
            ("f _ { x = g 1 }", 0),
            // Maybe never.
            ("_ > 0 and g 1", 0),
            ("_ ?? g 1", 0),
            ("g 1 and _", 1),
        ] {
            assert_eq!(parts(src), Some((1, fixed)), "{src}");
        }
    }
}
