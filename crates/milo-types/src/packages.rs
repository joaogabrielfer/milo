//! Abstract types and the modules that hide them (slice 4.3; see DESIGN.md, "Abstract types").
//!
//! `Exists` is the type of a module that hides some of its types. Whoever has such a value
//! *opens* it: each hidden type becomes an `Abstract` type that is equal only to itself. Outside
//! the function that opened it, nobody can say that type any more, so the module is packed again
//! and other uses of the type are widened. Levels do that, the way they do it for variables: an
//! abstract type has the level of the function body that opened it, and `extrude` hides it from
//! anything below.

use crate::solve::{Mismatch, MismatchKind, Solver};
use crate::types::*;
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

/// What `open` and `extrude` keep about abstract types.
#[derive(Default)]
pub struct Packages {
    /// Whether the program has any type with abstract members. Most have none, and then nothing
    /// here costs anything.
    pub used: bool,
    /// The function body that each opened type belongs to. The ones inside an `Exists` aren't here.
    pub levels: HashMap<u32, u32>,
    /// How they are shown: `counter.Counter`.
    pub names: HashMap<u32, String>,
    /// What the types of sealed modules are, which only says whether they carry effects.
    pub behind: HashMap<u32, TypeMember>,
    /// Abstract types that something outside their function would have to be, since the last look.
    pub escaped: Vec<Ty>,
    /// `Exists` types with their hidden types filled in, so a recursive type gives the same
    /// nodes each time.
    instances: HashMap<(usize, Vec<usize>), Instance>,
}

/// An `Exists`, the types that fill it in, and the result. The first two are kept so that their
/// addresses aren't used again.
type Instance = (Ty, Vec<Ty>, Ty);

/// Replaces the abstract types `ids` by types, which get their arguments.
type Known<'a> = &'a [(u32, TypeMember)];

/// The type that `m` hides, if it hides one.
pub fn defines(m: &TypeMember) -> Option<u32> {
    let TyKind::Abstract(_, id, args) = &m.ty.kind else { return None };
    let own = args.len() == m.params.len()
        && args.iter().zip(m.params.iter()).all(|(a, p)| matches!(a.kind, TyKind::Skolem(_, id) if id == *p));
    own.then_some(*id)
}

fn mentions(t: &Ty, which: &dyn Fn(u32) -> bool) -> bool {
    t.has(Has::ABSTRACT)
        && (matches!(&t.kind, TyKind::Abstract(_, id, _) if which(*id)) || parts(t).into_iter().any(|(x, _)| mentions(x, which)))
}

/// What is left of a type that can't be said: a value of any type, or no value at all where one
/// has to be given.
fn top(positive: bool, t: &Ty) -> Ty {
    let any = if let Holds::Promised = t.holds { TyKind::Pure } else { TyKind::Any };
    mk(if positive { any } else { TyKind::Void }, t.prov)
}

impl Solver {
    pub fn fresh_abstract(&mut self, name: &Rc<str>, params: &[u32], prov: milo_syntax::Span) -> (u32, TypeMember) {
        let TyKind::Skolem(_, id) = self.skolem(name, prov).kind else { unreachable!() };
        let args = params.iter().enumerate().map(|(i, p)| mk(TyKind::Skolem(Rc::from(format!("^{}", param_letter(i))), *p), prov)).collect();
        let ty = mk(TyKind::Abstract(name.clone(), id, args), prov);
        (id, TypeMember { name: name.clone(), params: params.into(), ty, prov })
    }

    /// How an abstract type is shown.
    pub fn abstract_name(&self, id: u32, name: &Rc<str>) -> String {
        self.packages.names.get(&id).cloned().unwrap_or_else(|| name.to_string())
    }

    fn is_deep(&self, id: u32, level: u32) -> bool {
        self.packages.levels.get(&id).is_some_and(|l| *l > level)
    }

    /// Fills in abstract types. A part without them stays the same node.
    pub fn fill(&self, t: &Ty, known: Known<'_>) -> Ty {
        if known.is_empty() || !mentions(t, &|id| known.iter().any(|(k, _)| *k == id)) {
            return t.clone();
        }
        match &t.kind {
            TyKind::Abstract(_, id, args) => {
                let args: Vec<Ty> = args.iter().map(|a| self.fill(a, known)).collect();
                match known.iter().find(|(k, _)| k == id) {
                    Some((_, m)) => promised_like(t, &m.apply(&args)),
                    None => map_parts(t, &mut |x, _| self.fill(x, known)),
                }
            }
            TyKind::Filter(b, ops) => self.filter_all(&self.fill(b, known), ops),
            TyKind::When(b, ops) => self.when(&self.fill(b, known), ops),
            _ => map_parts(t, &mut |x, _| self.fill(x, known)),
        }
    }

    /// The hidden types of an `Exists`, as members of the module that has them.
    pub fn hidden_members(t: &Ty) -> Vec<(u32, TypeMember)> {
        let (TyKind::Exists(ids, _), Some(r)) = (&t.kind, record(t)) else { return Vec::new() };
        let of = |id: &u32| r.types.iter().find(|m| defines(m) == Some(*id)).map(|m| (*id, m.clone()));
        ids.iter().filter_map(of).collect()
    }

    /// The module that `t` (an `Exists`) is if its hidden types are the ones in `from`.
    pub fn instantiate_hidden(&self, t: &Ty, from: &Record) -> Result<Ty, MismatchKind> {
        let TyKind::Exists(_, body) = &t.kind else { return Ok(t.clone()) };
        let mut known = Vec::new();
        for (id, m) in Self::hidden_members(t) {
            let Some(has) = from.get_type(&m.name) else { return Err(MismatchKind::MissingType(m.name)) };
            if has.params.len() != m.params.len() {
                return Err(MismatchKind::TypeMember(m.name));
            }
            known.push((id, has.clone()));
        }
        Ok(self.fill(body, &known))
    }

    /// `instantiate_hidden`, with the same nodes for the same types.
    fn instance(&mut self, t: &Ty, from: &Record) -> Result<Ty, MismatchKind> {
        if !matches!(t.kind, TyKind::Exists(..)) {
            return Ok(t.clone());
        }
        let used: Vec<Ty> =
            Self::hidden_members(t).iter().filter_map(|(_, m)| from.get_type(&m.name)).map(|m| m.ty.clone()).collect();
        let key = (Rc::as_ptr(t) as usize, used.iter().map(|x| Rc::as_ptr(x) as usize).collect::<Vec<_>>());
        if let Some((_, _, found)) = self.packages.instances.get(&key) {
            return Ok(found.clone());
        }
        let found = self.instantiate_hidden(t, from)?;
        self.packages.instances.insert(key, (t.clone(), used, found.clone()));
        Ok(found)
    }

    /// `t` without the abstract types that `gone` picks: as a value it is an `Any` there, and
    /// nothing can be given where one is needed. Variables are left alone.
    pub fn widen(&self, t: &Ty, positive: bool, gone: &dyn Fn(u32) -> bool) -> Ty {
        if !mentions(t, gone) {
            return t.clone();
        }
        match &t.kind {
            TyKind::Abstract(_, id, _) if gone(*id) => top(positive, t),
            // Its arguments are compared for equality.
            TyKind::Abstract(..) => top(positive, t),
            TyKind::Sum(n, args) => {
                let mut out = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    out.push(match self.sum_variance(n, i) {
                        Variance::Covariant => self.widen(a, positive, gone),
                        Variance::Contravariant => self.widen(a, !positive, gone),
                        Variance::Invariant if mentions(a, gone) => return top(positive, t),
                        Variance::Invariant => a.clone(),
                    });
                }
                mk_holding(TyKind::Sum(n.clone(), out), t.prov, t.holds.clone())
            }
            TyKind::Module(r) => {
                let fields = r.with_types(|x| self.widen(x, positive, gone));
                let types = r.types.iter().filter(|m| !mentions(&m.ty, gone)).cloned().collect();
                mk(TyKind::Module(Record { types, ..fields }), t.prov)
            }
            TyKind::Filter(b, ops) => self.filter_all(&self.widen(b, positive, gone), ops),
            TyKind::When(b, ops) => self.when(&self.widen(b, positive, gone), ops),
            _ => map_parts(t, &mut |x, input| self.widen(x, positive != input, gone)),
        }
    }

    /// Widens the parts of `has` that flow into a variable of `want`, which can outlive the
    /// module. In `get: 'T -> Value` that is only the `'T`, and `Value` can stay.
    fn widen_into(&self, has: &Ty, want: &Ty, positive: bool, gone: &dyn Fn(u32) -> bool) -> Ty {
        if !want.has(Has::VAR) || !mentions(has, gone) {
            return has.clone();
        }
        let go = |x: &Ty, y: &Ty, p: bool| self.widen_into(x, y, p, gone);
        let all = |xs: &[Ty], ys: &[Ty], p: bool| xs.iter().zip(ys).map(|(x, y)| go(x, y, p)).collect::<Vec<_>>();
        let kind = match (&has.kind, &want.kind) {
            (TyKind::Fn(ps, r), TyKind::Fn(qs, s)) if ps.len() == qs.len() => TyKind::Fn(all(ps, qs, !positive), go(r, s, positive)),
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => TyKind::Tuple(all(xs, ys, positive)),
            (TyKind::Ctor(c, xs), TyKind::Ctor(d, ys)) if c == d && xs.len() == ys.len() => TyKind::Ctor(c.clone(), all(xs, ys, positive)),
            (TyKind::Sum(n, xs), TyKind::Sum(m, ys))
                if n == m && xs.len() == ys.len() && (0..xs.len()).all(|i| self.sum_variance(n, i) == Variance::Covariant) =>
            {
                TyKind::Sum(n.clone(), all(xs, ys, positive))
            }
            _ => return self.widen(has, positive, gone),
        };
        mk_holding(kind, has.prov, has.holds.clone())
    }

    /// `lhs <: rhs` for two modules.
    pub fn constrain_modules(&mut self, lhs: &Ty, rhs: &Ty) -> Result<(), Mismatch> {
        let a = record(lhs).expect("both are modules").clone();
        let wanted = self.instance(rhs, &a).map_err(|kind| Self::failed(lhs, rhs, kind))?;
        let b = record(&wanted).expect("both are modules").clone();
        if let Some(kind) = Self::field_problem(&a, &b) {
            return Err(Self::failed(lhs, rhs, kind));
        }
        let hidden: Vec<u32> = if let TyKind::Exists(ids, _) = &lhs.kind { ids.to_vec() } else { Vec::new() };
        for want in &b.fields {
            let Some(has) = a.get(&want.name) else { continue };
            // A variable can outlive this module, so it can't have its types.
            let ty = self.widen_into(&has.ty, &want.ty, true, &|id| hidden.contains(&id));
            self.constrain(&ty, &want.ty).map_err(|mut e| {
                e.path.insert(0, want.name.clone());
                e
            })?;
        }
        for want in &b.types {
            let Some(has) = a.get_type(&want.name) else {
                return Err(Self::failed(lhs, rhs, MismatchKind::MissingType(want.name.clone())));
            };
            self.constrain_equal(has, want).map_err(|_| Self::failed(&has.ty, &want.ty, MismatchKind::TypeMember(want.name.clone())))?;
        }
        Ok(())
    }

    /// Two type members are the same type.
    pub fn constrain_equal(&mut self, a: &TypeMember, b: &TypeMember) -> Result<(), Mismatch> {
        if a.params.len() != b.params.len() {
            return Err(Self::failed(&a.ty, &b.ty, MismatchKind::Types));
        }
        let (x, y) = Self::aligned(a, b);
        self.constrain(&x, &y)?;
        self.constrain(&y, &x)
    }

    /// The types of two members, with the same parameters.
    fn aligned(a: &TypeMember, b: &TypeMember) -> (Ty, Ty) {
        let params: Vec<Ty> = a.params.iter().map(|p| mk(TyKind::Skolem(Rc::from("^P"), *p), a.prov)).collect();
        (a.ty.clone(), b.apply(&params))
    }

    /// The type members and hidden types of `sub`. The caller compares the fields with the
    /// record that this returns.
    pub fn sub_types(&self, a: &Record, b: &Ty, go: &dyn Fn(&Ty, &Ty) -> bool) -> Option<Record> {
        let wanted = self.instantiate_hidden(b, a).ok()?;
        let b = record(&wanted)?.clone();
        let same = b.types.iter().all(|want| {
            a.get_type(&want.name).is_some_and(|has| {
                let (x, y) = Self::aligned(has, want);
                has.params.len() == want.params.len() && go(&x, &y) && go(&y, &x)
            })
        });
        same.then_some(b)
    }

    /// What a function that is used as `t` is called with.
    pub fn given_to(&self, t: &Ty) -> Vec<Vec<Ty>> {
        fn go(s: &Solver, t: &Ty, seen: &mut Vec<VarId>, out: &mut Vec<Vec<Ty>>) {
            match &t.kind {
                TyKind::Fn(ps, _) => out.push(ps.clone()),
                TyKind::Needs(_, r) => go(s, r, seen, out),
                TyKind::Var(v) if !seen.contains(v) => {
                    seen.push(*v);
                    s.vars[v.0 as usize].upper.iter().for_each(|u| go(s, u, seen, out));
                }
                TyKind::Sum(..) => {
                    if let Some(u) = s.unfold(t) {
                        go(s, &u, seen, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        go(self, t, &mut Vec::new(), &mut out);
        out
    }

    // ---- Leaving a function --------------------------------------------------------------

    /// `extrude` for a type with abstract types of an inner level. `None` if it has none.
    pub fn extrude_abstract(&mut self, t: &Ty, positive: bool, level: u32, seen: &mut HashMap<(VarId, bool), Ty>) -> Option<Ty> {
        if !self.packages.used {
            return None;
        }
        match &t.kind {
            TyKind::Abstract(_, id, _) if self.is_deep(*id, level) => {
                if !positive {
                    self.packages.escaped.push(t.clone());
                    return Some(unknown());
                }
                Some(top(positive, t))
            }
            TyKind::Abstract(_, _, args) | TyKind::Sum(_, args) if args.iter().any(|a| mentions(a, &|id| self.is_deep(id, level))) => {
                let widened = self.widen(t, positive, &|id| self.is_deep(id, level));
                if !positive {
                    self.packages.escaped.push(t.clone());
                    return Some(unknown());
                }
                Some(self.extrude(&widened, positive, level, seen))
            }
            TyKind::Module(r) => {
                // A type of the module is that type on both sides, so there can't be a copy of it
                // that is more, or less.
                r.types.iter().filter(|m| m.ty.has(Has::VAR)).for_each(|m| self.lower_level(&m.ty, level));
                let own: Vec<(u32, Rc<str>)> =
                    r.types.iter().filter_map(|m| Some((defines(m)?, m.name.clone()))).filter(|(id, _)| self.is_deep(*id, level)).collect();
                if own.is_empty() || !positive {
                    let mut fields = r.with_types(|x| self.extrude(x, positive, level, seen));
                    fields.types.retain(|m| !mentions(&m.ty, &|id| self.is_deep(id, level)));
                    return Some(mk(TyKind::Module(fields), t.prov));
                }
                Some(self.pack(t, r, own, level, seen))
            }
            _ => None,
        }
    }

    /// `t` (a module) with its hidden types `own` packed again.
    pub fn repacked(&mut self, t: &Ty, own: Vec<(u32, Rc<str>)>, level: u32) -> Ty {
        let r = record(t).expect("a module").clone();
        self.pack(t, &r, own, level, &mut HashMap::default())
    }

    /// Packs a module that defines abstract types of an inner level.
    fn pack(&mut self, t: &Ty, r: &Record, own: Vec<(u32, Rc<str>)>, level: u32, seen: &mut HashMap<(VarId, bool), Ty>) -> Ty {
        let mut known: Vec<(u32, TypeMember)> = Vec::new();
        for (id, name) in own {
            // `{ A :: w.State; B :: w.State }` has one hidden type.
            if known.iter().all(|(k, _)| *k != id) {
                let m = r.get_type(&name).expect("it is one of them").clone();
                known.push((id, self.fresh_abstract(&name, &m.params, m.prov).1));
            }
        }
        let ids: Vec<u32> = known.iter().filter_map(|(_, m)| defines(m)).collect();
        let given = self.input_vars(t);
        let mut p = Packing { known: &known, level, seen, given, open: Vec::new() };
        let fields = r.with_types(|x| self.repack(x, true, &mut p));
        let kept = r.types.iter().filter_map(|m| {
            let ty = self.fill(&m.ty, &known);
            (!mentions(&ty, &|id| self.is_deep(id, level))).then(|| TypeMember { ty, ..m.clone() })
        });
        let types = kept.collect();
        mk(TyKind::Exists(ids.into(), mk(TyKind::Module(Record { types, ..fields }), t.prov)), t.prov)
    }

    fn repack(&mut self, t: &Ty, positive: bool, p: &mut Packing<'_>) -> Ty {
        match &t.kind {
            TyKind::Var(v) => {
                let known = p.known;
                if !self.reaches(*v, &|id| known.iter().any(|(k, _)| *k == id), &mut Vec::new()) {
                    return self.extrude(t, positive, p.level, p.seen);
                }
                self.solved(*v, positive, p)
            }
            TyKind::Filter(b, ops) => {
                let b = self.repack(b, positive, p);
                self.filter_all(&b, ops)
            }
            TyKind::When(b, ops) => {
                let b = self.repack(b, positive, p);
                self.when(&b, ops)
            }
            TyKind::Abstract(_, id, _) if p.known.iter().any(|(k, _)| k == id) => self.fill(t, p.known),
            TyKind::Abstract(_, id, _) if self.is_deep(*id, p.level) => top(positive, t),
            _ => {
                let kept = map_parts(t, &mut |x, input| self.repack(x, positive != input, p));
                let level = p.level;
                self.widen(&kept, positive, &|id| self.is_deep(id, level))
            }
        }
    }

    fn reaches(&self, v: VarId, which: &dyn Fn(u32) -> bool, seen: &mut Vec<VarId>) -> bool {
        fn inner(s: &Solver, t: &Ty, which: &dyn Fn(u32) -> bool, seen: &mut Vec<VarId>) -> bool {
            match &t.kind {
                TyKind::Var(v) => s.reaches(*v, which, seen),
                TyKind::Abstract(_, id, _) if which(*id) => true,
                _ => parts(t).into_iter().any(|(x, _)| inner(s, x, which, seen)),
            }
        }
        if seen.contains(&v) {
            return false;
        }
        seen.push(v);
        let st = &self.vars[v.0 as usize];
        st.lower.iter().chain(&st.upper).any(|b| inner(self, b, which, seen))
    }

    /// A variable by its bounds. The types in them get other names in the packed module, so it
    /// can't stay a variable. What its users give it also comes out of it.
    fn solved(&mut self, v: VarId, positive: bool, p: &mut Packing<'_>) -> Ty {
        let prov = self.vars[v.0 as usize].prov;
        let any = |positive| mk(if positive { TyKind::Any } else { TyKind::Void }, prov);
        if p.open.contains(&(v, positive)) {
            return any(positive);
        }
        p.open.push((v, positive));
        let st = &self.vars[v.0 as usize];
        let (lower, upper) = (st.lower.clone(), st.upper.clone());
        let out = if positive {
            let mut from = lower;
            if p.given.contains(&v) {
                let plain: Vec<Ty> = upper.into_iter().filter(|b| !matches!(b.kind, TyKind::Var(_) | TyKind::When(..))).collect();
                if plain.is_empty() {
                    p.open.pop();
                    return any(true);
                }
                from.extend(plain);
            }
            let xs: Vec<Ty> = from.iter().map(|b| self.repack(b, true, p)).collect();
            match xs.len() {
                0 => any(true),
                1 => xs[0].clone(),
                _ => mk(TyKind::Union(xs), prov),
            }
        } else {
            let plain = |b: &&Ty| !matches!(b.kind, TyKind::Var(_));
            let xs: Vec<Ty> = upper.iter().filter(plain).map(|b| self.repack(b, false, p)).collect();
            match xs.len() {
                0 => any(true),
                1 => xs[0].clone(),
                _ => mk(TyKind::Inter(xs), prov),
            }
        };
        p.open.pop();
        out
    }
}

struct Packing<'a> {
    known: Known<'a>,
    level: u32,
    seen: &'a mut HashMap<(VarId, bool), Ty>,
    /// The variables that the module's users give values to.
    given: HashSet<VarId>,
    /// The variables being solved.
    open: Vec<(VarId, bool)>,
}
