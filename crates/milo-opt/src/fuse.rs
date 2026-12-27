//! Makes one loop of a pipeline: `xs |> list.map f |> list.filter p |> list.sum 0` doesn't make the
//! lists between its steps.
//!
//! - **The loop** is a new function that takes one item at a time through every step. What the
//!   lambdas capture are parameters of it, so it calls nothing that isn't known.
//! - **A pipeline** ends with a `fold`, or with a function that is only a call of one (`sum`,
//!   `count`), or gives a list. Its other steps are `map`, `filter` and `filter_map`, and it can
//!   start with the numbers of a range. `specialize` says which functions these are (`list_fns`).
//! - **Only pure steps**, because all of the first step's work comes before the second one's.
//! - **An error can come from another item then:** if `f` stops at the third item and `p` at the
//!   first, `f` has to be the one that says why. So the loop is only attempted, and the pipeline as
//!   it was written runs if it fails (`IrExprKind::Attempt`).
//! - **A step that may not end** can't come after one that may stop: the program would hang instead
//!   of saying what is wrong.

use crate::effects::{Effects, EffectsOf};
use crate::fold::is_constant;
use crate::inline::{first_free_block, locals_of};
use crate::pieces::each_slot;
use crate::plan::PassPlan;
use crate::{after_items, bottom_up};
use milo_ir::*;
use milo_syntax::Span;
use std::collections::HashMap;

/// Slots are `u16`.
const MOST_GLOBALS: usize = 60_000;

pub(crate) fn run(program: &mut IrProgram, plan: Option<&PassPlan>) {
    if program.list_fns.is_empty() {
        return;
    }
    let blocks = first_free_block(program);
    let mut shapes = Shapes { program, found: HashMap::new() };
    // Most programs have few pipelines, or none.
    let functions: Vec<usize> = (0..program.functions.len())
        .filter(|i| shapes.is_in(&program.functions[*i].body) && plan.map_or(true, |p| p.allow_fuse(&program.functions[*i])))
        .collect();
    let values: Vec<usize> = if plan.map_or(true, |p| p.default_allow_fuse) {
        (0..program.globals.len()).filter(|i| program.globals[*i].init.as_ref().is_some_and(|e| shapes.is_in(e))).collect()
    } else {
        Vec::new()
    };
    if functions.is_empty() && values.is_empty() {
        return;
    }
    let mut f = Fuser { program, effects: EffectsOf::new(program), shapes, blocks, functions: Vec::new(), globals: Vec::new(), turned: None, inside: FnId(0), locals: 0 };
    let mut changed = Vec::new();
    for i in functions {
        let of = &program.functions[i];
        let mut body = of.body.clone();
        (f.inside, f.locals) = (of.id, of.num_locals.max(of.arity));
        f.expr(&mut body);
        changed.push((i, body, f.locals));
    }
    let mut inits = Vec::new();
    for i in values {
        let mut init = program.globals[i].init.clone().expect("it has one");
        // No function is around it, so nothing in it can be a local of one.
        (f.inside, f.locals) = (FnId(u32::MAX), locals_of(&mut init));
        f.expr(&mut init);
        inits.push((i, init));
    }
    let (functions, globals) = (f.functions, f.globals);
    for (i, body, locals) in changed {
        program.functions[i].body = body;
        program.functions[i].num_locals = locals;
    }
    for (i, init) in inits {
        program.globals[i].init = Some(init);
    }
    program.functions.extend(functions);
    program.globals.extend(globals);
}

/// What a function is: one of the functions on lists, called with these. Its own parameters are
/// locals in them.
#[derive(Clone)]
struct Shape {
    of: ListFn,
    args: Vec<IrExpr>,
}

struct Shapes<'a> {
    program: &'a IrProgram,
    found: HashMap<FnId, Option<Shape>>,
}

impl<'a> Shapes<'a> {
    fn is_in(&mut self, e: &IrExpr) -> bool {
        let mut left = vec![e];
        while let Some(e) = left.pop() {
            if self.of_call(e).is_some() {
                return true;
            }
            e.for_each_child(&mut |x| left.push(x));
        }
        false
    }

    fn of_call<'e>(&mut self, e: &'e IrExpr) -> Option<(Shape, &'e [IrExpr])> {
        let IrExprKind::Call { callee, args, .. } = &e.kind else { return None };
        let IrExprKind::Global(g) = callee.kind else { return None };
        let id = self.program.globals[g as usize].fn_id?;
        (self.program.functions[id.0 as usize].arity as usize == args.len()).then_some(())?;
        Some((self.of(id, 0)?, args))
    }

    fn of(&mut self, id: FnId, depth: usize) -> Option<Shape> {
        if let Some(found) = self.found.get(&id) {
            return found.clone();
        }
        let found = self.find(id, depth);
        self.found.insert(id, found.clone());
        found
    }

    fn find(&mut self, id: FnId, depth: usize) -> Option<Shape> {
        let program = self.program;
        let f = &program.functions[id.0 as usize];
        let local = |i: u16| IrExprKind::Local(i).at(f.span);
        if let Some(copy) = program.list_fns.get(&id) {
            if copy.given.iter().all(Option::is_some) && !copy.given.is_empty() {
                return None;
            }
            let mut next = 0..;
            let args = if copy.given.is_empty() {
                (0..f.arity).map(local).collect()
            } else {
                copy.given.iter().map(|k| k.clone().map_or_else(|| local(next.next().expect("it is endless")), |k| k.at(f.span))).collect()
            };
            return Some(Shape { of: copy.of, args });
        }
        // A function that only calls one of them.
        let IrExprKind::Call { callee, args, .. } = &f.body.kind else { return None };
        let IrExprKind::Global(g) = callee.kind else { return None };
        let is_simple = |e: &IrExpr| match &e.kind {
            IrExprKind::Local(_) | IrExprKind::Global(_) | IrExprKind::Builtin(_) | IrExprKind::CtorFn(_) => true,
            IrExprKind::MakeCtor { args, .. } => args.is_empty(),
            IrExprKind::MakeClosure { captures, .. } => captures.iter().all(|c| matches!(c, CaptureSource::Local(_))),
            k => is_constant(k),
        };
        if depth > 4 || !args.iter().all(is_simple) {
            return None;
        }
        let called = program.globals[g as usize].fn_id.filter(|id| program.functions[id.0 as usize].arity as usize == args.len())?;
        let inner = self.of(called, depth + 1)?;
        let mut outer = Vec::with_capacity(inner.args.len());
        for a in inner.args {
            outer.push(match a.kind {
                IrExprKind::Local(i) => args[i as usize].clone(),
                IrExprKind::MakeClosure { fn_id, captures } => {
                    let new = |c: &CaptureSource| match c {
                        CaptureSource::Local(i) => match args[*i as usize].kind {
                            IrExprKind::Local(new) => Some(CaptureSource::Local(new)),
                            _ => None,
                        },
                        _ => None,
                    };
                    IrExprKind::MakeClosure { fn_id, captures: captures.iter().map(new).collect::<Option<_>>()? }.at(a.span)
                }
                _ => a,
            });
        }
        Some(Shape { of: inner.of, args: outer })
    }
}

/// A function that a step calls.
enum Fun {
    /// A function without captures, a builtin or a constructor.
    Known(IrExprKind),
    Closure(FnId, Vec<Captured>),
}

enum Captured {
    /// A local or a capture of the function with the pipeline, or a constant.
    Value(IrExprKind),
    Fun(Fun),
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Map,
    Filter,
    FilterMap,
}

enum End {
    List,
    Fold(IrExpr, Fun),
}

struct Pipeline {
    /// The last one first.
    steps: Vec<(Step, Fun)>,
    end: End,
    /// Which argument the list is, from call to call, up to where it starts.
    path: Vec<usize>,
    /// It starts with the numbers of a range.
    counted: bool,
}

struct Fuser<'a> {
    program: &'a IrProgram,
    effects: EffectsOf<'a>,
    shapes: Shapes<'a>,
    /// The next block id that nobody uses.
    blocks: u32,
    /// The new functions, and a global for each.
    functions: Vec<IrFn>,
    globals: Vec<IrGlobal>,
    /// The global for a function that puts a list in reverse.
    turned: Option<u16>,
    /// The function with the expression that is being looked at.
    inside: FnId,
    locals: u16,
}

/// The function with the loop, while it is made.
struct Loop {
    global: u16,
    counted: bool,
    /// The steps, the first one first, and what the items go to in the end.
    steps: Vec<(Step, Callee)>,
    end: Option<Callee>,
    /// How many of the values that lambdas capture it takes.
    captured: usize,
    locals: u16,
    span: Span,
}

/// How the loop calls a function.
struct Callee {
    of: IrExprKind,
    /// The parameters of the loop that are its last arguments.
    more: Vec<u16>,
}

impl Fuser<'_> {
    fn expr(&mut self, e: &mut IrExpr) {
        let e = after_items(e, &mut |x| self.expr(x));
        match self.pipeline(e) {
            Some(p) if self.program.globals.len() + self.globals.len() + 10 < MOST_GLOBALS && self.locals < u16::MAX - 1 => self.fuse(e, p),
            _ => e.for_each_child_mut(&mut |x| self.expr(x)),
        }
    }

    // ---- What a pipeline is ----------------------------------------------------------------

    fn pipeline(&mut self, e: &IrExpr) -> Option<Pipeline> {
        let (shape, args) = self.shapes.of_call(e)?;
        let list = the_list(&shape, args)?;
        let mut steps = Vec::new();
        let mut may_not_end = false;
        let end = match shape.of {
            ListFn::Fold => {
                let [_, init, f] = &shape.args[..] else { return None };
                let init = match init.kind {
                    IrExprKind::Local(i) => args[i as usize].clone(),
                    _ => init.clone(),
                };
                let f = fun(f, Some(args))?;
                let does = self.does(&f)?;
                may_not_end = does.has(Effects::LOOPS);
                let first = self.effects.of(self.inside, &init);
                if !first.is_pure() || first.has(Effects::LOOPS) {
                    return None;
                }
                End::Fold(init, f)
            }
            ListFn::Counted => return None,
            _ => {
                let (step, f, does) = self.step(&shape, args)?;
                may_not_end |= does.has(Effects::LOOPS);
                steps.push((step, f));
                End::List
            }
        };
        let (mut from, mut path, mut counted) = (&args[list], vec![list], false);
        while let Some((shape, args)) = self.shapes.of_call(from) {
            let Some(list) = the_list(&shape, args) else { break };
            if shape.of == ListFn::Counted {
                path.push(list);
                counted = true;
                break;
            }
            let Some((step, f, does)) = self.step(&shape, args) else { break };
            if may_not_end && does.has(Effects::STOPS) {
                break;
            }
            may_not_end |= does.has(Effects::LOOPS);
            steps.push((step, f));
            path.push(list);
            from = &args[list];
        }
        let lists = steps.len() + usize::from(counted);
        let least = if let End::List = end { 2 } else { 1 };
        (lists >= least).then_some(Pipeline { steps, end, path, counted })
    }

    fn step(&self, shape: &Shape, args: &[IrExpr]) -> Option<(Step, Fun, Effects)> {
        let step = match shape.of {
            ListFn::Map => Step::Map,
            ListFn::Filter => Step::Filter,
            ListFn::FilterMap => Step::FilterMap,
            ListFn::Fold | ListFn::Counted => return None,
        };
        let f = fun(shape.args.get(1)?, Some(args))?;
        let does = self.does(&f)?;
        Some((step, f, does))
    }

    /// What calling a function does, if it is pure and the loop can call it.
    fn does(&self, f: &Fun) -> Option<Effects> {
        let does = match f {
            Fun::Known(k) => self.effects.when_called(k),
            Fun::Closure(id, captured) => {
                let known: Vec<Option<Effects>> = captured
                    .iter()
                    .map(|c| match c {
                        Captured::Value(_) => Some(None),
                        Captured::Fun(f) => self.does(f).map(Some),
                    })
                    .collect::<Option<_>>()?;
                let body = &self.program.functions[id.0 as usize].body;
                if !can_move(body, captured) {
                    return None;
                }
                self.effects.of_with(*id, body, &|i| known.get(i as usize).copied().flatten())
            }
        };
        does.is_pure().then_some(does)
    }

    // ---- The loop --------------------------------------------------------------------------

    fn fuse(&mut self, e: &mut IrExpr, p: Pipeline) {
        let span = e.span;
        // The pipeline as it was takes its list from a local, and so does the loop.
        let mut stmts = Vec::new();
        let mut from = &mut *e;
        for i in &p.path {
            let IrExprKind::Call { args, .. } = &mut from.kind else { unreachable!("it was one") };
            from = &mut args[*i];
        }
        let list = if let IrExprKind::Local(_) = from.kind {
            from.kind.clone()
        } else {
            self.expr(from);
            let slot = self.locals;
            self.locals += 1;
            let value = std::mem::replace(from, IrExprKind::Local(slot).at(span));
            stmts.push(IrStmt::StoreLocal { slot, value });
            IrExprKind::Local(slot)
        };

        let mut args: Vec<IrExpr> = if p.counted {
            let bound = |name: &str| IrExprKind::GetField { module: Box::new(list.clone().at(span)), name: name.into() }.at(span);
            vec![bound("first"), bound("last")]
        } else {
            vec![list.at(span)]
        };
        let (init, end) = match p.end {
            End::List => (IrExprKind::MakeCtor { ctor_id: CTOR_NIL, args: Vec::new() }.at(span), None),
            End::Fold(init, f) => (init, Some(f)),
        };
        args.push(init);
        let own = args.len();

        let steps = p.steps.into_iter().rev().map(|(s, f)| (s, self.callee(f, own, &mut args))).collect();
        let end = end.map(|f| self.callee(f, own, &mut args));
        if end.is_none() {
            self.turned(span);
        }
        let (global, id) = self.next_function();
        let mut l = Loop { global, counted: p.counted, steps, end, captured: args.len() - own, locals: args.len() as u16, span };
        let body = self.body(&mut l);
        self.add("loop".into(), id, args.len(), l.locals, body, span);

        let slow = std::mem::replace(e, IrExprKind::Unit.at(span));
        let fast = call(IrExprKind::Global(global), args, false, span);
        let both = IrExprKind::Attempt { fast: Box::new(fast), slow: Box::new(slow) };
        *e = if stmts.is_empty() { both.at(span) } else { self.block(stmts, both.at(span)) };
    }

    /// How the loop calls `f`, whose captures are added to its arguments. `own` of them are before
    /// all captures.
    fn callee(&mut self, f: Fun, own: usize, args: &mut Vec<IrExpr>) -> Callee {
        match f {
            Fun::Known(of) => Callee { of, more: Vec::new() },
            f @ Fun::Closure(..) => {
                let mut values = Vec::new();
                let of = self.moved(f, &mut values);
                let place = |v: IrExprKind| {
                    let same = |x: &IrExpr| match (&x.kind, &v) {
                        (IrExprKind::Local(a), IrExprKind::Local(b)) | (IrExprKind::Capture(a), IrExprKind::Capture(b)) => a == b,
                        _ => false,
                    };
                    (match args[own..].iter().position(same) {
                        Some(i) => own + i,
                        None => {
                            let span = args[0].span;
                            args.push(v.at(span));
                            args.len() - 1
                        }
                    }) as u16
                };
                Callee { of, more: values.into_iter().map(place).collect() }
            }
        }
    }

    /// A function at the top that does what `f` does, and takes what it captures after its own
    /// arguments. `values` gets what that is.
    fn moved(&mut self, f: Fun, values: &mut Vec<IrExprKind>) -> IrExprKind {
        let (id, captured) = match f {
            Fun::Known(k) => return k,
            Fun::Closure(id, captured) => (id, captured),
        };
        let program = self.program;
        let of = &program.functions[id.0 as usize];
        let arity = of.arity;
        // Where each captured value is, or how to call it if it is a function.
        let before = values.len();
        let places: Vec<Result<u16, Callee>> = captured
            .into_iter()
            .map(|c| {
                let first = values.len();
                match c {
                    Captured::Value(v) => {
                        values.push(v);
                        Ok(arity + (first - before) as u16)
                    }
                    Captured::Fun(f) => {
                        let of = self.moved(f, values);
                        Err(Callee { of, more: (first..values.len()).map(|i| arity + (i - before) as u16).collect() })
                    }
                }
            })
            .collect();
        let more = (values.len() - before) as u16;
        let mut body = of.body.clone();
        each_slot(&mut body, &mut |s, _| {
            if *s >= arity {
                *s += more;
            }
        });
        bottom_up(&mut body, &mut |x| match &mut x.kind {
            IrExprKind::Capture(i) => {
                if let Ok(s) = places[*i as usize] {
                    x.kind = IrExprKind::Local(s);
                }
            }
            IrExprKind::MakeClosure { captures, .. } => {
                for c in captures {
                    if let CaptureSource::Capture(i) = c {
                        *c = CaptureSource::Local(*places[*i as usize].as_ref().ok().expect("`can_move` says so"));
                    }
                }
            }
            IrExprKind::Call { callee, args, .. } => {
                if let IrExprKind::Capture(i) = callee.kind {
                    if let Err(c) = &places[i as usize] {
                        callee.kind = c.of.clone();
                        args.extend(c.more.iter().map(|s| IrExprKind::Local(*s).at(x.span)));
                    }
                }
            }
            _ => {}
        });
        let (global, new) = self.next_function();
        self.add(of.name.clone(), new, (arity + more) as usize, of.num_locals.max(arity) + more, body, of.span);
        IrExprKind::Global(global)
    }

    /// The parameters are the list, or the next number and the last one, then the result so far,
    /// and then what the steps capture.
    fn body(&mut self, l: &mut Loop) -> IrExpr {
        let span = l.span;
        let local = |s: u16| IrExprKind::Local(s).at(span);
        if l.counted {
            let is_past = IrExprKind::Binary { op: IrBinOp::Gt, lhs: Box::new(local(0)), rhs: Box::new(local(1)) }.at(span);
            let (end, each) = (self.end(l, local(2)), self.each(l, 0, 0, 0));
            return IrExprKind::If { cond: Box::new(is_past), then_branch: Box::new(end), else_branch: Box::new(each) }.at(span);
        }
        let (item, rest) = (l.local(), l.local());
        let nil = IrBranch { pat: IrPat::Ctor { ctor_id: CTOR_NIL, args: Vec::new() }, guard: None, body: self.end(l, local(1)), span };
        let some = IrPat::Ctor { ctor_id: CTOR_CONS, args: vec![IrPat::Bind(item), IrPat::Bind(rest)] };
        let cons = IrBranch { pat: some, guard: None, body: self.each(l, 0, item, rest), span };
        IrExprKind::Case { scrutinee: Box::new(local(0)), branches: vec![nil, cons], pass_through: false }.at(span)
    }

    /// What happens with an item from step `i` on.
    fn each(&mut self, l: &mut Loop, i: usize, item: u16, rest: u16) -> IrExpr {
        let span = l.span;
        let local = |s: u16| IrExprKind::Local(s).at(span);
        let so_far = 1 + u16::from(l.counted);
        let Some((step, f)) = l.steps.get(i) else {
            let result = match &l.end {
                Some(f) => f.call(vec![local(so_far), local(item)], span),
                None => IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args: vec![local(item), local(so_far)] }.at(span),
            };
            return self.again(l, result, rest);
        };
        let (step, given) = (*step, f.call(vec![local(item)], span));
        match step {
            Step::Map => {
                let slot = l.local();
                let next = self.each(l, i + 1, slot, rest);
                self.block(vec![IrStmt::StoreLocal { slot, value: given }], next)
            }
            Step::Filter => {
                let (then_branch, else_branch) = (Box::new(self.each(l, i + 1, item, rest)), Box::new(self.again(l, local(so_far), rest)));
                IrExprKind::If { cond: Box::new(given), then_branch, else_branch }.at(span)
            }
            Step::FilterMap => {
                let slot = l.local();
                let some = IrPat::Ctor { ctor_id: CTOR_SOME, args: vec![IrPat::Bind(slot)] };
                let branches = vec![
                    IrBranch { pat: some, guard: None, body: self.each(l, i + 1, slot, rest), span },
                    IrBranch { pat: IrPat::Ctor { ctor_id: CTOR_NONE, args: Vec::new() }, guard: None, body: self.again(l, local(so_far), rest), span },
                ];
                IrExprKind::Case { scrutinee: Box::new(given), branches, pass_through: false }.at(span)
            }
        }
    }

    /// Goes to the next item.
    fn again(&mut self, l: &mut Loop, result: IrExpr, rest: u16) -> IrExpr {
        let span = l.span;
        let local = |s: u16| IrExprKind::Local(s).at(span);
        let own = 2 + u16::from(l.counted);
        let captured = (0..l.captured as u16).map(|i| local(own + i));
        let this = IrExprKind::Global(l.global);
        if !l.counted {
            return call(this, [local(rest), result].into_iter().chain(captured).collect(), true, span);
        }
        // The last number may be the greatest one that there is.
        let slot = l.local();
        let next = IrExprKind::Binary { op: IrBinOp::Add, lhs: Box::new(local(0)), rhs: Box::new(IrExprKind::Int(1).at(span)) }.at(span);
        let more = call(this, [next, local(1), local(slot)].into_iter().chain(captured).collect(), true, span);
        let is_last = IrExprKind::Binary { op: IrBinOp::Eq, lhs: Box::new(local(0)), rhs: Box::new(local(1)) }.at(span);
        let end = self.end(l, local(slot));
        let next = IrExprKind::If { cond: Box::new(is_last), then_branch: Box::new(end), else_branch: Box::new(more) }.at(span);
        self.block(vec![IrStmt::StoreLocal { slot, value: result }], next)
    }

    /// What the loop gives.
    fn end(&self, l: &Loop, so_far: IrExpr) -> IrExpr {
        match (&l.end, self.turned) {
            (None, Some(turned)) => {
                let none = IrExprKind::MakeCtor { ctor_id: CTOR_NIL, args: Vec::new() }.at(l.span);
                call(IrExprKind::Global(turned), vec![so_far, none], true, l.span)
            }
            _ => so_far,
        }
    }

    // ---- New functions ---------------------------------------------------------------------

    /// `turned xs done`: `xs` in reverse, then `done`.
    fn turned(&mut self, span: Span) {
        if self.turned.is_some() {
            return;
        }
        let local = |s: u16| IrExprKind::Local(s).at(span);
        let (global, id) = self.next_function();
        let done = IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args: vec![local(2), local(1)] }.at(span);
        let branches = vec![
            IrBranch { pat: IrPat::Ctor { ctor_id: CTOR_NIL, args: Vec::new() }, guard: None, body: local(1), span },
            IrBranch {
                pat: IrPat::Ctor { ctor_id: CTOR_CONS, args: vec![IrPat::Bind(2), IrPat::Bind(3)] },
                guard: None,
                body: call(IrExprKind::Global(global), vec![local(3), done], true, span),
                span,
            },
        ];
        let body = IrExprKind::Case { scrutinee: Box::new(local(0)), branches, pass_through: false }.at(span);
        self.add("turned".into(), id, 2, 4, body, span);
        self.turned = Some(global);
    }

    /// The global and the id that the next `add` gives.
    fn next_function(&self) -> (u16, FnId) {
        ((self.program.globals.len() + self.globals.len()) as u16, FnId((self.program.functions.len() + self.functions.len()) as u32))
    }

    fn add(&mut self, name: String, id: FnId, arity: usize, num_locals: u16, body: IrExpr, span: Span) {
        let (slot, next) = self.next_function();
        debug_assert_eq!(id, next);
        self.globals.push(IrGlobal { slot, name: name.clone(), is_fn: true, init: None, fn_id: Some(id), native: None, span });
        self.functions.push(IrFn { id, name, arity: arity as u16, num_locals, body, span });
    }

    fn block(&mut self, stmts: Vec<IrStmt>, result: IrExpr) -> IrExpr {
        self.blocks += 1;
        let span = result.span;
        IrExprKind::Block { id: BlockId(self.blocks - 1), stmts, result: Box::new(result) }.at(span)
    }
}

impl Loop {
    fn local(&mut self) -> u16 {
        self.locals += 1;
        self.locals - 1
    }
}

impl Callee {
    fn call(&self, mut args: Vec<IrExpr>, span: Span) -> IrExpr {
        args.extend(self.more.iter().map(|s| IrExprKind::Local(*s).at(span)));
        match &self.of {
            IrExprKind::CtorFn(ctor_id) => IrExprKind::MakeCtor { ctor_id: *ctor_id, args }.at(span),
            of => call(of.clone(), args, false, span),
        }
    }
}

fn call(callee: IrExprKind, args: Vec<IrExpr>, is_tail: bool, span: Span) -> IrExpr {
    IrExprKind::Call { callee: Box::new(callee.at(span)), args, is_tail }.at(span)
}

/// Which argument of a call is the list. `None` if another one isn't used once: it may be an
/// expression that does something.
fn the_list(shape: &Shape, args: &[IrExpr]) -> Option<usize> {
    let mut used = vec![0; args.len()];
    let mut captured = vec![false; args.len()];
    for a in &shape.args {
        match &a.kind {
            IrExprKind::Local(i) => used[*i as usize] += 1,
            IrExprKind::MakeClosure { captures, .. } => captures.iter().for_each(|c| {
                if let CaptureSource::Local(i) = c {
                    captured[*i as usize] = true;
                }
            }),
            _ => {}
        }
    }
    let IrExprKind::Local(list) = shape.args.first()?.kind else { return None };
    let list = list as usize;
    let is_value = |e: &IrExpr| match &e.kind {
        IrExprKind::Local(_) | IrExprKind::Capture(_) | IrExprKind::MakeClosure { .. } | IrExprKind::Builtin(_) | IrExprKind::CtorFn(_) => true,
        k => is_constant(k),
    };
    let fits = (0..args.len()).all(|i| used[i] == 1 && !captured[i] || i != list && is_value(&args[i]));
    fits.then_some(list)
}

/// The function that `e` is. `args` are what its locals stand for, or it is where they are.
fn fun(e: &IrExpr, args: Option<&[IrExpr]>) -> Option<Fun> {
    match &e.kind {
        IrExprKind::Local(i) => fun(&args?[*i as usize], None),
        IrExprKind::Global(_) | IrExprKind::Builtin(_) | IrExprKind::CtorFn(_) => Some(Fun::Known(e.kind.clone())),
        IrExprKind::MakeClosure { fn_id, captures } => {
            let value = |c: &CaptureSource| match (c, args) {
                (CaptureSource::Local(i), Some(args)) => match &args[*i as usize].kind {
                    k @ (IrExprKind::Local(_) | IrExprKind::Capture(_)) => Some(Captured::Value(k.clone())),
                    k if is_constant(k) => Some(Captured::Value(k.clone())),
                    _ => fun(&args[*i as usize], None).map(Captured::Fun),
                },
                (CaptureSource::Local(i), None) => Some(Captured::Value(IrExprKind::Local(*i))),
                (CaptureSource::Capture(i), None) => Some(Captured::Value(IrExprKind::Capture(*i))),
                _ => None,
            };
            Some(Fun::Closure(*fn_id, captures.iter().map(value).collect::<Option<_>>()?))
        }
        _ => None,
    }
}

/// Whether the body of a closure means the same in a function that takes what it captures. It can
/// only call the captured functions that aren't values any more.
fn can_move(body: &IrExpr, captured: &[Captured]) -> bool {
    let is_value = |i: u16| matches!(captured.get(i as usize), Some(Captured::Value(_)));
    let mut left = vec![body];
    while let Some(e) = left.pop() {
        match &e.kind {
            IrExprKind::Sibling(_) => return false,
            IrExprKind::Capture(i) if !is_value(*i) => return false,
            IrExprKind::MakeClosure { captures, .. } => {
                let fits = |c: &CaptureSource| match c {
                    CaptureSource::Local(_) => true,
                    CaptureSource::Capture(i) => is_value(*i),
                    CaptureSource::Sibling(_) => false,
                };
                if !captures.iter().all(fits) {
                    return false;
                }
            }
            IrExprKind::Call { callee, args, .. } if matches!(callee.kind, IrExprKind::Capture(_)) => {
                left.extend(args);
                continue;
            }
            _ => {}
        }
        e.for_each_child(&mut |x| left.push(x));
    }
    true
}
