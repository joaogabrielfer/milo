//! The types of expressions and names, for editors and `std.milo` (see DESIGN.md,
//! "The type table").
//!
//! The checker only notes each place and its type. Reading a type costs work, so it happens
//! when someone asks for it.

use crate::narrow::*;
use crate::solve::{Naming, Solver};
use crate::types::*;
use milo_syntax::{FileId, Names, Span};
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

/// A place in the source with a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeAt {
    pub span: Span,
    /// The type as Milo source. `?` marks what the checker doesn't know yet.
    pub ty: String,
}

/// A top-level binding, or a group of them that call each other: what its places need to
/// be read.
#[derive(Debug)]
pub(crate) struct Owner {
    /// The binding's type, which names the type variables of the places inside.
    pub ty: Ty,
    /// Variables whose values come from the function's callers.
    pub inputs: Rc<HashSet<VarId>>,
    /// Variables whose values come from the callers of a lambda inside, if it has any.
    pub lambda_inputs: Rc<HashSet<VarId>>,
}

/// A local generic function. Its type names the type variables of its own.
#[derive(Debug)]
pub(crate) struct Local {
    pub ty: Ty,
    /// The local function around it.
    pub parent: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) enum Noted {
    /// A type inside a top-level binding, by its index in `owners`, and inside a local
    /// function, by its index in `locals`.
    Inside { ty: Ty, owner: Option<usize>, local: Option<usize> },
    /// The type of a whole definition, which names its own variables.
    Whole(Ty),
    /// A top-level name.
    Global(String),
    Ctor(Rc<str>),
}

/// The type of every expression, parameter, pattern variable and definition of a file.
pub struct TypeTable {
    pub(crate) solver: Solver,
    pub(crate) notes: Vec<(Span, Noted)>,
    pub(crate) owners: Vec<Owner>,
    pub(crate) locals: Vec<Local>,
    pub(crate) globals: HashMap<String, Ty>,
    pub(crate) names: Names,
}

impl TypeTable {
    /// The type of the smallest place in `file` that contains the byte `offset`.
    pub fn at(&self, file: FileId, offset: u32) -> Option<TypeAt> {
        let mut best: Option<&(Span, Noted)> = None;
        for note in &self.notes {
            let (span, _) = note;
            if span.file == file && span.start <= offset && offset < span.end {
                // Later notes win a tie: a pipe is noted after the call it stands for.
                let smaller = best.is_none_or(|(b, _)| span.end - span.start <= b.end - b.start);
                if smaller {
                    best = Some(note);
                }
            }
        }
        best.map(|(span, noted)| TypeAt { span: *span, ty: self.names.show(&self.read(noted, &mut None), span.file) })
    }

    /// Every place in `file`, in source order, the outer ones first.
    pub fn all(&self, file: FileId) -> Vec<TypeAt> {
        let mut last: HashMap<Span, &Noted> = HashMap::default();
        for (span, noted) in &self.notes {
            if span.file == file && span.start < span.end {
                last.insert(*span, noted);
            }
        }
        let mut places: Vec<(Span, &Noted)> = last.into_iter().collect();
        places.sort_by_key(|(s, _)| (s.start, std::cmp::Reverse(s.end)));
        let mut names = None;
        places.into_iter().map(|(span, noted)| TypeAt { span, ty: self.names.show(&self.read(noted, &mut names), span.file) }).collect()
    }

    /// `names` keeps the names of the last owner, since the next place is often in it too.
    fn read(&self, noted: &Noted, names: &mut Option<(usize, Naming)>) -> String {
        match noted {
            Noted::Whole(t) => self.solver.display(t, true),
            Noted::Global(name) => match self.globals.get(name) {
                Some(t) => self.solver.display(t, true),
                None => "?".into(),
            },
            Noted::Ctor(c) => {
                let info = &self.solver.ctors[c];
                let args: Vec<Ty> = (0..info.n_params)
                    .map(|i| {
                        let name = char::from(b'A' + (i % 26) as u8).to_string();
                        mk(TyKind::Skolem(Rc::from(name), i), Span::dummy())
                    })
                    .collect();
                let payload: Vec<Ty> = info.payload.iter().map(|p| subst(p, &args)).collect();
                let result = mk(TyKind::Ctor(c.clone(), payload.clone()), Span::dummy());
                let t = if payload.is_empty() { result } else { mk(TyKind::Fn(payload, result), Span::dummy()) };
                self.solver.display(&t, true)
            }
            Noted::Inside { ty, owner, local } => {
                let naming = owner.map(|i| {
                    if names.as_ref().is_none_or(|(of, _)| *of != i) {
                        *names = Some((i, self.solver.naming(&self.owners[i].ty)));
                    }
                    names.as_ref().expect("it was just set").1.clone()
                });
                self.read_inside(ty, owner.map(|i| &self.owners[i]), naming.unwrap_or_default(), *local)
            }
        }
    }

    fn read_inside(&self, t: &Ty, owner: Option<&Owner>, mut naming: Naming, local: Option<usize>) -> String {
        let s = &self.solver;
        let none = Rc::default();
        let (inputs, lambda_inputs) = match owner {
            Some(o) => (&o.inputs, &o.lambda_inputs),
            None => (&none, &none),
        };
        // The outer functions name their variables first, so a name means one thing.
        let mut around: Vec<&Local> = std::iter::successors(local, |i| self.locals[*i].parent).map(|i| &self.locals[i]).collect();
        around.reverse();
        for f in around {
            s.add_names(&f.ty, &mut naming);
        }
        // The type may be that of a local generic function.
        naming.linked.extend(s.linked_vars(t));
        let mut view = View { s, inputs, lambda_inputs, naming: &mut naming, seen: Vec::new(), depth: 0, budget: 5_000 };
        // Of a parameter, say what it accepts: `'A & Number`, not just `'A`.
        if view.is_parameter(t) {
            return s.display_named(t, false, &mut naming);
        }
        let seen_from_inside = view.output(t, &[]);
        s.display_named(&seen_from_inside, true, &mut naming)
    }
}

/// Replaces the variables of a type by what is known about them, except for the ones that the
/// signature of the enclosing binding names.
///
/// A signature shows a parameter by what it accepts, and a result by what flows into it.
/// Inside the function, a parameter is also a value that expressions use, and nothing in the
/// function flows into it. So there its upper bounds say what it is.
struct View<'a> {
    s: &'a Solver,
    inputs: &'a HashSet<VarId>,
    lambda_inputs: &'a HashSet<VarId>,
    naming: &'a mut Naming,
    /// Variables being replaced, with how many constructors or functions were around them.
    seen: Vec<(VarId, bool, u32)>,
    depth: u32,
    budget: u32,
}

impl View<'_> {
    /// Whether `t` is a value from the callers that the signature has a name for.
    fn is_parameter(&self, t: &Ty) -> bool {
        let TyKind::Var(v) = t.kind else { return false };
        if !self.s.vars[v.0 as usize].lower.is_empty() {
            return false;
        }
        let mut chain = vec![v];
        let mut i = 0;
        while i < chain.len() {
            if self.naming.linked.contains(&chain[i]) {
                return true;
            }
            for u in &self.s.vars[chain[i].0 as usize].upper {
                match u.kind {
                    TyKind::Var(w) if !chain.contains(&w) => chain.push(w),
                    _ => {}
                }
            }
            i += 1;
        }
        false
    }

    fn made_inside(&self, v: VarId) -> bool {
        !self.inputs.contains(&v) && !self.s.vars[v.0 as usize].lower.is_empty()
    }

    /// Just the name of a variable, without what else flows into it.
    fn name(&mut self, v: VarId) -> Ty {
        let name = self.naming.name(v);
        mk(TyKind::Skolem(Rc::from(name), v.0), Span::dummy())
    }

    /// A type that values come out of. Only the ones that pass `ops` count.
    fn output(&mut self, t: &Ty, ops: &[FilterOp]) -> Ty {
        if self.budget == 0 {
            return unknown();
        }
        self.budget -= 1;
        match &t.kind {
            TyKind::Var(v) if self.naming.linked.contains(v) => {
                let t = if self.s.vars[v.0 as usize].lower.is_empty() { self.name(*v) } else { t.clone() };
                self.s.filter_all(&t, ops)
            }
            TyKind::Var(v) => {
                let lower = &self.s.vars[v.0 as usize].lower;
                let from_inside = self.made_inside(*v);
                self.guarded(*v, from_inside, |view| {
                    if from_inside {
                        return view.union(lower, ops, t.prov);
                    }
                    if lower.is_empty() && !view.inputs.contains(v) && !view.lambda_inputs.contains(v) {
                        return mk(TyKind::Void, t.prov);
                    }
                    let bound = view.bounds(*v, ops);
                    let bound = view.s.filter_all(&bound, ops);
                    // `'A` is only the callers' part of `if c then x else 1`.
                    if is_open(&bound) && !lower.is_empty() {
                        let rest = view.union(lower, ops, t.prov);
                        return view.join(vec![bound, rest], t.prov);
                    }
                    bound
                })
            }
            TyKind::Filter(b, own) => {
                let all: Vec<FilterOp> = own.iter().chain(ops).copied().collect();
                self.output(b, &all)
            }
            TyKind::Union(xs) => self.union(xs, ops, t.prov),
            _ => {
                let t = self.parts(t, true);
                self.s.filter_all(&t, ops)
            }
        }
    }

    /// A type that values go into.
    fn input(&mut self, t: &Ty) -> Ty {
        if self.budget == 0 {
            return unknown();
        }
        self.budget -= 1;
        match &t.kind {
            TyKind::Var(v) if self.naming.linked.contains(v) => self.name(*v),
            TyKind::Var(v) => self.guarded(*v, false, |view| view.bounds(*v, &[])),
            _ => self.parts(t, false),
        }
    }

    fn guarded(&mut self, v: VarId, from_inside: bool, f: impl FnOnce(&mut Self) -> Ty) -> Ty {
        if let Some((.., depth)) = self.seen.iter().find(|(w, side, _)| (*w, *side) == (v, from_inside)) {
            // `'A` that contains itself directly adds nothing: a recursive call returns what
            // the function returns. Inside a constructor, it is a recursive type.
            return match (*depth == self.depth, from_inside) {
                (true, true) => mk(TyKind::Void, Span::dummy()),
                (true, false) => mk(TyKind::Any, Span::dummy()),
                (false, _) => unknown(),
            };
        }
        self.seen.push((v, from_inside, self.depth));
        let t = f(self);
        self.seen.pop();
        t
    }

    /// What the upper bounds of `v` say about its values that pass `ops`.
    fn bounds(&mut self, v: VarId, ops: &[FilterOp]) -> Ty {
        let mut acc = mk(TyKind::Any, Span::dummy());
        for u in &self.s.vars[v.0 as usize].upper {
            let bound = match &u.kind {
                TyKind::Var(w) if self.naming.linked.contains(w) => return self.name(*w),
                TyKind::Var(w) => self.guarded(*w, false, |view| view.bounds(*w, ops)),
                // Holds only for the values that pass its filters.
                TyKind::When(r, when) if when.iter().all(|o| ops.contains(o)) => self.input(r),
                TyKind::When(..) => continue,
                _ => self.input(u),
            };
            acc = match (&acc.kind, &bound.kind) {
                (_, TyKind::Skolem(..)) => bound,
                (TyKind::Skolem(..), _) => acc,
                (TyKind::Any | TyKind::Unknown, _) => bound,
                (_, TyKind::Any | TyKind::Unknown) => acc,
                _ if is_open(&acc) || is_open(&bound) => mk(TyKind::Inter(vec![acc, bound]), Span::dummy()),
                _ => self.s.within(&acc, &self.s.test_set(&bound, true)),
            };
        }
        acc
    }

    fn union(&mut self, xs: &[Ty], ops: &[FilterOp], prov: Span) -> Ty {
        let xs = xs.iter().map(|x| self.output(x, ops)).collect();
        self.join(xs, prov)
    }

    fn join(&self, xs: Vec<Ty>, prov: Span) -> Ty {
        let mut out: Vec<Ty> = Vec::new();
        for x in xs {
            let members = match &x.kind {
                TyKind::Union(ys) => ys.clone(),
                _ => vec![x],
            };
            for m in members {
                if !is_void(&m) && !out.iter().any(|o| Rc::ptr_eq(o, &m) || self.s.is_sub(&m, o)) {
                    out.push(m);
                }
            }
        }
        match out.len() {
            0 => mk(TyKind::Void, prov),
            1 => out.remove(0),
            _ => mk(TyKind::Union(out), prov),
        }
    }

    fn parts(&mut self, t: &Ty, output: bool) -> Ty {
        let now = self.s.applied_now(t);
        let t = now.as_ref().unwrap_or(t);
        self.depth += 1;
        let mut all = |xs: &[Ty], output: bool| -> Vec<Ty> {
            xs.iter().map(|x| if output { self.output(x, &[]) } else { self.input(x) }).collect()
        };
        let kind = match &t.kind {
            TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), all(xs, output)),
            TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), all(xs, output)),
            TyKind::Tuple(xs) => TyKind::Tuple(all(xs, output)),
            TyKind::Union(xs) => TyKind::Union(all(xs, output)),
            TyKind::Module(r) => TyKind::Module(r.with_types(|x| all(std::slice::from_ref(x), output).remove(0))),
            TyKind::Fn(ps, r) => {
                let ps = all(ps, !output);
                let r = all(std::slice::from_ref(r), output).remove(0);
                TyKind::Fn(ps, r)
            }
            TyKind::Applied(h, xs) => {
                let h = match h.kind {
                    TyKind::Var(v) if self.naming.linked.contains(&v) => self.name(v),
                    _ => h.clone(),
                };
                TyKind::Applied(h, xs.iter().map(|x| if output { self.output(x, &[]) } else { self.input(x) }).collect())
            }
            TyKind::Needs(ns, r) => {
                let ns = ns.iter().map(|n| n.map(&mut |x, input| all(std::slice::from_ref(x), output != input).remove(0))).collect();
                let r = all(std::slice::from_ref(r), output).remove(0);
                TyKind::Needs(ns, r)
            }
            _ => {
                self.depth -= 1;
                return t.clone();
            }
        };
        self.depth -= 1;
        mk(kind, t.prov)
    }
}
