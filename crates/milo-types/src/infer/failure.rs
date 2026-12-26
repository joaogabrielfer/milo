//! Which values `?` and loose statements treat as failures (see DESIGN.md, "Failures").
//!
//! Both are decided by the static type of their operand, once per place in the source, and
//! `milo-hir` compiles what was decided here (`Facts`). A type that isn't known yet (the
//! result of a function still being inferred) is decided once its group is.

use super::coverage::{flatten_union, Closing, Inputs};
use super::implicits::Scope;
use super::*;
use milo_syntax::ast::error_span;
use crate::{LooseFact, TryFact, TryRow};

/// A `?`, `?!`, `!!`, `??` or loose statement.
pub(super) struct Failing {
    /// The expression that `Facts` is looked up by.
    key: Span,
    /// The operand.
    t: Ty,
    span: Span,
    op: Op,
    /// Where failures go, and the annotation that limits them.
    out: Option<(Ty, Option<Span>)>,
    /// The level of the variable that keeps it undecided.
    level: u32,
    decided: bool,
    /// Where it looks for a `Try`, and which of the definitions inferred together it is in.
    scope: Rc<Scope>,
    owner: usize,
}

enum Op {
    Try { sym: &'static str, result: Ty, row: TryRow },
    Loose { propagates: bool },
}

/// The outcome of a loose statement.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Loose {
    Continues,
    MayExit,
    /// The next statement is never reached.
    Exits,
}

/// The parts of an operand's type.
#[derive(Default)]
struct Members {
    known: Vec<Ty>,
    /// It has a type variable of a declared type, which is never a failure.
    generic: bool,
    /// It has a part the checker doesn't type.
    unknown: bool,
    /// It has a variable nothing is known about, at this level.
    open: Option<u32>,
    /// The variables of `open`.
    waits_for: Vec<VarId>,
}

fn ctor(name: &str, payload: Vec<Ty>, sp: Span) -> Ty {
    mk(TyKind::Ctor(Rc::from(name), payload), sp)
}

/// `Err Any`.
pub(super) fn err_any(sp: Span) -> Ty {
    ctor("Err", vec![mk(TyKind::Any, sp)], sp)
}

/// Whether `t` is `Any \ Err Any`, the bound of `'A` in `Fallible 'A 'E`.
pub(super) fn is_non_error(s: &Solver, t: &Ty) -> bool {
    let TyKind::Filter(b, ops) = &t.kind else { return false };
    let drops_err = |o: &FilterOp| !o.keep && matches!(&s.pat_type(o.pat).kind, TyKind::Ctor(c, _) if &**c == "Err");
    matches!(b.kind, TyKind::Any) && ops.iter().all(drops_err)
}

impl TryRow {
    /// What fails.
    fn failure(self, sp: Span) -> Ty {
        match self {
            TryRow::Fallible | TryRow::Result | TryRow::Module => err_any(sp),
            TryRow::Option | TryRow::Nullable => ctor("None", vec![], sp),
        }
    }

    /// The constructor that success unwraps.
    fn wrapper(self) -> Option<&'static str> {
        match self {
            TryRow::Option => Some("Some"),
            TryRow::Result => Some("Ok"),
            TryRow::Fallible | TryRow::Nullable | TryRow::Module => None,
        }
    }
}

impl Checker {
    // ---- What an operand can be ----------------------------------------------------------

    /// The variables that callers may give more to than what has reached them.
    fn unknown_inputs(&self) -> Inputs {
        let open: Vec<VarId> = self.params.iter().filter(|v| !self.declared_params.contains(v)).copied().collect();
        self.reached_from(&open)
    }

    fn members(&self, t: &Ty, inputs: &Inputs) -> Members {
        let mut m = Members::default();
        let mut seen = Vec::new();
        self.collect_members(t, &[], inputs, &mut seen, &mut m);
        // What an undecided place gives may not have got here yet.
        for v in self.undecided() {
            if !m.waits_for.contains(&v) && self.flows_to(v).0.iter().any(|w| seen.contains(w)) {
                m.open = Some(m.open.unwrap_or(0).max(self.s.vars[v.0 as usize].level));
                m.waits_for.push(v);
            }
        }
        m
    }

    fn collect_members(&self, t: &Ty, ops: &[FilterOp], inputs: &Inputs, seen: &mut Vec<VarId>, m: &mut Members) {
        match &t.kind {
            TyKind::Union(xs) => xs.iter().for_each(|x| self.collect_members(x, ops, inputs, seen, m)),
            TyKind::Filter(b, own) if is_open(b) => {
                let ops: Vec<FilterOp> = own.iter().chain(ops).copied().collect();
                self.collect_members(b, &ops, inputs, seen, m);
            }
            TyKind::Var(v) => {
                if seen.contains(v) {
                    return;
                }
                seen.push(*v);
                // Whatever `'T` is, the errors that `?` takes from it are errors.
                if let Some(o) = ops.iter().find(|o| o.keep && matches!(&self.s.pat_type(o.pat).kind, TyKind::Ctor(c, _) if &**c == "Err")) {
                    if inputs.contains(v) || self.s.vars[v.0 as usize].lower.is_empty() {
                        m.known.push(self.s.pat_type(o.pat));
                        return;
                    }
                }
                let st = &self.s.vars[v.0 as usize];
                if !inputs.contains(v) && !st.lower.is_empty() {
                    return st.lower.iter().for_each(|l| self.collect_members(l, ops, inputs, seen, m));
                }
                match Closing::new(&self.s, inputs).upper_of(*v, ops) {
                    Some(b) if !matches!(b.kind, TyKind::Unknown | TyKind::Any) => {
                        self.collect_members(&b, ops, inputs, seen, m);
                    }
                    _ => {
                        m.open = Some(m.open.unwrap_or(0).max(st.level));
                        m.waits_for.push(*v);
                    }
                }
            }
            TyKind::Applied(..) => match self.s.applied_now(t) {
                Some(now) => self.collect_members(&now, ops, inputs, seen, m),
                _ => m.generic = true,
            },
            TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Inter(_) => m.generic = true,
            TyKind::Unknown | TyKind::When(..) => m.unknown = true,
            _ => {
                let left = self.s.filter_all(t, ops);
                let mut parts = Vec::new();
                self.s.alternatives(&left, &mut parts);
                m.known.extend(parts.into_iter().filter(|p| !is_void(p)));
            }
        }
    }

    fn overlaps(&self, t: &Ty, set: &Ty) -> bool {
        !is_void(&self.s.within(t, set))
    }

    /// The row of `docs/04`'s `Try` table that a type falls in, by what it can be.
    fn row(&self, m: &Members) -> TryRow {
        let sp = Span::dummy();
        let (err, none) = (err_any(sp), ctor("None", vec![], sp));
        let is = |t: &Ty, name: &str| match &t.kind {
            TyKind::Ctor(c, _) => &**c == name,
            _ => false,
        };
        let option = |t: &Ty| matches!(&t.kind, TyKind::Sum(n, _) if &**n == "Option");
        let closed = !m.generic && !m.unknown && m.open.is_none();
        let all = |f: &dyn Fn(&Ty) -> bool| closed && m.known.iter().all(f);
        let any = |f: &dyn Fn(&Ty) -> bool| m.known.iter().any(f);
        if any(&|t| is(t, "Ok")) && all(&|t| is(t, "Ok") || is(t, "Err")) {
            TryRow::Result
        } else if any(&|t| self.overlaps(t, &err)) {
            TryRow::Fallible
        } else if any(&|t| is(t, "Some") || option(t)) && all(&|t| is(t, "Some") || is(t, "None") || option(t)) {
            TryRow::Option
        } else if any(&|t| self.overlaps(t, &none)) {
            TryRow::Nullable
        } else {
            TryRow::Fallible
        }
    }

    /// Whether a loose statement can leave its block. One of a generic type never does, so
    /// generic code behaves the same at every type.
    fn may_exit(&self, m: &Members) -> bool {
        m.unknown || m.known.iter().any(|t| self.overlaps(t, &err_any(t.prov)))
    }

    // ---- The operators -------------------------------------------------------------------

    /// What a declaration says that the parameter `t` is. Its variable doesn't have that yet.
    fn as_declared(&self, t: Ty) -> Ty {
        let TyKind::Var(v) = t.kind else { return t };
        match self.said.get(&v) {
            Some(said) if self.s.vars[v.0 as usize].lower.is_empty() => said.clone(),
            _ => t,
        }
    }

    /// `x ?`, `x ?!`, `x !!` and `x ?? d`. Returns the unwrapped type.
    pub(super) fn try_expr(&mut self, sym: &'static str, t: Ty, span: Span, key: Span) -> Ty {
        let t = self.as_declared(t);
        let inputs = self.unknown_inputs();
        let m = self.members(&t, &inputs);
        let level = m.open.unwrap_or(self.s.level);
        let result = self.s.fresh(level, key);
        let target = match sym {
            "?" | "?!" => self.exit_target(sym == "?"),
            _ => None,
        };
        let out = self.output(target, m.open);
        let row = self.row(&m);
        let decided = m.open.is_none();
        let (scope, owner) = (self.implicit_scope(), self.owner());
        let mut f = Failing { key, t, span, op: Op::Try { sym, result: result.clone(), row }, out, level, decided, scope, owner };
        let void = decided && !m.known.is_empty() && !m.unknown && !m.generic && {
            let failure = row.failure(span);
            m.known.iter().all(|t| self.s.is_sub(t, &failure))
        };
        if decided && !self.split_by_module(&mut f, &m) {
            self.apply(&f);
        }
        self.failing.push(f);
        if void { mk(TyKind::Void, key) } else { result }
    }

    /// A statement whose value is dropped. Its `Err` goes to `target`.
    pub(super) fn loose(&mut self, t: Ty, key: Span, target: Option<(Ty, Option<Span>)>) -> Loose {
        if is_void(&t) {
            return Loose::Exits;
        }
        let t = self.as_declared(t);
        let inputs = self.unknown_inputs();
        let m = self.members(&t, &inputs);
        let decided = m.open.is_none();
        let propagates = self.may_exit(&m);
        let out = self.output(target, m.open);
        let f = Failing { key, t, span: key, op: Op::Loose { propagates }, out, level: m.open.unwrap_or(0), decided, scope: self.implicit_scope(), owner: self.owner() };
        if decided {
            self.apply(&f);
        }
        self.failing.push(f);
        if decided && !propagates {
            return Loose::Continues;
        }
        let err = err_any(key);
        let always = decided && !m.generic && !m.unknown && m.known.iter().all(|t| self.s.is_sub(t, &err));
        if always { Loose::Exits } else { Loose::MayExit }
    }

    /// The block or function that a failure leaves.
    fn exit_target(&mut self, block: bool) -> Option<(Ty, Option<Span>)> {
        let ex = self.exits.last_mut()?;
        Some(match ex.blocks.last_mut() {
            Some((b, used)) if block => {
                *used = true;
                (b.clone(), None)
            }
            _ => {
                ex.ret_used = true;
                (ex.ret.clone(), ex.declared)
            }
        })
    }

    /// The target of a failure. An undecided one gets a variable at the level of what it
    /// waits for, so a local definition that is generalized meanwhile still sees it.
    fn output(&mut self, target: Option<(Ty, Option<Span>)>, open: Option<u32>) -> Option<(Ty, Option<Span>)> {
        let (t, declared) = target?;
        let Some(level) = open else { return Some((t, declared)) };
        let v = self.s.fresh(level, t.prov);
        let _ = self.s.constrain(&v, &t);
        Some((v, declared))
    }

    /// Says that `failure` goes to `target`. A place that is decided late may find out only now that
    /// it doesn't fit.
    fn leaves(&mut self, failure: &Ty, target: &Ty, declared: Option<Span>, sym: &'static str, at: Span) {
        if declared.is_some() {
            self.check(failure, target, at, Ctx::Propagate(sym));
        } else if let Err(m) = self.s.constrain(failure, target) {
            let found = m.found.clone();
            self.report(&found, target, m, at, Ctx::Propagate(sym));
        }
    }

    /// The same for what goes on, which `bound` says of the operand `t`.
    fn gives(&mut self, t: &Ty, bound: &Ty, at: Span) -> bool {
        let Err(m) = self.s.constrain(t, bound) else { return true };
        let (found, expected) = (m.found.clone(), m.expected.clone());
        self.report(&found, &expected, m, at, Ctx::Plain);
        false
    }

    /// Records what a decided place does to the types around it.
    fn apply(&mut self, f: &Failing) {
        if let Op::Try { sym: "!!", row: TryRow::Fallible | TryRow::Result, .. } = &f.op {
            self.ask_for_message(&f.t, "!!", error_span(f.key), (f.scope.clone(), f.owner));
        }
        let sp = f.span;
        let set = match &f.op {
            Op::Try { row, .. } => row.failure(sp),
            Op::Loose { propagates: false } => return,
            Op::Loose { propagates: true } => err_any(sp),
        };
        if let Some((target, declared)) = &f.out {
            let failure = self.s.within(&f.t, &set);
            let sym = match &f.op {
                Op::Try { sym, .. } => sym,
                Op::Loose { .. } => "for",
            };
            self.leaves(&failure, target, *declared, sym, sp);
        }
        let Op::Try { result, row, .. } = &f.op else { return };
        let mut drops = vec![self.s.op(&set, false)];
        if let Some(c) = row.wrapper() {
            let wrapped = ctor(c, vec![mk(TyKind::Any, sp)], sp);
            let bound = self.s.when(&ctor(c, vec![result.clone()], sp), &[self.s.op(&wrapped, true)]);
            if !self.gives(&f.t, &bound, sp) {
                return;
            }
            drops.push(self.s.op(&wrapped, false));
        }
        let bound = self.s.when(result, &drops);
        self.gives(&f.t, &bound, sp);
    }

    /// Whether a type with these parts is in no row, though it isn't generic.
    fn is_in_no_row(&self, m: &Members) -> bool {
        let sp = Span::dummy();
        let mut fail = [err_any(sp), ctor("None", vec![], sp)].into_iter();
        !m.known.is_empty()
            && !m.generic
            && !m.unknown
            && self.row_so_far(m) == TryRow::Fallible
            && !fail.any(|f| m.known.iter().any(|t| self.overlaps(t, &f)))
    }

    /// Asks for the `Try` of the program that is for what `f` is about, if there may be one.
    fn split_by_module(&mut self, f: &mut Failing, m: &Members) -> bool {
        let Op::Try { sym, result, row } = &mut f.op else { return false };
        if !self.names_try || !self.is_in_no_row(m) || !self.may_split(&m.known, &f.scope, f.key) {
            return false;
        }
        *row = TryRow::Module;
        let (sp, level) = (f.span, f.level);
        let (failure, t) = (self.s.fresh(level, sp), self.s.fresh(level, sp));
        let _ = self.s.constrain(&f.t, &t);
        self.ask_to_split(&f.t, &t, [result, &failure], sym, f.key, (f.scope.clone(), f.owner));
        if let Some((target, declared)) = &f.out {
            self.leaves(&failure, target, *declared, sym, sp);
        }
        true
    }

    /// Which of the prelude's modules is for the type that `need` asks a `Try` for, by its row. None
    /// is for a generic type, whose callers know the row.
    pub(super) fn standard_try(&self, need: &Need) -> Option<&'static str> {
        let Some(("Try", of)) = self.subject(&need.ty) else { return None };
        let m = self.members(&of, &self.unknown_inputs());
        let row = self.row_so_far(&m);
        let sp = Span::dummy();
        let mut fail = [err_any(sp), ctor("None", vec![], sp)].into_iter();
        let is_open = m.generic || m.unknown || m.known.is_empty();
        if is_open && !fail.any(|f| m.known.iter().any(|t| self.overlaps(t, &f))) {
            return Some("");
        }
        Some(match row {
            TryRow::Fallible | TryRow::Module => "~prelude.try_fallible",
            TryRow::Result => "~prelude.try_result",
            TryRow::Option => "~prelude.try_option",
            TryRow::Nullable => "~prelude.try_nullable",
        })
    }

    // ---- Deciding later ------------------------------------------------------------------

    /// Decides the places that wait for a variable at `level` or above, which is about to be
    /// generalized. What is still unknown then is generic.
    pub(super) fn decide_failures(&mut self, level: u32) {
        loop {
            let waiting: Vec<usize> =
                (0..self.failing.len()).filter(|&i| !self.failing[i].decided && self.failing[i].level >= level).collect();
            if waiting.is_empty() {
                return;
            }
            let inputs = self.unknown_inputs();
            let members: Vec<Members> = waiting.iter().map(|&i| self.members(&self.failing[i].t, &inputs)).collect();
            // Deciding one can settle others: take a settled one if there is one, then one
            // that something is known about. What another gives is known after that one.
            let given = self.undecided();
            let first = |m: &Members| !m.waits_for.iter().any(|v| given.contains(v));
            let k = members
                .iter()
                .position(|m| m.open.is_none())
                .or_else(|| members.iter().position(|m| !m.known.is_empty() && first(m)))
                .or_else(|| members.iter().position(first))
                .or_else(|| members.iter().position(|m| !m.known.is_empty()))
                .unwrap_or(0);
            let (row, exits) = (self.row_so_far(&members[k]), self.may_exit(&members[k]));
            let mut f = self.failing.remove(waiting[k]);
            f.decided = true;
            match &mut f.op {
                Op::Try { row: r, .. } => *r = row,
                Op::Loose { propagates } => *propagates = exits,
            }
            if !self.split_by_module(&mut f, &members[k]) {
                self.apply(&f);
            }
            self.failing.insert(waiting[k], f);
        }
    }

    /// The variables for what all undecided places give: values, and failures that leave.
    fn undecided(&self) -> Vec<VarId> {
        let var = |t: &Ty| if let TyKind::Var(v) = t.kind { Some(v) } else { None };
        let mut all = self.undecided_results();
        all.extend(self.failing.iter().filter(|f| !f.decided).filter_map(|f| f.out.as_ref()).filter_map(|(t, _)| var(t)));
        all
    }

    /// The variables for what the undecided `?`s give.
    pub(super) fn undecided_results(&self) -> Vec<VarId> {
        let result = |f: &Failing| match &f.op {
            Op::Try { .. } if f.decided => None,
            Op::Try { result, .. } => if let TyKind::Var(v) = result.kind { Some(v) } else { None },
            Op::Loose { .. } => None,
        };
        self.failing.iter().filter_map(result).collect()
    }

    /// The row if the undecided part adds nothing new.
    fn row_so_far(&self, m: &Members) -> TryRow {
        let open = if m.known.is_empty() { m.open } else { None };
        self.row(&Members { known: m.known.clone(), generic: m.generic, unknown: m.unknown, open, waits_for: Vec::new() })
    }

    /// Checks the decisions of a finished group, and hands them to `milo-hir`.
    pub(super) fn record_failures(&mut self) {
        self.decide_failures(0);
        let failing = std::mem::take(&mut self.failing);
        if failing.is_empty() {
            return;
        }
        let inputs = self.unknown_inputs();
        for f in failing {
            let m = self.members(&f.t, &inputs);
            let shown = self.shown_members(&m);
            match f.op {
                Op::Try { sym, row, .. } => {
                    let is_other = if row == TryRow::Module { !self.is_in_no_row(&m) } else { self.row_so_far(&m) != row };
                    if !m.known.is_empty() && is_other {
                        self.report_late(&f.span, sym, &shown);
                    }
                    let certain = !m.known.is_empty() && !m.generic && !m.unknown && m.open.is_none();
                    let failure = row.failure(f.span);
                    let useless = certain
                        && row != TryRow::Module
                        && row.wrapper().is_none()
                        && !m.known.iter().any(|t| self.overlaps(t, &failure));
                    self.facts.tries.insert(f.key, TryFact { row, useless: useless.then_some(shown) });
                }
                Op::Loose { propagates } => {
                    if self.may_exit(&m) && !propagates {
                        self.report_late(&f.span, "a loose statement", &shown);
                    }
                    let err = err_any(f.span);
                    let rest: Vec<Ty> = m.known.iter().map(|t| self.s.without(t, &err)).filter(|t| !is_void(t)).collect();
                    let unused = rest.iter().any(|t| !matches!(t.kind, TyKind::Prim(Prim::Unit)));
                    let shown = self.shown_members(&Members { known: rest, ..Members::default() });
                    self.facts.loose.insert(f.key, LooseFact { propagates, unused: unused.then_some(shown) });
                }
            }
        }
    }

    /// The place inside `span` where the failure `found` leaves a block.
    pub(super) fn failure_source(&self, found: &Ty, span: Span) -> Option<Span> {
        if !is_failure(found) {
            return None;
        }
        let inputs = self.unknown_inputs();
        let inside = |f: &&Failing| f.out.is_some() && span.start < f.span.start && f.span.end < span.end;
        let fails = |f: &&Failing| self.members(&f.t, &inputs).known.iter().any(|t| self.overlaps(t, found));
        self.failing.iter().filter(inside).find(fails).map(|f| f.span)
    }

    fn shown_members(&self, m: &Members) -> String {
        let t = match &m.known[..] {
            [t] => t.clone(),
            ts => mk(TyKind::Union(ts.to_vec()), Span::dummy()),
        };
        self.s.display(&t, true)
    }

    /// The type turned out to be something else than when the decision was needed.
    fn report_late(&mut self, span: &Span, what: &str, shown: &str) {
        let what = if what.starts_with('a') { what.to_string() } else { format!("`{what}`") };
        self.diags.push(
            Diagnostic::error("$unclearFailure", format!("{what} needs to know this type earlier"), *span)
                .with_label(format!("this turns out to be `{shown}`"))
                .with_help("annotate the parameter or the function that this value comes from")
                .with_note("what counts as a failure depends on the type"),
        );
    }

    // ---- `Fallible` ----------------------------------------------------------------------

    /// The success part of a written `Fallible T E` can't be an `Err` itself, or nothing
    /// could tell which one a value is.
    pub(super) fn require_non_error(&mut self, t: &Ty, sp: Span) {
        // In `Parsed Any`, the mistake is there and not in the definition of `Parsed`.
        let sp = self.alias_use.unwrap_or(sp);
        let mut parts = Vec::new();
        flatten_union(std::slice::from_ref(t), &mut parts);
        let err = err_any(sp);
        for p in parts {
            match &p.kind {
                TyKind::Unknown | TyKind::Param(_) => {}
                TyKind::Var(_) => {
                    let bound = self.s.without(&mk(TyKind::Any, sp), &err);
                    let _ = self.s.constrain(&p, &bound);
                }
                TyKind::Skolem(_, id) => {
                    self.s.non_errors.insert(*id);
                }
                _ if self.overlaps(&p, &err) => {
                    let shown = self.s.display(t, true);
                    if self.diags.iter().any(|d| d.span == sp && d.code == "$errorInSuccess") {
                        return;
                    }
                    self.diags.push(
                        Diagnostic::error("$errorInSuccess", format!("the success part of `Fallible` can't be `{shown}`"), sp)
                            .with_label(if matches!(p.kind, TyKind::Any) { "`Any` includes every `Err`" } else { "this can be an `Err` too" })
                            .with_help("use `Result`, which keeps success apart with `Ok`")
                            .with_note("`Fallible T E` is `T | Err E`, so an `Err` in `T` would look like a failure"),
                    );
                    return;
                }
                _ => {}
            }
        }
    }
}
