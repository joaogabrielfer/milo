//! Which locals only ever hold integers, booleans, or pairs and options of them.
//!
//! The checker gives `twice x := x + x` the type `'A & Number`: it can take floats. A proof about
//! 64-bit integers is only about this program if no float gets there, so this follows the values
//! from every call to every function, until nothing changes. A function that is used in another
//! way than being called may get anything.

use crate::regions::Types;
use core_lang::Type;
use milo_ir::{
    BuiltinId, CaptureSource, FnId, IrBinOp, IrExpr, IrExprKind, IrPat, IrPatFieldKind, IrProgram, IrStmt, IrTypeTag, IrUnaryOp, CTOR_NONE,
    CTOR_SOME,
};

/// What can be somewhere: nothing that was seen so far, one type, or anything.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Nothing,
    Only(Type),
    /// `None`, whose type isn't clear alone.
    NoneOnly,
    Anything,
}

use Seen::*;

impl Seen {
    fn add(&mut self, other: Seen) -> bool {
        let new = match (&*self, other) {
            (Nothing, x) => x,
            (x, Nothing) => x.clone(),
            (Only(a), Only(b)) if *a == b => return false,
            (Only(Type::Option(_)), NoneOnly) | (NoneOnly, NoneOnly) => return false,
            (NoneOnly, Only(t @ Type::Option(_))) => Only(t),
            _ => Anything,
        };
        let changed = *self != new;
        *self = new;
        changed
    }

    pub fn known(&self) -> Option<Type> {
        match self {
            Only(t) => Some(t.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FnFlow {
    pub locals: Vec<Seen>,
    pub captures: Vec<Seen>,
    result: Option<Seen>,
}

pub struct Flow<'a> {
    pub fns: Vec<FnFlow>,
    globals: Vec<Seen>,
    /// The function that each global is, if it is one.
    functions: Vec<Option<FnId>>,
    program: &'a IrProgram,
    types: &'a Types,
    changed: bool,
}

pub fn find<'a>(program: &'a IrProgram, types: &'a Types) -> Vec<FnFlow> {
    let fns = program.functions.iter().map(|f| FnFlow { locals: vec![Nothing; f.num_locals as usize], captures: Vec::new(), result: None }).collect();
    let slots = program.globals.iter().map(|g| g.slot as usize + 1).max().unwrap_or(0);
    let mut functions = vec![None; slots];
    program.globals.iter().for_each(|g| functions[g.slot as usize] = g.fn_id);
    let mut flow = Flow { fns, globals: vec![Nothing; slots], functions, program, types, changed: true };
    // Entry points get what the machine gives them.
    let entries = program.main_fn.iter().copied().chain(program.tests.iter().map(|t| t.fn_id));
    entries.for_each(|f| flow.escape(f));
    while std::mem::take(&mut flow.changed) {
        for g in &program.globals {
            if let Some(init) = &g.init {
                // Values outside functions have locals too, but no regions are looked for there.
                let t = flow.expr(init, None);
                flow.changed |= flow.globals[g.slot as usize].add(t);
            }
        }
        for f in &program.functions {
            let t = flow.expr(&f.body, Some(f.id));
            flow.returns(f.id, t);
        }
    }
    flow.fns
}

impl Flow<'_> {
    fn returns(&mut self, f: FnId, t: Seen) {
        let r = self.fns[f.0 as usize].result.get_or_insert(Nothing);
        self.changed |= r.add(t);
    }

    /// `f` is a value that anything may call.
    fn escape(&mut self, f: FnId) {
        for i in 0..self.program.functions[f.0 as usize].arity {
            self.store(Some(f), i, Anything);
        }
    }

    fn store(&mut self, f: Option<FnId>, slot: u16, t: Seen) {
        let Some(f) = f else { return };
        let locals = &mut self.fns[f.0 as usize].locals;
        if locals.len() <= slot as usize {
            locals.resize(slot as usize + 1, Nothing);
        }
        self.changed |= locals[slot as usize].add(t);
    }

    fn local(&self, f: Option<FnId>, slot: u16) -> Seen {
        f.map_or(Anything, |f| self.fns[f.0 as usize].locals.get(slot as usize).cloned().unwrap_or(Nothing))
    }

    fn capture(&mut self, f: FnId, i: usize, t: Seen) {
        let captures = &mut self.fns[f.0 as usize].captures;
        if captures.len() <= i {
            captures.resize(i + 1, Nothing);
        }
        self.changed |= captures[i].add(t);
    }

    /// A closure of `g` is made in `f`.
    fn captures(&mut self, g: FnId, captures: &[CaptureSource], f: Option<FnId>) {
        for (i, c) in captures.iter().enumerate() {
            let t = match c {
                CaptureSource::Local(s) => self.local(f, *s),
                CaptureSource::Capture(i) => f.and_then(|f| self.fns[f.0 as usize].captures.get(*i as usize).cloned()).unwrap_or(Nothing),
                CaptureSource::Sibling(s) => {
                    self.sibling(*s, f);
                    self.escape(*s);
                    Anything
                }
            };
            self.capture(g, i, t);
        }
    }

    /// `s` gets the captures that `f` has.
    fn sibling(&mut self, s: FnId, f: Option<FnId>) {
        let Some(f) = f else { return };
        for (i, t) in self.fns[f.0 as usize].captures.clone().into_iter().enumerate() {
            self.capture(s, i, t);
        }
    }

    /// The function that a callee always is.
    fn callee(&mut self, e: &IrExpr, f: Option<FnId>) -> Option<FnId> {
        match &e.kind {
            IrExprKind::Global(g) => self.functions[*g as usize],
            IrExprKind::Sibling(s) => {
                self.sibling(*s, f);
                Some(*s)
            }
            IrExprKind::MakeClosure { fn_id, captures } => {
                self.captures(*fn_id, captures, f);
                Some(*fn_id)
            }
            _ => None,
        }
    }

    fn expr(&mut self, e: &IrExpr, f: Option<FnId>) -> Seen {
        let t = self.look(e, f);
        // The checker may know more, where the program has a type.
        match (t, self.types.get(&e.span)) {
            (Anything, Some(Some(t))) if matches!(e.kind, IrExprKind::Local(_) | IrExprKind::Capture(_) | IrExprKind::GetField { .. } | IrExprKind::Call { .. }) => {
                Only(t.clone())
            }
            (t, _) => t,
        }
    }

    fn look(&mut self, e: &IrExpr, f: Option<FnId>) -> Seen {
        match &e.kind {
            IrExprKind::Int(_) => Only(Type::Int),
            IrExprKind::Bool(_) => Only(Type::Bool),
            IrExprKind::Local(s) => self.local(f, *s),
            IrExprKind::Capture(i) => f.and_then(|f| self.fns[f.0 as usize].captures.get(*i as usize).cloned()).unwrap_or(Nothing),
            IrExprKind::Global(g) => match self.functions[*g as usize] {
                Some(id) => {
                    self.escape(id);
                    Anything
                }
                None => self.globals[*g as usize].clone(),
            },
            IrExprKind::Sibling(s) => {
                self.sibling(*s, f);
                self.escape(*s);
                Anything
            }
            IrExprKind::MakeClosure { fn_id, captures } => {
                self.captures(*fn_id, captures, f);
                self.escape(*fn_id);
                Anything
            }
            IrExprKind::Call { callee, args, .. } => {
                let known = self.callee(callee, f);
                let args: Vec<Seen> = args.iter().map(|a| self.expr(a, f)).collect();
                match (known, &callee.kind) {
                    (Some(g), _) if self.program.functions[g.0 as usize].arity as usize == args.len() => {
                        args.into_iter().enumerate().for_each(|(i, t)| self.store(Some(g), i as u16, t));
                        self.fns[g.0 as usize].result.clone().unwrap_or(Nothing)
                    }
                    (Some(g), _) => {
                        self.escape(g);
                        Anything
                    }
                    (_, IrExprKind::Builtin(BuiltinId::Panic)) => Nothing,
                    _ => {
                        self.expr(callee, f);
                        Anything
                    }
                }
            }
            IrExprKind::Unary { op, expr } => {
                let t = self.expr(expr, f);
                if *op == IrUnaryOp::Not { Only(Type::Bool) } else { t }
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                let (a, b) = (self.expr(lhs, f), self.expr(rhs, f));
                match op {
                    IrBinOp::Concat => Anything,
                    IrBinOp::Add | IrBinOp::Sub | IrBinOp::Mul | IrBinOp::Div | IrBinOp::Rem => match (a, b) {
                        // The two always have the same type.
                        (Only(Type::Int), _) | (_, Only(Type::Int)) => Only(Type::Int),
                        (Nothing, _) | (_, Nothing) => Nothing,
                        _ => Anything,
                    },
                    _ => Only(Type::Bool),
                }
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                self.expr(cond, f);
                let mut t = self.expr(then_branch, f);
                t.add(self.expr(else_branch, f));
                t
            }
            IrExprKind::Tuple(es) => {
                let ts: Vec<Seen> = es.iter().map(|e| self.expr(e, f)).collect();
                match &ts[..] {
                    [Only(a), Only(b)] => Only(Type::pair(a.clone(), b.clone())),
                    [Nothing, _] | [_, Nothing] => Nothing,
                    _ => Anything,
                }
            }
            IrExprKind::TupleGet { tuple, index } => part(self.expr(tuple, f), *index as usize),
            IrExprKind::MakeCtor { ctor_id, args } => {
                let ts: Vec<Seen> = args.iter().map(|e| self.expr(e, f)).collect();
                match (*ctor_id, &ts[..]) {
                    (CTOR_NONE, _) => NoneOnly,
                    (CTOR_SOME, [Only(t)]) => Only(Type::option(t.clone())),
                    (CTOR_SOME, [Nothing]) => Nothing,
                    _ => Anything,
                }
            }
            IrExprKind::Block { stmts, result, .. } => {
                for s in stmts {
                    match s {
                        IrStmt::StoreLocal { slot, value } => {
                            let t = self.expr(value, f);
                            self.store(f, *slot, t);
                        }
                        IrStmt::Expr(e) => {
                            self.expr(e, f);
                        }
                    }
                }
                let t = self.expr(result, f);
                // `?` may leave it with something else.
                if exits(e) { Anything } else { t }
            }
            IrExprKind::Case { scrutinee, branches, pass_through } => {
                let s = self.expr(scrutinee, f);
                let mut t = if *pass_through { s.clone() } else { Nothing };
                for b in branches {
                    self.pattern(&b.pat, s.clone(), f);
                    if let Some(g) = &b.guard {
                        self.expr(g, f);
                    }
                    t.add(self.expr(&b.body, f));
                }
                t
            }
            IrExprKind::For { pat, source, body } => {
                self.expr(source, f);
                let each = if matches!(source.kind, IrExprKind::Range { .. }) { Only(Type::Int) } else { Anything };
                self.pattern(pat, each, f);
                self.expr(body, f);
                Anything
            }
            IrExprKind::Loop { slot, init, body } => {
                self.expr(init, f);
                self.store(f, *slot, Anything);
                self.expr(body, f);
                Nothing
            }
            IrExprKind::EarlyReturn { value, target } => {
                let t = self.expr(value, f);
                if let (None, Some(f)) = (target, f) {
                    self.returns(f, t);
                }
                Nothing
            }
            _ => {
                e.for_each_child(&mut |c| {
                    self.expr(c, f);
                });
                Anything
            }
        }
    }

    fn pattern(&mut self, p: &IrPat, t: Seen, f: Option<FnId>) {
        match p {
            IrPat::Bind(s) => self.store(f, *s, t),
            IrPat::As { pat, slot } => {
                self.store(f, *slot, t.clone());
                self.pattern(pat, t, f);
            }
            IrPat::Tuple(ps) => ps.iter().enumerate().for_each(|(i, p)| {
                let t = if ps.len() == 2 { part(t.clone(), i) } else { Anything };
                self.pattern(p, t, f);
            }),
            IrPat::Ctor { ctor_id, args } => {
                let inner = match t {
                    Only(Type::Option(t)) if *ctor_id == CTOR_SOME => Only(*t),
                    Nothing | NoneOnly => Nothing,
                    _ => Anything,
                };
                args.iter().for_each(|p| self.pattern(p, inner.clone(), f));
            }
            IrPat::TypeTest { pat, tag } => {
                let t = match tag {
                    IrTypeTag::Int | IrTypeTag::IntLit(_) => Only(Type::Int),
                    IrTypeTag::Bool | IrTypeTag::BoolLit(_) => Only(Type::Bool),
                    _ => t,
                };
                self.pattern(pat, t, f);
            }
            IrPat::Or(ps) => ps.iter().for_each(|p| self.pattern(p, t.clone(), f)),
            IrPat::Module(fields) => {
                for x in fields {
                    let t = match (&x.tag, &x.kind) {
                        (Some(IrTypeTag::Int), IrPatFieldKind::Required) => Only(Type::Int),
                        _ => Anything,
                    };
                    self.store(f, x.slot, t);
                    if let IrPatFieldKind::Default(e) = &x.kind {
                        self.expr(e, f);
                    }
                }
            }
            IrPat::Range { start, end, .. } => {
                self.expr(start, f);
                self.expr(end, f);
            }
            _ => {}
        }
    }
}

fn part(t: Seen, i: usize) -> Seen {
    match t {
        Only(Type::Pair(a, b)) => Only(if i == 0 { *a } else { *b }),
        Nothing => Nothing,
        _ => Anything,
    }
}

/// Whether something inside leaves this block early.
fn exits(block: &IrExpr) -> bool {
    let IrExprKind::Block { id, .. } = &block.kind else { return false };
    fn go(e: &IrExpr, id: milo_ir::BlockId) -> bool {
        if matches!(&e.kind, IrExprKind::EarlyReturn { target: Some(t), .. } if *t == id) {
            return true;
        }
        let mut found = false;
        e.for_each_child(&mut |c| found = found || go(c, id));
        found
    }
    go(block, *id)
}
