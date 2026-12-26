//! `'F 'A`: types that take types, as variables (see DESIGN.md, "Types that take types").
//!
//! A variable like `'F` can only be equal to something: a type by its name, or another such
//! variable. So its bounds always go both ways.

use crate::narrow::FilterOp;
use crate::solve::{Mismatch, Solver};
use crate::types::*;
use milo_syntax::Span;
use std::rc::Rc;

impl Solver {
    /// `List` and the like, given `args`.
    fn give(&self, family: &Ty, args: &[Ty], prov: Span) -> Option<Ty> {
        let TyKind::Family(name, id) = &family.kind else { return None };
        let kind = match id {
            Some(id) => TyKind::Abstract(name.clone(), *id, args.to_vec()),
            None if self.sums.contains_key(name) => TyKind::Sum(name.clone(), args.to_vec()),
            None => TyKind::Ctor(name.clone(), args.to_vec()),
        };
        Some(mk(kind, prov))
    }

    /// The `Family` that the first part of an `Applied` is, or a skolem for one.
    pub fn known_family(&self, head: &Ty) -> Option<Ty> {
        let TyKind::Var(v) = head.kind else { return Some(head.clone()) };
        let mut seen = vec![v];
        let mut i = 0;
        while i < seen.len() {
            let state = &self.vars[seen[i].0 as usize];
            for b in state.lower.iter().chain(&state.upper) {
                match &b.kind {
                    TyKind::Var(w) if seen.contains(w) => {}
                    TyKind::Var(w) => seen.push(*w),
                    TyKind::Family(..) | TyKind::Skolem(..) => return Some(b.clone()),
                    _ => {}
                }
            }
            i += 1;
        }
        None
    }

    /// The variables that are the same as `v`, which is the first part of an `Applied`.
    pub fn same_family(&self, v: VarId) -> Vec<VarId> {
        let mut seen = vec![v];
        let mut i = 0;
        while i < seen.len() {
            let state = &self.vars[seen[i].0 as usize];
            for b in state.lower.iter().chain(&state.upper) {
                match b.kind {
                    TyKind::Var(w) if !seen.contains(&w) => seen.push(w),
                    _ => {}
                }
            }
            i += 1;
        }
        seen
    }

    /// `'F Int` as `List Int`, once `'F` is known to be `List`.
    pub fn applied_now(&self, t: &Ty) -> Option<Ty> {
        match &t.kind {
            TyKind::Applied(h, args) => {
                let now = self.give(&self.known_family(h)?, args, t.prov)?;
                Some(if let Holds::Promised = t.holds { self.pure(&now) } else { now })
            }
            TyKind::Filter(b, ops) if matches!(b.kind, TyKind::Applied(..)) => Some(self.filter_all(&self.applied_now(b)?, ops)),
            _ => None,
        }
    }

    /// The type that takes types that `t` comes from, if it takes `n`: `List` for `List Int`, and
    /// `Option` for `Some 1`.
    fn family_of(&self, t: &Ty, n: usize) -> Option<Ty> {
        let named = |name: &Rc<str>| match self.ctors.get(name).and_then(|c| c.owner.clone()) {
            Some(sum) => (sum.clone(), self.sums[&sum].n_params as usize),
            None => (name.clone(), self.ctors.get(name).map_or(0, |c| c.payload.len())),
        };
        let (name, id, takes) = match &t.kind {
            TyKind::Sum(name, xs) => (name.clone(), None, xs.len()),
            TyKind::Abstract(name, id, xs) => (name.clone(), Some(*id), xs.len()),
            TyKind::Ctor(c, _) => {
                let (name, takes) = named(c);
                (name, None, takes)
            }
            // `Some Int | None`
            TyKind::Union(ms) => {
                let all: Option<Vec<Ty>> = ms.iter().map(|m| self.family_of(m, n)).collect();
                let all = all?;
                let first = all.first()?;
                return all.iter().all(|f| self.is_sub(f, first)).then(|| first.clone());
            }
            _ => return None,
        };
        (takes == n && n > 0).then(|| mk(TyKind::Family(name, id), t.prov))
    }

    /// Records that two first parts of an `Applied` are the same.
    fn same(&mut self, a: &Ty, b: &Ty) -> Result<(), Mismatch> {
        if let (TyKind::Var(v), TyKind::Var(w), false) = (&a.kind, &b.kind, self.in_trial()) {
            let level = self.vars[v.0 as usize].level.min(self.vars[w.0 as usize].level);
            self.lower_level(a, level);
            self.lower_level(b, level);
        }
        self.constrain(a, b)?;
        self.constrain(b, a)
    }

    /// `lhs <: rhs` where one of them is an `Applied` that isn't known yet. `None` if something
    /// else comes first.
    pub fn constrain_applied(&mut self, lhs: &Ty, rhs: &Ty) -> Option<Result<(), Mismatch>> {
        let whole = |_: Mismatch| Self::mismatch(lhs, rhs);
        match (&lhs.kind, &rhs.kind) {
            (TyKind::Applied(f, xs), TyKind::Applied(g, ys)) => {
                if xs.len() != ys.len() {
                    return Some(Err(Self::mismatch(lhs, rhs)));
                }
                if let Err(e) = self.same(f, g) {
                    return Some(Err(whole(e)));
                }
                // Nothing says how its values use the arguments.
                Some(xs.iter().zip(ys).try_for_each(|(x, y)| self.constrain(x, y).and_then(|()| self.constrain(y, x).map_err(whole))))
            }
            // A pattern says which type it is: only an `Option` is a `Some`.
            (TyKind::Applied(f, xs), TyKind::When(_, ops)) => {
                let family = self.family_in(ops, xs.len())?;
                self.same(f, &family).ok()?;
                let now = self.applied_now(lhs)?;
                Some(self.constrain(&now, rhs))
            }
            (TyKind::Applied(f, xs), _) => {
                let family = self.family_of(rhs, xs.len())?;
                if let Err(e) = self.same(f, &family) {
                    return Some(Err(whole(e)));
                }
                let now = self.applied_now(lhs)?;
                Some(self.constrain(&now, rhs))
            }
            // `Int | None` has no name to go by, whatever its parts are called.
            (TyKind::Union(ms), TyKind::Applied(_, ys)) => {
                let is_known = |m: &Ty| matches!(m.kind, TyKind::Ctor(..) | TyKind::Sum(..) | TyKind::Prim(_) | TyKind::AtomLit(_) | TyKind::Tuple(_));
                let nameless = ms.iter().all(is_known) && self.family_of(lhs, ys.len()).is_none();
                nameless.then(|| Err(Self::mismatch(lhs, rhs)))
            }
            (_, TyKind::Applied(f, ys)) => {
                let family = self.family_of(lhs, ys.len())?;
                if let Err(e) = self.same(f, &family) {
                    return Some(Err(whole(e)));
                }
                let now = self.applied_now(rhs)?;
                Some(self.constrain(lhs, &now))
            }
            _ => None,
        }
    }

    /// The one `::=` type that all of `ops` are about. A `??` drops each `Err` and `None`, whatever
    /// the type is.
    fn family_in(&self, ops: &[FilterOp], n: usize) -> Option<Ty> {
        let all: Option<Vec<Ty>> = ops.iter().map(|o| self.family_of(&self.pat_type(o.pat), n)).collect();
        let all = all?;
        let first = all.first().filter(|f| matches!(&f.kind, TyKind::Family(n, _) if self.sums.contains_key(n)))?;
        all.iter().all(|f| self.is_sub(f, first)).then(|| first.clone())
    }
}
