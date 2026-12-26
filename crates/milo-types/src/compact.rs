//! Smaller types for generic definitions (see DESIGN.md, "Compact types").
//!
//! Inference leaves a function with a graph of variables: one for each step of its body, and
//! those of everything it calls. Each use copies that graph, so without this a function's type
//! would be as large as all the code below it. What a use can see is much less: what each input
//! has to accept, what each output can hold, and which inputs end up in which outputs.

use crate::narrow::{is_open, is_void, FilterOp};
use crate::solve::{OpVar, Solver};
use crate::types::*;
use milo_syntax::Span;
use std::collections::{BTreeMap, BTreeSet};
use milo_syntax::hash::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// How a place in a type is used: values come out of it, go into it, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Side {
    In,
    Out,
    Both,
}

impl Side {
    fn flip(self) -> Side {
        match self {
            Side::In => Side::Out,
            Side::Out => Side::In,
            Side::Both => Side::Both,
        }
    }

    /// The side of the types directly inside.
    fn through(self, input: bool) -> Side {
        if input { self.flip() } else { self }
    }

    fn uses(self) -> &'static [Side] {
        match self {
            Side::In => &[Side::In],
            Side::Out => &[Side::Out],
            Side::Both => &[Side::In, Side::Out],
        }
    }
}

/// A variable of the old type, seen from one side. It is a variable of the new one.
type Place = (VarId, Side);

/// What a place comes down to: the variables on the way, and the types at the ends.
#[derive(Default)]
struct Reach {
    vars: Vec<VarId>,
    ends: Vec<Ty>,
    /// What `follow` has been through.
    seen: HashSet<VarId>,
    filtered: HashSet<(VarId, Vec<FilterOp>)>,
}

/// The filters that a value has passed, in order and without repetitions.
type Passed = Vec<FilterOp>;

/// A variable with more sets of filters than this counts as having none.
const MAX_PASSED: usize = 8;

/// A type with more places than this is an error. Each use would copy them all, and a few more
/// definitions could take all the time and memory there is. Real code has some tens.
///
/// A module gets `MEMBER_PLACES` more for each member, up to `MAX_MEMBERS`: a long file is no
/// mistake.
const MAX_PLACES: usize = 2_000;
const MEMBER_PLACES: usize = 10;
const MAX_MEMBERS: usize = 10_000;

/// How many places `t` can have.
pub fn max_places(t: &Ty) -> usize {
    let mut members = 0;
    let mut todo = vec![t];
    while let Some(t) = todo.pop() {
        if let (TyKind::Module(r), true) = (&t.kind, members < MAX_MEMBERS) {
            members += r.fields.len();
            todo.extend(r.fields.iter().map(|f| &f.ty));
        }
    }
    MAX_PLACES + MEMBER_PLACES * members.min(MAX_MEMBERS)
}

/// An operator that inputs can reach, and where.
struct Op {
    var: VarId,
    info: OpVar,
    /// The kinds of values that already reach it, by what they are.
    heads: BTreeMap<String, Ty>,
    places: BTreeSet<Place>,
}

struct Compact<'a> {
    s: &'a mut Solver,
    /// How many places are too many.
    most: usize,
    /// Variables above this level belong to the type. The others stay as they are.
    level: u32,
    /// What each side of a variable reaches. A `Both` is in here as an `In` and an `Out`.
    reach: HashMap<Place, Rc<Reach>>,
    places: Vec<Place>,
    /// What the values that a use puts in a variable have passed, for each way to get there.
    passed: HashMap<VarId, Vec<Passed>>,
    /// For each variable that links an input to an output, the variable that stands for it.
    links: HashMap<VarId, Ty>,
    /// The operators to keep, by place.
    ops: HashMap<Place, Vec<Ty>>,
    built: HashMap<Place, Ty>,
    /// Places that are being built, and whether something inside them came back to them.
    building: HashMap<Place, bool>,
    /// The places that say the same thing share a variable.
    same: HashMap<(Side, Vec<String>), Ty>,
}

impl Solver {
    /// A type that every use of `t`, generalized at `level`, can use instead. `None` if it has
    /// more places than `max_places`.
    pub fn compact(&mut self, t: &Ty, level: u32) -> Option<Ty> {
        if self.level_of(t) <= level {
            return Some(t.clone());
        }
        let mut c = Compact {
            most: max_places(t),
            s: self,
            level,
            reach: HashMap::default(),
            places: Vec::new(),
            passed: HashMap::default(),
            links: HashMap::default(),
            ops: HashMap::default(),
            built: HashMap::default(),
            building: HashMap::default(),
            same: HashMap::default(),
        };
        c.find(t, None);
        if c.places.len() > c.most {
            return None;
        }
        if c.reach.values().any(|r| r.ends.iter().any(|t| matches!(t.kind, TyKind::Filter(..)))) {
            // Now it is known which filters let nothing through.
            let passed = c.find_passed(t);
            c.find(t, Some(passed));
        }
        c.link();
        c.keep_ops();
        Some(c.rebuild(t, Side::Out))
    }
}

impl Compact<'_> {
    fn is_own(&self, v: VarId) -> bool {
        self.s.vars[v.0 as usize].level > self.level
    }

    /// The types directly inside `t`, and how each is used.
    fn inside(&self, t: &Ty, side: Side) -> Vec<(Ty, Side)> {
        let mut found: Vec<(Ty, Side)> = match &t.kind {
            TyKind::Sum(n, xs) => xs.iter().enumerate().map(|(i, x)| (x.clone(), self.argument(n, i, side))).collect(),
            // Nothing says how its values use the arguments.
            TyKind::Abstract(..) | TyKind::Applied(..) => parts(t).into_iter().map(|(x, _)| (x.clone(), Side::Both)).collect(),
            TyKind::Module(r) => {
                let fields = r.fields.iter().map(|f| (f.ty.clone(), side));
                fields.chain(r.types.iter().map(|m| (m.ty.clone(), Side::Both))).collect()
            }
            _ => parts(t).into_iter().map(|(x, input)| (x.clone(), side.through(input))).collect(),
        };
        found.extend(captures(t).iter().map(|c| (c.ty.clone(), Side::Out)));
        found
    }

    fn argument(&self, sum: &str, i: usize, side: Side) -> Side {
        match self.s.sum_variance(sum, i) {
            Variance::Covariant => side,
            Variance::Contravariant => side.flip(),
            Variance::Invariant => Side::Both,
        }
    }

    // ---- What there is ---------------------------------------------------------------------

    /// Finds the places inside `t`.
    fn find(&mut self, t: &Ty, passed: Option<HashMap<VarId, Vec<Passed>>>) {
        self.passed = passed.unwrap_or_default();
        self.reach.clear();
        self.places.clear();
        let mut todo = vec![(t.clone(), Side::Out)];
        while let Some((t, side)) = todo.pop() {
            if self.places.len() > self.most {
                return;
            }
            let TyKind::Var(v) = t.kind else {
                let t = self.s.applied_now(&t).unwrap_or(t);
                todo.extend(self.inside(&t, side));
                continue;
            };
            if !self.is_own(v) {
                continue;
            }
            for &side in side.uses() {
                if self.reach.contains_key(&(v, side)) {
                    continue;
                }
                let mut reach = Reach::default();
                self.follow(&t, side, &mut reach);
                todo.extend(reach.ends.iter().map(|x| (x.clone(), side)));
                self.reach.insert((v, side), Rc::new(reach));
                self.places.push((v, side));
            }
        }
    }

    /// Goes through the places again, with what values have passed on the way to each.
    fn find_passed(&self, t: &Ty) -> HashMap<VarId, Vec<Passed>> {
        let mut found: HashMap<Place, Vec<Passed>> = HashMap::default();
        let mut todo = vec![(t.clone(), Side::Out, Passed::new())];
        while let Some((t, side, mut passed)) = todo.pop() {
            let TyKind::Var(v) = t.kind else {
                let t = self.s.applied_now(&t).unwrap_or(t);
                // `x <: When(R, ops)`: what is left of `x` goes into `R`. Anywhere else, a value
                // comes out of another one, and nothing is known about it.
                match &t.kind {
                    TyKind::When(_, ops) => passed.extend(ops.iter().filter(|o| !passed.contains(o)).copied().collect::<Vec<_>>()),
                    _ => passed.clear(),
                }
                passed.sort_unstable();
                todo.extend(self.inside(&t, side).into_iter().map(|(x, side)| (x, side, passed.clone())));
                continue;
            };
            if !self.is_own(v) {
                continue;
            }
            for &side in side.uses() {
                let before = found.entry((v, side)).or_default();
                if before.iter().any(|b| b.iter().all(|o| passed.contains(o))) {
                    continue;
                }
                let passed = if side == Side::Out || before.len() >= MAX_PASSED { Passed::new() } else { passed.clone() };
                before.push(passed.clone());
                todo.extend(self.reach[&(v, side)].ends.iter().map(|x| (x.clone(), side, passed.clone())));
            }
        }
        let mut out: HashMap<VarId, Vec<Passed>> = HashMap::default();
        for ((v, _), passed) in found.into_iter().filter(|((_, side), _)| *side == Side::In) {
            for w in &self.reach[&(v, Side::In)].vars {
                let all = out.entry(*w).or_default();
                for p in &passed {
                    if !all.contains(p) {
                        all.push(p.clone());
                    }
                }
            }
        }
        out
    }

    fn follow(&self, t: &Ty, side: Side, out: &mut Reach) {
        match &t.kind {
            TyKind::Var(v) if self.is_own(*v) => {
                if out.seen.insert(*v) {
                    out.vars.push(*v);
                    let st = &self.s.vars[v.0 as usize];
                    let bounds = if side == Side::Out { &st.lower } else { &st.upper };
                    bounds.iter().for_each(|b| self.follow(b, side, out));
                }
            }
            TyKind::Union(xs) if side == Side::Out => xs.iter().for_each(|x| self.follow(x, side, out)),
            TyKind::Inter(xs) if side == Side::In => xs.iter().for_each(|x| self.follow(x, side, out)),
            TyKind::Filter(b, ops) if side == Side::Out => {
                let TyKind::Var(v) = b.kind else { return out.ends.push(t.clone()) };
                let Some(rest) = self.only_known(v, ops) else { return out.ends.push(t.clone()) };
                if out.filtered.insert((v, ops.to_vec())) {
                    rest.iter().for_each(|x| self.follow(x, side, out));
                }
            }
            _ => out.ends.push(self.s.applied_now(t).unwrap_or_else(|| t.clone())),
        }
    }

    /// What gets out of `v` through a filter, if no use can put anything in `v` that does: after
    /// `y := x ?`, there is no `Err` in `y`.
    fn only_known(&self, v: VarId, ops: &[FilterOp]) -> Option<Vec<Ty>> {
        if !self.is_own(v) || self.passed.is_empty() {
            return None;
        }
        let mut inside = Reach::default();
        self.follow_plain(v, &mut inside);
        let any = mk(TyKind::Any, Span::dummy());
        let stopped = |passed: &Passed| is_void(&self.s.filter_all(&self.s.filter_all(&any, passed), ops));
        let empty = |v: &VarId| self.passed.get(v).is_none_or(|all| all.iter().all(stopped));
        if !inside.vars.iter().all(empty) {
            return None;
        }
        Some(inside.ends.iter().map(|t| self.s.filter_all(t, ops)).filter(|t| !is_void(t)).collect())
    }

    /// `follow` for what is in `v`, with the filters as they are.
    fn follow_plain(&self, v: VarId, out: &mut Reach) {
        if !out.seen.insert(v) {
            return;
        }
        out.vars.push(v);
        for l in &self.s.vars[v.0 as usize].lower {
            match &l.kind {
                TyKind::Var(w) if self.is_own(*w) => self.follow_plain(*w, out),
                _ => out.ends.push(self.s.applied_now(l).unwrap_or_else(|| l.clone())),
            }
        }
    }

    // ---- Which inputs end up in which outputs ----------------------------------------------

    /// Finds the variables that link inputs to outputs. Two that come together wherever values
    /// go in, or wherever they come out, are one (Simple-sub, §4.3).
    fn link(&mut self) {
        let mut on: [HashSet<VarId>; 2] = Default::default();
        for p in &self.places {
            on[(p.1 == Side::Out) as usize].extend(&self.reach[p].vars);
        }
        let mut vars: Vec<VarId> = on[0].intersection(&on[1]).copied().collect();
        vars.sort_unstable();
        let linked: HashSet<VarId> = vars.iter().copied().collect();
        let mut together: [HashMap<VarId, BTreeSet<VarId>>; 2] = Default::default();
        for p in &self.places {
            let here: BTreeSet<VarId> = self.reach[p].vars.iter().filter(|v| linked.contains(v)).copied().collect();
            let side = &mut together[(p.1 == Side::Out) as usize];
            for v in &here {
                match side.get_mut(v) {
                    Some(set) => set.retain(|w| here.contains(w)),
                    None => {
                        side.insert(*v, here.clone());
                    }
                }
            }
        }
        let mut stands_for: HashMap<VarId, Vec<VarId>> = vars.iter().map(|v| (*v, vec![*v])).collect();
        for a in &vars {
            if !stands_for.contains_key(a) {
                continue;
            }
            let pair = |together: &[HashMap<VarId, BTreeSet<VarId>>; 2]| {
                together.iter().find_map(|side| {
                    side.get(a)?.iter().copied().find(|b| b != a && side.get(b).is_some_and(|set| set.contains(a)))
                })
            };
            while let Some(b) = pair(&together) {
                merge(&mut together, *a, b);
                let more = stands_for.remove(&b).expect("it isn't merged yet");
                stands_for.get_mut(a).expect("it isn't merged yet").extend(more);
            }
        }
        for a in &vars {
            let Some(group) = stands_for.get(a) else { continue };
            let link = self.s.fresh(self.level + 1, self.s.vars[a.0 as usize].prov);
            // What is known about all of them.
            let mut known = self.known(group[0]);
            for v in &group[1..] {
                let others: HashSet<String> = self.known(*v).into_iter().map(|(k, _)| k).collect();
                known.retain(|(k, _)| others.contains(k));
            }
            self.set(&link, Vec::new(), known.into_iter().map(|(_, t)| t).collect());
            self.links.extend(group.iter().map(|v| (*v, link.clone())));
        }
    }

    /// The types without variables that everything in `v` has.
    fn known(&self, v: VarId) -> Vec<(String, Ty)> {
        let mut out: Vec<(String, Ty)> = Vec::new();
        for t in self.s.known_uppers(v) {
            let key = key(&t);
            if !out.iter().any(|(k, _)| *k == key) {
                out.push((key, t));
            }
        }
        out
    }

    fn set(&mut self, var: &Ty, lower: Vec<Ty>, upper: Vec<Ty>) {
        let TyKind::Var(v) = var.kind else { unreachable!("made by `fresh`") };
        let st = &mut self.s.vars[v.0 as usize];
        (st.lower, st.upper) = (lower, upper);
    }

    fn uppers(&self, var: &Ty) -> &Vec<Ty> {
        let TyKind::Var(v) = var.kind else { unreachable!("made by `fresh`") };
        &self.s.vars[v.0 as usize].upper
    }

    // ---- Operators -------------------------------------------------------------------------

    /// Keeps the operators that inputs can reach, since a use may give them a mix of types. An
    /// operator that another one stands in for (it has the same inputs and more) can go.
    fn keep_ops(&mut self) {
        let mut inputs: HashMap<VarId, BTreeSet<Place>> = HashMap::default();
        for p in self.places.iter().filter(|p| p.1 == Side::In) {
            for v in &self.reach[p].vars {
                inputs.entry(*v).or_default().insert(*p);
            }
        }
        let mut found: BTreeSet<VarId> = self.reach.values().flat_map(|r| &r.vars).copied().collect();
        found.retain(|v| self.s.op_of(*v).is_some());
        let mut ops: Vec<Op> = Vec::new();
        for var in found {
            // An input of an outer function reaches it through a copy, which is only recorded as
            // something that flows in (see `extrude`).
            let mut inside = Reach::default();
            self.follow_plain(var, &mut inside);
            let places: BTreeSet<Place> = inside.vars.iter().filter_map(|v| inputs.get(v)).flatten().copied().collect();
            if places.is_empty() {
                continue;
            }
            let info = self.s.op_of(var).expect("the others were dropped").clone();
            ops.push(Op { var, info, heads: self.heads(self.s.whole_op(var)), places });
        }
        // Whatever is a mix for `b` is one for `a` too.
        let covers = |a: &Op, b: &Op| {
            a.info.class == b.info.class
                && b.places.is_subset(&a.places)
                && b.heads.keys().all(|k| a.heads.contains_key(k))
        };
        let mut kept: Vec<Op> = Vec::new();
        for o in ops {
            if kept.iter().any(|k| covers(k, &o)) {
                continue;
            }
            kept.retain(|k| !covers(&o, k));
            kept.push(o);
        }
        for o in kept {
            let var = self.s.fresh(self.level + 1, self.s.vars[o.var.0 as usize].prov);
            self.set(&var, o.heads.into_values().collect(), Vec::new());
            self.s.mark_op(&var, OpVar { inside: None, ..o.info });
            for p in o.places {
                self.ops.entry(p).or_default().push(var.clone());
            }
        }
    }

    /// What reaches an operator already: one type of each kind, and variables from outside.
    fn heads(&self, v: VarId) -> BTreeMap<String, Ty> {
        let mut out = BTreeMap::new();
        for (name, span) in self.s.lower_heads(v) {
            let t = match &*name {
                "Int" => prim(Prim::Int, span),
                "Float" => prim(Prim::Float, span),
                "String" => prim(Prim::String, span),
                "List" => mk(TyKind::Sum(Rc::from("List"), vec![mk(TyKind::Any, span)]), span),
                _ => continue,
            };
            out.entry(name).or_insert(t);
        }
        let mut reach = Reach::default();
        self.follow(&mk(TyKind::Var(v), Span::dummy()), Side::Out, &mut reach);
        let outside = |t: &Ty| match &t.kind {
            TyKind::Var(_) => true,
            TyKind::Filter(b, _) => matches!(b.kind, TyKind::Var(w) if !self.is_own(w)),
            _ => false,
        };
        out.extend(reach.ends.into_iter().filter(outside).map(|t| (key(&t), t)));
        out
    }

    // ---- The new type ----------------------------------------------------------------------

    fn rebuild(&mut self, t: &Ty, side: Side) -> Ty {
        let now = self.s.applied_now(t);
        let t = now.as_ref().unwrap_or(t);
        match &t.kind {
            TyKind::Var(v) if self.is_own(*v) => self.place(*v, side),
            _ if self.s.level_of(t) <= self.level => t.clone(),
            TyKind::Filter(b, ops) => {
                let b = self.rebuild(b, side);
                self.s.filter_all(&b, ops)
            }
            TyKind::When(b, ops) => {
                let b = self.rebuild(b, side);
                self.s.when(&b, ops)
            }
            _ => {
                let mut sides = self.inside(t, side).into_iter().map(|(_, side)| side);
                map_parts(t, &mut |x, _| self.rebuild(x, sides.next().expect("one for each part")))
            }
        }
    }

    fn place(&mut self, v: VarId, side: Side) -> Ty {
        if let Some(t) = self.built.get(&(v, side)) {
            if let Some(again) = self.building.get_mut(&(v, side)) {
                *again = true;
            }
            return t.clone();
        }
        // A place with nothing but one variable is that variable.
        if let Some(t) = self.only(v, side) {
            self.built.insert((v, side), t.clone());
            return t;
        }
        let var = self.s.fresh(self.level + 1, self.s.vars[v.0 as usize].prov);
        self.built.insert((v, side), var.clone());
        self.building.insert((v, side), false);
        let known: Vec<Ty> = self.known(v).into_iter().map(|(_, t)| t).collect();
        // Filters look at this.
        self.set(&var, Vec::new(), known.clone());
        let mut keys = Vec::new();
        let mut bounds: [Vec<Ty>; 2] = Default::default();
        for &s in side.uses() {
            let (types, own) = self.bounds(v, s);
            keys.extend(own);
            keys.push("/".into());
            bounds[(s == Side::Out) as usize] = types;
        }
        let [upper, lower] = bounds;
        let upper = if side == Side::Out { known } else { upper };
        self.set(&var, lower, upper);
        let again = self.building.remove(&(v, side)).unwrap_or(false);
        if again {
            return var;
        }
        // `When(When(R, P), P)` is `When(R, P)`, if the outer one can see the inner one.
        if let (Side::In, [t]) = (side, &self.uppers(&var)[..]) {
            if matches!(t.kind, TyKind::When(..)) {
                let t = t.clone();
                self.built.insert((v, side), t.clone());
                return t;
            }
        }
        let t = self.same.entry((side, keys)).or_insert(var).clone();
        self.built.insert((v, side), t.clone());
        t
    }

    fn only(&self, v: VarId, side: Side) -> Option<Ty> {
        let mut found: Option<Ty> = None;
        for &side in side.uses() {
            if self.ops.contains_key(&(v, side)) {
                return None;
            }
            let reach = &self.reach[&(v, side)];
            for t in reach.vars.iter().filter_map(|v| self.links.get(v)).chain(&reach.ends) {
                match (&t.kind, &found) {
                    (TyKind::Var(_), None) => found = Some(t.clone()),
                    (TyKind::Var(w), Some(f)) if matches!(f.kind, TyKind::Var(x) if x == *w) => {}
                    _ => return None,
                }
            }
        }
        found
    }

    /// The bounds of the new variable for a place, and what they are, without repetitions.
    fn bounds(&mut self, v: VarId, side: Side) -> (Vec<Ty>, Vec<String>) {
        let reach = self.reach[&(v, side)].clone();
        let mut out = Vec::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        let mut add = |t: Ty| {
            if keys.insert(key(&t)) {
                out.push(t);
            }
        };
        // What is known comes first. Then an argument that doesn't fit stops there, and isn't
        // reported again wherever the result is used.
        let (known, others): (Vec<&Ty>, Vec<&Ty>) = reach.ends.iter().partition(|t| self.s.level_of(t) <= self.level && !is_open(t));
        known.into_iter().for_each(|t| add(t.clone()));
        reach.vars.iter().filter_map(|v| self.links.get(v)).for_each(|t| add(t.clone()));
        self.ops.get(&(v, side)).into_iter().flatten().for_each(|t| add(t.clone()));
        for t in others {
            add(self.rebuild(t, side));
        }
        (out, keys.into_iter().collect())
    }
}

/// Makes `b` another name of `a`: it now occurs wherever either of them did.
fn merge(together: &mut [HashMap<VarId, BTreeSet<VarId>>; 2], a: VarId, b: VarId) {
    for side in together {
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

/// Text that is the same for types that are the same. Types that it can't tell are the same may
/// have different ones.
fn key(t: &Ty) -> String {
    let mut out = String::new();
    write_key(t, &mut out);
    out
}

fn write_key(t: &Ty, out: &mut String) {
    let list = |xs: &[Ty], out: &mut String| {
        for x in xs {
            write_key(x, out);
            out.push(',');
        }
        out.push(')');
    };
    match &t.holds {
        Holds::Unsaid => {}
        Holds::Promised => out.push('!'),
        Holds::Only(cs) => {
            out.push('<');
            cs.iter().for_each(|c| write_key(&c.ty, out));
            out.push('>');
        }
    }
    let _ = match &t.kind {
        TyKind::Var(v) => write!(out, "v{}", v.0),
        TyKind::Prim(p) => write!(out, "{}", p.name()),
        TyKind::AtomLit(a) => write!(out, "${a}"),
        TyKind::Any => write!(out, "Any"),
        TyKind::Pure => write!(out, "Pure"),
        TyKind::Void => write!(out, "Void"),
        TyKind::Unknown => write!(out, "?"),
        TyKind::Skolem(_, id) => write!(out, "s{id}"),
        TyKind::Fn(ps, r) => {
            out.push('(');
            list(ps, out);
            write_key(r, out);
            Ok(())
        }
        TyKind::Needs(ns, r) => {
            for n in ns.iter() {
                let _ = write!(out, "n{}:", n.name);
                write_key(&n.ty, out);
                out.push(',');
            }
            write_key(r, out);
            Ok(())
        }
        TyKind::Tuple(xs) => write!(out, "*(").map(|()| list(xs, out)),
        TyKind::Union(xs) => write!(out, "|(").map(|()| list(xs, out)),
        TyKind::Inter(xs) => write!(out, "&(").map(|()| list(xs, out)),
        TyKind::Ctor(c, xs) => write!(out, "c {c}(").map(|()| list(xs, out)),
        TyKind::Sum(n, xs) => write!(out, "t {n}(").map(|()| list(xs, out)),
        TyKind::Abstract(_, id, xs) => write!(out, "a{id}(").map(|()| list(xs, out)),
        TyKind::Family(n, id) => write!(out, "k{n}{}", id.unwrap_or(0)),
        TyKind::Applied(h, xs) => {
            out.push('@');
            write_key(h, out);
            out.push('(');
            list(xs, out);
            Ok(())
        }
        TyKind::Filter(b, ops) | TyKind::When(b, ops) => {
            out.push(if matches!(t.kind, TyKind::When(..)) { 'w' } else { 'f' });
            for o in ops.iter() {
                let _ = write!(out, "{}{}", if o.keep { '&' } else { '\\' }, o.pat.0);
            }
            out.push('(');
            write_key(b, out);
            out.push(')');
            Ok(())
        }
        TyKind::Module(r) if r.types.is_empty() => {
            let _ = write!(out, "m{}{}(", r.exact as u8, r.declared as u8);
            for f in &r.fields {
                let _ = write!(out, "{}{}:", f.name, if f.optional { "?" } else { "" });
                write_key(&f.ty, out);
                out.push(',');
            }
            out.push(')');
            Ok(())
        }
        _ => write!(out, "@{}", Rc::as_ptr(t) as usize),
    };
}
