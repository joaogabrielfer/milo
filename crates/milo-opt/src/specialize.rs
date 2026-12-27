//! Gives a function what it is always given: `sort.{ord_int} xs` calls a copy of `sort` that has
//! `ord_int` in its body, so `O.compare x y` in it is a call of a known function, and then one
//! instruction. The same goes for functions as arguments (`map xs (\x => x + 1)`), and for what a
//! closure captures.
//!
//! - **What is known** (`Known`): a function without captures, or a module of such functions.
//!   Making or reading one has no effect, so it can happen at any time, or never.
//! - **An instance that is made from others** (`showable_list.{show_int}`) becomes a value at the
//!   top, made once.
//! - **The prelude's instances for built-in types** do what the runtime does (`IrGlobal::native`),
//!   so their members are replaced by its operations.
//!
//! It starts at what runs (`main`, tests, top-level values) and only looks at functions that are
//! reached from there. The others lose their bodies.

use crate::after_items;
use crate::fold::is_constant;
use crate::inline::{first_free_block, locals_of};
use crate::plan::PassPlan;
use milo_ir::*;
use milo_syntax::Span;
use std::collections::HashMap;

/// The copies of a program have at most this many expressions for each one that it has, and
/// `ALWAYS` more.
const GROWTH: usize = 3;
const ALWAYS: usize = 5_000;
/// Instances made from instances: a function that calls itself with a bigger one each time would
/// need more and more.
const MOST_VALUES: usize = 1_000;
/// Copies of one function.
const MOST_COPIES: usize = 60;
/// Slots are `u16`.
const MOST_GLOBALS: usize = 60_000;

/// A value that is the same wherever it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Known {
    /// A function at the top, or a module that `modules` has.
    Global(u16),
    Builtin(BuiltinId),
    Ctor(CtorId),
}

impl Known {
    fn expr(self) -> IrExprKind {
        match self {
            Known::Global(g) => IrExprKind::Global(g),
            Known::Builtin(b) => IrExprKind::Builtin(b),
            Known::Ctor(c) => IrExprKind::CtorFn(c),
        }
    }
}

/// A function with some parameters and captures filled in.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Copy {
    of: FnId,
    params: Vec<Option<Known>>,
    /// Empty if none is known.
    captures: Vec<Option<Known>>,
}

struct Specializer<'a> {
    program: &'a mut IrProgram,
    /// The function that each global is, if it is one, and the global for it.
    functions: Vec<Option<FnId>>,
    slots: HashMap<FnId, u16>,
    copies: HashMap<Copy, FnId>,
    /// What each copy is.
    origins: HashMap<FnId, Copy>,
    copies_of: HashMap<FnId, usize>,
    /// Instances made of others.
    values: HashMap<(FnId, Vec<Known>), Option<u16>>,
    /// The fields of the top-level modules that are known.
    modules: HashMap<u16, Module>,
    /// Members that do what an operation of the runtime does.
    native: HashMap<u16, Native>,
    /// Which parameters of a function are worth knowing.
    useful: HashMap<FnId, Vec<bool>>,
    /// Functions to look at, and the ones that were.
    left: Vec<(FnId, Option<Copy>)>,
    reached: Vec<bool>,
    /// Whether each original function may be cloned for known arguments.
    allow_specialize: Vec<bool>,
    /// How many more expressions the program can get.
    budget: usize,
    /// The next block id that nobody uses.
    blocks: u32,
}

#[derive(Clone)]
enum Module {
    /// It isn't known, or not yet.
    No,
    Fields(HashMap<String, Known>),
}

/// The function that is being changed.
#[derive(Default)]
struct Body {
    /// The old parameters: what is known, and the new place of the others.
    params: Vec<Result<Known, u16>>,
    captures: Vec<Result<Known, u16>>,
    /// The known captures, for the functions that have the same ones.
    shared: Vec<Option<Known>>,
    /// How many parameters are gone.
    gone: u16,
    /// How many locals it has now.
    locals: u16,
    known: HashMap<u16, Known>,
    /// Locals that are `Some x` or `None`, by a module pattern.
    options: HashMap<u16, Option<Known>>,
    /// Local functions with captures.
    closures: HashMap<u16, (FnId, Vec<CaptureSource>)>,
    /// Copies of them: the new local, and what it is.
    more: HashMap<u16, Vec<(Copy, u16, FnId)>>,
}

pub(crate) fn run(program: &mut IrProgram, plan: Option<&PassPlan>) {
    // A program that a tool made may not start anywhere.
    let mut functions = vec![None; program.globals.len()];
    let mut slots = HashMap::new();
    for g in &program.globals {
        functions[g.slot as usize] = g.fn_id;
        if let Some(id) = g.fn_id {
            slots.insert(id, g.slot);
        }
    }
    let size: usize = program.functions.iter().map(|f| size_of(&f.body)).sum();
    let reached = vec![false; program.functions.len()];
    let allow_specialize = program.functions.iter().map(|f| plan.map_or(true, |p| p.allow_specialize(f))).collect();
    let blocks = first_free_block(program);
    let mut s = Specializer {
        budget: size * GROWTH + ALWAYS,
        program,
        functions,
        slots,
        copies: HashMap::new(),
        origins: HashMap::new(),
        blocks,
        copies_of: HashMap::new(),
        values: HashMap::new(),
        modules: HashMap::new(),
        native: HashMap::new(),
        useful: HashMap::new(),
        left: Vec::new(),
        reached,
        allow_specialize,
    };
    s.everything();
    s.note_lists();
}

pub(crate) fn size_of(e: &IrExpr) -> usize {
    let mut n = 1;
    let mut e = e;
    while let (true, IrExprKind::MakeCtor { args, .. }) = (crate::is_cell(e), &e.kind) {
        n += 1 + size_of(&args[0]);
        e = &args[1];
    }
    e.for_each_child(&mut |x| n += size_of(x));
    n
}

impl Specializer<'_> {
    fn everything(&mut self) {
        let main = self.program.main_fn;
        let tests: Vec<FnId> = self.program.tests.iter().map(|t| t.fn_id).collect();
        main.into_iter().chain(tests).for_each(|id| self.reach(id));
        // Without a `main`, any function can be what somebody wants.
        let all = if main.is_none() { self.program.functions.len() } else { 0 };
        (0..all).for_each(|i| self.reach(FnId(i as u32)));
        for slot in self.program.init_order.clone() {
            self.value(slot);
        }
        let mut expects = std::mem::take(&mut self.program.expects);
        for x in &mut expects {
            self.top(&mut x.expected);
        }
        self.program.expects = expects;
        while let Some((id, copy)) = self.left.pop() {
            self.function(id, copy);
        }
        self.leave_out();
    }

    fn reach(&mut self, id: FnId) {
        if !std::mem::replace(&mut self.reached[id.0 as usize], true) {
            self.left.push((id, None));
        }
    }

    /// Changes an expression that isn't in a function.
    fn top(&mut self, e: &mut IrExpr) {
        let mut b = Body { locals: locals_of(e), ..Body::default() };
        self.expr(&mut b, e);
        drop_unread(e);
    }

    /// Changes the value of a global, once.
    fn value(&mut self, slot: u16) {
        if self.modules.contains_key(&slot) {
            return;
        }
        self.modules.insert(slot, Module::No);
        let Some(mut init) = self.program.globals[slot as usize].init.take() else { return };
        self.top(&mut init);
        let fields = self.fields(&init);
        self.program.globals[slot as usize].init = Some(init);
        if let Some(fields) = fields {
            if let Some(native) = self.program.globals[slot as usize].native {
                self.note_native(native, &fields);
            }
            self.modules.insert(slot, Module::Fields(fields));
        }
    }

    fn note_native(&mut self, native: Native, fields: &HashMap<String, Known>) {
        let member = match native {
            Native::Show => "show",
            Native::Eq => "eq",
            Native::Order | Native::FloatOrder => "compare",
            Native::Out | Native::Err => "write",
            Native::Root => "panic",
            Native::Walk => "uncons",
            Native::Lists => "map",
            Native::List(_) => return,
        };
        if let Some(Known::Global(f)) = fields.get(member) {
            self.native.insert(*f, native);
        }
    }

    /// The fields of a module, if all are known.
    fn fields(&mut self, e: &IrExpr) -> Option<HashMap<String, Known>> {
        let fields = match &e.kind {
            IrExprKind::MakeModule(fields) => fields,
            // Another name for one.
            IrExprKind::Global(g) => return self.module(*g).cloned(),
            _ => return None,
        };
        let field = |f: &IrField| Some((f.name.clone(), self.known(&f.value.kind).filter(|_| !f.if_present)?));
        fields.iter().map(field).collect()
    }

    fn known(&self, e: &IrExprKind) -> Option<Known> {
        match e {
            IrExprKind::Global(g) if self.functions[*g as usize].is_some() || self.module(*g).is_some() => Some(Known::Global(*g)),
            IrExprKind::Builtin(b) => Some(Known::Builtin(*b)),
            IrExprKind::CtorFn(c) => Some(Known::Ctor(*c)),
            _ => None,
        }
    }

    fn module(&self, slot: u16) -> Option<&HashMap<String, Known>> {
        match self.modules.get(&slot)? {
            Module::Fields(f) => Some(f),
            Module::No => None,
        }
    }

    // ---- Copies --------------------------------------------------------------------------

    /// A copy of a function where these are filled in. `None` if there are enough copies, unless
    /// there `must` be one: a known capture isn't anywhere that a closure could take it from.
    fn copy(&mut self, mut copy: Copy, must: bool) -> Option<FnId> {
        if let Some(of) = self.origins.get(&copy.of) {
            // The body of a copy may not be there yet.
            copy = Copy { of: of.of, params: fill(&of.params, &copy.params), captures: fill(&of.captures, &copy.captures) };
        }
        if copy.params.iter().chain(&copy.captures).all(Option::is_none) {
            self.reach(copy.of);
            return Some(copy.of);
        }
        if let Some(id) = self.copies.get(&copy) {
            return Some(*id);
        }
        let of = &self.program.functions[copy.of.0 as usize];
        let allowed = self.allow_specialize.get(copy.of.0 as usize).copied().unwrap_or(true);
        let count = self.copies_of.entry(copy.of).or_default();
        let size = size_of(&of.body);
        if !must && (!allowed || *count >= MOST_COPIES || size > self.budget || self.program.globals.len() >= MOST_GLOBALS) {
            return None;
        }
        self.budget = self.budget.saturating_sub(size);
        *count += 1;
        let id = FnId(self.program.functions.len() as u32);
        let arity = of.arity - gone(&copy.params);
        let body = IrExprKind::Unit.at(of.span);
        let new = IrFn { id, name: of.name.clone(), arity, num_locals: of.num_locals, body, span: of.span };
        self.program.functions.push(new);
        self.reached.push(true);
        self.copies.insert(copy.clone(), id);
        self.origins.insert(id, copy.clone());
        self.left.push((id, Some(copy)));
        Some(id)
    }

    fn function(&mut self, id: FnId, copy: Option<Copy>) {
        let of = &self.program.functions[copy.as_ref().map_or(id, |c| c.of).0 as usize];
        let (mut body, arity) = (of.body.clone(), of.arity);
        let mut b = Body { locals: of.num_locals.max(arity), ..Body::default() };
        if let Some(copy) = copy {
            b.gone = gone(&copy.params);
            b.params = places(&copy.params);
            b.captures = places(&copy.captures);
            b.shared = copy.captures;
            b.locals -= b.gone;
        }
        self.expr(&mut b, &mut body);
        drop_unread(&mut body);
        let f = &mut self.program.functions[id.0 as usize];
        f.body = body;
        f.num_locals = b.locals;
    }

    /// The global for a function without captures.
    fn global_of(&mut self, id: FnId) -> Option<u16> {
        if let Some(slot) = self.slots.get(&id) {
            return Some(*slot);
        }
        if self.program.globals.len() >= MOST_GLOBALS {
            return None;
        }
        let slot = self.program.globals.len() as u16;
        let f = &self.program.functions[id.0 as usize];
        self.program.globals.push(IrGlobal {
            slot,
            name: f.name.clone(),
            is_fn: true,
            init: None,
            fn_id: Some(id),
            native: None,
            span: f.span,
        });
        self.functions.push(Some(id));
        self.slots.insert(id, slot);
        Some(slot)
    }

    /// The module that `producer` makes from `args`, as a value at the top.
    fn made(&mut self, producer: FnId, args: &[Known], native: Option<Native>) -> Option<u16> {
        let key = (producer, args.to_vec());
        if let Some(found) = self.values.get(&key) {
            return *found;
        }
        self.values.insert(key.clone(), None);
        if self.values.len() > MOST_VALUES || self.program.globals.len() >= MOST_GLOBALS {
            return None;
        }
        let f = &self.program.functions[producer.0 as usize];
        if !self.only_makes(&f.body, 0) {
            return None;
        }
        let (mut init, name, span, locals) = (f.body.clone(), f.name.clone(), f.span, f.num_locals.max(f.arity));
        // It has its place before its functions are looked at, since they can need it.
        let slot = self.program.globals.len() as u16;
        self.program.globals.push(IrGlobal { slot, name, is_fn: false, init: None, fn_id: None, native, span });
        self.functions.push(None);
        self.modules.insert(slot, Module::No);
        let params: Vec<Option<Known>> = args.iter().map(|a| Some(*a)).collect();
        let mut b = Body { params: params.iter().map(|p| Ok(p.expect("all are known"))).collect(), locals, ..Body::default() };
        self.expr(&mut b, &mut init);
        drop_unread(&mut init);
        let fields = self.fields(&init);
        // After what it is made of.
        let mut after = 0;
        let order = &self.program.init_order;
        each(&init, &mut |e| {
            if let IrExprKind::Global(g) = e.kind {
                after = after.max(order.iter().position(|s| *s == g).map_or(0, |i| i + 1));
            }
        });
        self.program.init_order.insert(after, slot);
        self.program.globals[slot as usize].init = Some(init);
        if let Some(fields) = fields {
            if let Some(native) = native {
                self.note_native(native, &fields);
            }
            self.modules.insert(slot, Module::Fields(fields));
            self.values.insert(key, Some(slot));
            return Some(slot);
        }
        // It captures something, so it can't be known. Whoever needs it makes it.
        self.program.init_order.retain(|s| *s != slot);
        self.program.globals[slot as usize].init = Some(IrExprKind::Unit.at(span));
        self.program.init_order.insert(0, slot);
        None
    }

    /// Whether evaluating `e` does nothing but make functions and modules of them.
    fn only_makes(&self, e: &IrExpr, depth: usize) -> bool {
        depth < 20
            && match &e.kind {
                IrExprKind::Local(_) | IrExprKind::MakeClosure { .. } | IrExprKind::Global(_) | IrExprKind::Builtin(_) => true,
                IrExprKind::GetField { module, .. } => self.only_makes(module, depth + 1),
                IrExprKind::MakeModule(fields) => fields.iter().all(|f| !f.if_present && self.only_makes(&f.value, depth + 1)),
                IrExprKind::Block { stmts, result, .. } => {
                    self.only_makes(result, depth + 1)
                        && stmts.iter().all(|s| matches!(s, IrStmt::StoreLocal { value, .. } if self.only_makes(value, depth + 1)))
                }
                IrExprKind::Call { callee, args, .. } => match callee.kind {
                    IrExprKind::Global(g) => self.functions[g as usize].is_some_and(|f| {
                        let f = &self.program.functions[f.0 as usize];
                        f.arity as usize == args.len() && args.iter().all(|a| self.only_makes(a, depth + 1)) && self.only_makes(&f.body, depth + 1)
                    }),
                    _ => false,
                },
                _ => false,
            }
    }

    /// Whether a function is better off knowing each of its parameters: it calls one, reads its
    /// fields, or passes it on.
    fn useful(&mut self, id: FnId) -> Vec<bool> {
        if let Some(copy) = self.origins.get(&id).cloned() {
            let all = self.useful(copy.of);
            if copy.params.is_empty() {
                return all;
            }
            let rest: Vec<bool> = all.iter().zip(&copy.params).filter(|(_, k)| k.is_none()).map(|(u, _)| *u).collect();
            return if rest.is_empty() { vec![false; all.len().min(1)] } else { rest };
        }
        let f = &self.program.functions[id.0 as usize];
        let useful = self.useful.entry(id).or_insert_with(|| {
            let mut useful = vec![false; f.arity as usize];
            let mut see = |e: &IrExpr| {
                if let IrExprKind::Local(s) = e.kind {
                    if let Some(u) = useful.get_mut(s as usize) {
                        *u = true;
                    }
                }
            };
            let mut captured = Vec::new();
            each(&f.body, &mut |e| match &e.kind {
                IrExprKind::Call { callee, args, .. } => {
                    see(callee);
                    args.iter().for_each(&mut see);
                }
                IrExprKind::GetField { module, .. } => see(module),
                IrExprKind::Case { scrutinee, .. } => see(scrutinee),
                IrExprKind::MakeClosure { captures, .. } => captured.extend(captures.iter().copied()),
                _ => {}
            });
            for c in captured {
                if let CaptureSource::Local(s) = c {
                    if let Some(u) = useful.get_mut(s as usize) {
                        *u = true;
                    }
                }
            }
            useful
        });
        useful.clone()
    }

    /// Which arguments of a call to fill in.
    fn known_args(&mut self, id: FnId, args: &[IrExpr]) -> Option<Vec<Option<Known>>> {
        if self.program.functions[id.0 as usize].arity as usize != args.len() {
            return None;
        }
        let known: Vec<Option<Known>> = args.iter().map(|a| self.known(&a.kind)).collect();
        if known.iter().all(Option::is_none) {
            return None;
        }
        let useful = self.useful(id);
        let known: Vec<_> = known.into_iter().zip(useful).map(|(k, u)| k.filter(|_| u)).collect();
        known.iter().any(Option::is_some).then_some(known)
    }

    // ---- Expressions ---------------------------------------------------------------------

    fn expr(&mut self, b: &mut Body, e: &mut IrExpr) {
        let e = after_items(e, &mut |x| self.expr(b, x));
        match &mut e.kind {
            IrExprKind::Block { stmts, result, .. } => {
                for s in stmts.iter_mut() {
                    match s {
                        IrStmt::Expr(x) => self.expr(b, x),
                        IrStmt::StoreLocal { slot, value } => {
                            self.expr(b, value);
                            *slot = b.place(*slot);
                            if let Some(k) = self.known(&value.kind) {
                                b.known.insert(*slot, k);
                            } else if let IrExprKind::MakeClosure { fn_id, captures } = &value.kind {
                                b.closures.insert(*slot, (*fn_id, captures.clone()));
                            }
                        }
                    }
                }
                self.expr(b, result);
                if !b.more.is_empty() {
                    add_copies(b, stmts);
                }
                return;
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                self.expr(b, scrutinee);
                if let Some((stmts, mut taken)) = self.taken(b, scrutinee, branches) {
                    self.expr(b, &mut taken);
                    if stmts.is_empty() {
                        *e = taken;
                    } else {
                        self.blocks += 1;
                        e.kind = IrExprKind::Block { id: BlockId(self.blocks - 1), stmts, result: Box::new(taken) };
                    }
                    return;
                }
                for x in branches {
                    x.pat.for_each_slot_mut(&mut |s| *s = b.place(*s));
                    x.pat.for_each_expr_mut(&mut |x| self.expr(b, x));
                    if let Some(g) = &mut x.guard {
                        self.expr(b, g);
                    }
                    self.expr(b, &mut x.body);
                }
                return;
            }
            IrExprKind::For { pat, source, body } => {
                self.expr(b, source);
                pat.for_each_slot_mut(&mut |s| *s = b.place(*s));
                pat.for_each_expr_mut(&mut |x| self.expr(b, x));
                return self.expr(b, body);
            }
            IrExprKind::Loop { slot, init, body } => {
                self.expr(b, init);
                *slot = b.place(*slot);
                self.expr(b, body);
                if let Some(new) = self.walk(&mut e.kind) {
                    e.kind = new;
                }
                return;
            }
            _ => e.for_each_child_mut(&mut |x| self.expr(b, x)),
        }
        let new = match &mut e.kind {
            IrExprKind::Local(s) => match b.local(*s) {
                Ok(k) => Some(k.expr()),
                Err(new) => {
                    *s = new;
                    None
                }
            },
            IrExprKind::Capture(i) => match b.captures.get(*i as usize) {
                Some(Ok(k)) => Some(k.expr()),
                Some(Err(new)) => {
                    *i = *new;
                    None
                }
                None => None,
            },
            IrExprKind::Global(g) => {
                self.read(*g);
                None
            }
            IrExprKind::Sibling(id) => Some(self.sibling(b, *id)),
            IrExprKind::MakeClosure { fn_id, captures } => self.closure(b, *fn_id, captures),
            IrExprKind::GetField { module, name } => match module.kind {
                IrExprKind::Global(g) => self.module(g).and_then(|m| m.get(name)).map(|k| k.expr()),
                _ => None,
            },
            IrExprKind::Call { callee, args, .. } => self.call(b, callee, args),
            IrExprKind::Binary { op, lhs, rhs } => self.order(*op, lhs, rhs),
            _ => None,
        };
        if let Some(kind) = new {
            e.kind = kind;
            if let IrExprKind::Global(g) = e.kind {
                self.read(g);
            }
        }
    }

    /// Something refers to a global.
    fn read(&mut self, slot: u16) {
        match self.functions[slot as usize] {
            Some(id) => self.reach(id),
            // Only what can be known has to be ready.
            None if !self.modules.contains_key(&slot) => {
                let makes = |g: &IrGlobal| g.init.as_ref().is_some_and(|e| self.only_makes(e, 0));
                if makes(&self.program.globals[slot as usize]) {
                    self.value(slot);
                }
            }
            None => {}
        }
    }

    /// A function with the captures of the one that is being changed.
    fn sibling(&mut self, b: &Body, of: FnId) -> IrExprKind {
        let captures = b.shared.clone();
        let closed = !captures.is_empty() && captures.iter().all(Option::is_some);
        let id = self.copy(Copy { of, params: Vec::new(), captures }, true).expect("there must be one");
        match self.global_of(id).filter(|_| closed) {
            Some(g) => IrExprKind::Global(g),
            None => IrExprKind::Sibling(id),
        }
    }

    fn closure(&mut self, b: &Body, of: FnId, captures: &mut Vec<CaptureSource>) -> Option<IrExprKind> {
        let mut known = Vec::with_capacity(captures.len());
        for c in captures.iter_mut() {
            known.push(match c {
                CaptureSource::Local(s) => match b.local(*s) {
                    Ok(k) => Some(k),
                    Err(new) => {
                        *s = new;
                        None
                    }
                },
                CaptureSource::Capture(i) => match b.captures.get(*i as usize) {
                    Some(Ok(k)) => Some(*k),
                    Some(Err(new)) => {
                        *i = *new;
                        None
                    }
                    None => None,
                },
                CaptureSource::Sibling(id) => match self.sibling(b, *id) {
                    IrExprKind::Global(g) => Some(Known::Global(g)),
                    IrExprKind::Sibling(new) => {
                        *id = new;
                        None
                    }
                    _ => unreachable!("a sibling is one of these"),
                },
            });
        }
        let some = known.iter().any(Option::is_some);
        let id = self.copy(Copy { of, params: Vec::new(), captures: if some { known.clone() } else { Vec::new() } }, true);
        let id = id.expect("there must be one");
        let mut k = known.iter();
        captures.retain(|_| k.next().is_some_and(Option::is_none));
        if captures.is_empty() {
            if let Some(g) = self.global_of(id) {
                return Some(IrExprKind::Global(g));
            }
        }
        Some(IrExprKind::MakeClosure { fn_id: id, captures: std::mem::take(captures) })
    }

    fn call(&mut self, b: &mut Body, callee: &mut IrExpr, args: &mut Vec<IrExpr>) -> Option<IrExprKind> {
        match callee.kind {
            IrExprKind::Global(g) => {
                let id = self.functions[g as usize]?;
                match (self.native.get(&g), &mut args[..]) {
                    (Some(Native::Show), [_]) => {
                        callee.kind = IrExprKind::Builtin(BuiltinId::Show);
                        return None;
                    }
                    (Some(Native::Eq), [_, _]) => {
                        let (rhs, lhs) = (args.pop()?, args.pop()?);
                        return Some(IrExprKind::Binary { op: IrBinOp::Eq, lhs: Box::new(lhs), rhs: Box::new(rhs) });
                    }
                    (Some(Native::Root), [_]) => {
                        callee.kind = IrExprKind::Builtin(BuiltinId::Panic);
                        return None;
                    }
                    (Some(channel @ (Native::Out | Native::Err)), [text]) => {
                        let is_line = line(text);
                        callee.kind = IrExprKind::Builtin(match (channel, is_line) {
                            (Native::Out, true) => BuiltinId::Println,
                            (Native::Out, false) => BuiltinId::PrintOut,
                            (_, true) => BuiltinId::Eprintln,
                            (_, false) => BuiltinId::PrintErr,
                        });
                        return None;
                    }
                    _ => {}
                }
                let params = self.known_args(id, args)?;
                if let Some(all) = params.iter().copied().collect::<Option<Vec<Known>>>() {
                    let native = self.program.globals[g as usize].native.filter(|_| all.iter().all(|k| self.is_native(*k)));
                    if let Some(slot) = self.made(id, &all, native) {
                        return Some(IrExprKind::Global(slot));
                    }
                }
                let new = self.copy(Copy { of: id, params: params.clone(), captures: Vec::new() }, false)?;
                callee.kind = IrExprKind::Global(self.global_of(new)?);
                leave_known(args, &params);
            }
            IrExprKind::Sibling(id) => {
                let params = self.known_args(id, args)?;
                callee.kind = IrExprKind::Sibling(self.copy(Copy { of: id, params: params.clone(), captures: Vec::new() }, false)?);
                leave_known(args, &params);
            }
            IrExprKind::Local(s) => {
                let (of, captures) = b.closures.get(&s)?.clone();
                let params = self.known_args(of, args)?;
                let copy = Copy { of, params: params.clone(), captures: Vec::new() };
                let slot = match b.more.get(&s).and_then(|m| m.iter().find(|(c, ..)| *c == copy)) {
                    Some((_, slot, _)) => *slot,
                    None => {
                        let id = self.copy(copy.clone(), false)?;
                        let slot = b.locals;
                        b.locals = b.locals.checked_add(1)?;
                        b.closures.insert(slot, (id, captures));
                        b.more.entry(s).or_default().push((copy, slot, id));
                        slot
                    }
                };
                callee.kind = IrExprKind::Local(slot);
                leave_known(args, &params);
            }
            IrExprKind::CtorFn(ctor_id) if self.program.constructors[ctor_id.0 as usize].arity as usize == args.len() => {
                return Some(IrExprKind::MakeCtor { ctor_id, args: std::mem::take(args) });
            }
            _ => {}
        }
        None
    }

    /// A loop that takes a list, a range or a string apart with the prelude's module for it is a
    /// `For`, which makes nothing on the way. `milo-hir` writes them all in one way (`loop_with`).
    fn walk(&self, looped: &mut IrExprKind) -> Option<IrExprKind> {
        let IrExprKind::Loop { slot, init, body } = looped else { return None };
        let IrExprKind::Case { scrutinee, branches, pass_through: false } = &mut body.kind else { return None };
        let IrExprKind::Call { callee, args, .. } = &scrutinee.kind else { return None };
        let IrExprKind::Global(uncons) = callee.kind else { return None };
        let of_slot = matches!(&args[..], [IrExpr { kind: IrExprKind::Local(s), .. }] if s == slot);
        if !of_slot || self.native.get(&uncons) != Some(&Native::Walk) {
            return None;
        }
        let [end, again] = &mut branches[..] else { return None };
        let ends = matches!(&end.pat, IrPat::Ctor { ctor_id: CTOR_NIL, .. }) && matches!(&end.body.kind, IrExprKind::EarlyReturn { value, .. } if matches!(value.kind, IrExprKind::Unit));
        let IrPat::Ctor { ctor_id: CTOR_CONS, args } = &mut again.pat else { return None };
        let [_, IrPat::Bind(rest)] = args[..] else { return None };
        let IrExprKind::Block { stmts, result, .. } = &mut again.body.kind else { return None };
        if !ends || end.guard.is_some() || again.guard.is_some() || !matches!(result.kind, IrExprKind::Local(s) if s == rest) {
            return None;
        }
        let [IrStmt::Expr(each)] = &mut stmts[..] else { return None };
        let unit = || IrExprKind::Unit.at(Span::dummy());
        let each = std::mem::replace(each, unit());
        Some(IrExprKind::For { pat: args.swap_remove(0), source: Box::new(std::mem::replace(init, unit())), body: Box::new(each) })
    }

    fn is_native(&self, k: Known) -> bool {
        matches!(k, Known::Global(g) if self.program.globals[g as usize].native.is_some_and(|n| !matches!(n, Native::List(_))))
    }

    /// `compare a b == Less` with the `compare` of `Int` is `a < b`.
    fn order(&self, op: IrBinOp, lhs: &mut IrExpr, rhs: &IrExpr) -> Option<IrExprKind> {
        let IrExprKind::Call { callee, args, .. } = &mut lhs.kind else { return None };
        let IrExprKind::Global(g) = callee.kind else { return None };
        let is_float = match self.native.get(&g) {
            Some(Native::Order) => false,
            Some(Native::FloatOrder) => true,
            _ => return None,
        };
        if args.len() != 2 {
            return None;
        }
        let IrExprKind::MakeCtor { ctor_id, .. } = rhs.kind else { return None };
        let op = match (op, ctor_id) {
            (IrBinOp::Eq, CTOR_LESS) => IrBinOp::Lt,
            (IrBinOp::Ne, CTOR_LESS) if !is_float => IrBinOp::Ge,
            (IrBinOp::Eq, CTOR_GREATER) if !is_float => IrBinOp::Gt,
            (IrBinOp::Ne, CTOR_GREATER) => IrBinOp::Le,
            _ => return None,
        };
        let (rhs, lhs) = (args.pop()?, args.pop()?);
        Some(IrExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) })
    }

    /// The branch that a known module takes in `case S of { inside?: … } => …`, and the one for
    /// the optional field that it gave.
    fn taken(&self, b: &mut Body, scrutinee: &IrExpr, branches: &mut [IrBranch]) -> Option<(Vec<IrStmt>, IrExpr)> {
        match scrutinee.kind {
            IrExprKind::Global(g) => {
                let module = self.module(g)?;
                let first = branches.first_mut().filter(|x| x.guard.is_none())?;
                let IrPat::Module(fields) = &first.pat else { return None };
                let mut found = Vec::new();
                for f in fields {
                    let value = module.get(&f.name).copied();
                    let is_function = value.is_none_or(|k| !matches!(k, Known::Global(g) if self.functions[g as usize].is_none()));
                    if !matches!(f.kind, IrPatFieldKind::Optional) || !matches!(f.tag, None | Some(IrTypeTag::Fn)) || !is_function {
                        return None;
                    }
                    found.push((f.slot, value));
                }
                // The places of the pattern are the old ones, like those in the body.
                let mut stmts = Vec::new();
                for (slot, value) in found {
                    let slot = b.place(slot);
                    b.options.insert(slot, value);
                    let option = match value {
                        Some(k) => IrExprKind::MakeCtor { ctor_id: CTOR_SOME, args: vec![k.expr().at(scrutinee.span)] },
                        None => IrExprKind::MakeCtor { ctor_id: CTOR_NONE, args: Vec::new() },
                    };
                    stmts.push(IrStmt::StoreLocal { slot, value: option.at(scrutinee.span) });
                }
                Some((stmts, std::mem::replace(&mut first.body, IrExprKind::Unit.at(scrutinee.span))))
            }
            IrExprKind::Local(s) => {
                let value = *b.options.get(&s)?;
                let is_it = |x: &IrBranch| match (&x.pat, value) {
                    (IrPat::Ctor { ctor_id: CTOR_SOME, args }, Some(_)) => matches!(args[..], [IrPat::Bind(_) | IrPat::Wild]),
                    (IrPat::Ctor { ctor_id: CTOR_NONE, .. }, None) => true,
                    _ => false,
                };
                // Every branch has to be one of the two, so that the first one that fits is it.
                let plain = |x: &IrBranch| x.guard.is_none() && matches!(&x.pat, IrPat::Ctor { ctor_id: CTOR_SOME | CTOR_NONE, .. });
                if !branches.iter().all(plain) {
                    return None;
                }
                let x = branches.iter_mut().find(|x| is_it(x))?;
                if let (IrPat::Ctor { args, .. }, Some(k)) = (&x.pat, value) {
                    if let [IrPat::Bind(slot)] = args[..] {
                        let slot = b.place(slot);
                        b.known.insert(slot, k);
                    }
                }
                Some((Vec::new(), std::mem::replace(&mut x.body, IrExprKind::Unit.at(scrutinee.span))))
            }
            _ => None,
        }
    }

    // ---- What is left --------------------------------------------------------------------

    /// Says which functions are the ones on lists, for `fuse`.
    fn note_lists(&mut self) {
        let lists = |native: Native| match native {
            Native::Lists => Some(ListFn::Map),
            Native::List(f) => Some(f),
            _ => None,
        };
        let members = self.native.iter().map(|(g, n)| (*g, *n));
        let functions = self.program.globals.iter().filter_map(|g| Some((g.slot, g.native.filter(|n| matches!(n, Native::List(_)))?)));
        let found: HashMap<FnId, ListFn> = members.chain(functions).filter_map(|(g, n)| Some((self.functions[g as usize]?, lists(n)?))).collect();
        let copies = self.origins.iter().filter_map(|(id, c)| {
            let given = c.params.iter().map(|k| k.map(Known::expr)).collect();
            Some((*id, ListCopy { of: *found.get(&c.of)?, given }))
        });
        self.program.list_fns = copies.chain(found.iter().map(|(id, of)| (*id, ListCopy { of: *of, given: Vec::new() }))).collect();
    }

    /// Takes away the functions and instances that nothing refers to any more.
    fn leave_out(&mut self) {
        let mut used = vec![false; self.program.functions.len()];
        let mut read = vec![false; self.program.globals.len()];
        let p = &*self.program;
        let mut left: Vec<FnId> = p.main_fn.into_iter().chain(p.tests.iter().map(|t| t.fn_id)).collect();
        if p.main_fn.is_none() {
            left.extend(p.functions.iter().map(|f| f.id));
        }
        let mut see = |e: &IrExpr, left: &mut Vec<FnId>, values: &mut Vec<u16>| {
            each(e, &mut |x| match &x.kind {
                IrExprKind::Global(g) if !std::mem::replace(&mut read[*g as usize], true) => match self.functions[*g as usize] {
                    Some(id) => left.push(id),
                    None => values.push(*g),
                },
                IrExprKind::Sibling(id) => left.push(*id),
                IrExprKind::MakeClosure { fn_id, captures } => {
                    left.push(*fn_id);
                    left.extend(captures.iter().filter_map(|c| match c {
                        CaptureSource::Sibling(id) => Some(*id),
                        _ => None,
                    }));
                }
                _ => {}
            });
        };
        let mut values: Vec<u16> = p.init_order.iter().copied().filter(|s| self.module(*s).is_none()).collect();
        values.extend(p.expects.iter().map(|x| x.actual_global));
        p.expects.iter().for_each(|x| see(&x.expected, &mut left, &mut values));
        let mut kept = vec![false; p.globals.len()];
        loop {
            if let Some(slot) = values.pop() {
                if !std::mem::replace(&mut kept[slot as usize], true) {
                    if let Some(init) = &p.globals[slot as usize].init {
                        see(init, &mut left, &mut values);
                    }
                }
            } else if let Some(id) = left.pop() {
                if !std::mem::replace(&mut used[id.0 as usize], true) {
                    see(&p.functions[id.0 as usize].body, &mut left, &mut values);
                }
            } else {
                break;
            }
        }
        self.program.init_order.retain(|s| kept[*s as usize]);
        for g in self.program.globals.iter_mut().filter(|g| !g.is_fn && !kept[g.slot as usize]) {
            g.init = None;
        }
        for f in self.program.functions.iter_mut().filter(|f| !used[f.id.0 as usize]) {
            f.body = IrExprKind::Unit.at(f.span);
            f.num_locals = f.arity;
        }
    }
}

impl Body {
    /// The new place of a local, which isn't a parameter that is known.
    fn place(&self, slot: u16) -> u16 {
        match self.params.get(slot as usize) {
            Some(p) => p.expect_err("a known parameter has no place"),
            None => slot - self.gone,
        }
    }

    fn local(&self, slot: u16) -> Result<Known, u16> {
        let new = match self.params.get(slot as usize) {
            Some(p) => (*p)?,
            None => return self.known.get(&(slot - self.gone)).copied().ok_or(slot - self.gone),
        };
        Ok(new)
    }
}

/// How many parameters a copy doesn't have: the known ones, but a function has at least one.
fn gone(params: &[Option<Known>]) -> u16 {
    let known = params.iter().flatten().count();
    (if known == params.len() { known.saturating_sub(1) } else { known }) as u16
}

/// Where the parameters or captures of a copy are.
fn places(known: &[Option<Known>]) -> Vec<Result<Known, u16>> {
    let mut next = 0;
    let place = |k: &Option<Known>| match k {
        Some(k) => Ok(*k),
        None => {
            next += 1;
            Err(next - 1)
        }
    };
    known.iter().map(place).collect()
}

/// Fills in more of what a copy still takes.
fn fill(known: &[Option<Known>], more: &[Option<Known>]) -> Vec<Option<Known>> {
    if known.is_empty() || more.is_empty() {
        return if more.is_empty() { known.to_vec() } else { more.to_vec() };
    }
    let mut more = more.iter();
    known.iter().map(|k| k.or_else(|| more.next().copied().flatten())).collect()
}

/// Takes away the arguments that a copy has. The first stays if there would be none.
fn leave_known(args: &mut Vec<IrExpr>, params: &[Option<Known>]) {
    let all = params.iter().all(Option::is_some);
    let mut i = 0;
    args.retain(|_| {
        i += 1;
        params[i - 1].is_none() || all && i == 1
    });
}

/// Defines the copies of local functions next to them.
fn add_copies(b: &mut Body, stmts: &mut Vec<IrStmt>) {
    let mut i = 0;
    while i < stmts.len() {
        let mut added = Vec::new();
        if let IrStmt::StoreLocal { slot, value } = &stmts[i] {
            if let Some(copies) = b.more.remove(slot) {
                let captures = b.closures[slot].1.clone();
                added.extend(copies.into_iter().map(|(_, slot, fn_id)| {
                    IrStmt::StoreLocal { slot, value: IrExprKind::MakeClosure { fn_id, captures: captures.clone() }.at(value.span) }
                }));
            }
        }
        i += 1;
        stmts.splice(i..i, added);
    }
}

fn each(e: &IrExpr, f: &mut dyn FnMut(&IrExpr)) {
    let mut e = e;
    while let (true, IrExprKind::MakeCtor { args, .. }) = (crate::is_cell(e), &e.kind) {
        each(&args[0], f);
        e = &args[1];
    }
    f(e);
    e.for_each_child(&mut |x| each(x, f));
}

/// Takes away the locals that nobody reads, if making them does nothing.
fn drop_unread(e: &mut IrExpr) {
    let mut read: HashMap<u16, usize> = HashMap::new();
    let mut stores = false;
    each(e, &mut |x| match &x.kind {
        IrExprKind::Local(s) => *read.entry(*s).or_default() += 1,
        IrExprKind::MakeClosure { captures, .. } => {
            for c in captures {
                if let CaptureSource::Local(s) = c {
                    *read.entry(*s).or_default() += 1;
                }
            }
        }
        IrExprKind::Block { stmts, .. } => stores |= !stmts.is_empty(),
        _ => {}
    });
    if stores {
        drop_in(e, &read);
    }
}

fn does_nothing(e: &IrExprKind) -> bool {
    match e {
        IrExprKind::MakeClosure { .. } | IrExprKind::Global(_) | IrExprKind::Builtin(_) | IrExprKind::CtorFn(_) => true,
        IrExprKind::MakeCtor { ctor_id: CTOR_SOME, args } => does_nothing(&args[0].kind),
        _ => is_constant(e),
    }
}

fn drop_in(e: &mut IrExpr, read: &HashMap<u16, usize>) {
    let e = after_items(e, &mut |x| drop_in(x, read));
    e.for_each_child_mut(&mut |x| drop_in(x, read));
    let IrExprKind::Block { stmts, result, id } = &mut e.kind else { return };
    let before = stmts.len();
    stmts.retain(|s| match s {
        IrStmt::StoreLocal { slot, value } => {
            read.contains_key(slot) || !does_nothing(&value.kind)
        }
        IrStmt::Expr(_) => true,
    });
    if stmts.is_empty() && before > 0 {
        let mut leaves = false;
        each(result, &mut |x| leaves |= matches!(&x.kind, IrExprKind::EarlyReturn { target: Some(t), .. } if t == id));
        if !leaves {
            *e = std::mem::replace(result, IrExprKind::Unit.at(e.span));
        }
    }
}

/// Changes a text that ends a line to what `println` prints as that line.
fn line(text: &mut IrExpr) -> bool {
    let IrExprKind::ConcatAll(parts) = &mut text.kind else { return false };
    if !matches!(&parts[..], [_, .., IrExpr { kind: IrExprKind::String(end), .. }] if end == "\n") {
        return false;
    }
    parts.pop();
    if let [part] = &mut parts[..] {
        *text = match &mut part.kind {
            IrExprKind::Call { callee, args, .. } if matches!(callee.kind, IrExprKind::Builtin(BuiltinId::Show)) => args.remove(0),
            _ => std::mem::replace(part, IrExprKind::Unit.at(part.span)),
        };
    }
    true
}
