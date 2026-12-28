//! `Pure T`: a `T` that no effect can be reached through (see DESIGN.md, "Purity").

use crate::solve::{Grown, Mismatch, MismatchKind, Solver};
use crate::types::*;
use milo_syntax::Span;
use std::rc::Rc;
use milo_syntax::hash::HashMap;

/// What a value of a type with a declaration has in it, as data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contents {
    /// Something that may carry effects.
    pub carries: bool,
    /// Values of these parameters.
    pub params: Vec<bool>,
}

/// `Pure t`. The solver's `pure` says more for a type like `List T`.
pub fn pure(t: &Ty) -> Ty {
    pure_by(t, &|_| None)
}

fn pure_by<'a>(t: &Ty, contents: &dyn Fn(&str) -> Option<&'a Contents>) -> Ty {
    let go = |x: &Ty| pure_by(x, contents);
    match &t.kind {
        TyKind::Prim(_) | TyKind::AtomLit(_) | TyKind::Lit(_) | TyKind::Void | TyKind::Unknown | TyKind::Pure | TyKind::Family(..) => t.clone(),
        TyKind::Any => mk(TyKind::Pure, t.prov),
        TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Abstract(..) | TyKind::Applied(..) => holding(t, Holds::Promised),
        TyKind::Sum(n, args) => match contents(n) {
            // `Pure (List T)` is `List (Pure T)`.
            Some(c) if !c.carries => {
                let args = args.iter().enumerate().map(|(i, a)| if c.params.get(i) == Some(&true) { go(a) } else { a.clone() });
                mk(TyKind::Sum(n.clone(), args.collect()), t.prov)
            }
            _ => holding(t, Holds::Promised),
        },
        TyKind::Tuple(_) | TyKind::Ctor(..) | TyKind::Union(_) | TyKind::Exists(..) | TyKind::Forall(..) => map_parts(t, &mut |x, _| go(x)),
        TyKind::Module(r) => mk(TyKind::Module(r.with_types(go)), t.prov),
        TyKind::Inter(ms) if ms.iter().any(|m| matches!(m.kind, TyKind::Pure)) => t.clone(),
        TyKind::Var(_) | TyKind::Filter(..) | TyKind::When(..) => mk(TyKind::Inter(vec![t.clone(), mk(TyKind::Pure, t.prov)]), t.prov),
        TyKind::Inter(ms) => mk(TyKind::Inter(ms.iter().cloned().chain([mk(TyKind::Pure, t.prov)]).collect()), t.prov),
    }
}

/// `t` without asking for purity, for values that are known to be pure.
fn plain(t: &Ty) -> Ty {
    match &t.kind {
        TyKind::Pure => mk(TyKind::Any, t.prov),
        TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Abstract(..) | TyKind::Applied(..) => match t.holds {
            Holds::Promised => holding(t, Holds::Unsaid),
            _ => t.clone(),
        },
        TyKind::Module(r) => mk(TyKind::Module(r.with_types(plain)), t.prov),
        TyKind::Sum(n, args) => mk(TyKind::Sum(n.clone(), args.iter().map(plain).collect()), t.prov),
        _ => map_parts(t, &mut |x, _| plain(x)),
    }
}

/// The other members of `t`, if it is an intersection with `Pure Any`.
pub fn without_pure(t: &Ty) -> Option<Ty> {
    let TyKind::Inter(ms) = &t.kind else { return None };
    let rest: Vec<Ty> = ms.iter().filter(|m| !matches!(m.kind, TyKind::Pure)).cloned().collect();
    match rest.len() {
        n if n == ms.len() => None,
        0 => Some(mk(TyKind::Any, t.prov)),
        1 => Some(rest[0].clone()),
        _ => Some(mk(TyKind::Inter(rest), t.prov)),
    }
}

/// Adds what `t` has in it as data to `own`.
fn contents_of(t: &Ty, sums: &HashMap<Rc<str>, Contents>, own: &mut Contents) {
    match &t.kind {
        TyKind::Param(i) if !matches!(t.holds, Holds::Promised) => {
            if let Some(p) = own.params.get_mut(*i as usize) {
                *p = true;
            }
        }
        TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Abstract(..) | TyKind::Applied(..) => own.carries |= matches!(t.holds, Holds::Unsaid),
        TyKind::Any => own.carries = true,
        TyKind::Sum(n, args) if !matches!(t.holds, Holds::Promised) => {
            let Some(c) = sums.get(n) else { return };
            own.carries |= c.carries;
            args.iter().zip(&c.params).filter(|(_, held)| **held).for_each(|(a, _)| contents_of(a, sums, own));
        }
        TyKind::Module(r) => r.fields.iter().for_each(|f| contents_of(&f.ty, sums, own)),
        TyKind::Inter(ms) if ms.iter().any(|m| matches!(m.kind, TyKind::Pure)) => {}
        TyKind::Tuple(_) | TyKind::Ctor(..) | TyKind::Union(_) | TyKind::Exists(..) | TyKind::Forall(..) | TyKind::Filter(..) | TyKind::Inter(_) => {
            parts(t).into_iter().for_each(|(x, _)| contents_of(x, sums, own));
        }
        _ => {}
    }
}

impl Solver {
    /// Finds what the values of each type with a declaration have in them.
    pub fn set_contents(&mut self) {
        let mut found: HashMap<Rc<str>, Contents> =
            self.sums.values().map(|s| (s.name.clone(), Contents { carries: false, params: vec![false; s.n_params as usize] })).collect();
        loop {
            let mut next = found.clone();
            for s in self.sums.values() {
                let own = next.get_mut(&s.name).expect("every sum is there");
                s.variants.iter().flat_map(|v| &self.ctors[v].payload).chain(&s.body).for_each(|t| contents_of(t, &found, own));
            }
            if next == found {
                break;
            }
            found = next;
        }
        self.contents = found;
    }

    /// `Pure t`.
    pub fn pure(&self, t: &Ty) -> Ty {
        pure_by(t, &|n| self.contents.get(n))
    }

    /// Whether `Pure t` would say more than `t`.
    pub fn may_carry(&self, t: &Ty) -> bool {
        match t.is_plain() {
            Some(plain) => !plain,
            None => !self.is_pure(t, 0),
        }
    }

    /// Records that a value of type `t` is pure. `all` is the `Pure Any` that asks for it.
    pub fn constrain_pure(&mut self, t: &Ty, all: &Ty) -> Result<(), Mismatch> {
        if let Some(true) = t.is_plain() {
            return Ok(());
        }
        let impure = || Err(Self::failed(t, all, MismatchKind::Impure(Vec::new())));
        match (&t.kind, &t.holds) {
            (_, Holds::Promised) => Ok(()),
            (_, Holds::Only(cs)) => {
                for c in cs.iter() {
                    self.constrain(&c.ty, all).map_err(|mut e| {
                        if let (MismatchKind::Impure(trail), false) = (&mut e.kind, c.name.is_empty()) {
                            trail.insert(0, c.clone());
                        }
                        e
                    })?;
                }
                Ok(())
            }
            (TyKind::Union(xs) | TyKind::Tuple(xs) | TyKind::Ctor(_, xs), _) => xs.iter().try_for_each(|x| self.constrain(x, all)),
            (TyKind::Inter(ms), _) => match ms.iter().any(|m| matches!(m.kind, TyKind::Pure)) {
                true => Ok(()),
                false => self.constrain(&ms[0], all),
            },
            (TyKind::Filter(b, ops), _) => {
                let kept = ops.iter().filter(|o| o.keep).any(|o| self.is_pure(&self.pat_type(o.pat), 0));
                if kept { Ok(()) } else { self.constrain(b, all) }
            }
            (TyKind::When(b, _) | TyKind::Exists(_, b) | TyKind::Forall(_, b), _) => self.constrain(b, all),
            (TyKind::Module(r), _) => r.fields.iter().try_for_each(|f| {
                self.constrain(&f.ty, all).map_err(|mut e| {
                    e.path.insert(0, f.name.clone());
                    e
                })
            }),
            (TyKind::Sum(n, args), _) => match self.contents.get(n).cloned() {
                Some(c) if !c.carries => args.iter().zip(c.params).filter(|(_, held)| *held).try_for_each(|(a, _)| self.constrain(a, all)),
                _ => impure(),
            },
            (TyKind::Abstract(_, id, args), _) => match self.packages.behind.get(id).map(|m| m.apply(args)) {
                Some(b) => self.constrain(&b, all).map_err(|_| Self::failed(t, all, MismatchKind::Impure(Vec::new()))),
                None => impure(),
            },
            (TyKind::Applied(..), _) => match self.applied_now(t) {
                Some(now) => self.constrain(&now, all),
                _ => impure(),
            },
            (TyKind::Prim(_) | TyKind::AtomLit(_) | TyKind::Lit(_) | TyKind::Pure | TyKind::Void | TyKind::Unknown | TyKind::Family(..), _) => Ok(()),
            (TyKind::Var(_) | TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Any, _) => impure(),
        }
    }

    /// `lhs <: rhs` where the purity of one of them comes first. `None` if it says nothing.
    pub fn constrain_purity(&mut self, lhs: &Ty, rhs: &Ty) -> Option<Result<(), Mismatch>> {
        // Both parts have to be true, so the first can be noted by itself.
        if let Some(rest) = without_pure(rhs) {
            let all = self.all_pure.clone();
            return Some(self.constrain(lhs, &all).map_err(|e| Mismatch { expected: rhs.clone(), ..e }).and_then(|()| self.constrain(lhs, &rest)));
        }
        let waits = matches!(&lhs.kind, TyKind::Var(_)) || matches!(&lhs.kind, TyKind::Filter(b, _) if matches!(b.kind, TyKind::Var(_)));
        if waits {
            return None;
        }
        if let TyKind::Pure = rhs.kind {
            return Some(self.constrain_pure(lhs, rhs));
        }
        if let Some(rest) = without_pure(lhs) {
            match rhs.kind {
                // `Pure 'T <: 'T`. A variable that a search must not change can't note more.
                TyKind::Var(v) if matches!(rest.kind, TyKind::Var(w) if v == w) || self.frozen.contains(&v) => {
                    return Some(self.constrain(&rest, rhs));
                }
                TyKind::Var(v) => self.note_pure_into(v, std::slice::from_ref(lhs)),
                _ => return Some(self.constrain(&rest, &plain(rhs))),
            }
        }
        if !matches!(rhs.holds, Holds::Promised) || matches!(lhs.kind, TyKind::Union(_) | TyKind::When(..)) {
            return None;
        }
        let all = self.all_pure.clone();
        let outcome = self.constrain_pure(lhs, &all);
        outcome.err().map(|e| Err(Mismatch { expected: rhs.clone(), ..e }))
    }

    /// Notes which variables flow into `v` as a `Pure 'T`.
    pub fn note_pure_into(&mut self, v: VarId, lowers: &[Ty]) {
        for l in lowers {
            if let Some(TyKind::Var(from)) = without_pure(l).map(|t| t.kind.clone()) {
                self.pure_into.entry(from).or_default().push(v);
                self.grown.vars.push((from, Grown::PURE));
            }
        }
    }

    /// The variables that `Pure 'T` flows into, where `v` is that `'T`.
    pub fn as_pure(&self, v: VarId) -> impl Iterator<Item = VarId> {
        let is_from = move |t: &Ty| matches!(without_pure(t), Some(t) if matches!(t.kind, TyKind::Var(w) if w == v));
        let into = self.pure_into.get(&v).map_or(&[][..], |vs| vs);
        into.iter().copied().filter(move |w| self.vars.get(w.0 as usize).is_some_and(|state| state.lower.iter().any(is_from)))
    }

    /// Whether a value of type `t` is certainly pure.
    pub fn is_pure(&self, t: &Ty, depth: u32) -> bool {
        if let Some(true) = t.is_plain() {
            return true;
        }
        if depth > 24 {
            return false;
        }
        let go = |x: &Ty| self.is_pure(x, depth + 1);
        match (&t.kind, &t.holds) {
            (_, Holds::Promised) => true,
            (_, Holds::Only(cs)) => cs.iter().all(|c| go(&c.ty)),
            (TyKind::Var(v), _) => self.vars[v.0 as usize].upper.iter().any(|u| match &u.kind {
                TyKind::Pure => true,
                TyKind::Prim(_) => true,
                _ => false,
            }),
            (TyKind::Union(xs) | TyKind::Tuple(xs) | TyKind::Ctor(_, xs), _) => xs.iter().all(go),
            (TyKind::Inter(ms), _) => ms.iter().any(go),
            (TyKind::Filter(b, ops), _) => go(b) || ops.iter().any(|o| o.keep && go(&self.pat_type(o.pat))),
            (TyKind::When(b, _) | TyKind::Exists(_, b) | TyKind::Forall(_, b), _) => go(b),
            (TyKind::Module(r), _) => r.fields.iter().all(|f| go(&f.ty)),
            (TyKind::Sum(n, args), _) => {
                self.contents.get(n).is_some_and(|c| !c.carries && args.iter().zip(&c.params).all(|(a, held)| !held || go(a)))
            }
            (TyKind::Abstract(_, id, args), _) => self.packages.behind.get(id).is_some_and(|m| go(&m.apply(args))),
            (TyKind::Applied(..), _) => self.applied_now(t).is_some_and(|now| go(&now)),
            (TyKind::Prim(_) | TyKind::AtomLit(_) | TyKind::Lit(_) | TyKind::Pure | TyKind::Void | TyKind::Unknown | TyKind::Family(..), _) => true,
            (TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Any, _) => false,
        }
    }

    /// `written`, the type that is declared for a value of type `found`, with what is known about
    /// the effects that this one carries.
    pub fn keeping(&self, written: &Ty, found: &Ty) -> Ty {
        if !self.may_carry(written) || Rc::ptr_eq(written, found) {
            return written.clone();
        }
        // A variable that is one thing.
        let source = match &found.kind {
            TyKind::Var(_) => match &self.sources(found)[..] {
                [one] if !matches!(one.kind, TyKind::Unknown) => one.clone(),
                _ => found.clone(),
            },
            _ => self.unfold(found).unwrap_or_else(|| found.clone()),
        };
        let all = |xs: &[Ty], ys: &[Ty]| -> Vec<Ty> { xs.iter().zip(ys).map(|(x, y)| self.keeping(x, y)).collect() };
        let kind = match (&written.kind, &source.kind) {
            (TyKind::Fn(..) | TyKind::Needs(..), TyKind::Fn(..) | TyKind::Needs(..)) if !matches!(source.holds, Holds::Unsaid) => {
                return holding(written, source.holds.clone());
            }
            (TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Any | TyKind::Skolem(..) | TyKind::Abstract(..) | TyKind::Applied(..), _) => {
                let same = Capture { name: Rc::from(""), at: Span::dummy(), ty: found.clone(), effect: None };
                let known = if self.may_carry(found) { vec![same] } else { Vec::new() };
                return holding(written, Holds::Only(known.into()));
            }
            (TyKind::Exists(ids, b), _) => TyKind::Exists(ids.clone(), self.keeping(b, &source)),
            (TyKind::Module(r), _) => {
                let Some(has) = record(&source) else { return written.clone() };
                let field = |f: &Field| Field { ty: has.get(&f.name).map_or_else(|| f.ty.clone(), |h| self.keeping(&f.ty, &h.ty)), ..f.clone() };
                TyKind::Module(Record { fields: r.fields.iter().map(field).collect(), types: r.types.clone(), ..*r })
            }
            (TyKind::Sum(n, xs), TyKind::Sum(m, ys)) if n == m && (0..xs.len()).all(|i| self.sum_variance(n, i) == Variance::Covariant) => {
                TyKind::Sum(n.clone(), all(xs, ys))
            }
            (TyKind::Sum(n, xs), _) if self.is_alias(n) => match self.expand_sum(n, xs, written.prov) {
                Some(open) if self.is_module(&open) => return self.keeping(&open, &source),
                _ => return written.clone(),
            },
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => TyKind::Tuple(all(xs, ys)),
            (TyKind::Ctor(c, xs), TyKind::Ctor(d, ys)) if c == d && xs.len() == ys.len() => TyKind::Ctor(c.clone(), all(xs, ys)),
            _ => return written.clone(),
        };
        mk(kind, written.prov)
    }
}
