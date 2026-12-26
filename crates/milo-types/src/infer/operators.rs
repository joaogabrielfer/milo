//! `==`, `<`, `show`, `println` and `"$(x)"`: functions of the prelude's signatures (see
//! DESIGN.md, "Operators").
//!
//! Each asks for a module, like any function with implicit parameters. Where the module would be
//! the prelude's own, the runtime does the same without one: that is *native* evidence, and the
//! IR keeps its instruction for it.

use super::implicits::{Head, Scope};
use super::*;
use crate::Evidence;

/// How deep `plain` looks into a type.
const MAX_NESTED: usize = 24;

impl Checker {
    /// The signature `signature` for `of`, without the members that an operator doesn't use.
    fn operator_need(&self, signature: &'static str, of: &Ty, at: Span) -> Need {
        let two = || vec![of.clone(), of.clone()];
        let (name, member, takes, gives) = match signature {
            "Eq" => ("E", "eq", two(), Self::bool_ty(at)),
            "Ord" => ("O", "compare", two(), mk(TyKind::Sum(Rc::from("Ordering"), vec![]), at)),
            _ => ("S", "show", vec![of.clone()], prim(Prim::String, at)),
        };
        let field = Field { name: Rc::from(member), optional: false, ty: mk(TyKind::Fn(takes, gives), at) };
        let ty = mk(TyKind::Module(Record { fields: vec![field], ..Record::default() }), at);
        Need { name: Rc::from(name), ty, written: Some(Written { name: Rc::from(signature), args: vec![(of.clone(), false)] }), from: None }
    }

    /// The type of a function that shows what it is given.
    pub(super) fn showing(&mut self, result: Ty, at: Span) -> Ty {
        let t = self.fresh(at);
        let need = self.operator_need("Showable", &t, at);
        needing(mk(TyKind::Fn(vec![t], result), at), vec![need])
    }

    /// The type of `println`, for one of the channels.
    pub(super) fn printing(&mut self, channel: &str, at: Span) -> Ty {
        let status = self.status_of_io(at);
        let shown = self.showing(status, at);
        let TyKind::Needs(needs, rest) = &shown.kind else { unreachable!("it needs a `Showable`") };
        let channel = mk(TyKind::AtomLit(Rc::from(channel)), at);
        needing(rest.clone(), needs.iter().cloned().chain(self.effect_need("Writes", &[channel])).collect())
    }

    /// `Status IoError`.
    pub(super) fn status_of_io(&self, at: Span) -> Ty {
        mk(TyKind::Union(vec![prim(Prim::Unit, at), self.failed_io(at)]), at)
    }

    /// `Err IoError`.
    pub(super) fn failed_io(&self, at: Span) -> Ty {
        let why = mk(TyKind::Sum(Rc::from("IoError"), vec![]), at);
        mk(TyKind::Ctor(Rc::from("Err"), vec![why]), at)
    }

    /// The type of what stops the program with a message.
    pub(super) fn stopping(at: Span) -> Ty {
        mk(TyKind::Fn(vec![prim(Prim::String, at)], mk(TyKind::Void, at)), at)
    }

    /// The effect `signature` of the prelude.
    pub(super) fn effect_need(&mut self, signature: &'static str, args: &[Ty]) -> Option<Need> {
        let ty = subst(&self.template(signature)?, args);
        let written = Written { name: Rc::from(signature), args: args.iter().map(|a| (a.clone(), true)).collect() };
        Some(Need { name: Rc::from(&signature[..1]), ty, written: Some(written), from: None })
    }

    /// Asks for the module that shows a value of the type `t`, for the expression at `at`.
    pub(super) fn ask_to_show(&mut self, t: &Ty, at: Span, what: &str) {
        if let Some(native) = self.native("Showable", t, &self.implicit_scope()).filter(|_| !t.has(Has::VAR)) {
            self.facts.evidence.insert(at, vec![native]);
            return;
        }
        let need = self.operator_need("Showable", t, at);
        self.require_native(need, at, what, None);
    }

    /// Asks for the module that compares `l` and `r`.
    pub(super) fn ask_to_compare(&mut self, signature: &'static str, l: &Ty, r: &Ty, at: Span, what: &str) {
        if !l.has(Has::VAR) && !r.has(Has::VAR) {
            if self.never_equal(l, r, at, what) {
                return;
            }
            let of = mk(TyKind::Union(vec![l.clone(), r.clone()]), at);
            if let Some(native) = self.native(signature, &of, &self.implicit_scope()) {
                self.facts.evidence.insert(at, vec![native]);
                return;
            }
        }
        let t = self.fresh(at);
        let _ = self.s.constrain(l, &t);
        let _ = self.s.constrain(r, &t);
        let need = self.operator_need(signature, &t, at);
        self.require_native(need, at, what, Some((l.clone(), r.clone())));
    }

    /// Reports a comparison of two types that have no value in common.
    pub(super) fn never_equal(&mut self, l: &Ty, r: &Ty, at: Span, what: &str) -> bool {
        let same_kind = |a: &Ty, b: &Ty| self.may_equal(a, b, 0);
        let (ls, rs) = (self.s.sources(l), self.s.sources(r));
        if ls.is_empty() || rs.is_empty() || ls.iter().any(|a| rs.iter().any(|b| same_kind(a, b))) {
            return false;
        }
        let (shown_l, shown_r) = (self.s.display(l, true), self.s.display(r, true));
        let d = match what {
            "==" | "!=" => {
                let always = if what == "==" { "False" } else { "True" };
                Diagnostic::error("$neverEqual", format!("`{shown_l}` is never equal to `{shown_r}`"), at)
                    .with_label(format!("this is always `{always}`"))
            }
            _ => Diagnostic::error("$neverEqual", format!("`{what}` can't compare `{shown_l}` with `{shown_r}`"), at)
                .with_label("both sides need the same type"),
        };
        let numbers = |ts: &[Ty], p| ts.iter().all(|t| matches!(t.kind, TyKind::Prim(q) if q == p));
        let mixed = numbers(&ls, Prim::Int) && numbers(&rs, Prim::Float) || numbers(&ls, Prim::Float) && numbers(&rs, Prim::Int);
        let failure = [(l, &rs), (r, &ls)].iter().any(|(t, others)| is_failure(t) && !others.iter().all(|o| matches!(o.kind, TyKind::Ctor(..))));
        self.push_once(match (mixed, failure) {
            (true, _) => d.with_help("`Int` and `Float` never mix implicitly; convert one side so both have the same type"),
            (_, true) => d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it"),
            _ => d,
        });
        true
    }

    /// Whether some value could be in both types. Only says no when that is certain.
    fn may_equal(&self, a: &Ty, b: &Ty, depth: usize) -> bool {
        let (Some(ha), Some(hb)) = (self.head(a), self.head(b)) else { return true };
        if depth > MAX_NESTED {
            return true;
        }
        let inside = |xs: &[Ty], ys: &[Ty]| {
            xs.iter().zip(ys).all(|(x, y)| {
                let (xs, ys) = (self.s.sources(x), self.s.sources(y));
                xs.is_empty() || ys.is_empty() || xs.iter().any(|x| ys.iter().any(|y| self.may_equal(x, y, depth + 1)))
            })
        };
        match (&a.kind, &b.kind) {
            (TyKind::AtomLit(x), TyKind::AtomLit(y)) => x == y,
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => xs.len() == ys.len() && inside(xs, ys),
            (TyKind::Ctor(x, xs), TyKind::Ctor(y, ys)) => x == y && inside(xs, ys),
            // Which field a module is known by says nothing about the others.
            _ => matches!((&ha, &hb), (Head::Module(_), Head::Module(_))) || ha == hb,
        }
    }

    /// Native evidence, if the runtime does for `t` what the prelude's module for it does, and
    /// nothing in scope comes before that one.
    pub(super) fn native(&self, signature: &'static str, t: &Ty, scope: &Rc<Scope>) -> Option<Evidence> {
        let mut heads = Vec::new();
        if !self.plain(signature, t, 0, &mut heads) || self.is_overridden(signature, &heads, scope) {
            return None;
        }
        let is_text = signature == "Showable" && matches!(heads[..], [Head::Prim(Prim::String)]);
        Some(if is_text { Evidence::Text } else { Evidence::Native })
    }

    /// Collects what the values of `t` are made of, if the prelude has a module for all of it.
    fn plain(&self, signature: &'static str, t: &Ty, depth: usize, heads: &mut Vec<Head>) -> bool {
        if depth > MAX_NESTED {
            return false;
        }
        if let TyKind::Var(_) | TyKind::Filter(..) = t.kind {
            if !self.s.has_values(t) {
                // `[]` has items of any type, unless something else says what they are.
                return self.holds_nothing(t);
            }
        }
        let sources = self.s.sources(t);
        if signature == "Ord" {
            // One of them: `Int | Float` has no order.
            let mut kinds = sources.iter().filter(|t| !matches!(t.kind, TyKind::Unknown | TyKind::Void));
            let Some(first) = kinds.next() else { return true };
            let TyKind::Prim(p @ (Prim::Int | Prim::Float | Prim::String)) = first.kind else { return false };
            heads.push(Head::Prim(p));
            return kinds.all(|t| matches!(t.kind, TyKind::Prim(q) if q == p));
        }
        sources.iter().all(|t| {
            let parts: &[Ty] = match &t.kind {
                TyKind::Unknown | TyKind::Void => return true,
                TyKind::Prim(Prim::Number) => {
                    heads.extend([Head::Prim(Prim::Int), Head::Prim(Prim::Float)]);
                    return true;
                }
                TyKind::Prim(_) | TyKind::AtomLit(_) => &[],
                TyKind::Tuple(xs) => xs,
                TyKind::Ctor(c, xs) => {
                    let of = self.s.sum_of(c).unwrap_or_else(|| c.clone());
                    if !self.is_built_in(&of) {
                        return false;
                    }
                    xs
                }
                TyKind::Sum(n, xs) if self.is_built_in(n) => xs,
                _ => return false,
            };
            if let Some(h) = self.head(t) {
                if !heads.contains(&h) {
                    heads.push(h);
                }
            }
            parts.iter().all(|x| self.plain(signature, x, depth + 1, heads))
        })
    }

    /// Whether `name` is a type of the runtime, and not one that the program calls the same.
    fn is_built_in(&self, name: &str) -> bool {
        const TYPES: [&str; 7] = ["Bool", "Ordering", "Option", "List", "Range", "Ok", "Err"];
        TYPES.contains(&name) && !self.redeclared.contains(name)
    }

    /// The numeric type that a variable must have, because it goes to an operator (`reached`) that
    /// has a value of that type too.
    pub(super) fn met_number(&self, reached: &[VarId]) -> Option<Ty> {
        let of = reached.iter().filter(|w| self.s.op_of(**w).is_some_and(|o| o.class == OpClass::Numeric));
        let mut heads: Vec<String> = of.flat_map(|w| self.s.lower_heads(*w)).map(|(h, _)| h).filter(|h| h == "Int" || h == "Float").collect();
        heads.sort_unstable();
        heads.dedup();
        match &heads[..] {
            [h] => Some(prim(if h == "Int" { Prim::Int } else { Prim::Float }, Span::dummy())),
            _ => None,
        }
    }
}
