//! Exhaustiveness, reachability and `$deepTypeTest` (slice 3.3; see DESIGN.md,
//! "Exhaustiveness and reachability").
//!
//! A match is checked in two steps:
//!
//! 1. **Where it is written** (`shape_match`), a scrutinee whose type isn't known yet, such as
//!    an unannotated parameter, gets the type its patterns describe: `0` an `Int`, `Some _`
//!    an `Option`.
//! 2. **Once its group of definitions is inferred** (`check_matches`), its patterns are
//!    subtracted from its type, one by one. A pattern that meets nothing is unreachable, and
//!    whatever is left at the end has no branch.

use super::*;

/// What kind of match is being checked, for rules and wording.
#[derive(Clone)]
pub(super) enum Site {
    Case,
    With,
    /// The clauses of a function, by name, with its number of parameters.
    Clauses(String, usize),
    /// One pattern that has to match everything: a parameter, `(a, b) := …`, `for`.
    Binding,
    Is,
}

/// One alternative of a match, with the values it could match and always matches.
struct Row {
    pat: Pat,
    over: Ty,
    under: Ty,
    guarded: bool,
}

pub(super) struct Match {
    scrutinee: Ty,
    rows: Vec<Row>,
    /// What the patterns accept, to report a scrutinee of a different type.
    accepts: Vec<Ty>,
    site: Site,
    span: Span,
}

impl Match {
    /// Whether a module pattern at the top of this match only takes modules with this field.
    fn needs_field(&self, name: &str) -> bool {
        self.rows.iter().any(|row| {
            matches!(&row.pat.kind, PatKind::Module(fields) if fields.iter().any(|f| *f.name.name == *name && !f.may_be_absent()))
        })
    }
}

/// Variables whose values come from outside the code being checked.
pub(super) type Inputs = HashSet<VarId>;

/// The variables that some values flow into, as they were when somebody last asked. The set stays
/// from one question to the next and only gets what is new, since going through all of a long
/// function for each of its lines takes too long.
#[derive(Default)]
pub(super) struct Reach {
    pub seen: Inputs,
    /// How much of `Solver::grown` is in it.
    read: usize,
    /// How many of each list of roots are.
    pub roots: [usize; 2],
}

/// Stop looking for uncovered values when a match splits into more cases than this.
const MAX_CASES: usize = 2000;

impl Checker {
    // ---- Pattern sets ------------------------------------------------------------------

    /// The values a pattern matches, literals included, as a type without variables. `over`
    /// decides the few patterns with no exact set, like a range with computed bounds:
    /// everything it could match, or only what it always matches.
    pub(super) fn exact_set(&mut self, pat: &Pat, over: bool, tv: &mut TvCtx) -> Ty {
        let sp = pat.span;
        let any = || mk(TyKind::Any, sp);
        let void = || mk(TyKind::Void, sp);
        let lit = |l: Lit| mk(TyKind::Lit(l), sp);
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => any(),
            PatKind::Int(n) => lit(Lit::Ints(*n, *n)),
            PatKind::Float(x) => lit(Lit::Float(x.to_bits())),
            PatKind::String(s) => lit(Lit::Str(Rc::from(s.as_str()))),
            PatKind::Range { inclusive, start, end } => match (int_const(start), int_const(end)) {
                (Some(a), Some(b)) => match if *inclusive { Some(b) } else { b.checked_sub(1) } {
                    Some(b) if a <= b => lit(Lit::Ints(a, b)),
                    _ => void(),
                },
                _ if over => prim(Prim::Int, sp),
                _ => void(),
            },
            PatKind::Atom(a) => mk(TyKind::AtomLit(Rc::from(a.as_str())), sp),
            PatKind::Unit => prim(Prim::Unit, sp),
            PatKind::Ctor { path, args } => {
                if let Some(name) = self.pattern_ctor(path) {
                    let sub = args.iter().map(|a| self.exact_set(a, over, tv)).collect();
                    return mk(TyKind::Ctor(name, sub), sp);
                }
                match pat_as_type(pat) {
                    Some(te) => self.type_set(&te, over, tv),
                    None if over => any(),
                    None => void(),
                }
            }
            PatKind::Typed { pat: inner, ty } => {
                let set = self.type_set(ty, over, tv);
                if is_irrefutable(inner) {
                    return set;
                }
                let inner = self.exact_set(inner, over, tv);
                self.s.within(&inner, &set)
            }
            PatKind::Tuple(ps) => {
                let xs = ps.iter().map(|p| self.exact_set(p, over, tv)).collect();
                mk(TyKind::Tuple(xs), sp)
            }
            PatKind::List { items, rest } => {
                let mut tail = match rest {
                    Some(r) => self.exact_set(r, over, tv),
                    None => mk(TyKind::Ctor(Rc::from("Nil"), vec![]), sp),
                };
                for it in items.iter().rev() {
                    let h = self.exact_set(it, over, tv);
                    tail = mk(TyKind::Ctor(Rc::from("Cons"), vec![h, tail]), sp);
                }
                tail
            }
            PatKind::Or(alts) => {
                let xs = alts.iter().map(|a| self.exact_set(a, over, tv)).collect();
                mk(TyKind::Union(xs), sp)
            }
            PatKind::As { pat: inner, .. } => self.exact_set(inner, over, tv),
            PatKind::Module(fields) => {
                let mut set = Vec::new();
                for f in fields {
                    let ty = f.ty.as_ref().map_or_else(|| mk(TyKind::Any, f.name.span), |te| self.type_set(te, over, tv));
                    set.push(Field { name: Rc::from(f.name.name.as_str()), optional: f.may_be_absent(), ty });
                }
                mk(TyKind::Module(Record { fields: set, exact: false, declared: false, ..Record::default() }), sp)
            }
            PatKind::Error => any(),
        }
    }

    /// The values a run-time test for a written type accepts.
    fn type_set(&mut self, te: &TypeExpr, over: bool, tv: &mut TvCtx) -> Ty {
        let literals = std::mem::replace(&mut tv.literals, true);
        let t = self.ty_of(te, tv);
        tv.literals = literals;
        self.s.test_set(&t, over)
    }

    /// `exact_set` for narrowing a type, where literals count as their primitive (`over`)
    /// or as nothing.
    pub(super) fn pattern_set(&mut self, pat: &Pat, over: bool, tv: &mut TvCtx) -> Ty {
        let set = self.exact_set(pat, over, tv);
        self.s.coarsen(&set, over)
    }

    /// The set an `is` target tests for.
    pub(super) fn target_set(&mut self, te: &TypeExpr, over: bool, tv: &mut TvCtx) -> Ty {
        let set = self.type_set(te, over, tv);
        self.s.coarsen(&set, over)
    }

    // ---- The type that patterns describe ------------------------------------------------

    /// Whether a match has to say what its scrutinee is, because nothing else does yet: an
    /// unannotated parameter, or a value from a call that is still being inferred.
    pub(super) fn needs_shape(&mut self, s: &Ty) -> bool {
        match &s.kind {
            TyKind::Var(v) => !self.s.has_values(s) || self.is_input(*v),
            TyKind::Filter(b, _) => self.needs_shape(b),
            TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Union(xs) => xs.iter().any(|x| self.needs_shape(x)),
            _ => false,
        }
    }

    /// The type described by patterns that accept `accepts`, one entry per alternative.
    /// `None` accepts anything.
    ///
    /// Constructors stand for their whole sum, so a missing one is reported at the match and
    /// not at some later call. When a position has both constructors and binders
    /// (`(True, _)` next to `(_, True)`), it is left open if the match is complete that way.
    /// The binders get the types at their places. `of` is the scrutinee: in
    /// `case (name, place) of`, the type of `name` may be known already.
    pub(super) fn shape_match(&mut self, of: &Ty, accepts: &[Ty], covers: &[Ty], sp: Span) -> Ty {
        let open = self.shape(Some(of), accepts, false, sp);
        let mut left = self.closed_shape(&open);
        for c in covers {
            left = self.s.without(&left, c);
        }
        if is_void(&left) { open } else { self.shape(Some(of), accepts, true, sp) }
    }

    fn shape(&mut self, of: Option<&Ty>, accepts: &[Ty], close: bool, sp: Span) -> Ty {
        let mut out: Vec<Ty> = Vec::new();
        let (mut wild, mut solid): (Vec<Ty>, Vec<Ty>) = (Vec::new(), Vec::new());
        self.split_accepted(accepts, &mut wild, &mut solid, &mut out);
        if let Some(t) = of.filter(|t| !is_open(t) && !has_unknown(t)) {
            self.flow_into_binders(t, &wild);
            return t.clone();
        }
        // Next to `(x: String | None)`, a `None` isn't about a whole `Option`.
        solid.retain(|m| is_open(m) || !out.iter().any(|o| self.s.is_sub(m, o)));
        self.share_untested_fields(&mut solid);
        if solid.is_empty() && out.is_empty() || (!wild.is_empty() && !close) {
            let t = self.fresh(sp);
            for m in solid.iter().chain(&out) {
                let set = self.s.op(&as_pattern(m, true), true);
                let bound = self.s.when(m, &[set]);
                let _ = self.s.constrain(&t, &bound);
            }
            self.flow_into_binders(&t, &wild);
            return t;
        }
        let mut done: Vec<String> = Vec::new();
        for m in &solid {
            let (key, columns): (String, usize) = match &m.kind {
                TyKind::Ctor(c, xs) => match self.s.ctors.get(c).and_then(|i| i.owner.clone()) {
                    Some(owner) => (format!("sum {owner}"), 0),
                    None => (format!("ctor {c}"), xs.len()),
                },
                TyKind::Tuple(xs) => (format!("tuple {}", xs.len()), xs.len()),
                _ => {
                    if !out.iter().any(|o| self.s.is_sub(m, o)) {
                        out.push(m.clone());
                    }
                    continue;
                }
            };
            if done.contains(&key) {
                continue;
            }
            let same: Vec<&Ty> = solid.iter().filter(|o| self.same_group(m, o)).collect();
            let column = |i: usize, of: &[&Ty]| -> Vec<Ty> { of.iter().map(|o| fields(o)[i].clone()).collect() };
            if let Some(pieces) = of.filter(|_| key == "sum List").and_then(|t| self.pieces_of_another(t)) {
                for (c, xs) in pieces {
                    let of: Vec<&Ty> = same.iter().copied().filter(|o| matches!(&o.kind, TyKind::Ctor(d, _) if *d == c)).collect();
                    let xs = xs.iter().enumerate().map(|(i, x)| if of.is_empty() { x.clone() } else { self.shape(Some(x), &column(i, &of), close, sp) });
                    out.push(mk(TyKind::Ctor(c.clone(), xs.collect()), sp));
                }
                done.push(key);
                continue;
            }
            out.push(match &m.kind {
                TyKind::Tuple(_) => {
                    let known = |i: usize| match of.map(|t| &t.kind) {
                        Some(TyKind::Tuple(ts)) if ts.len() == columns => Some(&ts[i]),
                        _ => None,
                    };
                    let xs = (0..columns).map(|i| self.shape(known(i), &column(i, &same), close, sp)).collect();
                    mk(TyKind::Tuple(xs), sp)
                }
                TyKind::Ctor(c, _) if key.starts_with("ctor") => {
                    let xs = (0..columns).map(|i| self.shape(None, &column(i, &same), close, sp)).collect();
                    mk(TyKind::Ctor(c.clone(), xs), sp)
                }
                TyKind::Ctor(c, _) => {
                    let owner = self.s.ctors[c].owner.clone().expect("grouped by owner");
                    let (n, variants) = (self.s.sums[&owner].n_params, self.s.sums[&owner].variants.clone());
                    let targs: Vec<Ty> = (0..n).map(|_| self.fresh(sp)).collect();
                    for v in &variants {
                        let of: Vec<&Ty> =
                            same.iter().copied().filter(|o| matches!(&o.kind, TyKind::Ctor(d, _) if d == v)).collect();
                        if of.is_empty() {
                            continue;
                        }
                        for (i, template) in self.s.ctors[v].payload.clone().iter().enumerate() {
                            let part = self.shape(None, &column(i, &of), close, sp);
                            // A payload that can't be what the pattern says makes the branch
                            // unreachable, which is reported later.
                            let _ = self.s.constrain(&subst(template, &targs), &part);
                        }
                    }
                    mk(TyKind::Sum(owner, targs), sp)
                }
                _ => unreachable!("only constructors and tuples are grouped"),
            });
            done.push(key);
        }
        let t = if out.len() == 1 { out.remove(0) } else { mk(TyKind::Union(out), sp) };
        self.flow_into_binders(&t, &wild);
        t
    }

    /// The constructors of `t` and their payloads, if they are what another sequence than a list
    /// gives: `Nil | Cons 'T 'S`.
    fn pieces_of_another(&self, t: &Ty) -> Option<Vec<(Rc<str>, Vec<Ty>)>> {
        let mut pieces: Vec<(Rc<str>, Vec<Ty>)> = Vec::new();
        for t in self.s.sources(t) {
            let TyKind::Ctor(c, xs) = &t.kind else { return None };
            if !pieces.iter().any(|(d, _)| d == c) {
                pieces.push((c.clone(), xs.clone()));
            }
        }
        let is_list = |t: &Ty| match &t.kind {
            TyKind::Sum(n, _) => &**n == "List",
            TyKind::Ctor(c, _) => matches!(&**c, "Cons" | "Nil"),
            _ => false,
        };
        pieces.iter().any(|(c, xs)| &**c == "Cons" && !is_list(&xs[1])).then_some(pieces)
    }

    /// `{ x } | { y }` doesn't test what `x` is, so a module for the second branch could take
    /// the first one with an `x` of the wrong type. Each alternative gets the untested fields
    /// of the others, as optional ones, unless a field like `kind: $circle` tells them apart.
    fn share_untested_fields(&self, alternatives: &mut [Ty]) {
        // What each one tests, and the fields that it doesn't.
        let mut untested: Vec<(Record, Vec<Field>)> = Vec::new();
        for t in alternatives.iter() {
            let (TyKind::Module(r), Some((_, names))) = (&t.kind, self.untested.iter().find(|(m, _)| Rc::ptr_eq(m, t))) else { continue };
            untested.push((r.clone(), names.iter().filter_map(|n| r.get(n)).map(|f| Field { optional: true, ..f.clone() }).collect()));
        }
        for t in alternatives {
            let TyKind::Module(r) = &t.kind else { continue };
            let mut all = r.clone();
            for f in untested.iter().filter(|(other, _)| !self.s.told_apart(r, other)).flat_map(|(_, fields)| fields) {
                if all.get(&f.name).is_none() {
                    all.fields.push(f.clone());
                }
            }
            *t = mk(TyKind::Module(all), t.prov);
        }
    }

    /// Splits what patterns accept into binders, constructors and the like, and types that
    /// were written out (`(s: Shape)`), which say exactly what they are.
    fn split_accepted(&self, accepts: &[Ty], wild: &mut Vec<Ty>, solid: &mut Vec<Ty>, written: &mut Vec<Ty>) {
        for a in accepts {
            match &a.kind {
                TyKind::Var(_) | TyKind::Skolem(..) | TyKind::Any | TyKind::Unknown => wild.push(a.clone()),
                _ if self.written.iter().any(|w| Rc::ptr_eq(w, a)) => written.push(a.clone()),
                TyKind::Union(xs) => self.split_accepted(xs, wild, solid, written),
                _ => solid.push(a.clone()),
            }
        }
    }

    fn flow_into_binders(&mut self, t: &Ty, binders: &[Ty]) {
        for b in binders {
            if matches!(b.kind, TyKind::Var(_)) {
                let _ = self.s.constrain(t, b);
            }
        }
    }

    fn same_group(&self, a: &Ty, b: &Ty) -> bool {
        match (&a.kind, &b.kind) {
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => xs.len() == ys.len(),
            (TyKind::Ctor(c, _), TyKind::Ctor(d, _)) => {
                let owner = |c: &Rc<str>| self.s.ctors.get(c).and_then(|i| i.owner.clone());
                c == d || owner(c).is_some() && owner(c) == owner(d)
            }
            _ => false,
        }
    }

    // ---- The type of a scrutinee, once it is known ---------------------------------------

    /// The variables that hold values from outside: parameters, and everything that flows
    /// out of them.
    pub(super) fn inputs(&self) -> Inputs {
        self.reached_from(&self.params)
    }

    /// Whether `v` is one of `inputs`. A match asks this for each of its parts.
    fn is_input(&mut self, v: VarId) -> bool {
        let mut reach = std::mem::take(&mut self.known_inputs);
        self.catch_up(&mut reach, false, [&self.params, &[]]);
        self.s.grown.shortest[0] = usize::MAX;
        debug_assert_eq!(reach.seen, self.inputs());
        let is_input = reach.seen.contains(&v);
        self.known_inputs = reach;
        is_input
    }

    /// Adds to `reach` what the values of `roots` got to since the last time. With
    /// `pure`, also as a `Pure 'T`. Each of the two has a place in `Grown::shortest`.
    pub(super) fn catch_up(&self, reach: &mut Reach, pure: bool, roots: [&[VarId]; 2]) {
        if self.s.grown.shortest[usize::from(pure)] < reach.read {
            *reach = Reach::default();
        }
        let mut work = Vec::new();
        for &(w, i) in &self.s.grown.vars[reach.read..] {
            if !reach.seen.contains(&w) {
                continue;
            }
            if i != Grown::PURE {
                visit_new(&self.s.vars[w.0 as usize].upper[i], &mut reach.seen, &mut work);
            } else if pure {
                // The new one is among these.
                work.push(w);
            }
        }
        for (vs, known) in roots.iter().zip(&mut reach.roots) {
            work.extend(vs[*known..].iter().filter(|v| reach.seen.insert(**v)));
            *known = vs.len();
        }
        self.follow(work, pure, &mut reach.seen);
        reach.read = self.s.grown.vars.len();
    }

    /// The next definition has other parameters.
    pub(super) fn forget_params(&mut self) {
        self.params.clear();
        self.known_inputs = Reach::default();
        self.implicits.may_reach = Reach::default();
        self.s.grown.vars.clear();
    }

    /// `roots`, and every variable that their values flow into.
    pub(super) fn reached_from(&self, roots: &[VarId]) -> Inputs {
        let mut seen: Inputs = roots.iter().copied().collect();
        self.follow(roots.to_vec(), false, &mut seen);
        seen
    }

    /// Adds every variable that the values of `work` flow into.
    fn follow(&self, mut work: Vec<VarId>, pure: bool, seen: &mut Inputs) {
        while let Some(v) = work.pop() {
            if let Some(into) = self.s.pure_into.get(&v).filter(|_| pure) {
                work.extend(into.iter().filter(|w| (w.0 as usize) < self.s.vars.len() && seen.insert(**w)));
            }
            self.s.vars[v.0 as usize].upper.iter().for_each(|u| visit_new(u, seen, &mut work));
        }
    }

    pub(super) fn closed(&self, t: &Ty, inputs: &Inputs) -> Ty {
        Closing::new(&self.s, inputs).close(t)
    }

    /// `closed` for a type made by `shape`, whose variables stand for anything.
    pub(super) fn closed_shape(&self, t: &Ty) -> Ty {
        Closing::of(&self.s, None).close(t)
    }

    // ---- Checks --------------------------------------------------------------------------

    /// Whether a path in `p` names nothing, or its constructor takes another number of
    /// arguments.
    pub(super) fn has_broken_path(&self, p: &Pat) -> bool {
        let any = |ps: &[Pat]| ps.iter().any(|p| self.has_broken_path(p));
        match &p.kind {
            PatKind::Ctor { path, args } => {
                let broken = || match self.paths.get(&milo_syntax::path_span(path)).map(|m| &m.ty.kind) {
                    Some(TyKind::Ctor(_, payload)) => payload.len() != args.len(),
                    Some(_) => false,
                    None => true,
                };
                any(args) || path.len() > 1 && broken()
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => any(ps),
            PatKind::Typed { pat, .. } | PatKind::As { pat, .. } => self.has_broken_path(pat),
            PatKind::List { items, rest } => any(items) || rest.as_ref().is_some_and(|r| self.has_broken_path(r)),
            _ => false,
        }
    }

    /// Queues a match for `check_matches`. Each row is a pattern and whether it has a guard.
    pub(super) fn add_match(&mut self, s: &Ty, rows: &[(Pat, bool)], accepts: Vec<Ty>, site: Site, span: Span) {
        // It is reported already, or comes from another file.
        if rows.iter().any(|(p, _)| self.has_broken_path(p)) {
            return;
        }
        let mut tv = TvCtx::flex(self.s.level);
        let mut out = Vec::new();
        for (pat, guarded) in rows {
            let mut alts = Vec::new();
            split_alternatives(pat, &mut alts);
            for pat in alts {
                let over = self.exact_set(&pat, true, &mut tv);
                let under = self.exact_set(&pat, false, &mut tv);
                out.push(Row { pat, over, under, guarded: *guarded });
            }
        }
        self.matches.push(Match { scrutinee: s.clone(), rows: out, accepts, site, span });
    }

    /// Checks the matches of a group of definitions, now that every value in it is known.
    pub(super) fn check_matches(&mut self) {
        let matches = std::mem::take(&mut self.matches);
        if matches.is_empty() {
            return;
        }
        let inputs = self.inputs();
        for m in matches {
            let t = self.closed(&m.scrutinee, &inputs);
            self.check_match(&m, &t);
        }
    }

    fn check_match(&mut self, m: &Match, t: &Ty) {
        // Code that is never reached, or a type the checker doesn't know yet.
        if is_void(t) || matches!(t.kind, TyKind::Unknown) {
            return;
        }
        if matches!(m.site, Site::Is) {
            return self.check_is(m, t);
        }
        // A scrutinee that no branch is even about has the wrong type altogether.
        if m.accepts.iter().all(|a| is_void(&self.s.within(t, &self.outline(a)))) {
            let sp = m.span;
            let shape = self.shape(None, &m.accepts, true, sp);
            if let Err(e) = self.s.constrain(&m.scrutinee, &shape) {
                let ctx = if matches!(m.site, Site::Binding) { Ctx::Pattern } else { Ctx::Plain };
                self.report(&m.scrutinee, &shape, e, sp, ctx);
                return;
            }
        }
        let errors = self.diags.len();
        let mut rest = t.clone();
        for (i, row) in m.rows.iter().enumerate() {
            if cases(&rest) > MAX_CASES {
                return;
            }
            self.check_tests(&row.pat, &rest);
            if self.diags[errors..].iter().any(|d| d.code == "$untestableType") {
                // Nothing says what it takes from the others.
                return;
            }
            if is_void(&self.s.within(&rest, &row.over)) {
                self.report_unreachable(m, i, t);
            }
            if !row.guarded {
                rest = self.s.without(&rest, &row.under);
            }
        }
        if !matches!(m.site, Site::With) && self.diags.len() == errors {
            let mut left = Vec::new();
            self.s.alternatives(&rest, &mut left);
            left.retain(|x| !is_void(x) && !has_unknown(x));
            if !left.is_empty() {
                self.report_uncovered(m, &left);
            }
        }
    }

    /// What a pattern is about, without its details: any `Option` for `Some 1`, any atom for
    /// `$timeout`.
    fn outline(&self, accepted: &Ty) -> Ty {
        let any = |n: u32| (0..n).map(|_| mk(TyKind::Any, accepted.prov)).collect::<Vec<_>>();
        let kind = match &accepted.kind {
            TyKind::AtomLit(_) => TyKind::Prim(Prim::Atom),
            TyKind::Tuple(xs) => TyKind::Tuple(any(xs.len() as u32)),
            TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), any(xs.len() as u32)),
            TyKind::Ctor(c, xs) => match self.s.ctors.get(c).and_then(|i| i.owner.clone()) {
                Some(owner) => TyKind::Sum(owner.clone(), any(self.s.sums[&owner].n_params)),
                None => TyKind::Ctor(c.clone(), any(xs.len() as u32)),
            },
            TyKind::Union(xs) => TyKind::Union(xs.iter().map(|x| self.outline(x)).collect()),
            _ => return as_pattern(accepted, true),
        };
        mk(kind, accepted.prov)
    }

    fn check_is(&mut self, m: &Match, t: &Ty) {
        let row = &m.rows[0];
        let errors = self.diags.len();
        match &row.pat.kind {
            PatKind::Typed { pat, ty } if matches!(pat.kind, PatKind::Wild) => self.check_test(ty, t, false),
            _ => self.check_tests(&row.pat, t),
        }
        if self.diags.len() > errors {
            return;
        }
        let (over, under) = m.rows.iter().fold((Vec::new(), t.clone()), |(mut o, u), r| {
            o.push(r.over.clone());
            (o, self.s.without(&u, &r.under))
        });
        let shown = self.shown_value(t);
        if over.iter().all(|o| is_void(&self.s.within(t, o))) {
            let mut d = Diagnostic::error("$unreachableBranch", "this test is always false", m.span);
            d = self.label_never(d, &row.pat, t);
            self.diags.push(d);
        } else if is_void(&under) {
            self.diags.push(
                Diagnostic::error("$irrefutablePattern", "this test is always true", m.span)
                    .with_label(format!("the value here is always {shown}"))
                    .with_help("remove the test, or give the value a wider type"),
            );
        }
    }

    // ---- Unreachable branches ------------------------------------------------------------

    fn report_unreachable(&mut self, m: &Match, i: usize, t: &Ty) {
        let row = &m.rows[i];
        let (what, whats) = if matches!(m.site, Site::Clauses(..)) { ("clause", "clauses") } else { ("branch", "branches") };
        let hit = self.s.within(t, &row.over);
        let d = if is_void(&hit) {
            let d = Diagnostic::error("$unreachableBranch", format!("this {what} can never match"), row.pat.span);
            self.label_never(d, &row.pat, t)
        } else {
            let mut d = Diagnostic::error("$unreachableBranch", format!("this {what} is never reached"), row.pat.span);
            let earlier = m.rows[..i].iter().find(|e| !e.guarded && is_void(&self.s.without(&hit, &e.under)));
            d = match earlier {
                Some(e) => d
                    .with_label("this pattern is already covered")
                    .with_secondary(e.pat.span, "this one matches everything it would"),
                None => d.with_label(format!("the {whats} above cover everything it would match")),
            };
            d
        };
        self.diags.push(d);
    }

    /// Points at the part of a pattern that can't match, says what the value can be, and
    /// suggests the constructor or atom that was probably meant.
    fn label_never(&mut self, mut d: Diagnostic, pat: &Pat, t: &Ty) -> Diagnostic {
        let (part, at) = self.never_part(pat, t);
        d.span = part.span;
        d = d.with_label(format!("the value here is {}", self.shown_value(&at)));
        if let Some(note) = self.abstract_note(&at) {
            d = d.with_note(note);
        }
        let mut names = Vec::new();
        let mut members = Vec::new();
        self.s.alternatives(&at, &mut members);
        for m in &members {
            match (&m.kind, &part.kind) {
                (TyKind::AtomLit(a), PatKind::Atom(_)) => names.push(format!("${a}")),
                (TyKind::Ctor(c, _), PatKind::Ctor { .. }) => names.push(c.to_string()),
                (TyKind::Sum(n, _), PatKind::Ctor { .. }) => {
                    names.extend(self.s.sums[n].variants.iter().map(|v| v.to_string()));
                }
                _ => {}
            }
        }
        let (written, span) = match &part.kind {
            PatKind::Atom(a) => (format!("${a}"), part.span),
            PatKind::Ctor { path, .. } => match path.last() {
                Some(id) => (id.name.clone(), milo_syntax::path_span(path)),
                None => return d,
            },
            _ => return d,
        };
        // `None 1` would be another mistake.
        if let PatKind::Ctor { args, .. } = &part.kind {
            names.retain(|n| self.s.ctors.get(n.as_str()).is_none_or(|i| i.payload.len() == args.len()));
        }
        match self.names.suggest(&written, span, names.iter().map(String::as_str)) {
            Some(best) if best != written => {
                let best = best.to_string();
                d.with_suggestion(span, best.clone(), format!("did you mean `{best}`?"))
            }
            _ => d,
        }
    }

    /// The innermost part of `pat` that meets nothing, and the type at its place.
    fn never_part<'p>(&mut self, pat: &'p Pat, t: &Ty) -> (&'p Pat, Ty) {
        let args: Vec<(usize, &'p Pat)> = match &pat.kind {
            PatKind::As { pat, .. } => return self.never_part(pat, t),
            PatKind::Ctor { args, .. } => args.iter().enumerate().collect(),
            PatKind::Tuple(ps) => ps.iter().enumerate().collect(),
            _ => Vec::new(),
        };
        let Some(columns) = self.columns(pat, t) else { return (pat, t.clone()) };
        let mut tv = TvCtx::flex(0);
        for (i, p) in args {
            let set = self.exact_set(p, true, &mut tv);
            if is_void(&self.s.within(&columns[i], &set)) {
                return self.never_part(p, &columns[i]);
            }
        }
        (pat, t.clone())
    }

    /// The types at each argument of a constructor or tuple pattern, for the values of `t`
    /// with that constructor. `None` if there are none, or the pattern has no arguments.
    fn columns(&self, pat: &Pat, t: &Ty) -> Option<Vec<Ty>> {
        let any = |n: usize| vec![mk(TyKind::Any, pat.span); n];
        let head = match &pat.kind {
            PatKind::Ctor { path, args } if !args.is_empty() => {
                let c = self.pattern_ctor(path)?;
                mk(TyKind::Ctor(c, any(args.len())), pat.span)
            }
            PatKind::Tuple(ps) => mk(TyKind::Tuple(any(ps.len())), pat.span),
            _ => return None,
        };
        self.columns_of(&head, t)
    }

    fn columns_of(&self, head: &Ty, t: &Ty) -> Option<Vec<Ty>> {
        let mut members = Vec::new();
        self.s.alternatives(&self.s.within(t, head), &mut members);
        let n = fields(head).len();
        let mut cols: Vec<Vec<Ty>> = vec![Vec::new(); n];
        for m in &members {
            let xs = fields(m);
            if xs.len() == n {
                xs.iter().zip(&mut cols).for_each(|(x, c)| c.push(x.clone()));
            }
        }
        if cols.iter().any(Vec::is_empty) {
            return None;
        }
        Some(cols.into_iter().map(|c| if c.len() == 1 { c[0].clone() } else { mk(TyKind::Union(c), head.prov) }).collect())
    }

    // ---- Uncovered values ----------------------------------------------------------------

    fn report_uncovered(&mut self, m: &Match, left: &[Ty]) {
        let args = matches!(m.site, Site::Clauses(_, n) if n > 1);
        let mut names: Vec<String> = Vec::new();
        for t in left {
            let shown = match &t.kind {
                // Clauses are written `f True _`, not `f (True, _)`.
                TyKind::Tuple(xs) if args => {
                    format!("`{}`", xs.iter().map(|x| self.example(x, 2)).collect::<Vec<_>>().join(" "))
                }
                TyKind::Filter(b, _) => match &b.kind {
                    TyKind::Prim(p) => format!("any other `{}`", p.name()),
                    _ => "any other value".into(),
                },
                TyKind::Any | TyKind::Skolem(..) | TyKind::Applied(..) => "any value".into(),
                TyKind::Module(r) if r.fields.iter().any(|f| f.optional && m.needs_field(&f.name)) => {
                    let absent = r.fields.iter().find(|f| f.optional && m.needs_field(&f.name)).expect("just found");
                    format!("a module without `{}`", absent.name)
                }
                _ => format!("`{}`", self.example(t, 0)),
            };
            if !names.contains(&shown) {
                names.push(shown);
            }
        }
        let extra = names.len().saturating_sub(3);
        let quoted: Vec<String> = names.iter().take(3).cloned().collect();
        let list = match (&quoted[..], extra) {
            ([one], _) => one.clone(),
            ([init @ .., last], 0) => format!("{} and {last}", init.join(", ")),
            (all, n) => format!("{} and {n} more", all.join(", ")),
        };
        let one = names.len() == 1;
        let it = if one { "it" } else { "them" };
        let d = match &m.site {
            Site::Clauses(name, _) => {
                Diagnostic::error("$nonExhaustiveMatch", format!("no clause of `{name}` covers {list}"), m.span)
                    .with_label(format!("no clause for {list}"))
                    .with_help(format!("add a clause for {it}, or a final one with binders"))
            }
            Site::Binding => {
                Diagnostic::error("$nonExhaustiveMatch", format!("this pattern doesn't cover {list}"), m.span)
                    .with_label(format!("the value here can also be {list}"))
                    .with_help("a pattern here has to match every value; use `case`, `with` or `if … is` to choose between them")
            }
            _ => Diagnostic::error("$nonExhaustiveMatch", format!("this `case` doesn't cover {list}"), m.span)
                .with_label(format!("no branch for {list}"))
                .with_help(format!("add a branch for {it}, or a final `_ => …`")),
        };
        let guarded = m.rows.iter().any(|r| r.guarded && left.iter().any(|t| !is_void(&self.s.within(t, &r.over))));
        self.diags.push(if guarded { d.with_note("a branch with a guard doesn't count: the guard may be `False`") } else { d });
    }

    /// A pattern-like example of an uncovered value: `Some None`, `[_, .._]`, `(True, 2)`.
    /// `prec` is 0 at the top, 1 inside a tuple or list, and 2 as an argument.
    fn example(&self, t: &Ty, prec: u8) -> String {
        let paren = |s: String| if prec >= 2 { format!("({s})") } else { s };
        match &t.kind {
            TyKind::Lit(Lit::Ints(a, b)) => {
                let n = if *a > 0 { *a } else if *b < 0 { *b } else { 0 };
                if n < 0 { paren(n.to_string()) } else { n.to_string() }
            }
            TyKind::Lit(Lit::Str(s)) => format!("{s:?}"),
            TyKind::AtomLit(a) => format!("${a}"),
            TyKind::Ctor(c, _) if &**c == "Nil" => "[]".into(),
            TyKind::Ctor(c, xs) if &**c == "Cons" && xs.len() == 2 => {
                let mut items = vec![self.example(&xs[0], 1)];
                let mut tail = &xs[1];
                loop {
                    match &tail.kind {
                        TyKind::Ctor(c, xs) if &**c == "Cons" && xs.len() == 2 => {
                            items.push(self.example(&xs[0], 1));
                            tail = &xs[1];
                        }
                        TyKind::Ctor(c, _) if &**c == "Nil" => break,
                        _ => {
                            items.push(".._".into());
                            break;
                        }
                    }
                }
                format!("[{}]", items.join(", "))
            }
            TyKind::Ctor(c, xs) if xs.is_empty() => c.to_string(),
            TyKind::Ctor(c, xs) => {
                let args: Vec<String> = xs.iter().map(|x| self.example(x, 2)).collect();
                paren(format!("{c} {}", args.join(" ")))
            }
            TyKind::Tuple(xs) => {
                format!("({})", xs.iter().map(|x| self.example(x, 1)).collect::<Vec<_>>().join(", "))
            }
            TyKind::Union(xs) if !xs.is_empty() => self.example(&xs[0], prec),
            TyKind::Prim(_) | TyKind::Sum(..) | TyKind::Fn(..) | TyKind::Module(_) | TyKind::Exists(..) | TyKind::Abstract(..) if prec == 0 => self.s.display(t, true),
            _ => "_".into(),
        }
    }

    /// The type of a scrutinee in a message, in backticks.
    fn shown_value(&self, t: &Ty) -> String {
        format!("`{}`", self.s.display(t, true))
    }

    // ---- Run-time type tests ---------------------------------------------------------------

    /// Checks each type test inside `pat` against the static type `t` at its place: a test
    /// may not have to visit the elements of a recursive type.
    fn check_tests(&mut self, pat: &Pat, t: &Ty) {
        match &pat.kind {
            PatKind::Typed { pat: inner, ty } => {
                let binder = is_irrefutable(inner) || is_structural(inner) || self.always_has_shape(ty, t);
                self.check_test(ty, t, binder);
                self.check_tests(inner, t);
            }
            PatKind::Ctor { path, .. } if self.pattern_ctor(path).is_none() => {
                if let Some(te) = pat_as_type(pat) {
                    self.check_test(&te, t, false);
                }
            }
            PatKind::Ctor { args: ps, .. } | PatKind::Tuple(ps) => {
                if let Some(cols) = self.columns(pat, t) {
                    for (p, c) in ps.iter().zip(&cols) {
                        self.check_tests(p, c);
                    }
                }
            }
            PatKind::List { items, rest } => {
                let any = mk(TyKind::Any, pat.span);
                let cons = mk(TyKind::Ctor(Rc::from("Cons"), vec![any.clone(), any]), pat.span);
                let mut at = t.clone();
                for it in items {
                    let Some(cols) = self.columns_of(&cons, &at) else { return };
                    self.check_tests(it, &cols[0]);
                    at = cols[1].clone();
                }
                if let Some(r) = rest {
                    self.check_tests(r, &at);
                }
            }
            PatKind::Or(alts) => alts.iter().for_each(|a| self.check_tests(a, t)),
            PatKind::As { pat, .. } => self.check_tests(pat, t),
            PatKind::Module(fields) => self.check_fields(fields, t),
            _ => {}
        }
    }

    /// Checks the type tests of a module pattern, and that its defaults can be used.
    fn check_fields(&mut self, fields: &[ModulePatField], t: &Ty) {
        let any_module = mk(TyKind::Module(Record { fields: Vec::new(), exact: false, declared: false, ..Record::default() }), t.prov);
        let mut members = Vec::new();
        self.s.alternatives(&self.s.within(t, &any_module), &mut members);
        members.retain(|m| !is_void(m));
        for f in fields {
            // `None` where the type doesn't show the field, or not all of it is known.
            let found: Vec<Option<Field>> = members
                .iter()
                .map(|m| record(self.s.unfold(m).as_ref().unwrap_or(m)).and_then(|r| r.get(&f.name.name).cloned()))
                .collect();
            if let Some(te) = &f.ty {
                for g in found.iter().flatten() {
                    self.check_test(te, &g.ty, true);
                }
            }
            let always = !found.is_empty() && found.iter().all(|g| g.as_ref().is_some_and(|g| !g.optional));
            if always && f.may_be_absent() {
                self.report_never_absent(f, found[0].as_ref().map(|g| g.ty.prov).filter(|p| *p != DUMMY));
            }
        }
    }

    fn report_never_absent(&mut self, f: &ModulePatField, declared: Option<Span>) {
        let name = &f.name.name;
        let end = f.ty.as_ref().map_or(f.name.span.end, |te| te.span.end);
        let d = match &f.default {
            Some(d) => Diagnostic::error("$defaultNeverUsed", format!("the default of `{name}` is never used"), d.value.span)
                .with_label(format!("the value here always has `{name}`"))
                .with_suggestion(Span { start: end, end: d.value.span.end, ..f.span }, "", "remove the default"),
            None => {
                let mark = Span { start: f.name.span.end, end: f.ty.as_ref().map_or(end, |te| te.span.start), ..f.span };
                Diagnostic::error("$defaultNeverUsed", format!("`{name}` is never absent, so this is always a `Some`"), mark)
                    .with_label(format!("the value here always has `{name}`"))
                    .with_suggestion(mark, ": ", "bind the field itself")
            }
        };
        self.diags.push(match declared {
            Some(at) => d.with_secondary(at, format!("`{name}` comes from here")),
            None => d,
        });
    }

    /// Whether every `t` has the shape of `te`, as in `f ((a, b): 'A * 'B)`: there is nothing to
    /// test, and the rest of the type is checked statically.
    fn always_has_shape(&mut self, te: &TypeExpr, t: &Ty) -> bool {
        let target = self.ty_of(te, &mut TvCtx::flex(self.s.level));
        let shape = self.s.testable(&target);
        is_void(&self.s.without(t, &shape))
    }

    /// `binder`: the test is a typed binder, so a part that can't be tested is checked
    /// statically through the binder's type.
    fn check_test(&mut self, te: &TypeExpr, t: &Ty, binder: bool) {
        let mut tv = TvCtx::flex(self.s.level);
        let target = self.ty_of(te, &mut tv);
        if self.has_own_types(te, &mut Vec::new()) {
            let literal = self.ty_of(te, &mut TvCtx { literals: true, ..TvCtx::flex(self.s.level) });
            let test = self.test_expr(&literal, &[], DUMMY);
            self.facts.tests.insert(te.span, test);
        }
        if let (Some(part), false) = (self.s.untestable(&target), binder) {
            self.report_untestable(&part, te.span);
            return;
        }
        if let Some(deep) = self.scans(t, &self.s.testable(&target), 0) {
            if self.s.untestable(&deep).is_some() {
                self.report_untestable(&deep, te.span);
                return;
            }
            let shown = self.s.display(&deep, true);
            let mut d = Diagnostic::error(
                "$deepTypeTest",
                format!("testing for `{shown}` would have to visit every element"),
                te.span,
            )
            .with_label(format!("the value here is {}", self.shown_value(t)))
            .with_note("a type test has a fixed cost, so it can't walk a value of any size");
            d = match &deep.kind {
                TyKind::Sum(n, _) if &**n == "List" => {
                    d.with_help("test for `List Any` and check the elements with `all`, or keep the ones that match with `filter_map`")
                }
                TyKind::Sum(n, args) if args.is_empty() => {
                    d.with_help(format!("check the parts of the `{n}` where they are used"))
                }
                TyKind::Sum(n, args) => {
                    let any = vec!["Any"; args.len()].join(" ");
                    d.with_help(format!("test for `{n} {any}` and check the parts where they are used"))
                }
                _ => d,
            };
            self.diags.push(d);
        }
    }

    fn report_untestable(&mut self, part: &Ty, span: Span) {
        let what = match part.kind {
            TyKind::Fn(..) => "a function type",
            TyKind::Abstract(..) => "a type that only its module knows",
            _ => "a type variable",
        };
        self.diags.push(
            Diagnostic::error("$untestableType", format!("{what} can't be tested at run time"), span)
                .with_label("not known at run time")
                .with_note("only types that values can be told apart by can be tested: primitives, atoms, constructors, tuples and lists"),
        );
    }

    /// The recursive type (or function type) that telling `target` apart within `t` would have to walk, if any.
    /// See DESIGN.md, "Runtime type tests".
    fn scans(&self, t: &Ty, target: &Ty, depth: u32) -> Option<Ty> {
        if depth > 16 {
            return None;
        }
        let (mut members, mut targets) = (Vec::new(), Vec::new());
        self.s.alternatives(t, &mut members);
        flatten_union(std::slice::from_ref(target), &mut targets);
        for m in &members {
            if matches!(m.kind, TyKind::Unknown) || self.s.is_sub(m, target) {
                continue;
            }
            for q in &targets {
                if is_void(&self.s.within(m, q)) || self.s.is_sub(m, q) {
                    continue;
                }
                if let Some(deep) = self.partial_scan(m, q, depth) {
                    return Some(deep);
                }
            }
        }
        None
    }

    /// `scans` for a member that `q` only partly covers.
    fn partial_scan(&self, m: &Ty, q: &Ty, depth: u32) -> Option<Ty> {
        let any = mk(TyKind::Any, q.prov);
        let pairs = |xs: &[Ty], ys: &[Ty]| xs.iter().zip(ys).find_map(|(x, y)| self.scans(x, y, depth + 1));
        // A payload with no type parameter is fixed by its constructor.
        let payload = |c: &Rc<str>, xs: Option<&[Ty]>, ys: &[Ty]| {
            let info = &self.s.ctors[c];
            info.payload.iter().zip(ys).enumerate().find_map(|(i, (template, y))| {
                let from = match xs {
                    Some(xs) => xs.get(i)?.clone(),
                    None if is_open(template) => any.clone(),
                    None => template.clone(),
                };
                self.scans(&from, y, depth + 1)
            })
        };
        match (&m.kind, &q.kind) {
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => pairs(xs, ys),
            (_, TyKind::Tuple(ys)) => ys.iter().find_map(|y| self.scans(&any, y, depth + 1)),
            (_, TyKind::Module(q)) => q.fields.iter().find_map(|g| {
                let known = record(m).and_then(|r| r.get(&g.name)).map(|f| &f.ty);
                self.scans(known.unwrap_or(&any), &g.ty, depth + 1)
            }),
            (TyKind::Ctor(_, xs), TyKind::Ctor(d, ys)) => payload(d, Some(xs), ys),
            (TyKind::Sum(n, args), TyKind::Ctor(d, ys)) => {
                let xs: Vec<Ty> = self.s.ctors.get(d).filter(|_| self.s.owned_by(d, n))?.payload.iter().map(|p| subst(p, args)).collect();
                payload(d, Some(&xs), ys)
            }
            (_, TyKind::Ctor(d, ys)) => payload(d, None, ys),
            (_, TyKind::Sum(n, args)) => {
                let trivial = !self.s.is_alias(n) && args.iter().all(|a| matches!(a.kind, TyKind::Any));
                if trivial {
                    return None;
                }
                if self.s.is_recursive(n) {
                    return Some(q.clone());
                }
                let expanded = self.s.expand_sum(n, args, q.prov)?;
                self.scans(m, &expanded, depth + 1)
            }
            // `A \ B` asks for `B` as well.
            (_, TyKind::Filter(base, ops)) => self
                .scans(m, base, depth + 1)
                .or_else(|| ops.iter().find_map(|op| self.scans(m, &self.s.pat_type(op.pat), depth + 1))),
            (_, TyKind::Fn(..)) => Some(q.clone()),
            _ => None,
        }
    }
}

/// Resolves a type's variables to the values they can hold.
pub(super) struct Closing<'a> {
    s: &'a Solver,
    /// Variables with values from outside; `None` if every variable is one.
    inputs: Option<&'a Inputs>,
    /// The variables being resolved, the outer ones first: by the values that flow into them
    /// (`true`), or by their upper bounds.
    path: Vec<(VarId, bool)>,
    /// How much of `path` the current answer depends on: the outermost variable that it came
    /// back to.
    reached: usize,
    /// Answers that don't depend on `path`.
    done: HashMap<(VarId, bool, Vec<FilterOp>), Option<Ty>>,
    /// Whether some value is known to reach a variable.
    has_values: HashMap<VarId, bool>,
    budget: u32,
}

/// What flows into a variable, through any number of other variables.
#[derive(Default)]
struct Sources {
    /// Groups of types, each with the filters that it goes through on the way.
    groups: Vec<(Vec<Ty>, Vec<FilterOp>)>,
    /// The filters that each variable was reached through.
    seen: HashMap<VarId, Vec<Vec<FilterOp>>>,
    path: Vec<VarId>,
}

impl<'a> Closing<'a> {
    pub(super) fn new(s: &'a Solver, inputs: &'a Inputs) -> Self {
        Self::of(s, Some(inputs))
    }

    fn of(s: &'a Solver, inputs: Option<&'a Inputs>) -> Self {
        Self {
            s,
            inputs,
            path: Vec::new(),
            reached: usize::MAX,
            done: HashMap::default(),
            has_values: HashMap::default(),
            budget: 20_000,
        }
    }

    /// What `v`'s upper bounds say about the values that pass `ops`.
    pub(super) fn upper_of(&mut self, v: VarId, ops: &[FilterOp]) -> Option<Ty> {
        self.path.push((v, false));
        self.upper(v, ops)
    }

    /// Whether `v` is being resolved already.
    fn comes_back(&mut self, v: VarId, by_values: bool) -> bool {
        let Some(at) = self.path.iter().position(|x| *x == (v, by_values)) else { return false };
        self.reached = self.reached.min(at);
        true
    }

    /// Resolves `v` with `f`, once: a variable can be reached in more ways than there are
    /// variables, by far.
    fn resolve(&mut self, v: VarId, by_values: bool, ops: &[FilterOp], f: impl FnOnce(&mut Self) -> Option<Ty>) -> Option<Ty> {
        let key = (v, by_values, ops.to_vec());
        if let Some(t) = self.done.get(&key) {
            return t.clone();
        }
        let depth = self.path.len();
        let outer = std::mem::replace(&mut self.reached, usize::MAX);
        self.path.push((v, by_values));
        let t = f(self);
        self.path.pop();
        if self.reached >= depth && self.budget > 0 {
            self.done.insert(key, t.clone());
            self.reached = outer;
        } else {
            self.reached = self.reached.min(outer);
        }
        t
    }

    /// Whether `v` holds only values from inside the code being checked, and some are known.
    fn is_known(&mut self, v: VarId, t: &Ty) -> bool {
        let s = self.s;
        !self.is_input(v) && *self.has_values.entry(v).or_insert_with(|| s.has_values(t))
    }

    /// Collects what flows into `v` and then through `ops`. `group` is for what goes through the
    /// same filters.
    fn collect_sources(&mut self, v: VarId, ops: &[FilterOp], group: usize, out: &mut Sources) {
        let before = out.seen.entry(v).or_default();
        // Through fewer filters, it was all there.
        if before.iter().any(|b| b.iter().all(|o| ops.contains(o))) {
            if out.path.contains(&v) {
                out.groups[group].0.push(unknown());
            }
            return;
        }
        before.push(ops.to_vec());
        out.path.push(v);
        for l in &self.s.vars[v.0 as usize].lower {
            match &l.kind {
                TyKind::Var(w) if self.is_known(*w, l) => self.collect_sources(*w, ops, group, out),
                TyKind::Filter(b, own) if matches!(b.kind, TyKind::Var(w) if self.is_known(w, b)) => {
                    let TyKind::Var(w) = b.kind else { unreachable!() };
                    let ops: Vec<FilterOp> = own.iter().chain(ops).copied().collect();
                    out.groups.push((Vec::new(), ops.clone()));
                    self.collect_sources(w, &ops, out.groups.len() - 1, out);
                }
                _ => out.groups[group].0.push(l.clone()),
            }
        }
        out.path.pop();
    }

    fn is_input(&self, v: VarId) -> bool {
        self.inputs.is_none_or(|i| i.contains(&v))
    }

    fn close(&mut self, t: &Ty) -> Ty {
        self.close_filtered(t, &[])
    }

    fn close_filtered(&mut self, t: &Ty, ops: &[FilterOp]) -> Ty {
        if self.budget == 0 {
            return unknown();
        }
        self.budget -= 1;
        if let Some(now) = self.s.applied_now(t) {
            return self.close_filtered(&now, ops);
        }
        let mut all = |xs: &[Ty]| xs.iter().map(|x| self.close(x)).collect::<Vec<Ty>>();
        let kind = match &t.kind {
            TyKind::Var(v) => return self.close_var(*v, t, ops),
            TyKind::Filter(b, ops) => {
                let ops = ops.clone();
                return self.close_filtered(b, &ops);
            }
            TyKind::When(..) => return unknown(),
            TyKind::Applied(h, xs) => TyKind::Applied(h.clone(), all(xs)),
            TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), all(xs)),
            TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), all(xs)),
            TyKind::Tuple(xs) => TyKind::Tuple(all(xs)),
            TyKind::Module(r) => TyKind::Module(r.with_types(|x| self.close(x))),
            TyKind::Union(xs) => return self.union(xs, t.prov),
            _ => return self.s.filter_all(t, ops),
        };
        self.s.filter_all(&mk(kind, t.prov), ops)
    }

    fn union(&mut self, xs: &[Ty], prov: Span) -> Ty {
        let xs = xs.iter().map(|x| self.close(x)).collect();
        self.join(xs, prov)
    }

    /// The union of types that are closed already.
    fn join(&self, xs: Vec<Ty>, prov: Span) -> Ty {
        let mut out: Vec<Ty> = Vec::new();
        for x in xs {
            let mut members = Vec::new();
            flatten_union(&[x], &mut members);
            for m in members {
                if !is_void(&m) && !out.iter().any(|o| self.s.is_sub(&m, o)) {
                    out.retain(|o| !self.s.is_sub(o, &m));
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

    /// `ops` are the filters on this occurrence of `v`.
    fn close_var(&mut self, v: VarId, t: &Ty, ops: &[FilterOp]) -> Ty {
        let known = self.is_known(v, t);
        if self.comes_back(v, known) {
            return unknown();
        }
        let r = if known {
            self.resolve(v, true, &[], |c| {
                let mut from = Sources { groups: vec![Default::default()], ..Sources::default() };
                c.collect_sources(v, &[], 0, &mut from);
                let mut parts = Vec::new();
                for (types, ops) in &from.groups {
                    let all = c.union(types, t.prov);
                    parts.push(c.s.filter_all(&all, ops));
                }
                Some(c.join(parts, t.prov))
            })
        } else {
            self.resolve(v, false, ops, |c| c.upper(v, ops))
        };
        let r = r.unwrap_or_else(|| if self.is_input(v) { mk(TyKind::Any, t.prov) } else { unknown() });
        self.s.filter_all(&r, ops)
    }

    /// The intersection of `v`'s upper bounds.
    fn upper(&mut self, v: VarId, ops: &[FilterOp]) -> Option<Ty> {
        let mut acc: Option<Ty> = None;
        for u in self.s.vars[v.0 as usize].upper.clone() {
            let bound = match &u.kind {
                TyKind::Var(w) => {
                    if self.comes_back(*w, false) {
                        continue;
                    }
                    match self.resolve(*w, false, ops, |c| c.upper(*w, ops)) {
                        Some(b) => b,
                        None => continue,
                    }
                }
                // Holds only for values that pass its filters.
                TyKind::When(r, when) => {
                    if !when.iter().all(|o| ops.contains(o)) {
                        continue;
                    }
                    self.close(&r.clone())
                }
                TyKind::Unknown => return Some(unknown()),
                _ => self.close(&u),
            };
            acc = Some(match acc {
                None => bound,
                Some(a) if matches!(a.kind, TyKind::Any | TyKind::Unknown) => bound,
                Some(a) if matches!(bound.kind, TyKind::Unknown) => a,
                Some(a) => self.s.within(&a, &self.s.test_set(&bound, true)),
            });
        }
        acc
    }
}

// ---- Helpers ---------------------------------------------------------------------------

/// The alternatives of a match, with `(a | b) as x` split too.
fn split_alternatives(pat: &Pat, out: &mut Vec<Pat>) {
    match &pat.kind {
        PatKind::Or(alts) => alts.iter().for_each(|a| split_alternatives(a, out)),
        PatKind::As { pat: inner, .. } => split_alternatives(inner, out),
        _ => out.push(pat.clone()),
    }
}

pub(super) fn flatten_union(ts: &[Ty], out: &mut Vec<Ty>) {
    for t in ts {
        match &t.kind {
            TyKind::Union(xs) => flatten_union(xs, out),
            _ => out.push(t.clone()),
        }
    }
}

fn fields(t: &Ty) -> &[Ty] {
    match &t.kind {
        TyKind::Ctor(_, xs) | TyKind::Tuple(xs) => xs,
        _ => &[],
    }
}

fn cases(t: &Ty) -> usize {
    match &t.kind {
        TyKind::Union(xs) => xs.iter().map(cases).sum(),
        _ => 1,
    }
}

pub(super) fn has_unknown(t: &Ty) -> bool {
    match &t.kind {
        TyKind::Unknown => true,
        TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) => xs.iter().any(has_unknown),
        TyKind::Module(_) | TyKind::Exists(..) => record(t).is_some_and(|r| r.fields.iter().any(|f| has_unknown(&f.ty))),
        TyKind::Filter(b, _) => has_unknown(b),
        _ => false,
    }
}

fn visit_new(t: &Ty, seen: &mut Inputs, work: &mut Vec<VarId>) {
    reached_vars(t, &mut |w| {
        if seen.insert(w) {
            work.push(w);
        }
    });
}

/// The variables that receive (part of) a value flowing into `t`.
fn reached_vars(t: &Ty, visit: &mut dyn FnMut(VarId)) {
    match &t.kind {
        TyKind::Var(v) => visit(*v),
        // Calling a function from outside gives a value from outside.
        _ => parts(t).into_iter().filter(|(_, input)| !input).for_each(|(x, _)| reached_vars(x, visit)),
    }
}

/// An integer known without running anything: a literal, possibly negated.
impl Checker {
    /// The bounds of a range in a pattern are known when the program is compiled.
    pub(super) fn check_bound(&mut self, e: &Expr) {
        // An unknown constant is reported where names are resolved.
        let is_name = match &e.kind {
            ExprKind::Field { field, .. } => field.name.starts_with(char::is_uppercase),
            ExprKind::UpperIdent(_) | ExprKind::Error => true,
            _ => false,
        };
        if is_name || int_const(e).is_some() {
            return;
        }
        self.diags.push(
            Diagnostic::error("$notConstant", "a range in a pattern is between whole numbers that are known when the program is compiled", e.span)
                .with_label("not a whole number or a constant")
                .with_help("name one with `MAX :: 1024`, or compare in a guard: `| n if n < limit =>`"),
        );
    }
}

fn int_const(e: &Expr) -> Option<i64> {
    match &e.kind {
        ExprKind::Int(n) => Some(*n),
        ExprKind::Paren(e) => int_const(e),
        ExprKind::Unary { op: UnaryOp::Neg, expr } => int_const(expr)?.checked_neg(),
        _ => None,
    }
}
