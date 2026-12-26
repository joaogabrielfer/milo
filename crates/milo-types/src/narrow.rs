//! Differences and narrowing (slice 3.2; see DESIGN.md, "Differences and narrowing").
//!
//! A *filter* keeps or drops the values of a type that a pattern matches: `T & P` or
//! `T \ P`. On concrete types it is computed at once (`Option Int \ None` is `Some Int`).
//! On a type variable it stays symbolic, as `TyKind::Filter`. Its dual, `TyKind::When`, is
//! an upper bound: `x <: When(R, P)` says that what is left of `x` after the filter is an
//! `R`. So `Filter(x, P) <: R` and `x <: When(R, P)` are the same constraint.

use crate::solve::{merge_records, Solver};
use crate::types::*;
use std::collections::VecDeque;
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

/// An interned pattern set: a type with no inference variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PatId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FilterOp {
    pub pat: PatId,
    /// `true` keeps what the pattern matches (`T & P`), `false` drops it (`T \ P`).
    pub keep: bool,
}

type OpsKey = (usize, Vec<FilterOp>, bool);

/// Interned nodes. Filtering the same type by the same pattern always gives the same
/// node, which is what lets the solver's cache see cycles.
#[derive(Default)]
pub struct NarrowTables {
    pats: Vec<Ty>,
    pat_ids: HashMap<String, PatId>,
    memo: HashMap<(usize, FilterOp), (Ty, Ty)>,
    nodes: HashMap<OpsKey, (Ty, Ty)>,
    /// Filters being computed, to notice when a recursive type comes back to itself.
    busy: Vec<(usize, FilterOp)>,
    /// Pairs that `is_sub` is comparing.
    comparing: Vec<(usize, usize)>,
}

fn any() -> Ty {
    mk(TyKind::Any, milo_syntax::Span::dummy())
}

fn void() -> Ty {
    mk(TyKind::Void, milo_syntax::Span::dummy())
}

pub fn is_void(t: &Ty) -> bool {
    matches!(t.kind, TyKind::Void)
}

/// Whether `t` mentions an inference variable, a skolem, a template parameter or `?`.
pub fn is_open(t: &Ty) -> bool {
    t.has(Has::OPEN)
}

/// Whether narrowing to `t` can still leave a more precise type (`List Any`, `Number`).
fn is_wide(t: &Ty) -> bool {
    match &t.kind {
        TyKind::Any | TyKind::Prim(Prim::Number | Prim::Atom) => true,
        TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) | TyKind::Inter(xs) => {
            xs.iter().any(is_wide)
        }
        TyKind::Module(r) => r.fields.iter().any(|f| is_wide(&f.ty)),
        TyKind::Filter(b, _) => is_wide(b),
        _ => false,
    }
}

/// `t` as a pattern set: the parts that can't be tested become `Any` (when `over`
/// approximates from above) or `Void` (from below).
pub fn as_pattern(t: &Ty, over: bool) -> Ty {
    let all = |xs: &[Ty]| xs.iter().map(|x| as_pattern(x, over)).collect::<Vec<_>>();
    let kind = match &t.kind {
        TyKind::Var(_)
        | TyKind::Skolem(..)
        | TyKind::Param(_)
        | TyKind::Unknown
        | TyKind::Fn(..)
        | TyKind::Needs(..)
        | TyKind::Forall(..)
        | TyKind::Abstract(..)
        | TyKind::Applied(..)
        | TyKind::Family(..)
        | TyKind::Pure
        | TyKind::Inter(_) => {
            if over { TyKind::Any } else { TyKind::Void }
        }
        // `Any \ Int` has no variable, so it is a set as it stands.
        TyKind::Filter(b, _) if matches!(b.kind, TyKind::Any | TyKind::Prim(_)) => return t.clone(),
        TyKind::Filter(b, _) | TyKind::When(b, _) => return if over { as_pattern(b, over) } else { void() },
        TyKind::Tuple(xs) => TyKind::Tuple(all(xs)),
        TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), all(xs)),
        TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), all(xs)),
        TyKind::Union(xs) => TyKind::Union(all(xs)),
        TyKind::Module(r) => TyKind::Module(r.as_set(|x| as_pattern(x, over))),
        TyKind::Exists(_, b) => return as_pattern(b, over),
        _ => return t.clone(),
    };
    mk(kind, t.prov)
}

impl Solver {
    /// Whether a type has a part that no run-time test can check. Returns that part.
    pub fn untestable(&self, t: &Ty) -> Option<Ty> {
        self.untestable_in(t, &mut Vec::new())
    }

    fn untestable_in(&self, t: &Ty, inside: &mut Vec<Rc<str>>) -> Option<Ty> {
        match &t.kind {
            TyKind::Applied(..) => match self.applied_now(t) {
                Some(now) => self.untestable_in(&now, inside),
                _ => Some(t.clone()),
            },
            TyKind::Var(_) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Forall(..) | TyKind::Abstract(..) | TyKind::Pure => {
                Some(t.clone())
            }
            TyKind::Inter(xs) | TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Union(xs) => {
                xs.iter().find_map(|x| self.untestable_in(x, inside))
            }
            TyKind::Sum(n, xs) => {
                let arg = xs.iter().find_map(|x| self.untestable_in(x, inside));
                if arg.is_some() || inside.contains(n) {
                    return arg;
                }
                let body = self.unfold(t)?;
                inside.push(n.clone());
                let found = self.untestable_in(&body, inside);
                inside.pop();
                found
            }
            TyKind::Module(r) => r.fields.iter().find_map(|f| self.untestable_in(&f.ty, inside)),
            TyKind::Filter(b, _) | TyKind::Exists(_, b) => self.untestable_in(b, inside),
            _ => None,
        }
    }

    /// The part of `t` that a run-time test checks. Parts that can't be tested (type
    /// variables, functions) accept anything: the type of the binder enforces them statically.
    pub fn testable(&self, t: &Ty) -> Ty {
        let all = |xs: &[Ty]| xs.iter().map(|x| self.testable(x)).collect::<Vec<_>>();
        let kind = match &t.kind {
            TyKind::Var(_) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Unknown | TyKind::Pure => TyKind::Any,
            TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Forall(..) | TyKind::Inter(_) | TyKind::When(..) | TyKind::Abstract(..) | TyKind::Family(..) => TyKind::Any,
            TyKind::Applied(..) => match self.applied_now(t) {
                Some(now) => return self.testable(&now),
                _ => TyKind::Any,
            },
            // `'T & Number` still tests for a `Number`.
            TyKind::Filter(b, ops) => return self.filter_all(&self.testable(b), ops),
            TyKind::Tuple(xs) => TyKind::Tuple(all(xs)),
            TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), all(xs)),
            // A test looks at the fields of a module, but not at the same type inside them.
            TyKind::Sum(n, _) if self.is_alias(n) && self.untestable(t).is_some() => {
                match self.unfold(t).as_ref().and_then(record) {
                    Some(r) => TyKind::Module(
                        r.as_set(|x| if self.untestable(x).is_some() { any() } else { self.testable(x) }),
                    ),
                    _ => TyKind::Any,
                }
            }
            TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), all(xs)),
            TyKind::Union(xs) => TyKind::Union(all(xs)),
            TyKind::Module(r) => TyKind::Module(r.as_set(|x| self.testable(x))),
            TyKind::Exists(_, b) => return self.testable(b),
            _ => return t.clone(),
        };
        mk(kind, t.prov)
    }

    /// The values a run-time test for `t` accepts, as a pattern set.
    pub fn test_set(&self, t: &Ty, over: bool) -> Ty {
        as_pattern(&self.testable(t), over)
    }

    /// A pattern set as a type for narrowing, where literals have no types of their own:
    /// `0` becomes `Int` (`over`, everything it could be) or nothing (what it always is).
    pub fn coarsen(&self, t: &Ty, over: bool) -> Ty {
        let all = |xs: &[Ty]| xs.iter().map(|x| self.coarsen(x, over)).collect::<Vec<_>>();
        let kind = match &t.kind {
            TyKind::Lit(l) => if over { TyKind::Prim(l.base()) } else { TyKind::Void },
            TyKind::Tuple(xs) => TyKind::Tuple(all(xs)),
            TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), all(xs)),
            TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), all(xs)),
            TyKind::Union(xs) => TyKind::Union(all(xs)),
            TyKind::Module(r) => TyKind::Module(r.as_set(|x| self.coarsen(x, over))),
            // Taking away less leaves more.
            TyKind::Filter(b, ops) => {
                return ops.iter().fold(self.coarsen(b, over), |t, op| {
                    let pat = self.coarsen(&self.pat_type(op.pat), over == op.keep);
                    self.filter(&t, self.op(&pat, op.keep))
                });
            }
            _ => return t.clone(),
        };
        mk(kind, t.prov)
    }

    fn pat_key(&self, t: &Ty, out: &mut String) {
        let list = |xs: &[Ty], out: &mut String| {
            for x in xs {
                out.push(' ');
                self.pat_key(x, out);
            }
            out.push(')');
        };
        match &t.kind {
            TyKind::Prim(p) => out.push_str(p.name()),
            TyKind::AtomLit(a) => {
                out.push('$');
                out.push_str(a);
            }
            TyKind::Lit(l) => out.push_str(&format!("{l:?}")),
            TyKind::Any => out.push_str("Any"),
            TyKind::Void => out.push_str("Void"),
            TyKind::Tuple(xs) => {
                out.push_str("(*");
                list(xs, out);
            }
            TyKind::Ctor(c, xs) => {
                out.push_str("(c:");
                out.push_str(c);
                list(xs, out);
            }
            TyKind::Sum(c, xs) => {
                out.push_str("(s:");
                out.push_str(c);
                list(xs, out);
            }
            TyKind::Union(xs) => {
                out.push_str("(|");
                list(xs, out);
            }
            TyKind::Module(r) => {
                out.push_str(if r.exact { "{!" } else { "{" });
                for f in &r.fields {
                    out.push_str(&format!(" {}{}", f.name, if f.optional { "?:" } else { ":" }));
                    self.pat_key(&f.ty, out);
                }
                out.push('}');
            }
            TyKind::Filter(b, ops) => {
                out.push_str("(\\ ");
                self.pat_key(b, out);
                ops.iter().for_each(|o| out.push_str(&format!(" {}{}", if o.keep { '&' } else { '-' }, o.pat.0)));
                out.push(')');
            }
            _ => out.push('?'),
        }
    }

    pub fn pattern(&self, t: &Ty) -> PatId {
        let mut key = String::new();
        self.pat_key(t, &mut key);
        let mut tb = self.narrow.borrow_mut();
        if let Some(id) = tb.pat_ids.get(&key) {
            return *id;
        }
        let id = PatId(tb.pats.len() as u32);
        tb.pats.push(t.clone());
        tb.pat_ids.insert(key, id);
        id
    }

    pub fn pat_type(&self, id: PatId) -> Ty {
        self.narrow.borrow().pats[id.0 as usize].clone()
    }

    pub fn op(&self, pat: &Ty, keep: bool) -> FilterOp {
        FilterOp { pat: self.pattern(pat), keep }
    }

    /// `t \ pat`.
    pub fn without(&self, t: &Ty, pat: &Ty) -> Ty {
        self.filter(t, self.op(pat, false))
    }

    /// `t & pat`, always precise.
    pub fn within(&self, t: &Ty, pat: &Ty) -> Ty {
        self.filter(t, self.op(pat, true))
    }

    /// What `t` is known to be after a test for `pat` succeeds. For an unsolved variable
    /// and a pattern with nothing left to refine, that is just the pattern.
    pub fn narrow_to(&self, t: &Ty, pat: &Ty) -> Ty {
        match &t.kind {
            TyKind::Var(_) if !is_wide(pat) => pat.clone(),
            _ => self.within(t, pat),
        }
    }

    pub fn filter_all(&self, t: &Ty, ops: &[FilterOp]) -> Ty {
        ops.iter().fold(t.clone(), |t, op| self.filter(&t, *op))
    }

    pub fn filter(&self, t: &Ty, op: FilterOp) -> Ty {
        if let Some(now) = self.applied_now(t) {
            return self.filter(&now, op);
        }
        let key = (Rc::as_ptr(t) as usize, op);
        if let Some((_, r)) = self.narrow.borrow().memo.get(&key) {
            return r.clone();
        }
        let p = self.pat_type(op.pat);
        let r = self.filter_uncached(t, &p, op);
        self.narrow.borrow_mut().memo.insert(key, (t.clone(), r.clone()));
        r
    }

    fn filter_uncached(&self, t: &Ty, p: &Ty, op: FilterOp) -> Ty {
        let keep = op.keep;
        match &p.kind {
            TyKind::Any => return if keep { t.clone() } else { void() },
            TyKind::Void => return if keep { void() } else { t.clone() },
            _ => {}
        }
        // `T & (A \ P)` is `(T & A) \ P`, and `T \ (A \ P)` is `(T \ A) | (T & A & P)`.
        if let TyKind::Filter(base, ops) = &p.kind {
            let inside = self.within(t, base);
            if keep {
                return self.filter_all(&inside, ops);
            }
            let mut parts = vec![self.without(t, base)];
            parts.extend(ops.iter().map(|o| self.filter(&inside, FilterOp { pat: o.pat, keep: !o.keep })));
            return match parts.iter().find(|x| Rc::ptr_eq(x, t)) {
                Some(all) => all.clone(),
                None => self.rebuild_union(t, &[], parts),
            };
        }
        match &t.kind {
            TyKind::Void | TyKind::When(..) => return t.clone(),
            TyKind::Any | TyKind::Pure if keep => return p.clone(),
            TyKind::Skolem(_, id)
                if self.non_errors.contains(id) && matches!(&p.kind, TyKind::Ctor(c, _) if &**c == "Err") =>
            {
                return if keep { void() } else { t.clone() };
            }
            TyKind::Unknown if keep && !is_wide(p) => return p.clone(),
            TyKind::Unknown => return t.clone(),
            TyKind::Inter(ms) if !ms.is_empty() => {
                let first = self.filter(&ms[0], op);
                if is_void(&first) || Rc::ptr_eq(&first, &ms[0]) {
                    return if is_void(&first) { first } else { t.clone() };
                }
                let mut ms = ms.clone();
                ms[0] = first;
                return mk(TyKind::Inter(ms), t.prov);
            }
            _ => {}
        }
        if let (TyKind::Sum(..), Holds::Promised) = (&t.kind, &t.holds) {
            if let Some(open) = self.expand(t) {
                let r = self.filter(&open, op);
                return if Rc::ptr_eq(&r, &open) { t.clone() } else { r };
            }
        }
        if let Some(r) = self.filter_unfolded(t, p, op) {
            return r;
        }
        if let TyKind::Union(ps) = &p.kind {
            if !keep {
                return ps.iter().fold(t.clone(), |t, q| self.without(&t, q));
            }
            if !Self::is_symbolic(t) {
                let parts: Vec<Ty> = ps.iter().map(|q| self.within(t, q)).collect();
                if parts.iter().any(|x| Rc::ptr_eq(x, t)) {
                    return t.clone();
                }
                return self.rebuild_union(t, &[], parts);
            }
        }
        if let TyKind::Union(ms) = &t.kind {
            // In `'T | Err 'E`, every `Err` goes to the second member, so `'T` has none.
            let claimed = match &p.kind {
                TyKind::Ctor(c, _) => ms.iter().any(|m| match &m.kind {
                    TyKind::Ctor(d, _) => c == d,
                    TyKind::Sum(n, _) => self.owned_by(c, n),
                    _ => false,
                }),
                _ => false,
            };
            let parts: Vec<Ty> = ms
                .iter()
                .map(|m| match &m.kind {
                    TyKind::Var(_) | TyKind::Skolem(..) | TyKind::Applied(..) if claimed => {
                        if keep { void() } else { m.clone() }
                    }
                    _ => self.filter(m, op),
                })
                .collect();
            return self.rebuild_union(t, ms, parts);
        }
        if let TyKind::Var(v) = &t.kind {
            match self.known_filter(*v, &[op]) {
                Some(true) => return t.clone(),
                Some(false) => return void(),
                None => {}
            }
        }
        if Self::is_symbolic(t) {
            let (base, ops): (&Ty, &[FilterOp]) = match &t.kind {
                TyKind::Filter(b, ops) => (b, ops),
                _ => (t, &[]),
            };
            return match self.add_op(ops, op) {
                None => void(),
                Some(ops) => self.symbolic(base, ops, t),
            };
        }
        self.filter_concrete(t, p, op)
    }

    /// Whether a variable's known upper bounds already decide a filter: `Some(true)` if
    /// everything passes, `Some(false)` if nothing does.
    pub fn known_filter(&self, v: VarId, ops: &[FilterOp]) -> Option<bool> {
        let shared = self.display_bounds.borrow().get(&v).map(|b| b.all.clone()).unwrap_or_default();
        if let Some(d) = shared.iter().find_map(|u| self.decides(u, ops)) {
            return Some(d);
        }
        self.each_known_upper(v, |u| self.decides(u, ops))
    }

    /// The upper bounds of `v` that have no variables.
    pub fn known_uppers(&self, v: VarId) -> Vec<Ty> {
        let mut out = Vec::new();
        self.each_known_upper(v, |u| {
            out.push(u.clone());
            None::<()>
        });
        out
    }

    fn each_known_upper<T>(&self, v: VarId, mut f: impl FnMut(&Ty) -> Option<T>) -> Option<T> {
        let mut seen = HashSet::from_iter([v]);
        let mut todo = VecDeque::from([v]);
        while let Some(v) = todo.pop_front() {
            for u in &self.vars[v.0 as usize].upper {
                match &u.kind {
                    TyKind::Var(w) => {
                        if seen.insert(*w) {
                            todo.push_back(*w);
                        }
                    }
                    TyKind::When(..) | TyKind::Filter(..) => {}
                    _ if is_open(u) => {}
                    _ => {
                        if let Some(d) = f(u) {
                            return Some(d);
                        }
                    }
                }
            }
        }
        None
    }

    /// The same for just the part of `v` that the shown type's inputs supply, which is what
    /// the name of `v` stands for there.
    pub fn known_named_filter(&self, v: VarId, ops: &[FilterOp]) -> Option<bool> {
        let named = self.display_bounds.borrow().get(&v).map(|b| b.named.clone()).unwrap_or_default();
        named.iter().find_map(|u| self.decides(u, ops)).or_else(|| self.known_filter(v, ops))
    }

    /// Whether every value of `u` passes the filters, or none does.
    /// `filter` where one of the types is a recursive `::` type.
    fn filter_unfolded(&self, t: &Ty, p: &Ty, op: FilterOp) -> Option<Ty> {
        if let (TyKind::Sum(n, _), TyKind::Sum(m, _)) = (&t.kind, &p.kind) {
            if n == m {
                return None;
            }
        }
        // What is inside a variable or a union comes first.
        if Self::is_symbolic(t) || matches!(t.kind, TyKind::Union(_)) {
            return None;
        }
        let (body, pattern) = (self.unfold(t), self.unfold(p));
        if body.is_none() && pattern.is_none() {
            return None;
        }
        if self.is_sub(t, p) {
            return Some(if op.keep { t.clone() } else { void() });
        }
        let key = (Rc::as_ptr(t) as usize, op);
        if self.narrow.borrow().busy.contains(&key) {
            // The same question again, further inside: the whole type is a safe answer.
            return Some(t.clone());
        }
        self.narrow.borrow_mut().busy.push(key);
        let whole = body.unwrap_or_else(|| t.clone());
        let r = match pattern {
            Some(q) => self.filter(&whole, self.op(&q, op.keep)),
            None => self.filter(&whole, op),
        };
        self.narrow.borrow_mut().busy.pop();
        Some(if Rc::ptr_eq(&r, &whole) { t.clone() } else { r })
    }

    pub fn decides(&self, u: &Ty, ops: &[FilterOp]) -> Option<bool> {
        let left = self.filter_all(u, ops);
        if is_void(&left) {
            Some(false)
        } else if Rc::ptr_eq(&left, u) {
            Some(true)
        } else {
            None
        }
    }

    /// Types whose filters can't be computed yet (or have no simpler form).
    fn is_symbolic(t: &Ty) -> bool {
        matches!(
            t.kind,
            TyKind::Var(_) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Any | TyKind::Pure | TyKind::Prim(Prim::Atom) | TyKind::Filter(..) | TyKind::Applied(..)
        )
    }

    fn symbolic(&self, base: &Ty, ops: Vec<FilterOp>, t: &Ty) -> Ty {
        // `Any & P` is `P`, and a primitive's `& P` is computable, so only drops stay symbolic.
        if matches!(base.kind, TyKind::Any | TyKind::Pure | TyKind::Prim(_)) {
            if let Some(i) = ops.iter().position(|o| o.keep) {
                let p = self.pat_type(ops[i].pat);
                let start = match (&base.kind, &p.kind) {
                    (TyKind::Any | TyKind::Pure, _) => p,
                    (_, TyKind::Union(ps)) => {
                        let parts = ps.iter().map(|q| self.within(base, q)).collect();
                        self.rebuild_union(t, &[], parts)
                    }
                    (_, TyKind::AtomLit(_)) if matches!(base.kind, TyKind::Prim(Prim::Atom)) => p,
                    _ => self.filter_concrete(base, &p, ops[i]),
                };
                let rest: Vec<FilterOp> = ops.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| *o).collect();
                return self.filter_all(&start, &rest);
            }
            if let TyKind::Prim(prim) = base.kind {
                // Drops that aren't about this primitive change nothing.
                let mut own = Vec::new();
                for o in ops {
                    match &self.pat_type(o.pat).kind {
                        TyKind::Prim(q) if *q == prim || *q == Prim::Number && prim == Prim::Float => return void(),
                        TyKind::AtomLit(_) if prim == Prim::Atom => own.push(o),
                        TyKind::Lit(l) if l.base() == prim => own.push(o),
                        _ => {}
                    }
                }
                return self.node(base, own, false);
            }
        }
        // `('A & Int) \ Number` is empty, whatever `'A` is.
        let dropped = |k: &Ty| ops.iter().any(|d| !d.keep && self.is_sub(k, &self.pat_type(d.pat)));
        if ops.iter().any(|k| k.keep && dropped(&self.pat_type(k.pat))) {
            return void();
        }
        self.node(base, ops, false)
    }

    fn node(&self, base: &Ty, ops: Vec<FilterOp>, when: bool) -> Ty {
        if ops.is_empty() {
            return base.clone();
        }
        let key = (Rc::as_ptr(base) as usize, ops.clone(), when);
        if let Some((_, t)) = self.narrow.borrow().nodes.get(&key) {
            return t.clone();
        }
        let ops: Rc<[FilterOp]> = ops.into();
        let kind = if when { TyKind::When(base.clone(), ops) } else { TyKind::Filter(base.clone(), ops) };
        let t = mk(kind, base.prov);
        self.narrow.borrow_mut().nodes.insert(key, (base.clone(), t.clone()));
        t
    }

    /// The upper bound "after these filters, an `r`".
    pub fn when(&self, r: &Ty, ops: &[FilterOp]) -> Ty {
        let (base, mut acc) = match &r.kind {
            TyKind::Any | TyKind::Unknown => return r.clone(),
            TyKind::When(b, ops0) => (b.clone(), ops0.to_vec()),
            _ => (r.clone(), Vec::new()),
        };
        for op in ops {
            match self.add_op(&acc, *op) {
                Some(next) => acc = next,
                // Nothing passes the filters, so anything is accepted.
                None => return mk(TyKind::Any, r.prov),
            }
        }
        self.node(&base, acc, true)
    }

    /// Adds a filter to a set, dropping redundant ones. `None` if nothing passes.
    fn add_op(&self, ops: &[FilterOp], new: FilterOp) -> Option<Vec<FilterOp>> {
        let p = self.pat_type(new.pat);
        match (&p.kind, new.keep) {
            (TyKind::Any, true) | (TyKind::Void, false) => return Some(ops.to_vec()),
            (TyKind::Any, false) | (TyKind::Void, true) => return None,
            _ => {}
        }
        if let (TyKind::Filter(b, own), true) = (&p.kind, new.keep) {
            let ops = self.add_op(ops, self.op(b, true))?;
            return own.iter().try_fold(ops, |ops, o| self.add_op(&ops, *o));
        }
        if let (TyKind::Union(ps), false) = (&p.kind, new.keep) {
            return ps.iter().try_fold(ops.to_vec(), |ops, q| self.add_op(&ops, self.op(q, false)));
        }
        let disjoint = |a: &Ty, b: &Ty| is_void(&self.within(a, b));
        let mut out = Vec::with_capacity(ops.len() + 1);
        for o in ops {
            if *o == new {
                return Some(ops.to_vec());
            }
            let q = self.pat_type(o.pat);
            match (o.keep, new.keep) {
                (false, false) | (true, true) => {
                    let (new_implied, old_implied) = if new.keep {
                        (self.is_sub(&q, &p), self.is_sub(&p, &q))
                    } else {
                        (self.is_sub(&p, &q), self.is_sub(&q, &p))
                    };
                    if new_implied {
                        return Some(ops.to_vec());
                    }
                    if old_implied {
                        continue;
                    }
                    if new.keep && disjoint(&p, &q) {
                        return None;
                    }
                }
                (true, false) => {
                    if self.is_sub(&q, &p) {
                        return None;
                    }
                    if disjoint(&q, &p) {
                        return Some(ops.to_vec());
                    }
                }
                (false, true) => {
                    if self.is_sub(&p, &q) {
                        return None;
                    }
                    if disjoint(&p, &q) {
                        continue;
                    }
                }
            }
            out.push(*o);
        }
        out.push(new);
        out.sort_unstable();
        Some(out)
    }

    /// A union of the non-empty `parts`; the original `t` when nothing changed.
    fn rebuild_union(&self, t: &Ty, before: &[Ty], parts: Vec<Ty>) -> Ty {
        if !before.is_empty() && before.len() == parts.len() && before.iter().zip(&parts).all(|(a, b)| Rc::ptr_eq(a, b)) {
            return t.clone();
        }
        let mut out: Vec<Ty> = Vec::new();
        for p in parts {
            if !is_void(&p) && !out.iter().any(|o| Rc::ptr_eq(o, &p)) {
                out.push(p);
            }
        }
        match out.len() {
            0 => void(),
            1 => out.remove(0),
            _ => mk(TyKind::Union(out), t.prov),
        }
    }

    /// Filters a primitive, atom, function, tuple, constructor or sum.
    fn filter_concrete(&self, t: &Ty, p: &Ty, op: FilterOp) -> Ty {
        let keep = op.keep;
        let inside = || if keep { t.clone() } else { void() };
        let outside = || if keep { void() } else { t.clone() };
        match (&t.kind, &p.kind) {
            (TyKind::Prim(a), TyKind::Prim(b)) => {
                if a == b || (*b == Prim::Number && matches!(a, Prim::Int | Prim::Float)) {
                    inside()
                } else if *a == Prim::Number && matches!(b, Prim::Int | Prim::Float) {
                    let other = if *b == Prim::Int { Prim::Float } else { Prim::Int };
                    prim(if keep { *b } else { other }, t.prov)
                } else {
                    outside()
                }
            }
            (TyKind::AtomLit(a), TyKind::AtomLit(b)) if a == b => inside(),
            (TyKind::AtomLit(_), TyKind::Prim(Prim::Atom)) => inside(),
            (TyKind::Lit(l), TyKind::Prim(b)) if l.base() == *b || *b == Prim::Number && l.base() != Prim::String => {
                inside()
            }
            (TyKind::Prim(Prim::Number), TyKind::Lit(l)) => {
                if keep {
                    return p.clone();
                }
                let other = if l.base() == Prim::Int { Prim::Float } else { Prim::Int };
                let part = self.filter(&prim(l.base(), t.prov), op);
                self.rebuild_union(t, &[], vec![prim(other, t.prov), part])
            }
            (TyKind::Prim(b), TyKind::Lit(l)) if l.base() == *b => {
                if keep {
                    return p.clone();
                }
                match l {
                    Lit::Ints(..) => self.filter(&mk(TyKind::Lit(Lit::Ints(i64::MIN, i64::MAX)), t.prov), op),
                    _ => self.node(t, vec![op], false),
                }
            }
            (TyKind::Lit(Lit::Ints(a, b)), TyKind::Lit(Lit::Ints(c, d))) => {
                let ints = |a: i64, b: i64| mk(TyKind::Lit(Lit::Ints(a, b)), t.prov);
                if d < a || c > b {
                    return outside();
                }
                if c <= a && d >= b {
                    return inside();
                }
                if keep {
                    return ints(*a.max(c), *b.min(d));
                }
                let mut parts = Vec::new();
                if c > a {
                    parts.push(ints(*a, c - 1));
                }
                if d < b {
                    parts.push(ints(d + 1, *b));
                }
                self.rebuild_union(t, &[], parts)
            }
            (TyKind::Lit(a), TyKind::Lit(b)) if a == b => inside(),
            (TyKind::Tuple(xs), TyKind::Tuple(ps)) if xs.len() == ps.len() => {
                self.filter_product(t, xs, ps, keep, &|v| TyKind::Tuple(v))
            }
            (TyKind::Ctor(c, xs), TyKind::Ctor(d, ps)) if c == d && xs.len() == ps.len() => {
                self.filter_product(t, xs, ps, keep, &|v| TyKind::Ctor(c.clone(), v))
            }
            (TyKind::Ctor(c, _), TyKind::Sum(n, args)) if self.owned_by(c, n) => {
                let payload = self.ctors[c].payload.iter().map(|x| subst(x, args)).collect();
                self.filter(t, self.op(&mk(TyKind::Ctor(c.clone(), payload), p.prov), keep))
            }
            (TyKind::Sum(n, _), TyKind::Ctor(c, _)) if self.owned_by(c, n) => self.filter_expanded(t, op),
            (TyKind::Sum(n, xs), TyKind::Sum(m, ps)) if n == m && xs.len() == ps.len() => {
                if self.is_sub(t, p) {
                    return inside();
                }
                if !self.is_recursive(n) {
                    return self.filter_expanded(t, op);
                }
                let covariant = (0..xs.len()).all(|i| self.sum_variance(n, i) == Variance::Covariant);
                if !keep || !covariant {
                    // Telling these apart would need a scan, which is `$deepTypeTest`.
                    return t.clone();
                }
                let args: Vec<Ty> = xs.iter().zip(ps).map(|(x, q)| self.within(x, q)).collect();
                if args.iter().zip(xs).all(|(a, x)| Rc::ptr_eq(a, x)) {
                    t.clone()
                } else {
                    mk(TyKind::Sum(n.clone(), args), t.prov)
                }
            }
            (TyKind::Exists(ids, b), _) if record(p).is_some() => {
                let left = self.filter_concrete(b, p, op);
                match &left.kind {
                    _ if Rc::ptr_eq(&left, b) => t.clone(),
                    TyKind::Module(_) => mk(TyKind::Exists(ids.clone(), left), t.prov),
                    _ => left,
                }
            }
            (TyKind::Module(r), TyKind::Module(q)) => {
                if self.is_sub(t, p) {
                    return inside();
                }
                // A field that both have and that can't be both.
                let clash = q.fields.iter().any(|g| r.get(&g.name).is_some_and(|f| is_void(&self.within(&f.ty, &g.ty))));
                let missing = r.exact && q.fields.iter().any(|g| !g.optional && r.get(&g.name).is_none());
                if clash || missing {
                    return outside();
                }
                if !keep {
                    return t.clone();
                }
                let merged = merge_records(r, q);
                let part = |f: &Field| match (r.get(&f.name), q.get(&f.name)) {
                    (Some(a), Some(b)) => self.within(&a.ty, &b.ty),
                    _ => f.ty.clone(),
                };
                let fields = merged.fields.iter().map(|f| Field { ty: part(f), ..f.clone() }).collect();
                mk(TyKind::Module(Record { fields, ..merged }), t.prov)
            }
            _ => outside(),
        }
    }

    fn filter_expanded(&self, t: &Ty, op: FilterOp) -> Ty {
        let TyKind::Sum(n, args) = &t.kind else { return t.clone() };
        let Some(expanded) = self.expand_sum(n, args, t.prov) else { return t.clone() };
        let r = self.filter(&expanded, op);
        if Rc::ptr_eq(&r, &expanded) { t.clone() } else { r }
    }

    /// `(A * B) & (P * Q)` is `(A & P) * (B & Q)`, and `(A * B) \ (P * Q)` is
    /// `(A \ P) * B | A * (B \ Q)`.
    fn filter_product(&self, t: &Ty, xs: &[Ty], ps: &[Ty], keep: bool, build: &dyn Fn(Vec<Ty>) -> TyKind) -> Ty {
        if keep {
            let parts: Vec<Ty> = xs.iter().zip(ps).map(|(x, p)| self.within(x, p)).collect();
            if parts.iter().any(is_void) {
                return void();
            }
            if parts.iter().zip(xs).all(|(a, b)| Rc::ptr_eq(a, b)) {
                return t.clone();
            }
            return mk(build(parts), t.prov);
        }
        // On known types the alternatives are kept disjoint (`(A & P) * (B \ Q)`), or
        // subtracting many patterns in a row would grow exponentially.
        let known = !xs.iter().any(is_open);
        let mut before = xs.to_vec();
        let mut alts = Vec::new();
        for (i, (x, p)) in xs.iter().zip(ps).enumerate() {
            let left = self.without(x, p);
            if Rc::ptr_eq(&left, x) {
                return t.clone();
            }
            if !is_void(&left) {
                let mut v = before.clone();
                v[i] = left;
                alts.push(mk(build(v), t.prov));
            }
            if known {
                before[i] = self.within(x, p);
                if is_void(&before[i]) {
                    break;
                }
            }
        }
        self.rebuild_union(t, &[], alts)
    }

    pub fn owned_by(&self, ctor: &Rc<str>, sum: &Rc<str>) -> bool {
        self.ctors.get(ctor).and_then(|i| i.owner.as_ref()) == Some(sum)
    }

    /// The `::=` that declares a constructor.
    pub fn sum_of(&self, ctor: &Rc<str>) -> Option<Rc<str>> {
        self.ctors.get(ctor)?.owner.clone()
    }

    /// Whether values of a sum can contain values of the same sum (`List`, `Tree`).
    pub fn is_recursive(&self, sum: &Rc<str>) -> bool {
        let mut stack = vec![sum.clone()];
        let mut seen: Vec<Rc<str>> = Vec::new();
        while let Some(n) = stack.pop() {
            let Some(info) = self.sums.get(&n) else { continue };
            let mut found = Vec::new();
            info.body.iter().for_each(|b| mentioned_sums(b, &mut found));
            for c in &info.variants {
                self.ctors[c].payload.iter().for_each(|p| mentioned_sums(p, &mut found));
            }
            for f in found {
                if f == *sum {
                    return true;
                }
                if !seen.contains(&f) {
                    seen.push(f.clone());
                    stack.push(f);
                }
            }
        }
        false
    }

    /// Whether `a <: b` certainly holds, without recording anything. `false` also means
    /// "not known yet".
    pub fn is_sub(&self, a: &Ty, b: &Ty) -> bool {
        self.sub(a, b, 0)
    }

    fn sub(&self, a: &Ty, b: &Ty, depth: u32) -> bool {
        if Rc::ptr_eq(a, b) || matches!(b.kind, TyKind::Any) || is_void(a) {
            return true;
        }
        if Rc::ptr_eq(a, b) && !is_open(a) {
            return true;
        }
        if depth > 24 {
            return false;
        }
        match b.holds {
            _ if matches!(b.kind, TyKind::Pure) => return self.is_pure(a, depth),
            Holds::Promised if !self.is_pure(a, depth) => return false,
            _ => {}
        }
        let go = |x: &Ty, y: &Ty| self.sub(x, y, depth + 1);
        if let Some(r) = self.sub_unfolded(a, b, depth) {
            return r;
        }
        match (&a.kind, &b.kind) {
            (TyKind::Union(xs), _) => xs.iter().all(|x| go(x, b)),
            (TyKind::Prim(Prim::Number), TyKind::Union(_)) => {
                go(&prim(Prim::Int, a.prov), b) && go(&prim(Prim::Float, a.prov), b)
            }
            (TyKind::Sum(..), TyKind::Union(ys)) if ys.iter().any(|y| go(a, y)) => true,
            (TyKind::Sum(n, args), TyKind::Union(_) | TyKind::Ctor(..)) => {
                self.expand_sum(n, args, a.prov).is_some_and(|e| go(&e, b))
            }
            (_, TyKind::Union(ys)) => ys.iter().any(|y| go(a, y)),
            (_, TyKind::Filter(y, ops)) => {
                go(a, y)
                    && ops.iter().all(|o| {
                        let q = self.pat_type(o.pat);
                        if o.keep { go(a, &q) } else { is_void(&self.within(a, &q)) }
                    })
            }
            (TyKind::Filter(x, _), _) => go(x, b),
            (TyKind::Prim(p), TyKind::Prim(q)) => {
                p == q || (*q == Prim::Number && matches!(p, Prim::Int | Prim::Float))
            }
            (TyKind::AtomLit(x), TyKind::AtomLit(y)) => x == y,
            (TyKind::Lit(Lit::Ints(a, b)), TyKind::Lit(Lit::Ints(c, d))) => c <= a && b <= d,
            (TyKind::Lit(a), TyKind::Lit(b)) => a == b,
            (TyKind::Lit(l), TyKind::Prim(q)) => l.base() == *q || *q == Prim::Number && l.base() != Prim::String,
            (TyKind::AtomLit(_), TyKind::Prim(Prim::Atom)) => true,
            (TyKind::Skolem(_, x), TyKind::Skolem(_, y)) => x == y,
            (TyKind::Family(m, x), TyKind::Family(n, y)) => m == n && x == y,
            (TyKind::Applied(f, xs), TyKind::Applied(g, ys)) => {
                let same = match (&f.kind, &g.kind) {
                    (TyKind::Var(v), TyKind::Var(w)) => self.same_family(*v).contains(w),
                    _ => matches!((self.known_family(f), self.known_family(g)), (Some(f), Some(g)) if go(&f, &g)),
                };
                same && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| go(x, y) && go(y, x))
            }
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| go(x, y)),
            (TyKind::Fn(ps, r), TyKind::Fn(qs, s)) => ps.len() == qs.len() && qs.iter().zip(ps).all(|(q, p)| go(q, p)) && go(r, s),
            (TyKind::Needs(ns, t), TyKind::Needs(ms, u)) => {
                ns.len() == ms.len() && ms.iter().zip(ns.iter()).all(|(m, n)| go(&m.ty, &n.ty)) && go(t, u)
            }
            (TyKind::Ctor(c, xs), TyKind::Ctor(d, ys)) => {
                c == d && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| go(x, y))
            }
            (TyKind::Module(_) | TyKind::Exists(..), TyKind::Module(_) | TyKind::Exists(..)) => {
                let r = record(a).expect("a module");
                let Some(q) = self.sub_types(r, b, &go) else { return false };
                q.fields.iter().all(|g| match r.get(&g.name) {
                    Some(f) => (g.optional || !f.optional) && go(&f.ty, &g.ty),
                    None => g.optional && (r.exact || matches!(g.ty.kind, TyKind::Any)),
                })
            }
            (TyKind::Abstract(_, x, xs), TyKind::Abstract(_, y, ys)) => {
                x == y && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| go(x, y) && go(y, x))
            }
            (_, TyKind::Forall(_, y)) => go(a, y),
            (TyKind::Ctor(c, xs), TyKind::Sum(n, args)) if self.owned_by(c, n) => {
                xs.iter().zip(&self.ctors[c].payload).all(|(x, tmpl)| go(x, &subst(tmpl, args)))
            }
            (TyKind::Sum(n, xs), TyKind::Sum(m, ys)) if n == m && xs.len() == ys.len() => {
                xs.iter().zip(ys).enumerate().all(|(i, (x, y))| match self.sum_variance(n, i) {
                    Variance::Covariant => go(x, y),
                    Variance::Contravariant => go(y, x),
                    Variance::Invariant => go(x, y) && go(y, x),
                })
            }
            _ => false,
        }
    }

    /// `sub` where one of the types is a recursive `::` type.
    fn sub_unfolded(&self, a: &Ty, b: &Ty, depth: u32) -> Option<bool> {
        let same = |x: &Ty, y: &Ty| matches!((&x.kind, &y.kind), (TyKind::Sum(n, _), TyKind::Sum(m, _)) if n == m);
        if same(a, b) || matches!(a.kind, TyKind::Union(_)) || matches!(b.kind, TyKind::Filter(..)) {
            return None;
        }
        if let TyKind::Union(ys) = &b.kind {
            if ys.iter().any(|y| same(a, y) && self.sub(a, y, depth + 1)) {
                return Some(true);
            }
        }
        let (x, y) = (self.unfold(a), self.unfold(b));
        if x.is_none() && y.is_none() {
            return None;
        }
        let key = (Rc::as_ptr(a) as usize, Rc::as_ptr(b) as usize);
        if self.narrow.borrow().comparing.contains(&key) {
            return Some(true);
        }
        self.narrow.borrow_mut().comparing.push(key);
        let r = self.sub(x.as_ref().unwrap_or(a), y.as_ref().unwrap_or(b), depth + 1);
        self.narrow.borrow_mut().comparing.pop();
        Some(r)
    }

    /// Whether some known value can reach `t`: follows variables to what flows into them.
    pub fn has_values(&self, t: &Ty) -> bool {
        self.inhabited(t, &mut Vec::new())
    }

    /// The types flowing into `t`, through variables. A variable nothing has flowed into
    /// yet counts as unknown.
    pub fn sources(&self, t: &Ty) -> Vec<Ty> {
        let mut out = Vec::new();
        self.collect_sources(t, &mut Vec::new(), &mut out);
        out
    }

    fn collect_sources(&self, t: &Ty, seen: &mut Vec<Ty>, out: &mut Vec<Ty>) {
        let (v, ops) = match &t.kind {
            TyKind::Union(xs) => return xs.iter().for_each(|x| self.collect_sources(x, seen, out)),
            TyKind::Var(v) => (*v, None),
            TyKind::Applied(..) => {
                return match self.applied_now(t) {
                    Some(now) => self.collect_sources(&now, seen, out),
                    None => out.push(t.clone()),
                };
            }
            TyKind::Filter(b, ops) if matches!(b.kind, TyKind::Var(_)) => {
                let TyKind::Var(v) = b.kind else { unreachable!() };
                (v, Some(ops.clone()))
            }
            _ => {
                let mut all = Vec::new();
                self.alternatives(t, &mut all);
                return if all.len() == 1 { out.push(t.clone()) } else { out.extend(all) };
            }
        };
        if seen.iter().any(|s| Rc::ptr_eq(s, t)) {
            return;
        }
        seen.push(t.clone());
        let lowers = &self.vars[v.0 as usize].lower;
        if lowers.is_empty() {
            out.push(unknown());
        }
        for l in lowers {
            let l = ops.as_ref().map_or_else(|| l.clone(), |ops| self.filter_all(l, ops));
            self.collect_sources(&l, seen, out);
        }
    }

    fn inhabited(&self, t: &Ty, seen: &mut Vec<Ty>) -> bool {
        match &t.kind {
            TyKind::Void => false,
            TyKind::Var(v) => {
                if seen.iter().any(|s| Rc::ptr_eq(s, t)) {
                    return false;
                }
                seen.push(t.clone());
                self.vars[v.0 as usize].lower.iter().any(|b| self.inhabited(b, seen))
            }
            TyKind::Filter(b, ops) => match &b.kind {
                TyKind::Var(v) => {
                    if seen.iter().any(|s| Rc::ptr_eq(s, t)) {
                        return false;
                    }
                    seen.push(t.clone());
                    self.vars[v.0 as usize].lower.iter().any(|b| self.inhabited(&self.filter_all(b, ops), seen))
                }
                _ => true,
            },
            TyKind::Union(xs) => xs.iter().any(|x| self.inhabited(x, seen)),
            // A payload that is only filtered away makes the whole constructor empty.
            TyKind::Ctor(_, xs) | TyKind::Tuple(xs) => xs.iter().all(|x| match &x.kind {
                TyKind::Filter(b, _) if matches!(b.kind, TyKind::Var(_)) => self.inhabited(x, seen),
                TyKind::Void => false,
                _ => true,
            }),
            _ => true,
        }
    }
}

fn mentioned_sums(t: &Ty, out: &mut Vec<Rc<str>>) {
    if let TyKind::Sum(n, _) = &t.kind {
        out.push(n.clone());
    }
    parts(t).into_iter().for_each(|(x, _)| mentioned_sums(x, out));
}
