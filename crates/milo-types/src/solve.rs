//! The constraint solver: `constrain(a, b)` records `a <: b` (Simple-sub, extended with
//! primitives, constructors, sums, unions and intersections).

use crate::types::*;
use milo_syntax::Span;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug)]
pub struct VarState {
    pub lower: Vec<Ty>,
    pub upper: Vec<Ty>,
    pub level: u32,
    pub prov: Span,
}

/// What kind of operator variable this is (see DESIGN.md, "Operators before implicits").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpClass {
    /// `+ - * / %` and unary `-`: `Int` or `Float`, never both.
    Numeric,
    /// `< <= > >=`: `Int`, `Float` or `String`, never two of them.
    Ordered,
    /// `<>`: `String` or lists, never both.
    Concat,
}

#[derive(Debug, Clone)]
pub struct OpVar {
    pub var: VarId,
    pub class: OpClass,
    /// The operator's span.
    pub op_span: Span,
    /// The operator's symbol, for messages.
    pub op: &'static str,
    /// The call that instantiated a generic function containing the operator.
    pub inst_span: Option<Span>,
}

#[derive(Debug, Clone)]
pub enum MismatchKind {
    Types,
    Arity { expected: usize, found: usize },
}

/// A failed `found <: expected`, at the innermost point where it failed.
#[derive(Debug, Clone)]
pub struct Mismatch {
    pub found: Ty,
    pub expected: Ty,
    pub kind: MismatchKind,
}

pub struct Solver {
    pub vars: Vec<VarState>,
    pub ctors: HashMap<Rc<str>, CtorInfo>,
    pub sums: HashMap<Rc<str>, SumInfo>,
    pub op_vars: Vec<OpVar>,
    /// Constraints already processed (keeps the pair alive so the pointers stay unique).
    cache: HashMap<(usize, usize), (Ty, Ty)>,
    /// Memoized sum expansions, so a recursive type (`List Int` inside `Cons`) expands
    /// to the same nodes every time and the cache above can see the cycle.
    expansions: HashMap<(Rc<str>, Vec<usize>), (Vec<Ty>, Ty)>,
    next_skolem: u32,
}

/// The coarse shape of a type, used to choose a union member.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Head {
    Prim(Prim),
    Atom(Rc<str>),
    Ctor(Rc<str>),
    Sum(Rc<str>),
    Tuple(usize),
    Fn(usize),
    Skolem(u32),
    Other,
}

impl Solver {
    pub fn new() -> Self {
        Self {
            vars: Vec::new(),
            ctors: HashMap::new(),
            sums: HashMap::new(),
            op_vars: Vec::new(),
            cache: HashMap::new(),
            expansions: HashMap::new(),
            next_skolem: 0,
        }
    }

    pub fn fresh(&mut self, level: u32, prov: Span) -> Ty {
        let id = VarId(self.vars.len() as u32);
        self.vars.push(VarState {
            lower: Vec::new(),
            upper: Vec::new(),
            level,
            prov,
        });
        mk(TyKind::Var(id), prov)
    }

    pub fn skolem(&mut self, name: &str, prov: Span) -> Ty {
        let id = self.next_skolem;
        self.next_skolem += 1;
        mk(TyKind::Skolem(Rc::from(name), id), prov)
    }

    pub fn op_var(&mut self, level: u32, class: OpClass, op: &'static str, span: Span) -> Ty {
        let v = self.fresh(level, span);
        let TyKind::Var(id) = v.kind else { unreachable!() };
        self.op_vars.push(OpVar {
            var: id,
            class,
            op_span: span,
            op,
            inst_span: None,
        });
        v
    }

    /// The highest variable level inside `t` (0 if it has none).
    pub fn level_of(&self, t: &Ty) -> u32 {
        match &t.kind {
            TyKind::Var(v) => self.vars[v.0 as usize].level,
            TyKind::Fn(ps, r) => ps.iter().map(|p| self.level_of(p)).max().unwrap_or(0).max(self.level_of(r)),
            TyKind::Tuple(xs)
            | TyKind::Ctor(_, xs)
            | TyKind::Sum(_, xs)
            | TyKind::Union(xs)
            | TyKind::Inter(xs) => xs.iter().map(|x| self.level_of(x)).max().unwrap_or(0),
            _ => 0,
        }
    }

    pub fn sum_variance(&self, name: &str, i: usize) -> Variance {
        self.sums
            .get(name)
            .and_then(|s| s.variance.get(i).copied())
            .unwrap_or(Variance::Covariant)
    }

    /// `Option Int` as `Some Int | None`.
    pub fn expand_sum(&mut self, name: &Rc<str>, args: &[Ty], prov: Span) -> Option<Ty> {
        let key = (name.clone(), args.iter().map(|a| Rc::as_ptr(a) as usize).collect::<Vec<_>>());
        if let Some((_, t)) = self.expansions.get(&key) {
            return Some(t.clone());
        }
        let sum = self.sums.get(name)?;
        let members = sum
            .variants
            .iter()
            .map(|c| {
                let info = &self.ctors[c];
                let payload = info.payload.iter().map(|p| subst(p, args)).collect();
                mk(TyKind::Ctor(c.clone(), payload), prov)
            })
            .collect();
        let t = mk(TyKind::Union(members), prov);
        self.expansions.insert(key, (args.to_vec(), t.clone()));
        Some(t)
    }

    fn head(&self, t: &Ty) -> Head {
        match &t.kind {
            TyKind::Prim(p) => Head::Prim(*p),
            TyKind::AtomLit(a) => Head::Atom(a.clone()),
            TyKind::Ctor(c, _) => Head::Ctor(c.clone()),
            TyKind::Sum(n, _) => Head::Sum(n.clone()),
            TyKind::Tuple(xs) => Head::Tuple(xs.len()),
            TyKind::Fn(ps, _) => Head::Fn(ps.len()),
            TyKind::Skolem(_, id) => Head::Skolem(*id),
            _ => Head::Other,
        }
    }

    /// Whether a value with head `h` can belong to a type with head `member`.
    fn head_fits(&self, h: &Head, member: &Ty) -> bool {
        match (h, &member.kind) {
            (Head::Prim(p), TyKind::Prim(q)) => {
                p == q || (matches!(p, Prim::Int | Prim::Float) && *q == Prim::Number)
            }
            (Head::Atom(a), TyKind::AtomLit(b)) => a == b,
            (Head::Atom(_), TyKind::Prim(Prim::Atom)) => true,
            (Head::Ctor(c), TyKind::Ctor(d, _)) => c == d,
            (Head::Ctor(c), TyKind::Sum(n, _)) => {
                self.ctors.get(c).and_then(|i| i.owner.as_ref()) == Some(n)
            }
            (Head::Sum(n), TyKind::Sum(m, _)) => n == m,
            (Head::Tuple(a), TyKind::Tuple(b)) => *a == b.len(),
            (Head::Fn(a), TyKind::Fn(b, _)) => *a == b.len(),
            (Head::Skolem(a), TyKind::Skolem(_, b)) => a == b,
            _ => false,
        }
    }

    /// `(True, True) | (True, False)` as `(True, True | False)`: alternatives with the
    /// same constructor or tuple arity, merged position by position.
    fn merge_same_head(&self, ms: &[Ty]) -> Option<Ty> {
        let first = &ms[0];
        let (n, rebuild): (usize, Box<dyn Fn(Vec<Ty>) -> TyKind>) = match &first.kind {
            TyKind::Tuple(xs) => (xs.len(), Box::new(TyKind::Tuple)),
            TyKind::Ctor(c, xs) => {
                let c = c.clone();
                (xs.len(), Box::new(move |v| TyKind::Ctor(c.clone(), v)))
            }
            _ => return None,
        };
        let mut cols: Vec<Vec<Ty>> = vec![Vec::new(); n];
        for m in ms {
            let xs = match &m.kind {
                TyKind::Tuple(xs) | TyKind::Ctor(_, xs) if xs.len() == n => xs,
                _ => return None,
            };
            for (i, x) in xs.iter().enumerate() {
                cols[i].push(x.clone());
            }
        }
        let parts = cols
            .into_iter()
            .map(|c| if c.len() == 1 { c[0].clone() } else { mk(TyKind::Union(c), first.prov) })
            .collect();
        Some(mk(rebuild(parts), first.prov))
    }

    fn mismatch(found: &Ty, expected: &Ty) -> Mismatch {
        Mismatch {
            found: found.clone(),
            expected: expected.clone(),
            kind: MismatchKind::Types,
        }
    }

    /// Records `lhs <: rhs`.
    pub fn constrain(&mut self, lhs: &Ty, rhs: &Ty) -> Result<(), Mismatch> {
        if Rc::ptr_eq(lhs, rhs) {
            return Ok(());
        }
        match (&lhs.kind, &rhs.kind) {
            // Record unknown bounds on variables, so displays show `?` rather than nothing.
            (TyKind::Unknown, TyKind::Var(v)) => {
                let st = &mut self.vars[v.0 as usize];
                if !st.lower.iter().any(|b| matches!(b.kind, TyKind::Unknown)) {
                    st.lower.push(lhs.clone());
                }
                return Ok(());
            }
            (TyKind::Var(v), TyKind::Unknown) => {
                let st = &mut self.vars[v.0 as usize];
                if !st.upper.iter().any(|b| matches!(b.kind, TyKind::Unknown)) {
                    st.upper.push(rhs.clone());
                }
                return Ok(());
            }
            (TyKind::Unknown, _) | (_, TyKind::Unknown) => return Ok(()),
            (_, TyKind::Any) | (TyKind::Void, _) => return Ok(()),
            _ => {}
        }
        let involves_var = matches!(lhs.kind, TyKind::Var(_)) || matches!(rhs.kind, TyKind::Var(_));
        if involves_var {
            let key = (Rc::as_ptr(lhs) as usize, Rc::as_ptr(rhs) as usize);
            if self.cache.contains_key(&key) {
                return Ok(());
            }
            self.cache.insert(key, (lhs.clone(), rhs.clone()));
        }

        match (&lhs.kind, &rhs.kind) {
            (TyKind::Var(a), _) => {
                let a = *a;
                let a_level = self.vars[a.0 as usize].level;
                if self.level_of(rhs) <= a_level {
                    self.vars[a.0 as usize].upper.push(rhs.clone());
                    let lowers = self.vars[a.0 as usize].lower.clone();
                    for lb in &lowers {
                        self.constrain(lb, rhs)?;
                    }
                    Ok(())
                } else {
                    let r2 = self.extrude(rhs, false, a_level, &mut HashMap::new());
                    self.constrain(lhs, &r2)
                }
            }
            (_, TyKind::Var(b)) => {
                let b = *b;
                let b_level = self.vars[b.0 as usize].level;
                if self.level_of(lhs) <= b_level {
                    self.vars[b.0 as usize].lower.push(lhs.clone());
                    let uppers = self.vars[b.0 as usize].upper.clone();
                    for ub in &uppers {
                        self.constrain(lhs, ub)?;
                    }
                    Ok(())
                } else {
                    let l2 = self.extrude(lhs, true, b_level, &mut HashMap::new());
                    self.constrain(&l2, rhs)
                }
            }
            (TyKind::Union(ms), _) => {
                for m in ms {
                    self.constrain(m, rhs)?;
                }
                Ok(())
            }
            (_, TyKind::Inter(ms)) => {
                for m in ms {
                    self.constrain(lhs, m)?;
                }
                Ok(())
            }
            (TyKind::Sum(n, a), TyKind::Sum(m, b)) if n == m && a.len() == b.len() => {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    match self.sum_variance(n, i) {
                        Variance::Covariant => self.constrain(x, y)?,
                        Variance::Contravariant => self.constrain(y, x)?,
                        Variance::Invariant => {
                            self.constrain(x, y)?;
                            self.constrain(y, x)?;
                        }
                    }
                }
                Ok(())
            }
            (TyKind::Ctor(c, a), TyKind::Ctor(d, b)) if c == d && a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.constrain(x, y)?;
                }
                Ok(())
            }
            (TyKind::Ctor(c, a), TyKind::Sum(n, targs))
                if self.ctors.get(c).and_then(|i| i.owner.as_ref()) == Some(n) =>
            {
                let info = self.ctors[c].clone();
                for (x, tmpl) in a.iter().zip(&info.payload) {
                    let y = subst(tmpl, targs);
                    self.constrain(x, &y)?;
                }
                Ok(())
            }
            (TyKind::Sum(n, a), _) => match self.expand_sum(n, a, lhs.prov) {
                Some(expanded) => self.constrain(&expanded, rhs).map_err(|e| {
                    // Report the sum as written, not its expansion.
                    if Rc::ptr_eq(&e.found, &expanded) { Self::mismatch(lhs, rhs) } else { e }
                }),
                None => Err(Self::mismatch(lhs, rhs)),
            },
            (TyKind::Prim(Prim::Number), TyKind::Union(_)) => {
                let split = mk(
                    TyKind::Union(vec![prim(Prim::Int, lhs.prov), prim(Prim::Float, lhs.prov)]),
                    lhs.prov,
                );
                self.constrain(&split, rhs).map_err(|_| Self::mismatch(lhs, rhs))
            }
            (_, TyKind::Union(ms)) => {
                let h = self.head(lhs);
                let fitting: Vec<Ty> = ms.iter().filter(|m| self.head_fits(&h, m)).cloned().collect();
                if fitting.len() > 1 {
                    if let Some(merged) = self.merge_same_head(&fitting) {
                        // Flow the value into every alternative so each one's binders get
                        // a type, then accept it if the merged shape does. (Exact coverage
                        // is exhaustiveness checking, slice 3.3.)
                        for m in &fitting {
                            let _ = self.constrain(lhs, m);
                        }
                        return self.constrain(lhs, &merged).map_err(|_| Self::mismatch(lhs, rhs));
                    }
                }
                let chosen = ms
                    .iter()
                    .find(|m| self.head_fits(&h, m))
                    .or_else(|| {
                        ms.iter().find(|m| {
                            matches!(m.kind, TyKind::Var(_) | TyKind::Any | TyKind::Unknown)
                        })
                    })
                    .cloned();
                match chosen {
                    Some(m) => self.constrain(lhs, &m),
                    None => {
                        // A sum inside the union may still contain the value's constructor
                        // under a different shape; try expanding member sums.
                        let expanded: Vec<Ty> = ms
                            .iter()
                            .map(|m| match &m.kind {
                                TyKind::Sum(n, a) => self.expand_sum(n, a, m.prov).unwrap_or_else(|| m.clone()),
                                _ => m.clone(),
                            })
                            .collect();
                        let flat: Vec<Ty> = expanded
                            .iter()
                            .flat_map(|m| match &m.kind {
                                TyKind::Union(xs) => xs.clone(),
                                _ => vec![m.clone()],
                            })
                            .collect();
                        match flat.iter().find(|m| self.head_fits(&h, m)).cloned() {
                            Some(m) => self.constrain(lhs, &m),
                            None => Err(Self::mismatch(lhs, rhs)),
                        }
                    }
                }
            }
            (TyKind::Inter(ms), _) => {
                let h = self.head(rhs);
                let chosen = ms.iter().find(|m| self.head(m) == h).or(ms.first()).cloned();
                match chosen {
                    Some(m) => self.constrain(&m, rhs),
                    None => Ok(()),
                }
            }
            (TyKind::Fn(p1, r1), TyKind::Fn(p2, r2)) => {
                if p1.len() != p2.len() {
                    return Err(Mismatch {
                        found: lhs.clone(),
                        expected: rhs.clone(),
                        kind: MismatchKind::Arity {
                            expected: p1.len(),
                            found: p2.len(),
                        },
                    });
                }
                for (a, b) in p1.iter().zip(p2) {
                    self.constrain(b, a)?;
                }
                self.constrain(r1, r2)
            }
            (TyKind::Tuple(a), TyKind::Tuple(b)) if a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.constrain(x, y)?;
                }
                Ok(())
            }
            (TyKind::Prim(p), TyKind::Prim(q))
                if p == q || (matches!(p, Prim::Int | Prim::Float) && *q == Prim::Number) =>
            {
                Ok(())
            }
            (TyKind::AtomLit(a), TyKind::AtomLit(b)) if a == b => Ok(()),
            (TyKind::AtomLit(_), TyKind::Prim(Prim::Atom)) => Ok(()),
            (TyKind::Skolem(_, a), TyKind::Skolem(_, b)) if a == b => Ok(()),
            _ => Err(Self::mismatch(lhs, rhs)),
        }
    }

    /// Copies the variables of `t` above `level` down to `level`, linking each copy to
    /// its original in the direction given by `positive` (Simple-sub's extrusion).
    fn extrude(&mut self, t: &Ty, positive: bool, level: u32, seen: &mut HashMap<(VarId, bool), Ty>) -> Ty {
        if self.level_of(t) <= level {
            return t.clone();
        }
        match &t.kind {
            TyKind::Var(v) => {
                let v = *v;
                if let Some(c) = seen.get(&(v, positive)) {
                    return c.clone();
                }
                let prov = self.vars[v.0 as usize].prov;
                let nv = self.fresh(level, prov);
                let TyKind::Var(nid) = nv.kind else { unreachable!() };
                seen.insert((v, positive), nv.clone());
                self.copy_op_class(v, nid, None);
                if positive {
                    self.vars[v.0 as usize].upper.push(nv.clone());
                    let lowers = self.vars[v.0 as usize].lower.clone();
                    let lowers: Vec<Ty> = lowers.iter().map(|b| self.extrude(b, positive, level, seen)).collect();
                    self.vars[nid.0 as usize].lower = lowers;
                } else {
                    self.vars[v.0 as usize].lower.push(nv.clone());
                    let uppers = self.vars[v.0 as usize].upper.clone();
                    let uppers: Vec<Ty> = uppers.iter().map(|b| self.extrude(b, positive, level, seen)).collect();
                    self.vars[nid.0 as usize].upper = uppers;
                }
                nv
            }
            TyKind::Fn(ps, r) => {
                let ps = ps.iter().map(|p| self.extrude(p, !positive, level, seen)).collect();
                let r = self.extrude(r, positive, level, seen);
                mk(TyKind::Fn(ps, r), t.prov)
            }
            TyKind::Tuple(xs) => {
                let xs = xs.iter().map(|x| self.extrude(x, positive, level, seen)).collect();
                mk(TyKind::Tuple(xs), t.prov)
            }
            TyKind::Ctor(c, xs) => {
                let xs = xs.iter().map(|x| self.extrude(x, positive, level, seen)).collect();
                mk(TyKind::Ctor(c.clone(), xs), t.prov)
            }
            TyKind::Sum(n, xs) => {
                let xs = xs.iter().map(|x| self.extrude(x, positive, level, seen)).collect();
                mk(TyKind::Sum(n.clone(), xs), t.prov)
            }
            TyKind::Union(xs) => {
                let xs = xs.iter().map(|x| self.extrude(x, positive, level, seen)).collect();
                mk(TyKind::Union(xs), t.prov)
            }
            TyKind::Inter(xs) => {
                let xs = xs.iter().map(|x| self.extrude(x, positive, level, seen)).collect();
                mk(TyKind::Inter(xs), t.prov)
            }
            _ => t.clone(),
        }
    }

    fn copy_op_class(&mut self, from: VarId, to: VarId, inst_span: Option<Span>) {
        let existing: Vec<OpVar> = self.op_vars.iter().filter(|o| o.var == from).cloned().collect();
        for mut o in existing {
            o.var = to;
            if inst_span.is_some() {
                o.inst_span = inst_span;
            }
            self.op_vars.push(o);
        }
    }

    /// Instantiates a type generalized at `gen_level`: every variable above it is copied
    /// to `at_level`. `inst_span` is the use site, for operator diagnostics.
    pub fn instantiate(&mut self, t: &Ty, gen_level: u32, at_level: u32, inst_span: Span) -> Ty {
        let mut map = HashMap::new();
        self.freshen(t, gen_level, at_level, inst_span, &mut map)
    }

    fn freshen(&mut self, t: &Ty, gen_level: u32, at_level: u32, inst_span: Span, map: &mut HashMap<VarId, Ty>) -> Ty {
        if self.level_of(t) <= gen_level {
            return t.clone();
        }
        match &t.kind {
            TyKind::Var(v) => {
                let v = *v;
                if let Some(c) = map.get(&v) {
                    return c.clone();
                }
                let prov = self.vars[v.0 as usize].prov;
                let nv = self.fresh(at_level, prov);
                let TyKind::Var(nid) = nv.kind else { unreachable!() };
                map.insert(v, nv.clone());
                self.copy_op_class(v, nid, Some(inst_span));
                let lowers = self.vars[v.0 as usize].lower.clone();
                let uppers = self.vars[v.0 as usize].upper.clone();
                let lowers = lowers.iter().map(|b| self.freshen(b, gen_level, at_level, inst_span, map)).collect();
                let uppers = uppers.iter().map(|b| self.freshen(b, gen_level, at_level, inst_span, map)).collect();
                self.vars[nid.0 as usize].lower = lowers;
                self.vars[nid.0 as usize].upper = uppers;
                nv
            }
            TyKind::Fn(ps, r) => {
                let ps = ps.iter().map(|p| self.freshen(p, gen_level, at_level, inst_span, map)).collect();
                let r = self.freshen(r, gen_level, at_level, inst_span, map);
                mk(TyKind::Fn(ps, r), t.prov)
            }
            TyKind::Tuple(xs) => {
                let xs = xs.iter().map(|x| self.freshen(x, gen_level, at_level, inst_span, map)).collect();
                mk(TyKind::Tuple(xs), t.prov)
            }
            TyKind::Ctor(c, xs) => {
                let xs = xs.iter().map(|x| self.freshen(x, gen_level, at_level, inst_span, map)).collect();
                mk(TyKind::Ctor(c.clone(), xs), t.prov)
            }
            TyKind::Sum(n, xs) => {
                let xs = xs.iter().map(|x| self.freshen(x, gen_level, at_level, inst_span, map)).collect();
                mk(TyKind::Sum(n.clone(), xs), t.prov)
            }
            TyKind::Union(xs) => {
                let xs = xs.iter().map(|x| self.freshen(x, gen_level, at_level, inst_span, map)).collect();
                mk(TyKind::Union(xs), t.prov)
            }
            TyKind::Inter(xs) => {
                let xs = xs.iter().map(|x| self.freshen(x, gen_level, at_level, inst_span, map)).collect();
                mk(TyKind::Inter(xs), t.prov)
            }
            _ => t.clone(),
        }
    }

    /// The concrete heads that flow into `v` through lower bounds.
    pub fn lower_heads(&self, v: VarId) -> Vec<(String, Span)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        self.collect_lower_heads(v, &mut seen, &mut out);
        out
    }

    fn collect_lower_heads(&self, v: VarId, seen: &mut HashSet<VarId>, out: &mut Vec<(String, Span)>) {
        if !seen.insert(v) {
            return;
        }
        for b in &self.vars[v.0 as usize].lower {
            self.collect_ty_heads(b, seen, out);
        }
    }

    fn collect_ty_heads(&self, t: &Ty, seen: &mut HashSet<VarId>, out: &mut Vec<(String, Span)>) {
        match &t.kind {
            TyKind::Var(w) => self.collect_lower_heads(*w, seen, out),
            TyKind::Union(xs) => {
                for x in xs {
                    self.collect_ty_heads(x, seen, out);
                }
            }
            TyKind::Prim(p) => out.push((p.name().to_string(), t.prov)),
            TyKind::Sum(n, _) if &**n == "List" => out.push(("List".into(), t.prov)),
            TyKind::Ctor(c, _) if &**c == "Cons" || &**c == "Nil" => out.push(("List".into(), t.prov)),
            _ => {}
        }
    }

    // ---- Display ---------------------------------------------------------------------

    /// Renders a type as Milo source. `positive` is true for an output position (a value
    /// that flows out), where a variable shows what flows into it.
    pub fn display(&self, t: &Ty, positive: bool) -> String {
        let mut occ: HashMap<VarId, (bool, bool)> = HashMap::new();
        self.occurrences(t, positive, &mut occ, &mut HashSet::new());
        let both: HashSet<VarId> = occ.into_iter().filter(|(_, (p, n))| *p && *n).map(|(v, _)| v).collect();
        let mut names = BTreeMap::new();
        let mut visiting = HashSet::new();
        self.show(t, positive, &both, &mut names, &mut visiting, 0)
    }

    /// Records in which polarities each variable occurs, following bounds.
    fn occurrences(&self, t: &Ty, positive: bool, occ: &mut HashMap<VarId, (bool, bool)>, seen: &mut HashSet<(VarId, bool)>) {
        match &t.kind {
            TyKind::Var(v) => {
                let e = occ.entry(*v).or_insert((false, false));
                if positive { e.0 = true } else { e.1 = true }
                if !seen.insert((*v, positive)) {
                    return;
                }
                let st = &self.vars[v.0 as usize];
                let bounds = if positive { st.lower.clone() } else { st.upper.clone() };
                for b in &bounds {
                    self.occurrences(b, positive, occ, seen);
                }
            }
            TyKind::Fn(ps, r) => {
                for p in ps {
                    self.occurrences(p, !positive, occ, seen);
                }
                self.occurrences(r, positive, occ, seen);
            }
            TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) | TyKind::Inter(xs) => {
                for x in xs {
                    self.occurrences(x, positive, occ, seen);
                }
            }
            _ => {}
        }
    }

    fn var_name(names: &mut BTreeMap<VarId, String>, v: VarId) -> String {
        let n = names.len();
        names
            .entry(v)
            .or_insert_with(|| {
                let letter = (b'A' + (n % 26) as u8) as char;
                if n < 26 { format!("'{letter}") } else { format!("'{letter}{}", n / 26) }
            })
            .clone()
    }

    /// The members of a union (output position) or intersection (input position),
    /// flattened through variables and nested unions/intersections.
    fn flat_members(&self, t: &Ty, positive: bool, both: &HashSet<VarId>, visiting: &mut HashSet<VarId>, out: &mut Vec<Ty>) {
        match &t.kind {
            TyKind::Var(v) => {
                let v = *v;
                if visiting.contains(&v) {
                    out.push(t.clone());
                    return;
                }
                // A variable in both polarities links an input to an output: keep its name.
                if both.contains(&v) {
                    out.push(t.clone());
                }
                let (bounds, has_unknown): (Vec<Ty>, bool) = {
                    let st = &self.vars[v.0 as usize];
                    let b = if positive { &st.lower } else { &st.upper };
                    (
                        b.iter().filter(|b| !matches!(b.kind, TyKind::Unknown)).cloned().collect(),
                        b.iter().any(|b| matches!(b.kind, TyKind::Unknown)),
                    )
                };
                if has_unknown {
                    out.push(unknown());
                }
                // A variable seen on one side only, with nothing flowing through it, is
                // `Void` in an output and `Any` in an input: both vanish from the type.
                if bounds.is_empty() {
                    return;
                }
                visiting.insert(v);
                for b in &bounds {
                    self.flat_members(b, positive, both, visiting, out);
                }
                visiting.remove(&v);
            }
            TyKind::Union(xs) if positive => {
                for x in xs {
                    self.flat_members(x, positive, both, visiting, out);
                }
            }
            TyKind::Inter(xs) if !positive => {
                for x in xs {
                    self.flat_members(x, positive, both, visiting, out);
                }
            }
            _ => out.push(t.clone()),
        }
    }

    fn fold_into_sums(&self, members: &mut Vec<Ty>, both: &HashSet<VarId>) {
        let owners: Vec<Rc<str>> = {
            let mut o: Vec<Rc<str>> = Vec::new();
            for m in members.iter() {
                if let TyKind::Ctor(c, _) = &m.kind {
                    if let Some(n) = self.ctors.get(c).and_then(|i| i.owner.clone()) {
                        if !o.contains(&n) {
                            o.push(n);
                        }
                    }
                }
            }
            o
        };
        for n in owners {
            let Some(sum) = self.sums.get(&n) else { continue };
            let ctor_members: Vec<usize> = (0..members.len())
                .filter(|&i| matches!(&members[i].kind, TyKind::Ctor(c, _) if sum.variants.contains(c)))
                .collect();
            let sum_member = (0..members.len()).find(|&i| matches!(&members[i].kind, TyKind::Sum(k, _) if *k == n));
            // Read the sum's arguments off a constructor's payload (`Cons 'B (List 'B)`
            // gives `'B` for `List T`'s `T`).
            let mut targs: Vec<Option<Ty>> = vec![None; sum.n_params as usize];
            for &i in &ctor_members {
                let TyKind::Ctor(c, xs) = &members[i].kind else { continue };
                let info = &self.ctors[c];
                for (tmpl, actual) in info.payload.iter().zip(xs) {
                    if let TyKind::Param(p) = tmpl.kind {
                        targs[p as usize].get_or_insert_with(|| actual.clone());
                    }
                }
            }
            let covered_by_ctors = sum.variants.iter().all(|v| {
                ctor_members.iter().any(|&i| matches!(&members[i].kind, TyKind::Ctor(c, _) if c == v))
            });
            let foldable = match sum_member {
                Some(si) => {
                    let TyKind::Sum(_, xs) = &members[si].kind else { unreachable!() };
                    xs.iter().all(|x| self.is_empty_output(x, both))
                }
                None => covered_by_ctors,
            };
            if !foldable || targs.iter().any(Option::is_none) && sum.n_params > 0 {
                continue;
            }
            let prov = members[ctor_members[0]].prov;
            let args: Vec<Ty> = targs.into_iter().map(|t| t.unwrap()).collect();
            let mut remove: Vec<usize> = ctor_members.clone();
            remove.extend(sum_member);
            remove.sort_unstable();
            for i in remove.into_iter().rev() {
                members.remove(i);
            }
            members.push(mk(TyKind::Sum(n.clone(), args), prov));
        }
    }

    /// Whether `t`, in an output position, has no values (`Void`, or a variable nothing
    /// flows into).
    fn is_empty_output(&self, t: &Ty, both: &HashSet<VarId>) -> bool {
        match &t.kind {
            TyKind::Void => true,
            TyKind::Var(v) => !both.contains(v) && self.vars[v.0 as usize].lower.is_empty(),
            _ => false,
        }
    }

    fn show(
        &self,
        t: &Ty,
        positive: bool,
        both: &HashSet<VarId>,
        names: &mut BTreeMap<VarId, String>,
        visiting: &mut HashSet<VarId>,
        prec: u8,
    ) -> String {
        // prec: 0 = top or a comma-separated list, 1 = function parameter or union member,
        // 2 = constructor argument or tuple element
        let wrap = |s: String, needs: bool| if needs { format!("({s})") } else { s };
        match &t.kind {
            TyKind::Var(_) | TyKind::Union(_) | TyKind::Inter(_) => {
                let mut members = Vec::new();
                // A union in input position (or an intersection in output position) is
                // shown as written.
                match &t.kind {
                    TyKind::Union(xs) if !positive => flatten_written(xs, true, &mut members),
                    TyKind::Inter(xs) if positive => flatten_written(xs, false, &mut members),
                    _ => self.flat_members(t, positive, both, visiting, &mut members),
                }
                let is_union = match &t.kind {
                    TyKind::Union(_) => true,
                    TyKind::Inter(_) => false,
                    _ => positive,
                };
                if is_union && members.iter().any(|m| matches!(m.kind, TyKind::Any)) {
                    return "Any".into();
                }
                if !is_union {
                    members.retain(|m| !matches!(m.kind, TyKind::Any));
                }
                // Constructors of one sum fold back into it: `True | False` is `Bool`, and
                // `List Void | Cons 'B (List 'B)` (or `Nil | Cons …`) is `List 'B`.
                if is_union {
                    self.fold_into_sums(&mut members, both);
                }
                // `List Void | List 'B` is `List 'B`.
                if is_union {
                    let shells: Vec<usize> = (0..members.len())
                        .filter(|&i| {
                            let m = &members[i];
                            let (TyKind::Sum(n, xs) | TyKind::Ctor(n, xs)) = &m.kind else { return false };
                            !xs.is_empty()
                                && xs.iter().all(|x| self.is_empty_output(x, both))
                                && members.iter().enumerate().any(|(j, o)| {
                                    j != i && matches!(&o.kind, TyKind::Sum(k, _) | TyKind::Ctor(k, _) if k == n)
                                })
                        })
                        .collect();
                    for i in shells.into_iter().rev() {
                        members.remove(i);
                    }
                }
                let mut parts: Vec<String> = Vec::new();
                for m in &members {
                    let s = match &m.kind {
                        TyKind::Var(v) => Self::var_name(names, *v),
                        _ => self.show(m, positive, both, names, visiting, if members.len() == 1 { prec } else { 1 }),
                    };
                    if !parts.contains(&s) {
                        parts.push(s);
                    }
                }
                let mut parts = simplify_parts(parts, is_union);
                // Variable names first: `'A & Number`, `'A | Int`.
                parts.sort_by_key(|p| !p.starts_with('\''));
                match parts.len() {
                    0 => if is_union { "Void".into() } else { "Any".into() },
                    1 => parts.into_iter().next().unwrap(),
                    _ => wrap(parts.join(if is_union { " | " } else { " & " }), prec >= 1),
                }
            }
            TyKind::Prim(p) => p.name().to_string(),
            TyKind::AtomLit(a) => format!("${a}"),
            TyKind::Any => "Any".into(),
            TyKind::Void => "Void".into(),
            TyKind::Unknown => "?".into(),
            TyKind::Skolem(n, _) => format!("'{}", n.trim_start_matches('\'')),
            TyKind::Param(i) => format!("'P{i}"),
            TyKind::Fn(ps, r) => {
                let lhs = if ps.len() == 1 && !matches!(ps[0].kind, TyKind::Tuple(_) | TyKind::Fn(..)) {
                    self.show(&ps[0], !positive, both, names, visiting, 1)
                } else {
                    let params: Vec<String> = ps.iter().map(|p| self.show(p, !positive, both, names, visiting, 0)).collect();
                    format!("({})", params.join(", "))
                };
                let s = format!("{lhs} -> {}", self.show(r, positive, both, names, visiting, 0));
                wrap(s, prec >= 1)
            }
            TyKind::Tuple(xs) => {
                let parts: Vec<String> = xs.iter().map(|x| self.show(x, positive, both, names, visiting, 2)).collect();
                wrap(parts.join(" * "), prec >= 1)
            }
            TyKind::Ctor(c, xs) | TyKind::Sum(c, xs) => {
                if xs.is_empty() {
                    return c.to_string();
                }
                let parts: Vec<String> = xs.iter().map(|x| self.show(x, positive, both, names, visiting, 2)).collect();
                wrap(format!("{c} {}", parts.join(" ")), prec >= 2)
            }
        }
    }
}

/// Members of a written union (or intersection), with nested ones flattened.
fn flatten_written(xs: &[Ty], union: bool, out: &mut Vec<Ty>) {
    for x in xs {
        match (&x.kind, union) {
            (TyKind::Union(ys), true) | (TyKind::Inter(ys), false) => flatten_written(ys, union, out),
            _ => out.push(x.clone()),
        }
    }
}

/// Drops parts subsumed by others in simple cases (`Int | Number` is `Number`).
fn simplify_parts(parts: Vec<String>, positive: bool) -> Vec<String> {
    if positive && parts.iter().any(|p| p == "Number") {
        return parts.into_iter().filter(|p| p != "Int" && p != "Float").collect();
    }
    if !positive && parts.iter().any(|p| p == "Int" || p == "Float") {
        return parts.into_iter().filter(|p| p != "Number").collect();
    }
    parts
}
