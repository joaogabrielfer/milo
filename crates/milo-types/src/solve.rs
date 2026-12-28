//! The constraint solver: `constrain(a, b)` records `a <: b` (Simple-sub, extended with
//! primitives, constructors, sums, unions and intersections).

use crate::narrow::*;
use crate::packages::{defines, Packages};
use crate::pure::Contents;
use crate::types::*;
use milo_syntax::{Span, IMPLICIT};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

/// A type longer than this is cut when it is shown. Nobody reads that far, and it could have more
/// parts than there is memory for.
const MAX_SHOWN: usize = 500;

#[derive(Debug, Clone)]
pub struct VarState {
    pub lower: Vec<Ty>,
    pub upper: Vec<Ty>,
    pub level: u32,
    pub prov: Span,
    /// Its place in `Solver::op_vars`, if it is an operator's.
    pub op: Option<u32>,
}

/// What kind of operator variable this is (see DESIGN.md, "Operators before implicits").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpClass {
    /// `+ - * / %` and unary `-`: `Int` or `Float`, never both.
    Numeric,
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
    /// The operator that this variable passes its values on to, if it is only there to be at
    /// the level of an outer function's input. That one has all the operands.
    pub inside: Option<VarId>,
}

#[derive(Debug, Clone)]
pub enum MismatchKind {
    Types,
    Arity { expected: usize, found: usize },
    /// A module without a field that is needed.
    MissingField(Rc<str>),
    /// A field that may be absent (`port?: Int`) where it is needed.
    OptionalField(Rc<str>),
    /// A module whose type doesn't say whether it has an optional field.
    HiddenField(Rc<str>),
    /// A module without a type that is needed.
    MissingType(Rc<str>),
    /// Something that carries effects, or may, where a pure value is needed: what captures it,
    /// the outermost first.
    Impure(Vec<Capture>),
    /// A type in a module that isn't the one that is needed.
    TypeMember(Rc<str>),
}

/// A failed `found <: expected`, at the innermost point where it failed.
#[derive(Debug, Clone)]
pub struct Mismatch {
    pub found: Ty,
    pub expected: Ty,
    pub kind: MismatchKind,
    /// The fields that lead to the failure, the outermost first.
    pub path: Vec<Rc<str>>,
}

/// A place to go back to, from `Solver::save`.
pub struct Saved {
    vars: usize,
    op_vars: usize,
    grown: usize,
    changes: usize,
}

/// Something that `Solver::restore` undoes. Variables only ever get more bounds, except for new
/// ones, which go away as a whole.
enum Change {
    Lower(VarId),
    Upper(VarId),
    /// The level that it had.
    Level(VarId, u32),
    Cached((usize, usize)),
}

/// The upper bounds that variables got after they were made, in order: which variable, and the
/// place of the bound, or `PURE` if it flows somewhere as a `Pure 'T`. Something that follows values forward only has to look at the new ones.
pub struct Grown {
    pub vars: Vec<(VarId, usize)>,
    /// How short `vars` was since each reader last read it, because of `restore`.
    pub shortest: [usize; 2],
}

impl Default for Grown {
    fn default() -> Self {
        Self { vars: Vec::new(), shortest: [usize::MAX; 2] }
    }
}

impl Grown {
    pub const PURE: usize = usize::MAX;

    fn undo(&mut self, to: usize) {
        self.vars.truncate(to);
        self.shortest = self.shortest.map(|n| n.min(to));
    }
}

/// See `Solver::shared_bounds`.
#[derive(Default, Clone)]
pub struct SharedBounds {
    /// Bounds of the values that the shown type's inputs put in the variable.
    pub named: Vec<Ty>,
    /// The ones that everything else in the variable satisfies too.
    pub all: Vec<Ty>,
}

/// How the variables of a displayed type are named, to show another type the same way.
#[derive(Default, Clone)]
pub struct Naming {
    /// The variables that have a name.
    pub linked: HashSet<VarId>,
    /// Variables that use another one's name.
    same: HashMap<VarId, VarId>,
    names: Names,
    bounds: HashMap<VarId, SharedBounds>,
}

type Names = BTreeMap<VarId, String>;

impl Naming {
    pub fn name(&mut self, v: VarId) -> String {
        let v = self.same.get(&v).copied().unwrap_or(v);
        new_name(&mut self.names, v)
    }
}

/// What `Solver::flat_members` has been through. Every variable is looked into once, or the
/// work would grow with the number of paths between the variables.
#[derive(Default)]
struct Flattened {
    /// The variables around the current one.
    path: Vec<VarId>,
    /// The filters that each variable was looked at through.
    seen: HashMap<VarId, Vec<Vec<FilterOp>>>,
}

impl Flattened {
    /// Whether looking at `v` through these filters can find something new. It can't if it was
    /// looked at through some of them.
    fn enter(&mut self, v: VarId, ops: &[FilterOp]) -> bool {
        let before = self.seen.entry(v).or_default();
        if before.iter().any(|b| b.iter().all(|o| ops.contains(o))) {
            return false;
        }
        before.push(ops.to_vec());
        true
    }
}

pub struct Solver {
    pub vars: Vec<VarState>,
    pub ctors: HashMap<Rc<str>, CtorInfo>,
    pub sums: HashMap<Rc<str>, SumInfo>,
    pub op_vars: Vec<OpVar>,
    pub grown: Grown,
    /// What changed since the first of the open `save`s, and how many are open.
    changes: Vec<Change>,
    saves: u32,
    /// Constraints already processed (keeps the pair alive so the pointers stay unique).
    cache: HashMap<(usize, usize), (Ty, Ty)>,
    /// Memoized sum expansions, so a recursive type (`List Int` inside `Cons`) expands
    /// to the same nodes every time and the cache above can see the cycle.
    expansions: RefCell<HashMap<(Rc<str>, Vec<usize>), (Vec<Ty>, Ty)>>,
    pub narrow: RefCell<NarrowTables>,
    /// Variables being displayed, to cut recursive types short.
    showing: RefCell<Vec<(VarId, bool)>>,
    /// How many more types to write. What is left of a type that is too long is a `…`.
    to_show: Cell<usize>,
    /// Bounds shared by a variable's input occurrences in the type being displayed.
    pub display_bounds: RefCell<HashMap<VarId, SharedBounds>>,
    /// Variables that are displayed under another one's name (see `simplify.rs`).
    same_name: RefCell<HashMap<VarId, VarId>>,
    /// How many trial renderings are nested.
    trials: Cell<u32>,
    next_skolem: u32,
    /// The level of the code being checked. Each generic definition is one level deeper.
    pub level: u32,
    /// Skolems that are never an `Err` (`'A` in `Fallible 'A 'E`).
    pub non_errors: HashSet<u32>,
    pub packages: Packages,
    /// What the types with a declaration have in them.
    pub contents: HashMap<Rc<str>, Contents>,
    /// The `Pure Any` that everything is compared with, so that questions about it repeat.
    pub all_pure: Ty,
    /// The variables that `Pure 'T` flows into, for `'T`. Some may not be true anymore.
    pub pure_into: HashMap<VarId, Vec<VarId>>,
    /// Variables that a trial must not learn anything new about (see `infer/implicits.rs`).
    pub frozen: HashSet<VarId>,
    /// The abstract types of the modules being displayed, which need no path.
    shown_inside: RefCell<Vec<u32>>,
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
    Needs(usize),
    Skolem(u32),
    Abstract(u32),
    Module,
    Other,
}

impl Solver {
    pub fn new() -> Self {
        Self {
            vars: Vec::new(),
            ctors: HashMap::default(),
            sums: HashMap::default(),
            op_vars: Vec::new(),
            grown: Grown::default(),
            changes: Vec::new(),
            saves: 0,
            cache: HashMap::default(),
            expansions: RefCell::default(),
            narrow: RefCell::default(),
            showing: RefCell::default(),
            to_show: Cell::new(0),
            display_bounds: RefCell::default(),
            same_name: RefCell::default(),
            trials: Cell::new(0),
            next_skolem: 0,
            level: 0,
            non_errors: HashSet::default(),
            packages: Packages::default(),
            contents: HashMap::default(),
            all_pure: mk(TyKind::Pure, Span::dummy()),
            pure_into: HashMap::default(),
            frozen: HashSet::default(),
            shown_inside: RefCell::default(),
        }
    }

    pub fn fresh(&mut self, level: u32, prov: Span) -> Ty {
        let id = VarId(self.vars.len() as u32);
        self.vars.push(VarState {
            lower: Vec::new(),
            upper: Vec::new(),
            level,
            prov,
            op: None,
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
        self.mark_op(&v, OpVar { var: VarId(0), class, op_span: span, op, inst_span: None, inside: None });
        v
    }

    /// Makes the variable `v` an operator's.
    pub fn mark_op(&mut self, v: &Ty, op: OpVar) {
        let TyKind::Var(var) = v.kind else { unreachable!("only variables hold operands") };
        self.vars[var.0 as usize].op = Some(self.op_vars.len() as u32);
        self.op_vars.push(OpVar { var, ..op });
    }

    pub fn op_of(&self, v: VarId) -> Option<&OpVar> {
        self.vars[v.0 as usize].op.map(|i| &self.op_vars[i as usize])
    }

    /// The highest variable level inside `t` (0 if it has none).
    pub fn level_of(&self, t: &Ty) -> u32 {
        if !t.has(Has::VAR.or(Has::ABSTRACT).or(Has::HELD)) {
            return 0;
        }
        match &t.kind {
            TyKind::Var(v) => self.vars[v.0 as usize].level,
            TyKind::Abstract(_, id, args) => {
                let own = self.packages.levels.get(id).copied().unwrap_or(0);
                args.iter().map(|x| self.level_of(x)).fold(own, u32::max)
            }
            _ => parts(t).into_iter().map(|(x, _)| x).chain(captures(t).iter().map(|c| &c.ty)).map(|x| self.level_of(x)).max().unwrap_or(0),
        }
    }

    /// A recursive `::` type (or `Range`) as what it stands for, or `None` for any other type.
    /// An `'F 'A` whose `'F` is known by now is also one of these.
    pub fn unfold(&self, t: &Ty) -> Option<Ty> {
        match &t.kind {
            TyKind::Sum(n, _) if self.is_alias(n) => self.expand(t),
            TyKind::Applied(..) | TyKind::Filter(..) => {
                let now = self.applied_now(t)?;
                Some(self.unfold(&now).unwrap_or(now))
            }
            _ => None,
        }
    }

    /// `expand_sum`, with what is written about the effects in `t`.
    pub fn expand(&self, t: &Ty) -> Option<Ty> {
        let TyKind::Sum(n, args) = &t.kind else { return None };
        if !matches!(t.holds, Holds::Promised) {
            return self.expand_sum(n, args, t.prov);
        }
        let key = (Rc::from(format!("{n}!")), args.iter().map(|a| Rc::as_ptr(a) as usize).collect::<Vec<_>>());
        if let Some((_, found)) = self.expansions.borrow().get(&key) {
            return Some(found.clone());
        }
        let open = self.pure(&self.expand_sum(n, args, t.prov)?);
        self.expansions.borrow_mut().insert(key, (args.clone(), open.clone()));
        Some(open)
    }

    pub fn is_module(&self, t: &Ty) -> bool {
        record(self.unfold(t).as_ref().unwrap_or(t)).is_some()
    }

    pub fn is_alias(&self, name: &str) -> bool {
        self.sums.get(name).is_some_and(|s| s.body.is_some())
    }

    /// The alternatives of a union, with the ones of recursive types inside it.
    pub fn alternatives(&self, t: &Ty, out: &mut Vec<Ty>) {
        match &t.kind {
            TyKind::Union(xs) => xs.iter().for_each(|x| self.alternatives(x, out)),
            _ => match self.unfold(t) {
                Some(u) => self.alternatives(&u, out),
                None => out.push(t.clone()),
            },
        }
    }

    /// Finds how each type parameter is used: as an output (covariant), as an input, or both.
    /// Sums can mention each other, so this repeats until nothing changes.
    pub fn set_variances(&mut self) {
        let mut uses: HashMap<Rc<str>, Vec<(bool, bool)>> =
            self.sums.values().map(|s| (s.name.clone(), vec![(false, false); s.n_params as usize])).collect();
        loop {
            let mut next = uses.clone();
            for s in self.sums.values() {
                let own = next.get_mut(&s.name).expect("every sum is there");
                for v in &s.variants {
                    self.ctors[v].payload.iter().for_each(|p| param_uses(p, true, &uses, own));
                }
                if let Some(b) = &s.body {
                    param_uses(b, true, &uses, own);
                }
            }
            if next == uses {
                break;
            }
            uses = next;
        }
        for s in self.sums.values_mut() {
            let of = |u: &(bool, bool)| match u {
                (_, false) => Variance::Covariant,
                (false, true) => Variance::Contravariant,
                (true, true) => Variance::Invariant,
            };
            s.variance = uses[&s.name].iter().map(of).collect();
        }
        self.set_contents();
    }

    pub fn sum_variance(&self, name: &str, i: usize) -> Variance {
        self.sums
            .get(name)
            .and_then(|s| s.variance.get(i).copied())
            .unwrap_or(Variance::Covariant)
    }

    /// For when a type gets another meaning.
    pub fn forget_expansions(&mut self) {
        self.expansions.borrow_mut().clear();
        self.cache.clear();
    }

    /// `Option Int` as `Some Int | None`.
    pub fn expand_sum(&self, name: &Rc<str>, args: &[Ty], prov: Span) -> Option<Ty> {
        let key = (name.clone(), args.iter().map(|a| Rc::as_ptr(a) as usize).collect::<Vec<_>>());
        if let Some((_, t)) = self.expansions.borrow().get(&key) {
            return Some(t.clone());
        }
        let sum = self.sums.get(name)?;
        if let Some(body) = &sum.body {
            let t = subst(body, args);
            self.expansions.borrow_mut().insert(key, (args.to_vec(), t.clone()));
            return Some(t);
        }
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
        self.expansions.borrow_mut().insert(key, (args.to_vec(), t.clone()));
        Some(t)
    }

    fn head(&self, t: &Ty) -> Head {
        if let Some(u) = self.unfold(t) {
            return self.head(&u);
        }
        match &t.kind {
            TyKind::Prim(p) => Head::Prim(*p),
            TyKind::AtomLit(a) => Head::Atom(a.clone()),
            TyKind::Ctor(c, _) => Head::Ctor(c.clone()),
            TyKind::Sum(n, _) => Head::Sum(n.clone()),
            TyKind::Tuple(xs) => Head::Tuple(xs.len()),
            TyKind::Fn(ps, _) => Head::Fn(ps.len()),
            TyKind::Needs(ns, _) => Head::Needs(ns.len()),
            TyKind::Skolem(_, id) => Head::Skolem(*id),
            TyKind::Module(_) | TyKind::Exists(..) => Head::Module,
            TyKind::Abstract(_, id, _) => Head::Abstract(*id),
            TyKind::Forall(_, b) => self.head(b),
            TyKind::Filter(b, _) => self.head(b),
            _ => Head::Other,
        }
    }

    /// Whether a value with head `h` can belong to a type with head `member`.
    fn head_fits(&self, h: &Head, member: &Ty) -> bool {
        match (h, &member.kind) {
            (_, TyKind::Filter(b, _)) => self.head_fits(h, b),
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
            (Head::Needs(a), TyKind::Needs(b, _)) => *a == b.len(),
            (Head::Skolem(a), TyKind::Skolem(_, b)) => a == b,
            (Head::Module, TyKind::Module(_) | TyKind::Exists(..)) => true,
            (Head::Abstract(a), TyKind::Abstract(_, b, _)) => a == b,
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

    pub fn mismatch(found: &Ty, expected: &Ty) -> Mismatch {
        Self::failed(found, expected, MismatchKind::Types)
    }

    pub fn failed(found: &Ty, expected: &Ty, kind: MismatchKind) -> Mismatch {
        Mismatch { found: found.clone(), expected: expected.clone(), kind, path: Vec::new() }
    }

    /// Starts something that may have to be undone. Every `save` needs its `restore` or `keep`.
    pub fn save(&mut self) -> Saved {
        self.saves += 1;
        Saved { vars: self.vars.len(), op_vars: self.op_vars.len(), grown: self.grown.vars.len(), changes: self.changes.len() }
    }

    /// Undoes everything since `saved`.
    pub fn restore(&mut self, saved: Saved) {
        for c in self.changes.drain(saved.changes..).rev() {
            match c {
                Change::Lower(v) => drop(self.vars[v.0 as usize].lower.pop()),
                Change::Upper(v) => drop(self.vars[v.0 as usize].upper.pop()),
                Change::Level(v, level) => self.vars[v.0 as usize].level = level,
                Change::Cached(key) => drop(self.cache.remove(&key)),
            }
        }
        self.vars.truncate(saved.vars);
        self.op_vars.truncate(saved.op_vars);
        self.grown.undo(saved.grown);
        self.saves -= 1;
    }

    /// Ends the last `save` without undoing anything. An outer one still can.
    pub fn keep(&mut self) {
        self.saves -= 1;
        if self.saves == 0 {
            self.changes.clear();
        }
    }

    fn changed(&mut self, c: Change) {
        if self.saves > 0 {
            self.changes.push(c);
        }
    }

    fn add_lower(&mut self, v: VarId, t: Ty) {
        self.changed(Change::Lower(v));
        self.vars[v.0 as usize].lower.push(t);
    }

    fn add_upper(&mut self, v: VarId, t: Ty) {
        self.changed(Change::Upper(v));
        self.grown.vars.push((v, self.vars[v.0 as usize].upper.len()));
        self.vars[v.0 as usize].upper.push(t);
    }

    /// Whether what is recorded now will be undone. Then levels don't matter, and a copy of a frozen
    /// variable on another level would let its bounds through.
    pub fn in_trial(&self) -> bool {
        !self.frozen.is_empty()
    }

    /// Whether `t` can become a bound of `v`: anything can, unless a trial has frozen it.
    fn may_bound(&self, v: VarId, t: &Ty, lower: bool) -> bool {
        if self.frozen.is_empty() || !self.frozen.contains(&v) || is_void(t) {
            return true;
        }
        let (mut seen, mut work) = (vec![v], vec![v]);
        while let Some(v) = work.pop() {
            let state = &self.vars[v.0 as usize];
            for b in if lower { &state.lower } else { &state.upper } {
                match b.kind {
                    TyKind::Var(w) if seen.contains(&w) => {}
                    TyKind::Var(w) => {
                        seen.push(w);
                        work.push(w);
                    }
                    _ if if lower { self.is_sub(t, b) } else { self.is_sub(b, t) } => return true,
                    _ => {}
                }
            }
        }
        false
    }

    /// Adds a bound for a trial, without telling the variables around `v`.
    pub fn assume(&mut self, v: VarId, t: &Ty, lower: bool) {
        if lower { self.add_lower(v, t.clone()) } else { self.add_upper(v, t.clone()) }
    }

    /// How the parameters of a `::` type with the body `t` are used: as outputs, and as inputs.
    pub fn uses_of_params(&self, t: &Ty, params: usize) -> Vec<(bool, bool)> {
        let of = |v: &Variance| (!matches!(v, Variance::Contravariant), !matches!(v, Variance::Covariant));
        let sums = self.sums.values().map(|s| (s.name.clone(), s.variance.iter().map(of).collect())).collect();
        let mut own = vec![(false, false); params];
        param_uses(t, true, &sums, &mut own);
        own
    }

    /// Notes that `lhs <: rhs` is taken care of; `false` if it was already.
    fn remember(&mut self, lhs: &Ty, rhs: &Ty) -> bool {
        let key = (Rc::as_ptr(lhs) as usize, Rc::as_ptr(rhs) as usize);
        if self.cache.contains_key(&key) {
            return false;
        }
        self.changed(Change::Cached(key));
        self.cache.insert(key, (lhs.clone(), rhs.clone()));
        true
    }

    /// Records `lhs <: rhs` for the first of the `pairs` where it can hold.
    fn constrain_first(&mut self, pairs: impl Iterator<Item = (Ty, Ty)>) -> Result<(), Mismatch> {
        let mut failed = None;
        for (l, r) in pairs {
            let saved = self.save();
            match self.constrain(&l, &r) {
                Ok(()) => {
                    self.keep();
                    return Ok(());
                }
                Err(e) => failed = failed.or(Some(e)),
            }
            self.restore(saved);
        }
        Err(failed.expect("there is a pair"))
    }

    /// Records that `lhs` is one of `members`, which are the ones of `whole` that it may be.
    fn constrain_any(&mut self, lhs: &Ty, members: Vec<Ty>, whole: &Ty) -> Result<(), Mismatch> {
        self.constrain_first(members.into_iter().map(|m| (lhs.clone(), m))).map_err(|e| match e.kind {
            MismatchKind::Impure(_) => e,
            _ => Self::mismatch(lhs, whole),
        })
    }

    /// A type to use a value at: a generic member's type gets fresh variables.
    pub fn open(&mut self, t: &Ty) -> Ty {
        let TyKind::Forall(ids, b) = &t.kind else { return t.clone() };
        let with: Vec<Ty> = ids.iter().map(|_| self.fresh(self.level, t.prov)).collect();
        replace_skolems(b, ids, &with)
    }

    /// Why a module of type `a` can't be used as a `b`, going by the names of the fields.
    pub fn field_problem(a: &Record, b: &Record) -> Option<MismatchKind> {
        b.fields.iter().find_map(|want| match a.get(&want.name) {
            Some(has) if has.optional && !want.optional => Some(MismatchKind::OptionalField(want.name.clone())),
            Some(_) => None,
            None if !want.optional => Some(MismatchKind::MissingField(want.name.clone())),
            // What it might hide is an `Any` too.
            None if !a.exact && !matches!(want.ty.kind, TyKind::Any) => Some(MismatchKind::HiddenField(want.name.clone())),
            None => None,
        })
    }

    /// Whether no module is both, because of a field that they both have: `kind: $circle` and
    /// `kind: $square`.
    pub fn told_apart(&self, a: &Record, b: &Record) -> bool {
        a.fields.iter().any(|f| b.get(&f.name).is_some_and(|g| self.differ(f, g)))
    }

    fn differ(&self, a: &Field, b: &Field) -> bool {
        let known = !a.optional && !b.optional && !is_open(&a.ty) && !is_open(&b.ty);
        known && is_void(&self.narrow_to(&a.ty, &b.ty))
    }

    /// The one of several modules that `a` was meant to be, if a field says it: `kind = $square`
    /// fits one of them, so what's wrong with the others doesn't matter.
    fn meant(&self, a: &Record, modules: &[Ty]) -> Option<Ty> {
        let records: Vec<&Record> = modules.iter().filter_map(record).collect();
        let agrees = |f: &Field| records.iter().any(|r| r.get(&f.name).is_some_and(|g| !self.differ(f, g)));
        let tags: Vec<&Field> = a.fields.iter().filter(|f| agrees(f)).collect();
        let fits = |r: &Record| tags.iter().all(|f| r.get(&f.name).is_none_or(|g| !self.differ(f, g)));
        let mut left = modules.iter().filter(|m| record(m).is_some_and(fits));
        match (left.next(), left.next()) {
            (Some(m), None) => Some(m.clone()),
            _ => None,
        }
    }

    /// `lhs <: rhs` where one of them is a recursive `::` type. `None` if neither is, or if
    /// something else has to be taken apart first.
    fn constrain_unfolded(&mut self, lhs: &Ty, rhs: &Ty) -> Option<Result<(), Mismatch>> {
        if let (TyKind::Sum(n, _), TyKind::Sum(m, _)) = (&lhs.kind, &rhs.kind) {
            if n == m {
                return None;
            }
        }
        if matches!(lhs.kind, TyKind::Union(_) | TyKind::When(..) | TyKind::Forall(..))
            || matches!(&lhs.kind, TyKind::Filter(b, _) if matches!(b.kind, TyKind::Var(_)))
            || matches!(rhs.kind, TyKind::When(..) | TyKind::Forall(..) | TyKind::Filter(..) | TyKind::Inter(_))
        {
            return None;
        }
        let mut other = rhs.clone();
        if let TyKind::Union(ms) = &rhs.kind {
            if let TyKind::Sum(n, _) = &lhs.kind {
                let same: Vec<Ty> = ms.iter().filter(|m| matches!(&m.kind, TyKind::Sum(k, _) if k == n)).cloned().collect();
                match &same[..] {
                    [] => {}
                    [m] => return Some(self.constrain(lhs, m)),
                    // `List Int | List String`
                    _ => return Some(self.constrain_any(lhs, same, rhs)),
                }
            }
            if ms.iter().any(|m| self.unfold(m).is_some()) {
                let mut all = Vec::new();
                self.alternatives(rhs, &mut all);
                other = mk(TyKind::Union(all), rhs.prov);
            }
        }
        let (l, r) = (self.unfold(lhs), self.unfold(rhs));
        if l.is_none() && r.is_none() && Rc::ptr_eq(&other, rhs) {
            return None;
        }
        // Assume that it holds while looking inside: that is what it means for recursive types.
        if !self.remember(lhs, rhs) {
            return Some(Ok(()));
        }
        let (l, r) = (l.unwrap_or_else(|| lhs.clone()), r.unwrap_or(other));
        Some(self.constrain(&l, &r).map_err(|mut e| {
            // Report the types as written.
            if Rc::ptr_eq(&e.found, &l) {
                e.found = lhs.clone();
            }
            if Rc::ptr_eq(&e.expected, &r) {
                e.expected = rhs.clone();
            }
            e
        }))
    }

    /// Records `lhs <: rhs`.
    pub fn constrain(&mut self, lhs: &Ty, rhs: &Ty) -> Result<(), Mismatch> {
        if Rc::ptr_eq(lhs, rhs) {
            return Ok(());
        }
        match (&lhs.kind, &rhs.kind) {
            // Record unknown bounds on variables, so displays show `?` rather than nothing.
            (TyKind::Unknown, TyKind::Var(v)) => {
                let bounds = &self.vars[v.0 as usize].lower;
                if !bounds.iter().any(|b| matches!(b.kind, TyKind::Unknown)) {
                    self.add_lower(*v, lhs.clone());
                }
                return Ok(());
            }
            (TyKind::Var(v), TyKind::Unknown) => {
                let bounds = &self.vars[v.0 as usize].upper;
                if !bounds.iter().any(|b| matches!(b.kind, TyKind::Unknown)) {
                    self.add_upper(*v, rhs.clone());
                }
                return Ok(());
            }
            // `'A <: 'A | …` says nothing.
            (TyKind::Var(_), TyKind::Union(ms)) if ms.iter().any(|m| Rc::ptr_eq(m, lhs)) => return Ok(()),
            (TyKind::Filter(b, _), TyKind::Union(ms)) if ms.iter().any(|m| Rc::ptr_eq(m, b)) => return Ok(()),
            (TyKind::Unknown, _) => {
                self.flood_unknown(lhs, rhs);
                return Ok(());
            }
            (_, TyKind::Unknown) => return Ok(()),
            (_, TyKind::Any) | (TyKind::Void, _) => return Ok(()),
            _ => {}
        }
        if let Some(r) = self.constrain_purity(lhs, rhs) {
            return r;
        }
        // A variable already known to be a `Number`, say, has no `None` to filter out.
        if let (TyKind::Var(v), TyKind::When(r, ops)) = (&lhs.kind, &rhs.kind) {
            if let Some(passes) = self.known_filter(*v, ops) {
                return if passes { self.constrain(lhs, r) } else { Ok(()) };
            }
        }
        let involves_var = matches!(lhs.kind, TyKind::Var(_)) || matches!(rhs.kind, TyKind::Var(_));
        if involves_var {
            if !self.remember(lhs, rhs) {
                return Ok(());
            }
        } else if let Some(r) = self.constrain_unfolded(lhs, rhs) {
            return r;
        }

        match (&lhs.kind, &rhs.kind) {
            (TyKind::Var(a), _) => {
                let a = *a;
                let a_level = self.vars[a.0 as usize].level;
                if !matches!(rhs.kind, TyKind::Var(_)) && !self.may_bound(a, rhs, false) {
                    return Err(Self::mismatch(lhs, rhs));
                }
                if self.in_trial() || self.level_of(rhs) <= a_level {
                    self.add_upper(a, rhs.clone());
                    for i in 0..self.vars[a.0 as usize].lower.len() {
                        let bound = self.vars[a.0 as usize].lower[i].clone();
                        self.constrain(&bound, rhs)?;
                    }
                    Ok(())
                } else {
                    let r2 = self.extrude(rhs, false, a_level, &mut HashMap::default());
                    self.constrain(lhs, &r2)
                }
            }
            (_, TyKind::Var(b)) => {
                let b = *b;
                let b_level = self.vars[b.0 as usize].level;
                if !self.may_bound(b, lhs, true) {
                    return Err(Self::mismatch(lhs, rhs));
                }
                if self.in_trial() || self.level_of(lhs) <= b_level {
                    self.add_lower(b, lhs.clone());
                    for i in 0..self.vars[b.0 as usize].upper.len() {
                        let bound = self.vars[b.0 as usize].upper[i].clone();
                        self.constrain(lhs, &bound)?;
                    }
                    Ok(())
                } else {
                    let l2 = self.extrude(lhs, true, b_level, &mut HashMap::default());
                    self.constrain(&l2, rhs)
                }
            }
            (TyKind::Family(a, x), TyKind::Family(b, y)) if a == b && x == y => Ok(()),
            (TyKind::Applied(..), TyKind::Applied(..) | TyKind::When(..) | TyKind::Sum(..) | TyKind::Ctor(..) | TyKind::Union(_) | TyKind::Abstract(..))
            | (TyKind::Sum(..) | TyKind::Ctor(..) | TyKind::Abstract(..) | TyKind::Union(_), TyKind::Applied(..))
                if let Some(r) = self.constrain_applied(lhs, rhs) =>
            {
                r
            }
            // `x \ P <: R` is `x <: R | P`, recorded on `x` itself.
            (TyKind::Filter(b, ops), _) if matches!(b.kind, TyKind::Var(_)) => {
                let bound = self.when(rhs, ops);
                self.constrain(b, &bound)
            }
            (_, TyKind::When(r, ops)) => {
                let left = self.filter_all(lhs, ops);
                self.constrain(&left, r)
            }
            (TyKind::When(r, _), _) => self.constrain(r, rhs),
            // The type variables of a generic member stand for any type, so its own skolems do.
            (_, TyKind::Forall(_, b)) => self.constrain(lhs, b),
            (TyKind::Forall(..), _) => {
                let opened = self.open(lhs);
                self.constrain(&opened, rhs)
            }
            (TyKind::Union(ms), _) => {
                for m in ms {
                    self.constrain(m, rhs)?;
                }
                Ok(())
            }
            // `a <: T \ P` is `a <: T`, with nothing of `P` in `a`.
            (_, TyKind::Filter(b, ops)) => {
                self.constrain(lhs, b)?;
                for op in ops.iter() {
                    let bad = self.filter(lhs, FilterOp { pat: op.pat, keep: !op.keep });
                    if !is_void(&bad) {
                        self.constrain(&bad, &mk(TyKind::Void, rhs.prov)).map_err(|_| Self::mismatch(&bad, rhs))?;
                    }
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
                    // What is in a pure value is pure.
                    let held = matches!(lhs.holds, Holds::Promised) && self.contents.get(n).is_some_and(|c| !c.carries && c.params[i]);
                    let x = &if held { self.pure(x) } else { x.clone() };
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
            (TyKind::Ctor(c, a), TyKind::Sum(n, targs)) if self.owned_by(c, n) => {
                // Through the memoized expansion, so recursive payloads reuse their nodes.
                let Some(expanded) = self.expand_sum(n, targs, rhs.prov) else {
                    return Err(Self::mismatch(lhs, rhs));
                };
                let TyKind::Union(ms) = &expanded.kind else { unreachable!() };
                for m in ms {
                    match &m.kind {
                        TyKind::Ctor(d, b) if c == d => {
                            for (x, y) in a.iter().zip(b) {
                                self.constrain(x, y)?;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            (TyKind::Sum(..), _) => match self.expand(lhs) {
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
            // A rigid `'A & (Int | String)` is one of those.
            (TyKind::Filter(_, ops), TyKind::Union(_))
                if ops.iter().any(|o| o.keep && self.is_sub(&self.pat_type(o.pat), rhs)) =>
            {
                Ok(())
            }
            // `Any` reaches both sides of `'T | Err 'E`: the errors go to the second.
            (TyKind::Any, TyKind::Union(ms))
                if ms.iter().any(|m| matches!(m.kind, TyKind::Var(_))) && ms.iter().any(|m| matches!(m.kind, TyKind::Ctor(..))) =>
            {
                let mut rest = lhs.clone();
                for m in ms {
                    if let TyKind::Ctor(c, xs) = &m.kind {
                        let any = mk(TyKind::Ctor(c.clone(), xs.iter().map(|_| lhs.clone()).collect()), lhs.prov);
                        self.constrain(&any, m)?;
                        rest = self.without(&rest, &any);
                    }
                }
                let var = ms.iter().find(|m| matches!(m.kind, TyKind::Var(_))).expect("checked above").clone();
                self.constrain(&rest, &var)
            }
            (_, TyKind::Union(ms)) => {
                let h = self.head(lhs);
                let fitting: Vec<Ty> = ms.iter().filter(|m| self.head_fits(&h, m)).cloned().collect();
                if let (Some(a), true) = (record(lhs), fitting.len() > 1) {
                    let named: Vec<Ty> = fitting
                        .iter()
                        .filter(|m| record(m).is_some_and(|b| Self::field_problem(a, b).is_none()))
                        .cloned()
                        .collect();
                    let result = match &named[..] {
                        [] => Err(Self::mismatch(lhs, rhs)),
                        [m] => self.constrain(lhs, m),
                        _ => self.constrain_any(lhs, named, rhs),
                    };
                    return match self.meant(a, &fitting) {
                        Some(m) if result.is_err() => self.constrain(lhs, &m),
                        _ => result,
                    };
                }
                if fitting.len() > 1 {
                    if let Some(merged) = self.merge_same_head(&fitting) {
                        // Flow the matching part of the value into each alternative, so its
                        // binders get a type, then accept the value if the merged shape
                        // does. (Exact coverage is exhaustiveness checking, slice 3.3.)
                        for m in fitting.iter().filter(|m| is_open(m)) {
                            let part = self.op(&as_pattern(m, true), true);
                            let bound = self.when(m, &[part]);
                            let _ = self.constrain(lhs, &bound);
                        }
                        return self.constrain(lhs, &merged).map_err(|_| Self::mismatch(lhs, rhs));
                    }
                    // `List Int | List String`: only what is inside tells them apart.
                    return self.constrain_any(lhs, fitting, rhs);
                }
                let chosen = fitting
                    .first()
                    .or_else(|| {
                        ms.iter().find(|m| {
                            matches!(m.kind, TyKind::Var(_) | TyKind::Any | TyKind::Unknown)
                        })
                    })
                    .or_else(|| ms.iter().find(|m| matches!(&m.kind, TyKind::Filter(b, _) if is_open(b))))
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
                        let fitting: Vec<Ty> = flat.into_iter().filter(|m| self.head_fits(&h, m)).collect();
                        match &fitting[..] {
                            [] => self.empty_or_mismatch(lhs, rhs),
                            [m] => self.constrain(lhs, m),
                            _ => self.constrain_any(lhs, fitting, rhs),
                        }
                    }
                }
            }
            (TyKind::Inter(ms), _) => {
                let h = self.head(rhs);
                let fitting: Vec<Ty> = ms.iter().filter(|m| self.head(m) == h).cloned().collect();
                // A function with several types is used at the first one that works.
                if fitting.len() > 1 {
                    return self.constrain_first(fitting.into_iter().map(|m| (m, rhs.clone())));
                }
                let chosen = fitting.first().or(ms.first()).cloned();
                match chosen {
                    Some(m) => self.constrain(&m, rhs),
                    None => Ok(()),
                }
            }
            // A narrowed rigid variable (or `Any`, `Atom`) is still a value of its base,
            // and of every type it was narrowed to.
            (TyKind::Filter(b, ops), _) => {
                let kept: Vec<Ty> = ops.iter().filter(|o| o.keep).map(|o| self.pat_type(o.pat)).collect();
                if kept.iter().any(|k| self.is_sub(k, rhs)) {
                    return Ok(());
                }
                self.constrain(b, rhs).map_err(|_| Self::mismatch(lhs, rhs))
            }
            (TyKind::Fn(p1, r1), TyKind::Fn(p2, r2)) => {
                if p1.len() != p2.len() {
                    return Err(Self::failed(lhs, rhs, MismatchKind::Arity { expected: p1.len(), found: p2.len() }));
                }
                for (a, b) in p1.iter().zip(p2) {
                    self.constrain(b, a)?;
                }
                self.constrain(r1, r2)
            }
            (TyKind::Needs(a, x), TyKind::Needs(b, y)) if a.len() == b.len() => {
                for (has, gets) in a.iter().zip(b.iter()) {
                    self.constrain(&gets.ty, &has.ty)?;
                }
                self.constrain(x, y)
            }
            (TyKind::Tuple(a), TyKind::Tuple(b)) if a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.constrain(x, y)?;
                }
                Ok(())
            }
            (TyKind::Module(_) | TyKind::Exists(..), TyKind::Module(_) | TyKind::Exists(..)) => self.constrain_modules(lhs, rhs),
            // Nothing says how its values use the arguments.
            (TyKind::Abstract(_, a, xs), TyKind::Abstract(_, b, ys)) if a == b && xs.len() == ys.len() => {
                for (x, y) in xs.iter().zip(ys) {
                    self.constrain(x, y)?;
                    self.constrain(y, x)?;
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
            _ => self.empty_or_mismatch(lhs, rhs),
        }
    }

    /// `Err (e \\ $timeout)` fits any type if nothing is left of `e`. So where shapes
    /// disagree, a filtered payload may still make the constraint hold, by being empty.
    fn empty_or_mismatch(&mut self, lhs: &Ty, rhs: &Ty) -> Result<(), Mismatch> {
        if let TyKind::Ctor(_, xs) | TyKind::Tuple(xs) = &lhs.kind {
            for x in xs {
                if matches!(&x.kind, TyKind::Filter(b, _) if matches!(b.kind, TyKind::Var(_)))
                    && self.constrain(x, &mk(TyKind::Void, rhs.prov)).is_ok()
                {
                    return Ok(());
                }
            }
        }
        Err(Self::mismatch(lhs, rhs))
    }

    /// Marks what an unknown value flows into as unknown, so it doesn't look empty.
    fn flood_unknown(&mut self, u: &Ty, t: &Ty) {
        match &t.kind {
            TyKind::Var(_) => {
                let _ = self.constrain(u, t);
            }
            TyKind::Fn(..) | TyKind::Needs(..) => {}
            _ => parts(t).into_iter().for_each(|(x, _)| self.flood_unknown(u, x)),
        }
    }

    /// Copies the variables of `t` above `level` down to `level`, linking each copy to
    /// its original in the direction given by `positive` (Simple-sub's extrusion).
    pub fn extrude(&mut self, t: &Ty, positive: bool, level: u32, seen: &mut HashMap<(VarId, bool), Ty>) -> Ty {
        if self.level_of(t) <= level {
            return t.clone();
        }
        if let Some(t) = self.extrude_abstract(t, positive, level, seen) {
            return t;
        }
        match &t.kind {
            // Its parts are equal to something, so a copy that is more or less won't do.
            TyKind::Applied(..) => {
                self.lower_level(t, level);
                // Another node, or the constraint that this is for would count as done.
                holding(t, t.holds.clone())
            }
            TyKind::Var(v) => {
                let v = *v;
                if let Some(c) = seen.get(&(v, positive)) {
                    return c.clone();
                }
                let prov = self.vars[v.0 as usize].prov;
                let nv = self.fresh(level, prov);
                let TyKind::Var(nid) = nv.kind else { unreachable!() };
                seen.insert((v, positive), nv.clone());
                self.copy_op_class(v, &nv, None);
                if let (false, Some(i)) = (positive, self.vars[nid.0 as usize].op) {
                    self.op_vars[i as usize].inside = Some(v);
                }
                if positive {
                    self.add_upper(v, nv.clone());
                    let lowers = self.vars[v.0 as usize].lower.clone();
                    let lowers: Vec<Ty> = lowers.iter().map(|b| self.extrude(b, positive, level, seen)).collect();
                    self.note_pure_into(nid, &lowers);
                    self.vars[nid.0 as usize].lower = lowers;
                } else {
                    self.add_lower(v, nv.clone());
                    let uppers = self.vars[v.0 as usize].upper.clone();
                    let uppers: Vec<Ty> = uppers.iter().map(|b| self.extrude(b, positive, level, seen)).collect();
                    self.vars[nid.0 as usize].upper = uppers;
                }
                nv
            }
            TyKind::Filter(b, ops) => {
                let b = self.extrude(b, positive, level, seen);
                self.filter_all(&b, ops)
            }
            TyKind::When(b, ops) => {
                let b = self.extrude(b, positive, level, seen);
                self.when(&b, ops)
            }
            _ => map_parts(t, &mut |x, input| self.extrude(x, positive != input, level, seen)),
        }
    }

    /// Moves the variables of `t` out to `level`, so they aren't generalized.
    pub fn lower_level(&mut self, t: &Ty, level: u32) {
        let mut work = vec![t.clone()];
        while let Some(t) = work.pop() {
            if let TyKind::Var(v) = t.kind {
                let before = self.vars[v.0 as usize].level;
                if before > level {
                    self.changed(Change::Level(v, before));
                    let state = &mut self.vars[v.0 as usize];
                    state.level = level;
                    work.extend(state.lower.iter().chain(&state.upper).cloned());
                }
            } else {
                work.extend(parts(&t).into_iter().map(|(x, _)| x.clone()));
                work.extend(captures(&t).iter().map(|c| c.ty.clone()));
            }
        }
    }

    /// Makes an operand that comes from outside a generic definition know about the operator in
    /// one use of it, so that what the operand gets later is compared with the others there:
    /// `n` in `f n := (g x := x * n; g 2.0)`.
    fn tell_operand(&mut self, operand: &Ty, op: VarId, gen_level: u32) {
        let TyKind::Var(w) = operand.kind else { return };
        let level = self.vars[w.0 as usize].level;
        if level == 0 || level > gen_level {
            return;
        }
        let copy = self.fresh(level, operand.prov);
        let TyKind::Var(c) = copy.kind else { unreachable!() };
        let info = self.op_of(op).expect("`op` is an operator").clone();
        self.mark_op(&copy, OpVar { inside: Some(op), ..info });
        self.add_lower(c, operand.clone());
        self.add_upper(w, copy);
    }

    /// The variable with all the operands of the operator `v`.
    pub fn whole_op(&self, mut v: VarId) -> VarId {
        while let Some(inner) = self.op_of(v).and_then(|o| o.inside) {
            v = inner;
        }
        v
    }

    fn copy_op_class(&mut self, from: VarId, to: &Ty, inst_span: Option<Span>) {
        if let Some(op) = self.op_of(from).cloned() {
            let inst_span = inst_span.or(op.inst_span);
            self.mark_op(to, OpVar { inst_span, inside: None, ..op });
        }
    }

    /// Instantiates a type generalized at `gen_level`: every variable above it is copied
    /// to `at_level`. `inst_span` is the use site, for operator diagnostics.
    pub fn instantiate(&mut self, t: &Ty, gen_level: u32, at_level: u32, inst_span: Span) -> Ty {
        let mut map = HashMap::default();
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
                self.copy_op_class(v, &nv, Some(inst_span));
                let lowers = self.vars[v.0 as usize].lower.clone();
                let uppers = self.vars[v.0 as usize].upper.clone();
                if self.op_of(nid).is_some() {
                    lowers.iter().for_each(|b| self.tell_operand(b, nid, gen_level));
                }
                let lowers: Vec<Ty> = lowers.iter().map(|b| self.freshen(b, gen_level, at_level, inst_span, map)).collect();
                let uppers = uppers.iter().map(|b| self.freshen(b, gen_level, at_level, inst_span, map)).collect();
                self.note_pure_into(nid, &lowers);
                self.vars[nid.0 as usize].lower = lowers;
                self.vars[nid.0 as usize].upper = uppers;
                nv
            }
            TyKind::Filter(b, ops) => {
                let b = self.freshen(b, gen_level, at_level, inst_span, map);
                self.filter_all(&b, ops)
            }
            TyKind::When(b, ops) => {
                let b = self.freshen(b, gen_level, at_level, inst_span, map);
                self.when(&b, ops)
            }
            _ => map_parts(t, &mut |x, _| self.freshen(x, gen_level, at_level, inst_span, map)),
        }
    }

    /// The concrete heads that flow into `v` through lower bounds.
    pub fn lower_heads(&self, v: VarId) -> Vec<(String, Span)> {
        let mut out = Vec::new();
        let mut seen = HashSet::default();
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
            TyKind::Filter(b, ops) => {
                if let TyKind::Var(w) = &b.kind {
                    if seen.insert(*w) {
                        for l in &self.vars[w.0 as usize].lower {
                            self.collect_ty_heads(&self.filter_all(l, ops), seen, out);
                        }
                        // Another filter of the same variable may keep something else.
                        seen.remove(w);
                    }
                }
            }
            TyKind::Applied(..) => {
                if let Some(now) = self.applied_now(t) {
                    self.collect_ty_heads(&now, seen, out);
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
        self.render(t, positive, &mut Naming::default())
    }

    fn render(&self, t: &Ty, positive: bool, naming: &mut Naming) -> String {
        naming.bounds = HashMap::default();
        self.shared_bounds(t, positive, &mut naming.bounds, &mut HashSet::default());
        std::mem::swap(&mut *self.display_bounds.borrow_mut(), &mut naming.bounds);
        naming.linked = self.linked(t, positive);
        naming.same = self.same_names(t, positive, &naming.linked);
        std::mem::swap(&mut *self.display_bounds.borrow_mut(), &mut naming.bounds);
        self.display_named(t, positive, naming)
    }

    /// The names that `t`'s variables get when it is displayed as an output.
    pub fn naming(&self, t: &Ty) -> Naming {
        let mut naming = Naming::default();
        self.render(t, true, &mut naming);
        naming
    }

    /// Adds the names of another type's variables to `naming`.
    pub fn add_names(&self, t: &Ty, naming: &mut Naming) {
        let own = self.naming(t);
        naming.linked.extend(own.linked);
        naming.bounds.extend(own.bounds);
        naming.same.extend(own.same);
        self.display_named(t, true, naming);
    }

    /// Variables that link an input of `t` to an output. Only these have names.
    pub fn linked_vars(&self, t: &Ty) -> HashSet<VarId> {
        self.linked(t, true)
    }

    /// Variables that hold what the users of a value of type `t` give it.
    pub fn input_vars(&self, t: &Ty) -> HashSet<VarId> {
        let mut occ: HashMap<VarId, (bool, bool)> = HashMap::default();
        self.occurrences(t, true, &mut occ, &mut HashSet::default(), &mut Vec::new());
        occ.into_iter().filter(|(_, (_, n))| *n).map(|(v, _)| v).collect()
    }

    fn linked(&self, t: &Ty, positive: bool) -> HashSet<VarId> {
        let mut occ: HashMap<VarId, (bool, bool)> = HashMap::default();
        self.occurrences(t, positive, &mut occ, &mut HashSet::default(), &mut Vec::new());
        occ.into_iter().filter(|(_, (p, n))| *p && *n).map(|(v, _)| v).collect()
    }

    /// Renders `t` with the names of another type, adding names for the variables it lacks.
    pub fn display_named(&self, t: &Ty, positive: bool, naming: &mut Naming) -> String {
        let swap = |naming: &mut Naming| {
            std::mem::swap(&mut *self.display_bounds.borrow_mut(), &mut naming.bounds);
            std::mem::swap(&mut *self.same_name.borrow_mut(), &mut naming.same);
        };
        swap(naming);
        self.to_show.set(MAX_SHOWN);
        let shown = self.show(t, positive, &naming.linked, &mut naming.names, 0);
        swap(naming);
        shown
    }

    /// Finds the concrete bounds that a variable always comes with in input positions.
    /// In `'A & Number -> 'A \\ None`, `'A` may as well be a `Number`, so the `\\ None` can
    /// go. That holds only if every input occurrence of `'A` has the bound.
    fn shared_bounds(
        &self,
        t: &Ty,
        positive: bool,
        out: &mut HashMap<VarId, SharedBounds>,
        seen: &mut HashSet<(VarId, bool)>,
    ) {
        if !t.has(Has::VAR) {
            return;
        }
        match &t.kind {
            TyKind::Var(v) if positive => {
                if seen.insert((*v, true)) {
                    for b in &self.vars[v.0 as usize].lower {
                        self.shared_bounds(b, true, out, seen);
                    }
                }
            }
            TyKind::Var(v) => {
                if !seen.insert((*v, false)) {
                    return;
                }
                let mut chain = vec![*v];
                let mut solid: Vec<Ty> = Vec::new();
                let mut i = 0;
                while i < chain.len() {
                    for u in &self.vars[chain[i].0 as usize].upper {
                        match &u.kind {
                            TyKind::Var(w) if !chain.contains(w) => chain.push(*w),
                            TyKind::Var(_) => {}
                            _ if !is_open(u) && !matches!(u.kind, TyKind::When(..) | TyKind::Filter(..)) => {
                                solid.push(u.clone());
                            }
                            _ => self.shared_bounds(u, false, out, seen),
                        }
                    }
                    i += 1;
                }
                for w in chain {
                    // `w` also holds what flows into it from elsewhere (`Err $divByZero`
                    // next to `'A & Number`), so its bounds have to fit that too.
                    let lower = &self.vars[w.0 as usize].lower;
                    let fits = |s: &Ty| {
                        w == *v
                            || lower.iter().all(|l| matches!(l.kind, TyKind::Var(_)) || !is_open(l) && self.is_sub(l, s))
                    };
                    let all: Vec<Ty> = solid.iter().filter(|s| fits(s)).cloned().collect();
                    let implied = |bounds: &[Ty], o: &Ty| bounds.iter().any(|s| self.is_sub(s, o));
                    match out.get_mut(&w) {
                        Some(old) => {
                            old.named.retain(|o| implied(&solid, o));
                            old.all.retain(|o| implied(&all, o));
                        }
                        None => {
                            out.insert(w, SharedBounds { named: solid.clone(), all });
                        }
                    }
                }
            }
            _ => parts(t).into_iter().for_each(|(x, input)| self.shared_bounds(x, positive != input, out, seen)),
        }
    }

    /// Records in which polarities each variable occurs, following bounds.
    fn occurrences(&self, t: &Ty, positive: bool, occ: &mut HashMap<VarId, (bool, bool)>, seen: &mut HashSet<(VarId, bool)>, seen_filters: &mut Vec<Ty>) {
        if !t.has(Has::VAR) {
            return;
        }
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
                    if let TyKind::When(r, ops) = &b.kind {
                        match self.known_named_filter(*v, ops) {
                            Some(false) => continue,
                            Some(true) => {
                                self.occurrences(r, positive, occ, seen, seen_filters);
                                continue;
                            }
                            None => {}
                        }
                    }
                    self.occurrences(b, positive, occ, seen, seen_filters);
                }
            }
            // A type member is that type and no other.
            TyKind::Module(r) if !r.types.is_empty() => {
                r.fields.iter().for_each(|f| self.occurrences(&f.ty, positive, occ, seen, seen_filters));
                for m in r.types.iter() {
                    self.occurrences(&m.ty, true, occ, seen, seen_filters);
                    self.occurrences(&m.ty, false, occ, seen, seen_filters);
                }
            }
            // So is `q.Queue 'A`, which needs the name even on its own.
            TyKind::Applied(h, _) if self.is_given(h) => self.occurrences(&self.applied_now(t).expect("it is known"), positive, occ, seen, seen_filters),
            // The arguments of `'F 'A` are too, but a variable that is only in one of them would say
            // nothing: `'F (Some 'A)` rather than `'F ('B | Some 'A)`. So they count as any others.
            TyKind::Abstract(_, _, args) => {
                for a in args {
                    self.occurrences(a, true, occ, seen, seen_filters);
                    self.occurrences(a, false, occ, seen, seen_filters);
                }
            }
            TyKind::Filter(b, ops) => match (&b.kind, positive) {
                (TyKind::Var(v), true) if self.known_filter(*v, ops) == Some(false) => {}
                (TyKind::Var(v), true) if self.known_filter(*v, ops) == Some(true) => {
                    self.occurrences(b, positive, occ, seen, seen_filters);
                }
                (TyKind::Var(v), true) => {
                    if self.known_named_filter(*v, ops) != Some(false) {
                        occ.entry(*v).or_insert((false, false)).0 = true;
                    }
                    // Only what the filter lets through occurs.
                    if !seen_filters.iter().any(|s| Rc::ptr_eq(s, t)) {
                        seen_filters.push(t.clone());
                        for l in &self.vars[v.0 as usize].lower {
                            self.occurrences(&self.filter_all(l, ops), positive, occ, seen, seen_filters);
                        }
                    }
                }
                _ => self.occurrences(b, positive, occ, seen, seen_filters),
            },
            _ => {
                for (x, input) in parts(t) {
                    self.occurrences(x, positive != input, occ, seen, seen_filters);
                }
            }
        }
    }

    /// Calls the types that only the module for an implicit parameter `S` says `S.R`, wherever they
    /// go.
    fn name_needed(&self, ns: &[Need], both: &HashSet<VarId>, names: &mut Names) {
        for n in ns {
            for m in record(&n.ty).iter().flat_map(|r| &r.types) {
                let TyKind::Var(v) = m.ty.kind else { continue };
                let mut reached = vec![v];
                let mut i = 0;
                while i < reached.len() {
                    let v = reached[i];
                    if v == reached[0] || both.contains(&v) {
                        let v = self.same_name.borrow().get(&v).copied().unwrap_or(v);
                        names.entry(v).or_insert_with(|| format!("{}.{}", n.name, m.name));
                    }
                    for u in &self.vars[v.0 as usize].upper {
                        if let TyKind::Var(w) = u.kind {
                            if !reached.contains(&w) {
                                reached.push(w);
                            }
                        }
                    }
                    i += 1;
                }
            }
        }
    }

    /// Whether the first part of an `Applied` is known, rather than a type variable.
    fn is_given(&self, head: &Ty) -> bool {
        self.known_family(head).is_some_and(|f| matches!(f.kind, TyKind::Family(..)))
    }

    /// `'F` for the first part of an `Applied`. The variables that are the same have one name.
    fn family_name(&self, v: VarId, names: &mut Names) -> String {
        let same = self.same_family(v);
        if let Some(name) = same.iter().find_map(|w| names.get(w)) {
            return name.clone();
        }
        let free = |n: &String| !names.values().any(|m| m == n);
        let name = (0..).map(|i| if i < 21 { format!("'{}", char::from(b'F' + i as u8)) } else { format!("'F{}", i - 20) }).find(free).expect("they don't end");
        names.insert(v, name.clone());
        name
    }

    fn var_name(&self, names: &mut Names, v: VarId) -> String {
        let v = self.same_name.borrow().get(&v).copied().unwrap_or(v);
        new_name(names, v)
    }

    /// The members of a union (output position) or intersection (input position),
    /// flattened through variables and nested unions/intersections.
    pub fn flat_members(&self, t: &Ty, positive: bool, both: &HashSet<VarId>, out: &mut Vec<Ty>) {
        self.flatten(t, positive, both, &mut Flattened::default(), out);
    }

    fn flatten(&self, t: &Ty, positive: bool, both: &HashSet<VarId>, seen: &mut Flattened, out: &mut Vec<Ty>) {
        match &t.kind {
            TyKind::Var(v) => {
                let v = *v;
                // A variable in both polarities links an input to an output: keep its name.
                // A cycle of bounds adds nothing but the name.
                if both.contains(&v) {
                    out.push(t.clone());
                }
                if !seen.enter(v, &[]) {
                    return;
                }
                let st = &self.vars[v.0 as usize];
                let bounds = if positive { &st.lower } else { &st.upper };
                if bounds.iter().any(|b| matches!(b.kind, TyKind::Unknown)) {
                    out.push(unknown());
                }
                // A variable seen on one side only, with nothing flowing through it, is
                // `Void` in an output and `Any` in an input: both vanish from the type.
                seen.path.push(v);
                for b in bounds.iter().filter(|b| !matches!(b.kind, TyKind::Unknown)) {
                    self.flatten(b, positive, both, seen, out);
                }
                seen.path.pop();
            }
            TyKind::Filter(b, ops) if positive => {
                let TyKind::Var(v) = b.kind else {
                    out.push(t.clone());
                    return;
                };
                match self.known_filter(v, ops) {
                    Some(true) => return self.flatten(b, positive, both, seen, out),
                    Some(false) => return,
                    None => {}
                }
                if both.contains(&v) && !seen.path.contains(&v) {
                    match self.known_named_filter(v, ops) {
                        Some(true) => out.push(b.clone()),
                        Some(false) => {}
                        None => out.push(t.clone()),
                    }
                }
                if !seen.enter(v, ops) {
                    return;
                }
                seen.path.push(v);
                for l in &self.vars[v.0 as usize].lower {
                    self.flatten(&self.filter_all(l, ops), positive, both, seen, out);
                }
                seen.path.pop();
            }
            TyKind::Applied(..) => match self.applied_now(t) {
                Some(now) => self.flatten(&now, positive, both, seen, out),
                None => out.push(t.clone()),
            },
            TyKind::Union(xs) if positive => {
                for x in xs {
                    self.flatten(x, positive, both, seen, out);
                }
            }
            TyKind::Inter(xs) if !positive => {
                for x in xs {
                    self.flatten(x, positive, both, seen, out);
                }
            }
            // A constructor whose payload was filtered away has no values.
            TyKind::Ctor(_, xs) | TyKind::Tuple(xs)
                if positive
                    && xs.iter().any(|x| match &x.kind {
                        TyKind::Filter(b, _) => {
                            matches!(b.kind, TyKind::Var(v) if !both.contains(&v)) && !self.has_values(x)
                        }
                        _ => false,
                    }) => {}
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
            // `Nil | Cons 'T (Queue 'T)` is no list.
            if &*n == "List" && ctor_members.iter().any(|&i| matches!(&members[i].kind, TyKind::Ctor(_, xs) if xs.get(1).is_some_and(|rest| self.is_other_rest(rest)))) {
                continue;
            }
            // A name that is defined twice can be missing from its own sum.
            let Some(first) = ctor_members.first() else { continue };
            let prov = members[*first].prov;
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

    /// Whether what comes after the first piece is visibly something else than a list.
    fn is_other_rest(&self, rest: &Ty) -> bool {
        match &rest.kind {
            TyKind::Sum(n, _) => &**n != "List",
            TyKind::Ctor(c, _) => !matches!(&**c, "Cons" | "Nil"),
            TyKind::Var(v) => {
                let v = &self.vars[v.0 as usize];
                v.lower.iter().all(|t| !matches!(t.kind, TyKind::Var(_)) && self.is_other_rest(t))
            }
            TyKind::Union(xs) => xs.iter().any(|x| self.is_other_rest(x)),
            TyKind::Any | TyKind::Void | TyKind::Unknown | TyKind::Inter(_) | TyKind::Filter(..) => false,
            _ => true,
        }
    }

    /// Whether `t`, in an input position, accepts everything (`Any`, or a variable with no
    /// bounds that isn't linked to an output).
    fn is_full_input(&self, t: &Ty, both: &HashSet<VarId>) -> bool {
        match &t.kind {
            TyKind::Any => true,
            TyKind::Var(v) => !both.contains(v) && self.vars[v.0 as usize].upper.is_empty(),
            TyKind::Union(xs) => xs.iter().any(|x| self.is_full_input(x, both)),
            _ => false,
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

    /// `Err $a | Err $b` as `Err ($a | $b)`.
    fn merge_payloads(members: Vec<Ty>) -> Vec<Ty> {
        let mut out: Vec<Ty> = Vec::new();
        for m in members {
            if let TyKind::Ctor(c, xs) = &m.kind {
                let same = out.iter_mut().find(|o| matches!(&o.kind, TyKind::Ctor(d, ys) if d == c && ys.len() == 1));
                if let (Some(o), [x]) = (same, &xs[..]) {
                    let TyKind::Ctor(_, ys) = &o.kind else { unreachable!() };
                    let both = mk(TyKind::Union(vec![ys[0].clone(), x.clone()]), o.prov);
                    *o = mk(TyKind::Ctor(c.clone(), vec![both]), o.prov);
                    continue;
                }
            }
            out.push(m);
        }
        out
    }

    /// `{ x: A } & { y: B }` as `{ x: A; y: B }`: a parameter gets a bound for each field it
    /// is read for.
    pub fn merge_modules(members: Vec<Ty>) -> Vec<Ty> {
        let mut out: Vec<Ty> = Vec::new();
        for m in members {
            let first = out.iter_mut().find(|o| matches!(o.kind, TyKind::Module(_)));
            match (&m.kind, first) {
                (TyKind::Module(b), Some(o)) => {
                    let TyKind::Module(a) = &o.kind else { unreachable!() };
                    *o = mk(TyKind::Module(merge_records(a, b)), o.prov);
                }
                _ => out.push(m),
            }
        }
        out
    }

    /// Drops union members that another member contains (`Nil` next to `List Int`).
    fn drop_covered(&self, members: Vec<Ty>) -> Vec<Ty> {
        let mut out: Vec<Ty> = Vec::new();
        for (i, m) in members.iter().enumerate() {
            let covered = members.iter().enumerate().any(|(j, o)| {
                i != j && !matches!(o.kind, TyKind::Var(_)) && self.is_sub(m, o) && (!self.is_sub(o, m) || j < i)
            });
            if !covered {
                out.push(m.clone());
            }
        }
        out
    }

    /// Turns `When` bounds into readable unions. `When(R, \\ P)` reads as `R | P`: what
    /// the function handles, plus what it removes first. A bound on one alternative
    /// (`When(Some Int, & Some Any)`) refines that alternative where it is listed.
    fn merge_whens(
        &self,
        members: Vec<Ty>,
        both: &HashSet<VarId>,
        names: &Names,
    ) -> Vec<Ty> {
        // Trial rendering, without claiming variable names.
        let text = |t: &Ty| {
            self.trials.set(self.trials.get() + 1);
            let s = self.show(t, false, both, &mut names.clone(), 0);
            self.trials.set(self.trials.get() - 1);
            s
        };
        let is_name = |t: &Ty| match &t.kind {
            TyKind::Var(_) => true,
            TyKind::Filter(b, _) => matches!(b.kind, TyKind::Var(_)),
            _ => false,
        };
        if self.trials.get() > 1 {
            return members.into_iter().filter(|m| !matches!(m.kind, TyKind::When(..))).collect();
        }
        // Next to `Number`, a bound about `None` or `Err` is already decided.
        let solid: Vec<Ty> = members.iter().filter(|m| !matches!(m.kind, TyKind::When(..)) && !is_open(m)).cloned().collect();
        let mut decided: Vec<Ty> = Vec::new();
        for m in members {
            let TyKind::When(r, ops) = &m.kind else {
                decided.push(m);
                continue;
            };
            match solid.iter().find_map(|s| self.decides(s, ops)) {
                Some(true) => self.flat_members(r, false, both, &mut decided),
                Some(false) => {}
                None => decided.push(m),
            }
        }
        let members = decided;
        let mut plain: Vec<Ty> = Vec::new();
        let mut unions: Vec<Vec<Ty>> = Vec::new();
        let mut refine: Vec<(Ty, Ty)> = Vec::new();
        for m in members {
            let TyKind::When(r, ops) = &m.kind else {
                plain.push(m);
                continue;
            };
            if let [FilterOp { pat, keep: true }] = ops[..] {
                refine.push((r.clone(), self.pat_type(pat)));
                continue;
            }
            let mut alts: Vec<Ty> = Vec::new();
            match &r.kind {
                TyKind::Union(xs) => flatten_written(xs, true, &mut alts),
                TyKind::Void => {}
                _ => alts.push(r.clone()),
            }
            for op in ops.iter() {
                let p = self.pat_type(op.pat);
                alts.push(if op.keep { self.without(&mk(TyKind::Any, p.prov), &p) } else { p });
            }
            if !alts.iter().any(|a| text(a) == "Any") {
                unions.push(self.drop_covered(alts));
            }
        }
        for (r, p) in refine {
            let (rt, pt) = (text(&r), text(&p));
            if rt == pt || rt == "Any" {
                continue;
            }
            let mut placed = false;
            for u in &mut unions {
                for a in u.iter_mut() {
                    if text(a) == pt {
                        *a = r.clone();
                        placed = true;
                    }
                }
            }
            placed = placed
                || plain.iter().any(|m| !is_name(m) && text(&self.within(m, &p)) == rt)
                || unions.iter().flatten().any(|m| !is_name(m) && text(&self.within(m, &p)) == rt);
            if !placed {
                let rest = self.without(&mk(TyKind::Any, p.prov), &p);
                unions.push(vec![r, rest]);
            }
        }
        // A union that a plain member already implies says nothing new.
        let implied = |u: &Vec<Ty>, plain: &[Ty]| {
            plain.iter().filter(|m| !is_name(m)).any(|m| u.iter().any(|a| self.is_sub(m, a) || text(m) == text(a)))
        };
        unions.retain(|u| !implied(u, &plain));
        for mut u in unions {
            plain.push(if u.len() == 1 { u.remove(0) } else { mk(TyKind::Union(u), Span::dummy()) });
        }
        plain
    }

    #[allow(clippy::too_many_arguments)]
    fn show_filter(
        &self,
        base: &Ty,
        ops: &[FilterOp],
        positive: bool,
        both: &HashSet<VarId>,
        names: &mut Names,
        paren: bool,
    ) -> String {
        let mut s = match &base.kind {
            TyKind::Var(v) if both.contains(v) => self.var_name(names, *v),
            TyKind::Var(_) => "Any".into(),
            _ => self.show(base, positive, both, names, 2),
        };
        let mut side = |keep: bool, prec: u8| -> Vec<String> {
            let pats: Vec<Ty> = ops.iter().filter(|o| o.keep == keep).map(|o| self.pat_type(o.pat)).collect();
            pats.iter().map(|p| self.show(p, positive, both, names, prec)).collect()
        };
        let kept = side(true, 1);
        let n_dropped = ops.iter().filter(|o| !o.keep).count();
        let dropped = side(false, 1);
        for k in &kept {
            s = format!("{s} & {k}");
        }
        if n_dropped > 0 {
            if !kept.is_empty() {
                s = format!("({s})");
            }
            let d = dropped.join(" | ");
            s = if n_dropped > 1 { format!("{s} \\ ({d})") } else { format!("{s} \\ {d}") };
        }
        if paren { format!("({s})") } else { s }
    }

    fn show(
        &self,
        t: &Ty,
        positive: bool,
        both: &HashSet<VarId>,
        names: &mut Names,
        prec: u8,
    ) -> String {
        // prec: 0 = top or a comma-separated list, 1 = function parameter or union member,
        // 2 = constructor argument or tuple element
        if self.to_show.get() == 0 {
            return "…".into();
        }
        self.to_show.set(self.to_show.get() - 1);
        if let TyKind::Var(v) = &t.kind {
            if self.showing.borrow().contains(&(*v, positive)) {
                return if both.contains(v) { self.var_name(names, *v) } else { "…".into() };
            }
            self.showing.borrow_mut().push((*v, positive));
            let s = self.show_node(t, positive, both, names, prec);
            self.showing.borrow_mut().pop();
            return s;
        }
        self.show_node(t, positive, both, names, prec)
    }

    fn show_node(
        &self,
        t: &Ty,
        positive: bool,
        both: &HashSet<VarId>,
        names: &mut Names,
        prec: u8,
    ) -> String {
        let wrap = |s: String, needs: bool| if needs { format!("({s})") } else { s };
        if let (Holds::Promised, true) = (&t.holds, self.may_carry(&holding(t, Holds::Unsaid))) {
            return wrap(format!("Pure {}", self.show_node(&holding(t, Holds::Unsaid), positive, both, names, 2)), prec >= 2);
        }
        match &t.kind {
            TyKind::Var(_) | TyKind::Union(_) | TyKind::Inter(_) | TyKind::Filter(..) | TyKind::When(..) => {
                let mut members = Vec::new();
                // A union in input position (or an intersection in output position) is
                // shown as written.
                match &t.kind {
                    TyKind::Union(xs) if !positive => flatten_written(xs, true, &mut members),
                    TyKind::Inter(xs) if positive => flatten_written(xs, false, &mut members),
                    _ => self.flat_members(t, positive, both, &mut members),
                }
                let written = match &t.kind {
                    TyKind::Union(_) => !positive,
                    TyKind::Inter(_) => positive,
                    _ => false,
                };
                let is_union = match &t.kind {
                    TyKind::Union(_) => true,
                    TyKind::Inter(_) => false,
                    _ => positive,
                };
                let full = |m: &Ty| if positive { matches!(m.kind, TyKind::Any) } else { self.is_full_input(m, both) };
                if is_union && members.iter().any(full) {
                    return "Any".into();
                }
                if !is_union {
                    if !positive {
                        members.retain(|m| !self.is_full_input(m, both));
                        // `'A & ('A | …)` is `'A`.
                        let names: Vec<VarId> =
                            members.iter().filter_map(|m| if let TyKind::Var(v) = m.kind { Some(v) } else { None }).collect();
                        members.retain(|m| match &m.kind {
                            TyKind::Union(xs) => !xs.iter().any(|x| matches!(x.kind, TyKind::Var(v) if names.contains(&v))),
                            _ => true,
                        });
                    }
                    members.retain(|m| !matches!(m.kind, TyKind::Any));
                    members = self.merge_whens(members, both, names);
                    // `(Int | Float | String) & Number` is `Number`.
                    let solid = |m: &Ty| !is_open(m) && !matches!(m.kind, TyKind::When(..) | TyKind::Filter(..));
                    let implied: Vec<bool> = members
                        .iter()
                        .enumerate()
                        .map(|(i, m)| {
                            solid(m)
                                && members.iter().enumerate().any(|(j, o)| {
                                    i != j && solid(o) && self.is_sub(o, m) && (!self.is_sub(m, o) || j < i)
                                })
                        })
                        .collect();
                    let mut implied = implied.into_iter();
                    members.retain(|_| implied.next() != Some(true));
                    members = Self::merge_modules(members);
                } else {
                    members = self.drop_covered(members);
                }
                if is_union {
                    members = Self::merge_payloads(members);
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
                // `Pure` goes around the others, if it says something about them.
                let pure = !is_union && members.iter().any(|m| matches!(m.kind, TyKind::Pure));
                if pure {
                    members.retain(|m| !matches!(m.kind, TyKind::Pure));
                    let rest = match &members[..] {
                        [] => "Any".into(),
                        [m] if matches!(m.kind, TyKind::Var(_)) && !written => match m.kind {
                            TyKind::Var(v) => self.var_name(names, v),
                            _ => unreachable!("just checked"),
                        },
                        [m] => self.show(m, positive, both, names, 2),
                        _ => self.show(&mk(TyKind::Inter(members), t.prov), true, both, names, 2),
                    };
                    return wrap(if rest.starts_with("Pure ") { rest } else { format!("Pure {rest}") }, prec >= 2);
                }
                let mut parts: Vec<String> = Vec::new();
                for m in &members {
                    let s = match &m.kind {
                        TyKind::Var(v) if !written => self.var_name(names, *v),
                        TyKind::Filter(b, ops) => {
                            let alone = members.len() == 1 && prec == 0;
                            self.show_filter(b, ops, positive, both, names, !alone)
                        }
                        _ => self.show(m, positive, both, names, if members.len() == 1 { prec } else { 1 }),
                    };
                    if !parts.contains(&s) {
                        parts.push(s);
                    }
                }
                let mut parts = simplify_parts(parts, is_union);
                // Variable names first and failures last: `'A & Number`, `'A | Int | Err $e`.
                parts.sort_by_key(|p| match p.trim_start_matches('(') {
                    p if p.starts_with('\'') => 0,
                    "None" => 2,
                    p if p.starts_with("Err ") => 3,
                    _ => 1,
                });
                // `'A & (Any \ P)` is `'A \ P`, and next to `Err 'E` it goes without saying that
                // `'A` is no `Err`.
                if !is_union && parts.len() == 2 && parts[0].starts_with('\'') {
                    if let Some(p) = parts[1].strip_prefix("(Any \\ ").and_then(|p| p.strip_suffix(')')) {
                        return wrap(format!("{} \\ {p}", parts[0]), prec >= 1);
                    }
                }
                if is_union && parts.iter().any(|p| p.starts_with("Err ")) {
                    if ["(Any \\ Err Any)", "Err Any"].iter().all(|p| parts.iter().any(|q| p == q)) {
                        return "Any".into();
                    }
                    for p in &mut parts {
                        match p.strip_prefix('(').and_then(|p| p.strip_suffix(" \\ Err Any)")) {
                            Some(name) if name.starts_with('\'') => *p = name.to_string(),
                            _ => {}
                        }
                    }
                }
                match parts.len() {
                    0 => if is_union { "Void".into() } else { "Any".into() },
                    1 => parts.into_iter().next().unwrap(),
                    _ => wrap(parts.join(if is_union { " | " } else { " & " }), prec >= 1),
                }
            }
            TyKind::Prim(p) => p.name().to_string(),
            TyKind::AtomLit(a) => format!("${a}"),
            TyKind::Lit(l) => match l {
                Lit::Ints(a, b) if a == b => a.to_string(),
                Lit::Ints(a, b) => format!("{a}..={b}"),
                Lit::Str(s) => format!("{s:?}"),
                Lit::Float(x) => format!("{:?}", f64::from_bits(*x)),
            },
            TyKind::Any => "Any".into(),
            TyKind::Pure => wrap("Pure Any".into(), prec >= 2),
            TyKind::Void => "Void".into(),
            TyKind::Unknown => "?".into(),
            // `S.R` is the type of a module.
            TyKind::Skolem(n, _) if n.contains('.') => n.to_string(),
            TyKind::Skolem(n, _) => match n.strip_prefix('^') {
                Some(param) => param.to_string(),
                None => format!("'{}", n.trim_start_matches('\'')),
            },
            TyKind::Param(i) => format!("'P{i}"),
            TyKind::Family(n, Some(id)) if !self.shown_inside.borrow().contains(id) => self.abstract_name(*id, n),
            TyKind::Family(n, _) => n.to_string(),
            TyKind::Applied(h, xs) if self.is_given(h) => {
                let now = if xs.is_empty() { self.known_family(h) } else { self.applied_now(t) };
                self.show(&now.expect("it is known"), positive, both, names, prec)
            }
            TyKind::Applied(h, xs) => {
                let h = match h.kind {
                    TyKind::Var(v) => self.family_name(v, names),
                    _ => self.show(h, positive, both, names, 2),
                };
                let parts: Vec<String> = xs.iter().map(|x| format!(" {}", self.show(x, positive, both, names, 2))).collect();
                wrap(format!("{h}{}", parts.concat()), prec >= 2 && !xs.is_empty())
            }
            TyKind::Fn(ps, r) => {
                let lhs = if ps.len() == 1 && !matches!(ps[0].kind, TyKind::Tuple(_) | TyKind::Fn(..)) {
                    self.show(&ps[0], !positive, both, names, 1)
                } else {
                    let params: Vec<String> = ps.iter().map(|p| self.show(p, !positive, both, names, 0)).collect();
                    format!("({})", params.join(", "))
                };
                let s = format!("{lhs} -> {}", self.show(r, positive, both, names, 0));
                wrap(s, prec >= 1)
            }
            TyKind::Needs(ns, r) => {
                self.name_needed(ns, both, names);
                let needs: Vec<String> = ns
                    .iter()
                    .map(|n| format!("{}: {}", n.name, self.show_need(n, !positive, both, names)))
                    .collect();
                let s = format!(".{{{}}} -> {}", needs.join("; "), self.show(r, positive, both, names, 0));
                wrap(s, prec >= 1)
            }
            TyKind::Tuple(xs) => {
                let parts: Vec<String> = xs.iter().map(|x| self.show(x, positive, both, names, 2)).collect();
                wrap(parts.join(" * "), prec >= 1)
            }
            TyKind::Exists(_, b) => self.show(b, positive, both, names, prec),
            TyKind::Module(r) => {
                let field = |f: &Field| {
                    let ty = self.show(&f.ty, positive, both, names, 0);
                    format!("{}{}: {ty}", f.name, if f.optional { "?" } else { "" })
                };
                let own: Vec<u32> = r.types.iter().filter(|t| shown_as_kind(t)).filter_map(defines).collect();
                let n = self.shown_inside.borrow().len();
                self.shown_inside.borrow_mut().extend(own);
                // The types say what the constructors are.
                let fields: Vec<String> = r.fields.iter().filter(|f| !is_type_name(&f.name) && !f.name.starts_with(IMPLICIT)).map(field).collect();
                let mut all: Vec<String> = r.types.iter().filter(|t| !self.is_listed_variant(t, r)).map(|t| self.show_type_member(t, both, names)).collect();
                all.extend(fields);
                self.shown_inside.borrow_mut().truncate(n);
                if all.is_empty() { "{}".into() } else { format!("{{ {} }}", all.join("; ")) }
            }
            TyKind::Forall(_, b) => self.show(b, positive, both, names, prec),
            TyKind::Ctor(c, xs) | TyKind::Sum(c, xs) | TyKind::Abstract(c, _, xs) => {
                let c = match &t.kind {
                    TyKind::Abstract(_, id, _) if !self.shown_inside.borrow().contains(id) => self.abstract_name(*id, c),
                    _ => c.to_string(),
                };
                if xs.is_empty() {
                    return c;
                }
                let parts: Vec<String> = xs.iter().map(|x| self.show(x, positive, both, names, 2)).collect();
                wrap(format!("{c} {}", parts.join(" ")), prec >= 2)
            }
        }
    }
}

impl Solver {
    /// The signature that an implicit argument needs, as it was written if it was.
    fn show_need(&self, n: &Need, positive: bool, both: &HashSet<VarId>, names: &mut Names) -> String {
        let Some(w) = &n.written else { return self.show(&n.ty, positive, both, names, 0) };
        let args: Vec<String> = w.args.iter().map(|(t, input)| format!(" {}", self.show(t, positive == *input, both, names, 2))).collect();
        format!("{}{}", w.name, args.concat())
    }

    /// `show_need` on its own: what a place needs.
    pub fn display_need(&self, n: &Need) -> String {
        let t = mk(TyKind::Needs(Rc::from([n.clone()]), prim(Prim::Unit, n.ty.prov)), n.ty.prov);
        let shown = self.display(&t, true);
        let start = n.name.len() + 4;
        shown[start..shown.len() - "} -> ()".len()].to_string()
    }

    /// Whether `t` is a constructor of a sum that the module has too.
    fn is_listed_variant(&self, t: &TypeMember, r: &Record) -> bool {
        let TyKind::Ctor(c, _) = &t.ty.kind else { return false };
        r.types.iter().any(|s| matches!(&s.ty.kind, TyKind::Sum(n, _) if self.owned_by(c, n)))
    }

    /// `Shape :: geo.Shape`, or `Shape: Type` if only the module knows what it is.
    fn show_type_member(&self, t: &TypeMember, both: &HashSet<VarId>, names: &mut Names) -> String {
        if shown_as_kind(t) {
            return format!("{}: {}", t.name, milo_syntax::ast::kind_of(t.params.len()));
        }
        // `Queue :: List` rather than `Queue A :: List A`.
        if let TyKind::Sum(_, args) | TyKind::Ctor(_, args) | TyKind::Abstract(_, _, args) = &t.ty.kind {
            let own = |(a, p): (&Ty, &u32)| matches!(a.kind, TyKind::Skolem(_, id) if id == *p);
            if !args.is_empty() && args.len() == t.params.len() && args.iter().zip(t.params.iter()).all(own) {
                let shown = self.display(&t.ty, true);
                return format!("{} :: {}", t.name, shown.split(' ').next().unwrap_or(&shown));
            }
        }
        let params: Vec<String> = t.param_names().iter().map(|p| format!(" {p}")).collect();
        let of = if t.ty.has(Has::VAR) { self.show(&t.ty, true, both, names, 0) } else { self.display(&t.ty, true) };
        format!("{}{} :: {of}", t.name, params.concat())
    }
}

/// Whether a type member is an abstract type under its own name.
fn shown_as_kind(t: &TypeMember) -> bool {
    matches!(&t.ty.kind, TyKind::Abstract(n, ..) if **n == *t.name) && defines(t).is_some()
}

/// The next free letter, for a variable without a name.
fn new_name(names: &mut Names, v: VarId) -> String {
    if let Some(name) = names.get(&v) {
        return name.clone();
    }
    let letter = |n: usize| {
        let letter = (b'A' + (n % 26) as u8) as char;
        if n < 26 { format!("'{letter}") } else { format!("'{letter}{}", n / 26) }
    };
    // Names like `'F` for types that take types are taken out of order.
    let mut n = names.values().filter(|n| n.starts_with('\'')).count();
    if names.values().any(|m| *m == letter(n)) || n > 0 && !names.values().any(|m| *m == letter(n - 1)) {
        n = (0..).find(|n| !names.values().any(|m| *m == letter(*n))).expect("they don't end");
    }
    let name = letter(n);
    names.insert(v, name.clone());
    name
}

/// Members of a written union (or intersection), with nested ones flattened.
pub fn flatten_written(xs: &[Ty], union: bool, out: &mut Vec<Ty>) {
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

/// The fields of both: a module that is an `a` and a `b`.
pub fn merge_records(a: &Record, b: &Record) -> Record {
    let mut fields = a.fields.clone();
    for f in &b.fields {
        match fields.iter_mut().find(|g| g.name == f.name) {
            Some(g) => {
                g.optional &= f.optional;
                if !Rc::ptr_eq(&g.ty, &f.ty) {
                    g.ty = mk(TyKind::Inter(vec![g.ty.clone(), f.ty.clone()]), g.ty.prov);
                }
            }
            None => fields.push(f.clone()),
        }
    }
    let mut types = a.types.clone();
    types.extend(b.types.iter().filter(|t| a.get_type(&t.name).is_none()).cloned());
    Record { fields, types, exact: a.exact || b.exact, declared: a.declared || b.declared }
}

/// Adds to `own` how `t` uses each parameter: `(as an output, as an input)`.
fn param_uses(t: &Ty, positive: bool, sums: &HashMap<Rc<str>, Vec<(bool, bool)>>, own: &mut [(bool, bool)]) {
    match &t.kind {
        TyKind::Param(i) => {
            if let Some(u) = own.get_mut(*i as usize) {
                *(if positive { &mut u.0 } else { &mut u.1 }) = true;
            }
        }
        TyKind::Sum(n, args) => {
            for (i, a) in args.iter().enumerate() {
                let (output, input) = sums.get(n).and_then(|s| s.get(i).copied()).unwrap_or((true, false));
                if output {
                    param_uses(a, positive, sums, own);
                }
                if input {
                    param_uses(a, !positive, sums, own);
                }
            }
        }
        // Types are compared for equality there.
        TyKind::Abstract(..) | TyKind::Applied(..) => parts(t).into_iter().for_each(|(a, _)| [true, false].iter().for_each(|p| param_uses(a, *p, sums, own))),
        TyKind::Module(r) => {
            r.fields.iter().for_each(|f| param_uses(&f.ty, positive, sums, own));
            r.types.iter().for_each(|m| [true, false].iter().for_each(|p| param_uses(&m.ty, *p, sums, own)));
        }
        _ => parts(t).into_iter().for_each(|(x, input)| param_uses(x, positive != input, sums, own)),
    }
}
