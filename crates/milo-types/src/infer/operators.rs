//! `==`, `<`, `show`, `println` and `"$(x)"`: functions of the prelude's signatures (see
//! DESIGN.md, "Operators").
//!
//! Each asks for a module, like any function with implicit parameters. Where the module would be
//! the prelude's own, the runtime does the same without one: that is *native* evidence, and the
//! IR keeps its instruction for it.

use super::implicits::{Head, Scope};
use super::*;
use crate::Evidence;
use milo_syntax::{arithmetic_instance, is_derived, ARITHMETIC};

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
        let field = Field { name: Rc::from(member), optional: false, ty: mk_holding(TyKind::Fn(takes, gives), at, Holds::Promised) };
        let ty = mk(TyKind::Module(Record { fields: vec![field], ..Record::default() }), at);
        Need { name: Rc::from(name), ty, written: Some(Written { name: Rc::from(signature), args: vec![(of.clone(), false)] }), from: None }
    }

    /// The type of a function that shows what it is given.
    pub(super) fn showing(&mut self, result: Ty, at: Span) -> Ty {
        let t = self.fresh(at);
        let need = self.operator_need("Showable", &t, at);
        let holds = Holds::Only(self.nothing.clone());
        needing(mk_holding(TyKind::Fn(vec![t], result), at, holds), vec![need])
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

    /// Whether an operator at `at` looks for modules of `signature`. Without any but the prelude's,
    /// which a program that names none doesn't have, only what the runtime combines fits.
    pub(super) fn has_modules(&self, signature: &'static str, at: Span) -> bool {
        !is_prelude(at.file) && !is_derived(at.file) && self.knows_implicit(&arithmetic_instance(signature))
    }

    /// The type of `l op r`, by the module for them.
    pub(super) fn ask_to_combine(&mut self, op: BinOp, of: [&Ty; 2], spans: [Span; 2], at: Span) -> Ty {
        let signature = signature_of(op);
        if op != BinOp::Concat && self.is_any_number(of) {
            return self.combine_alike(op, of, spans, at);
        }
        let result = self.fresh(at);
        let known = of.iter().all(|t| !t.has(Has::VAR));
        if known && self.combines(signature, &of.map(Ty::clone), &self.implicit_scope()) {
            self.facts.evidence.insert(at, vec![Evidence::Native]);
            if let TyKind::Prim(p) = of[0].kind {
                return prim(p, at);
            }
            of.iter().for_each(|t| drop(self.s.constrain(t, &result)));
            return result;
        }
        let Some(need) = self.arithmetic_need(signature, &of.map(Ty::clone), Some(&result)) else { return unknown() };
        self.require_native(need, at, op.symbol(), None);
        if known {
            self.decide_last();
            // What the module says is known right away.
            if let TyKind::Var(v) = result.kind {
                if let [t] = &self.s.vars[v.0 as usize].lower[..] {
                    if !t.has(Has::VAR) {
                        return t.clone();
                    }
                }
            }
        }
        result
    }

    /// The type of the items of `src`, for the `for` at `at`. `from` is where `src` is.
    pub(super) fn ask_to_walk(&mut self, src: &Ty, from: Span, at: Span) -> Ty {
        if matches!(src.kind, TyKind::Unknown) {
            return unknown();
        }
        let item = self.fresh(from);
        // The prelude and what is derived only walk what the runtime does.
        if self.walks(src, &self.implicit_scope()) || self.template("Sequence").is_none() {
            self.facts.evidence.insert(at, vec![Evidence::Native]);
            self.items_of(src, &item, from);
            return item;
        }
        let sources = self.s.sources(src);
        let known = !sources.is_empty() && !sources.iter().any(|t| matches!(t.kind, TyKind::Unknown | TyKind::Skolem(..) | TyKind::Inter(_) | TyKind::Filter(..)));
        if known && !self.names_sequence {
            self.report_not_walked(src, &sources, from);
            return unknown();
        }
        let t = if let TyKind::Var(_) = src.kind { src.clone() } else { self.fresh(from) };
        let _ = self.s.constrain(src, &t);
        let whole = subst(&self.template("Sequence").expect("just found"), std::slice::from_ref(&t));
        let TyKind::Exists(_, body) = &whole.kind else { return unknown() };
        let items: Vec<(u32, TypeMember)> =
            Solver::hidden_members(&whole).into_iter().map(|(id, m)| (id, TypeMember { ty: item.clone(), ..m })).collect();
        let ty = self.s.fill(body, &items);
        let need = Need { name: Rc::from("Q"), ty, written: Some(Written { name: Rc::from("Sequence"), args: vec![(src.clone(), false)] }), from: None };
        self.implicits.walked.insert(at, from);
        self.require_native(need, at, "for", None);
        if known {
            // What the items are is known for the body.
            self.decide_last();
        }
        if let TyKind::Var(v) = item.kind {
            // Like a parameter, it can be anything until the module is known.
            if !self.s.has_values(&item) {
                self.params.push(v);
            }
        }
        item
    }

    /// Whether the runtime walks all that `src` can be, and nothing in scope says that it is done in
    /// another way.
    pub(super) fn walks(&self, src: &Ty, scope: &Rc<Scope>) -> bool {
        let sources = self.s.sources(src);
        let mut heads = Vec::new();
        for t in &sources {
            let Some(h) = self.head(t) else { return false };
            let fits = match &h {
                Head::Prim(p) => *p == Prim::String,
                Head::Named(n) => &**n == "List" && self.is_built_in(n),
                Head::Module(_) => self.is_built_in("Range") && self.s.is_sub(t, &mk(TyKind::Sum(Rc::from("Range"), vec![]), DUMMY)),
                _ => false,
            };
            if !fits {
                return false;
            }
            heads.push(h);
        }
        !sources.is_empty() && !self.is_overridden("Sequence", &heads, scope)
    }

    /// Says that `item` is what the runtime gives for each item of `src`.
    fn items_of(&mut self, src: &Ty, item: &Ty, at: Span) {
        for t in &self.s.sources(src) {
            match self.head(t) {
                Some(Head::Prim(_)) => drop(self.s.constrain(&prim(Prim::String, at), item)),
                Some(Head::Module(_)) => drop(self.s.constrain(&prim(Prim::Int, at), item)),
                _ => {}
            }
        }
        let list = |x: Ty| mk(TyKind::Sum(Rc::from("List"), vec![x]), at);
        let set = list(mk(TyKind::Any, at));
        let bound = self.s.when(&list(item.clone()), &[self.s.op(&set, true)]);
        let _ = self.s.constrain(src, &bound);
    }

    /// The type of `-x`, by the module for `x`.
    pub(super) fn ask_to_negate(&mut self, of: &Ty, at: Span) -> Ty {
        if self.is_any_number([of, of]) {
            return self.negate_number(of, at, at);
        }
        if !of.has(Has::VAR) && self.combines("Neg", std::slice::from_ref(of), &self.implicit_scope()) {
            self.facts.evidence.insert(at, vec![Evidence::Native]);
            return of.clone();
        }
        let t = if let TyKind::Var(_) = of.kind { of.clone() } else { self.fresh(at) };
        let _ = self.s.constrain(of, &t);
        let Some(mut need) = self.arithmetic_need("Neg", std::slice::from_ref(&t), None) else { return unknown() };
        need.written = Some(Written { name: Rc::from("Neg"), args: vec![(of.clone(), false)] });
        self.require_native(need, at, "-", None);
        t
    }

    fn arithmetic_need(&mut self, signature: &'static str, of: &[Ty], result: Option<&Ty>) -> Option<Need> {
        let t = subst(&self.template(signature)?, of);
        let ty = match (&t.kind, result) {
            (TyKind::Exists(_, body), Some(result)) => {
                let known: Vec<(u32, TypeMember)> =
                    Solver::hidden_members(&t).into_iter().map(|(id, m)| (id, TypeMember { ty: result.clone(), ..m })).collect();
                self.s.fill(body, &known)
            }
            _ => t,
        };
        let written = Written { name: Rc::from(signature), args: of.iter().map(|t| (t.clone(), false)).collect() };
        Some(Need { name: Rc::from("S"), ty, written: Some(written), from: None })
    }

    /// Whether both are numbers, and one can be of either type. Then the types say that both are
    /// alike, and no module could be found for them.
    fn is_any_number(&self, of: [&Ty; 2]) -> bool {
        let is = |t: &Ty, p: &dyn Fn(Prim) -> bool| matches!(t.kind, TyKind::Prim(q) if p(q));
        let number = |t: &Ty| is(t, &|p| p == Prim::Number);
        let bounds = |t: &Ty| if let TyKind::Var(v) = t.kind { self.flows_to(v).1 } else { Vec::new() };
        of.iter().all(|t| self.s.sources(t).iter().all(|s| is(s, &|p| matches!(p, Prim::Number | Prim::Int | Prim::Float)) || matches!(s.kind, TyKind::Skolem(..) | TyKind::Inter(..))))
            && of.iter().any(|t| self.s.sources(t).iter().any(|s| number(s) || matches!(&s.kind, TyKind::Inter(xs) if xs.iter().any(number))) || bounds(t).iter().any(number))
    }

    /// Whether the runtime does for `of` what the prelude's module for them does, and nothing in
    /// scope comes before that one.
    pub(super) fn combines(&self, signature: &'static str, of: &[Ty], scope: &Rc<Scope>) -> bool {
        let mut heads: Vec<Head> = Vec::new();
        for t in of {
            if let TyKind::Var(_) | TyKind::Filter(..) = t.kind {
                if !self.s.has_values(t) {
                    return self.holds_nothing(t);
                }
            }
            for s in self.s.sources(t).iter().filter(|s| !matches!(s.kind, TyKind::Unknown | TyKind::Void)) {
                let Some(h) = self.head(s) else { return false };
                let fits = match &h {
                    Head::Prim(Prim::Int | Prim::Float) => signature != "Concat",
                    Head::Prim(Prim::String) => signature == "Concat",
                    Head::Named(n) => signature == "Concat" && **n == *"List" && self.is_built_in(n),
                    _ => false,
                };
                if !fits || heads.first().is_some_and(|other| *other != h) {
                    return false;
                }
                heads.push(h);
            }
        }
        heads.first().is_none_or(|h| !self.is_combined_elsewhere(signature, h, scope))
    }

    /// Says what the runtime gives where it combines what `need` is for.
    pub(super) fn combined(&mut self, need: &Need, scope: &Rc<Scope>) {
        if let Some(("Sequence", of)) = self.subject(&need.ty) {
            let item = record(&need.ty).and_then(|r| r.get_type("Item")).expect("it has one").ty.clone();
            return self.items_of(&of, &item, of.prov);
        }
        let Some((signature, of)) = self.operands(&need.ty).filter(|(s, _)| *s != "Neg") else { return };
        let Some(TyKind::Var(_)) = record(&need.ty).and_then(|r| r.get_type("R")).map(|m| &m.ty.kind) else { return };
        if self.combines(signature, &of, scope) {
            let result = record(&need.ty).and_then(|r| r.get_type("R")).expect("just found").ty.clone();
            of.iter().for_each(|t| drop(self.s.constrain(t, &result)));
        }
    }

    /// Combines what `need` is for as the runtime does, if nothing says that it is something else.
    /// A function that writes its type can't ask for a module, and this is what its operators mean
    /// in a program that has none.
    pub(super) fn combine_as_built_in(&mut self, need: &Need, what: &str, at: Span) -> bool {
        let Some((signature, of)) = self.operands(&need.ty) else { return false };
        let fits = |t: &Ty| match self.head(t) {
            Some(Head::Prim(Prim::Int | Prim::Float)) => signature != "Concat",
            Some(Head::Prim(Prim::String)) => signature == "Concat",
            Some(Head::Named(n)) => signature == "Concat" && *n == *"List",
            _ => matches!(t.kind, TyKind::Unknown),
        };
        if !of.iter().all(|t| self.s.sources(t).iter().all(fits)) || self.report_mixed_numbers(&of, at, what) {
            return false;
        }
        let saved = self.s.save();
        let symbol = [("Add", "+"), ("Sub", "-"), ("Mul", "*"), ("Div", "/"), ("Rem", "%"), ("Concat", "<>")];
        let symbol = symbol.iter().find(|(s, _)| *s == signature).map_or("-", |(_, symbol)| symbol);
        let (class, bound) = match signature {
            "Concat" => {
                let list = mk(TyKind::Sum(Rc::from("List"), vec![mk(TyKind::Any, at)]), at);
                (OpClass::Concat, mk(TyKind::Union(vec![prim(Prim::String, at), list]), at))
            }
            _ => (OpClass::Numeric, prim(Prim::Number, at)),
        };
        let all = self.s.op_var(self.s.level, class, symbol, at);
        let result = record(&need.ty).and_then(|r| r.get_type("R")).map_or_else(|| of[0].clone(), |m| m.ty.clone());
        let fits = self.s.constrain(&all, &bound).is_ok()
            && of.iter().all(|t| self.s.constrain(t, &all).is_ok())
            && self.s.constrain(&all, &result).is_ok();
        if !fits {
            self.s.restore(saved);
        }
        fits
    }

    /// The signature of an operator that a module has, and the types that it combines.
    pub(super) fn operands(&self, module: &Ty) -> Option<(&'static str, Vec<Ty>)> {
        let r = record(module)?;
        let (member, signature) = ARITHMETIC.iter().find_map(|(s, n)| Some((r.get(n)?, *s)))?;
        let TyKind::Fn(params, _) = &member.ty.kind else { return None };
        let takes = if signature == "Neg" { 1 } else { 2 };
        (params.len() == takes && (signature == "Neg" || r.get_type("R").is_some())).then(|| (signature, params.to_vec()))
    }

    /// Reports operands that no module is for, if what is wrong is that both are numbers.
    pub(super) fn report_mixed_numbers(&mut self, of: &[Ty], at: Span, what: &str) -> bool {
        let sources: Vec<Vec<Ty>> = of.iter().map(|t| self.s.sources(t)).collect();
        let all = |p| sources.iter().flatten().any(|s| matches!(s.kind, TyKind::Prim(q) if q == p));
        let numbers = sources.iter().flatten().all(|s| matches!(s.kind, TyKind::Prim(Prim::Int | Prim::Float)));
        if !numbers || !all(Prim::Int) || !all(Prim::Float) {
            return false;
        }
        self.push_once(
            Diagnostic::error("$mixedOperands", format!("`{what}` can't combine `Int` and `Float`"), at)
                .with_label("`Int` and `Float` meet here")
                .with_help("`Int` and `Float` never mix implicitly; convert one side so both have the same type"),
        );
        true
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
