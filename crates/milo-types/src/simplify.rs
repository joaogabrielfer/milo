//! Fewer type variables in displayed types (Simple-sub, §4.3: co-occurrence analysis).
//!
//! `fold xs acc f` is inferred with one variable for what `acc` is, one for what `f` returns
//! and one for the result, all bounded by each other. Whenever two variables always appear
//! together in the inputs of a type (or always together in its outputs), one name says as
//! much as two: `(List 'A, 'B & 'C, ('B, 'A) -> 'B & 'C) -> 'C` is
//! `(List 'A, 'B, ('B, 'A) -> 'B) -> 'B`.

use crate::solve::Solver;
use crate::types::*;
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

type Together = HashMap<VarId, HashSet<VarId>>;

struct Walk<'a> {
    s: &'a Solver,
    linked: &'a HashSet<VarId>,
    /// The variables found in every occurrence of a variable, in inputs and in outputs.
    together: [Together; 2],
    /// What was visited. Going there again would find the same variables together.
    seen: HashSet<(usize, bool)>,
    budget: u32,
}

impl Solver {
    /// The variables of `t` that can take another one's name.
    pub fn same_names(&self, t: &Ty, positive: bool, linked: &HashSet<VarId>) -> HashMap<VarId, VarId> {
        let mut same: HashMap<VarId, VarId> = HashMap::default();
        if linked.len() < 2 {
            return same;
        }
        let mut w = Walk { s: self, linked, together: Default::default(), seen: HashSet::default(), budget: 5_000 };
        w.visit(t, positive);
        if w.budget == 0 {
            return same;
        }
        let mut vars: Vec<VarId> = linked.iter().copied().collect();
        vars.sort_unstable();
        while let Some((a, b)) = w.pair(&vars) {
            w.merge(a, b);
            vars.retain(|v| *v != b);
            same.values_mut().filter(|v| **v == b).for_each(|v| *v = a);
            same.insert(b, a);
        }
        same
    }
}

impl Walk<'_> {
    /// Two variables that always occur together, on either side.
    fn pair(&self, vars: &[VarId]) -> Option<(VarId, VarId)> {
        let always = |side: &Together, x: VarId, y: VarId| side.get(&x).is_some_and(|set| set.contains(&y));
        vars.iter().enumerate().find_map(|(i, a)| {
            let b = vars[i + 1..]
                .iter()
                .find(|b| self.together.iter().any(|side| always(side, *a, **b) && always(side, **b, *a)))?;
            Some((*a, *b))
        })
    }

    /// Makes `b` another name of `a`: it now occurs wherever either of them did.
    fn merge(&mut self, a: VarId, b: VarId) {
        for side in &mut self.together {
            let of_b = side.remove(&b);
            match (side.get_mut(&a), of_b) {
                (Some(of_a), Some(of_b)) => of_a.retain(|x| *x == a || of_b.contains(x)),
                (None, Some(of_b)) => {
                    side.insert(a, of_b);
                }
                _ => {}
            }
            for set in side.values_mut() {
                if set.remove(&b) {
                    set.insert(a);
                }
            }
        }
    }

    fn visit(&mut self, t: &Ty, positive: bool) {
        if self.budget == 0 || !self.seen.insert((Rc::as_ptr(t) as usize, positive)) {
            return;
        }
        self.budget -= 1;
        let mut members = Vec::new();
        self.s.flat_members(t, positive, self.linked, &mut members);
        let mut vars: Vec<VarId> = Vec::new();
        for m in &members {
            if let TyKind::Var(v) = m.kind {
                if self.linked.contains(&v) && !vars.contains(&v) {
                    vars.push(v);
                }
            }
        }
        self.occur(&vars, positive);
        for m in &members {
            if !matches!(m.kind, TyKind::Var(_)) {
                self.inside(m, positive);
            }
        }
    }

    fn inside(&mut self, t: &Ty, positive: bool) {
        match &t.kind {
            // Part of a variable is not the variable.
            TyKind::Filter(b, _) => match b.kind {
                TyKind::Var(v) => self.occur(&[v], positive),
                _ => self.visit(b, positive),
            },
            // Of a union, only one member at a time, so its variables don't come with the others.
            _ => parts(t).into_iter().for_each(|(x, input)| self.visit(x, positive != input)),
        }
    }

    fn occur(&mut self, vars: &[VarId], positive: bool) {
        for v in vars.iter().filter(|v| self.linked.contains(v)) {
            match self.together[positive as usize].get_mut(v) {
                Some(set) => set.retain(|w| vars.contains(w)),
                None => {
                    self.together[positive as usize].insert(*v, vars.iter().copied().collect());
                }
            }
        }
    }
}
