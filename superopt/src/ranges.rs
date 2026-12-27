//! What every whole number of a program can be: bounds that always hold, for all inputs.
//!
//! This follows the values as `flow.rs` does, from every call to every function, but with an
//! interval for each number, and with what the conditions around a place say. It covers the whole
//! program: a parameter has the numbers of all the calls. What is inside of constructors and modules
//! is kept once for each field in the whole program, and what comes from an unknown place can be
//! anything. Arithmetic that goes over 64 bits stops the program, so a result is always inside.
//!
//! The bounds are about whole numbers only. Where a value is something else, they say nothing.

use milo_ir::{
    BlockId, BuiltinId, CaptureSource, FnId, IrBinOp, IrExpr, IrExprKind, IrPat, IrPatFieldKind, IrProgram, IrStmt, IrUnaryOp, CTOR_CONS, CTOR_ERR,
};
use std::collections::HashMap;

pub type Range = (i64, i64);
pub const ALL: Range = (i64::MIN, i64::MAX);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Nothing gets here.
    Never,
    Int(Range),
    Tuple(Vec<Value>),
    Any,
}

use Value::*;

impl Value {
    pub fn range(&self) -> Range {
        match self {
            Int(r) => *r,
            _ => ALL,
        }
    }

    fn join(&self, other: &Value) -> Value {
        match (self, other) {
            (Never, x) | (x, Never) => x.clone(),
            (Int(a), Int(b)) => Int((a.0.min(b.0), a.1.max(b.1))),
            (Tuple(a), Tuple(b)) if a.len() == b.len() => Tuple(a.iter().zip(b).map(|(a, b)| a.join(b)).collect()),
            _ => Any,
        }
    }

    /// Without what is deeper than this, so that a value that holds itself has an end.
    fn cut(self, depth: usize) -> Value {
        match self {
            Tuple(_) if depth == 0 => Any,
            Tuple(vs) => Tuple(vs.into_iter().map(|v| v.cut(depth - 1)).collect()),
            v => v,
        }
    }
}

/// A place that several others write to.
#[derive(Debug, Clone)]
struct Cell {
    value: Value,
    changes: u32,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { value: Never, changes: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Param(FnId, u16),
    Capture(FnId, u16),
    Result(FnId),
    Global(u16),
    /// A part of everything made with a constructor.
    Part(u32, u16),
    /// A field with this name, of any module.
    Field(u32),
    /// What leaves a block early.
    Block(BlockId),
}

/// Where the visitor is called: an expression, or a block from a statement on.
pub enum Site<'e> {
    Expr(&'e IrExpr),
    Rest(&'e IrExpr, usize),
}

/// Gets every place in the order things happen. If it gives `true`, that place was taken, and what
/// is inside comes with `within` set.
pub type Visitor<'v> = dyn FnMut(FnId, Site, bool, &Ranges) -> bool + 'v;

pub struct Ranges<'a> {
    program: &'a IrProgram,
    functions: Vec<Option<FnId>>,
    names: HashMap<String, u32>,
    /// How many captures each function was seen with.
    captures: HashMap<FnId, u16>,
    cells: HashMap<Place, Cell>,
    /// While bounds get smaller again: what this round writes.
    next: Option<HashMap<Place, Cell>>,
    changed: bool,
    /// Numbers to stop at while a range grows.
    stops: Vec<i64>,
    // Of the function being read:
    me: Option<FnId>,
    locals: Vec<Value>,
}

impl<'a> Ranges<'a> {
    pub fn find(program: &'a IrProgram) -> Self {
        let slots = program.globals.iter().map(|g| g.slot as usize + 1).max().unwrap_or(0);
        let mut functions = vec![None; slots];
        program.globals.iter().for_each(|g| functions[g.slot as usize] = g.fn_id);
        let mut r = Ranges {
            program,
            functions,
            names: HashMap::new(),
            captures: HashMap::new(),
            cells: HashMap::new(),
            next: None,
            changed: true,
            stops: stops(),
            me: None,
            locals: Vec::new(),
        };
        while std::mem::take(&mut r.changed) {
            r.round(&mut None);
        }
        // Everything holds now, and a round from here can only say more.
        for _ in 0..3 {
            r.next = Some(HashMap::new());
            r.round(&mut None);
            r.cells = r.next.take().expect("set above");
        }
        r
    }

    /// Goes through all functions with what was found.
    pub fn visit(&mut self, visitor: &mut Visitor) {
        self.next = Some(HashMap::new());
        self.round(&mut Some((visitor, false)));
        self.next = None;
    }

    pub fn local(&self, slot: u16) -> Value {
        self.locals.get(slot as usize).cloned().unwrap_or(Any)
    }

    pub fn capture(&self, i: u16) -> Value {
        self.me.map_or(Any, |f| self.read(Place::Capture(f, i)))
    }

    pub fn part(&self, ctor: u32, i: u16) -> Value {
        if ctor == CTOR_ERR.0 { Any } else { self.read(Place::Part(ctor, i)) }
    }

    pub fn field(&self, name: &str) -> Value {
        self.names.get(name).map_or(Never, |n| self.read(Place::Field(*n)))
    }

    pub fn global(&self, slot: u16) -> Value {
        if self.functions[slot as usize].is_some() { Any } else { self.read(Place::Global(slot)) }
    }

    fn name(&mut self, name: &str) -> u32 {
        let n = self.names.len() as u32;
        *self.names.entry(name.to_string()).or_insert(n)
    }

    fn read(&self, at: Place) -> Value {
        self.cells.get(&at).map_or(Never, |c| c.value.clone())
    }

    fn write(&mut self, at: Place, v: Value) {
        if v == Never {
            return;
        }
        let v = v.cut(3);
        if let Some(next) = &mut self.next {
            let c = next.entry(at).or_default();
            c.value = c.value.join(&v);
            return;
        }
        let c = self.cells.entry(at).or_default();
        let new = c.value.join(&v);
        if new != c.value {
            c.changes += 1;
            c.value = if c.changes > 3 { grow(&c.value, &new, &self.stops, c.changes) } else { new };
            self.changed = true;
        }
    }

    fn round(&mut self, visitor: &mut Option<(&mut Visitor, bool)>) {
        let program = self.program;
        let entries = program.main_fn.iter().copied().chain(program.tests.iter().map(|t| t.fn_id));
        entries.for_each(|f| self.escape(f));
        for g in &program.globals {
            if let Some(init) = &g.init {
                (self.me, self.locals) = (None, Vec::new());
                let v = self.expr(init, &mut None);
                self.write(Place::Global(g.slot), v);
            }
        }
        for e in &program.expects {
            (self.me, self.locals) = (None, Vec::new());
            self.expr(&e.expected, &mut None);
        }
        for f in &program.functions {
            self.me = Some(f.id);
            self.locals = vec![Never; f.num_locals.max(f.arity) as usize];
            for i in 0..f.arity {
                self.locals[i as usize] = self.read(Place::Param(f.id, i));
            }
            let v = self.expr(&f.body, visitor);
            self.write(Place::Result(f.id), v);
        }
    }

    /// `f` is a value that anything may call.
    fn escape(&mut self, f: FnId) {
        (0..self.program.functions[f.0 as usize].arity).for_each(|i| self.write(Place::Param(f, i), Any));
    }

    fn set(&mut self, slot: u16, v: Value) {
        if self.locals.len() <= slot as usize {
            self.locals.resize(slot as usize + 1, Never);
        }
        self.locals[slot as usize] = v;
    }

    /// A closure of `g` is made here.
    fn close(&mut self, g: FnId, captures: &[CaptureSource]) {
        self.captures.insert(g, captures.len() as u16);
        for (i, c) in captures.iter().enumerate() {
            let v = match c {
                CaptureSource::Local(s) => self.local(*s),
                CaptureSource::Capture(i) => self.capture(*i),
                CaptureSource::Sibling(s) => {
                    self.sibling(*s);
                    self.escape(*s);
                    Any
                }
            };
            self.write(Place::Capture(g, i as u16), v);
        }
    }

    /// `s` gets the captures of this function.
    fn sibling(&mut self, s: FnId) {
        let Some(me) = self.me else { return };
        let n = self.captures.get(&me).copied().unwrap_or(0);
        if n > 0 && self.captures.insert(s, n) != Some(n) {
            self.changed = true;
        }
        for i in 0..n {
            let v = self.read(Place::Capture(me, i));
            self.write(Place::Capture(s, i), v);
        }
    }

    fn callee(&mut self, e: &IrExpr) -> Option<FnId> {
        match &e.kind {
            IrExprKind::Global(g) => self.functions[*g as usize],
            IrExprKind::Sibling(s) => {
                self.sibling(*s);
                Some(*s)
            }
            IrExprKind::MakeClosure { fn_id, captures } => {
                self.close(*fn_id, captures);
                Some(*fn_id)
            }
            _ => None,
        }
    }

    fn expr(&mut self, e: &IrExpr, visitor: &mut Option<(&mut Visitor, bool)>) -> Value {
        let before = visitor.as_ref().map(|v| v.1);
        if let (Some((v, within)), Some(me)) = (visitor.as_mut(), self.me) {
            *within |= v(me, Site::Expr(e), *within, self);
        }
        let out = self.look(e, visitor);
        if let (Some(v), Some(before)) = (visitor.as_mut(), before) {
            v.1 = before;
        }
        out
    }

    fn look(&mut self, e: &IrExpr, vis: &mut Option<(&mut Visitor, bool)>) -> Value {
        match &e.kind {
            IrExprKind::Int(n) => Int((*n, *n)),
            IrExprKind::Local(s) => self.local(*s),
            IrExprKind::Capture(i) => self.capture(*i),
            IrExprKind::Global(g) => match self.functions[*g as usize] {
                Some(f) => {
                    self.escape(f);
                    Any
                }
                None => self.read(Place::Global(*g)),
            },
            IrExprKind::Sibling(s) => {
                self.sibling(*s);
                self.escape(*s);
                Any
            }
            IrExprKind::MakeClosure { fn_id, captures } => {
                self.close(*fn_id, captures);
                self.escape(*fn_id);
                Any
            }
            IrExprKind::CtorFn(id) => {
                let arity = self.program.constructors.iter().find(|c| c.id == *id).map_or(16, |c| c.arity);
                (0..arity).for_each(|i| self.write(Place::Part(id.0, i), Any));
                Any
            }
            IrExprKind::MakeCtor { ctor_id, args } => {
                for (i, a) in args.iter().enumerate() {
                    let v = self.expr(a, vis);
                    self.write(Place::Part(ctor_id.0, i as u16), v);
                }
                Any
            }
            IrExprKind::MakeModule(fields) => {
                for f in fields {
                    let v = self.expr(&f.value, vis);
                    // Otherwise it is copied from a field with the same name.
                    if !f.if_present {
                        let n = self.name(&f.name);
                        self.write(Place::Field(n), v);
                    }
                }
                Any
            }
            IrExprKind::GetField { module, name } => {
                self.expr(module, vis);
                self.field(name)
            }
            IrExprKind::Call { callee, args, .. } => {
                let known = self.callee(callee);
                if known.is_none() {
                    self.expr(callee, vis);
                }
                let args: Vec<Value> = args.iter().map(|a| self.expr(a, vis)).collect();
                match known {
                    Some(g) if self.program.functions[g.0 as usize].arity as usize == args.len() => {
                        args.into_iter().enumerate().for_each(|(i, v)| self.write(Place::Param(g, i as u16), v));
                        self.read(Place::Result(g))
                    }
                    Some(g) => {
                        self.escape(g);
                        Any
                    }
                    None if matches!(callee.kind, IrExprKind::Builtin(BuiltinId::Panic)) => Never,
                    None => Any,
                }
            }
            IrExprKind::Unary { op, expr } => {
                let v = self.expr(expr, vis);
                match op {
                    IrUnaryOp::Neg => arithmetic(IrBinOp::Sub, &Int((0, 0)), &v),
                    IrUnaryOp::Not => Any,
                }
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                let (a, b) = (self.expr(lhs, vis), self.expr(rhs, vis));
                arithmetic(*op, &a, &b)
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                self.expr(cond, vis);
                let mut out = Never;
                for (when, arm) in [(true, then_branch), (false, else_branch)] {
                    let mut undo = Vec::new();
                    self.assume(cond, when, &mut undo);
                    out = out.join(&self.expr(arm, vis));
                    self.undo(undo);
                }
                out
            }
            IrExprKind::Tuple(es) => Tuple(es.iter().map(|e| self.expr(e, vis)).collect()).cut(3),
            IrExprKind::TupleGet { tuple, index } => part(&self.expr(tuple, vis), *index as usize),
            IrExprKind::Block { id, stmts, result } => {
                let before = vis.as_ref().map(|v| v.1);
                for (i, s) in stmts.iter().enumerate() {
                    if let (Some((v, within)), Some(me)) = (vis.as_mut(), self.me) {
                        if i > 0 && !*within {
                            *within |= v(me, Site::Rest(e, i), false, self);
                        }
                    }
                    match s {
                        IrStmt::StoreLocal { slot, value } => {
                            let v = self.expr(value, vis);
                            self.set(*slot, v);
                        }
                        IrStmt::Expr(e) => {
                            self.expr(e, vis);
                        }
                    }
                }
                let v = self.expr(result, vis);
                if let (Some(v), Some(before)) = (vis.as_mut(), before) {
                    v.1 = before;
                }
                v.join(&self.read(Place::Block(*id)))
            }
            IrExprKind::Case { scrutinee, branches, pass_through } => {
                let s = self.expr(scrutinee, vis);
                let mut out = if *pass_through { s.clone() } else { Never };
                for b in branches {
                    let mut undo = Vec::new();
                    if let Some(r) = pattern_range(&b.pat) {
                        self.narrow(scrutinee, r, &mut undo);
                    }
                    self.pattern(&b.pat, &s);
                    if let Some(g) = &b.guard {
                        self.expr(g, vis);
                        self.assume(g, true, &mut undo);
                    }
                    out = out.join(&self.expr(&b.body, vis));
                    self.undo(undo);
                }
                out
            }
            IrExprKind::Range { inclusive, start, end } => {
                let (a, b) = (self.expr(start, vis).range(), self.expr(end, vis).range());
                let each = Int((a.0, a.0.max(if *inclusive { b.1 } else { b.1.saturating_sub(1) })));
                // It can be read as a list.
                self.write(Place::Part(CTOR_CONS.0, 0), each.clone());
                self.write(Place::Part(CTOR_CONS.0, 1), Any);
                each
            }
            IrExprKind::For { pat, source, body } => {
                let s = self.expr(source, vis);
                let each = if matches!(source.kind, IrExprKind::Range { .. }) { s } else { Any };
                self.pattern(pat, &each);
                self.expr(body, vis);
                self.write(Place::Part(CTOR_CONS.0, 0), Any);
                self.write(Place::Part(CTOR_CONS.0, 1), Any);
                Any
            }
            // What is tried has to stay a call, so nobody gets to see it as a place.
            IrExprKind::Attempt { fast, slow } => {
                let v = self.look(fast, vis);
                v.join(&self.expr(slow, vis))
            }
            // It goes around with anything, and only ends by leaving a block around it.
            IrExprKind::Loop { slot, init, body } => {
                self.expr(init, vis);
                self.set(*slot, Any);
                self.expr(body, vis);
                Never
            }
            // What the machine makes itself is in no `MakeCtor`.
            IrExprKind::Builtin(b) => {
                let made: &[(u32, u16)] = match b {
                    BuiltinId::FirstPiece | BuiltinId::Args => &[(CTOR_CONS.0, 0), (CTOR_CONS.0, 1)],
                    BuiltinId::ReadLine => &[(milo_ir::CTOR_SOME.0, 0), (milo_ir::CTOR_OTHER.0, 0)],
                    BuiltinId::PrintOut | BuiltinId::PrintErr => &[(milo_ir::CTOR_OTHER.0, 0)],
                    // Any of `std` may give a list or an option.
                    b if b.is_of_std() => &[(CTOR_CONS.0, 0), (CTOR_CONS.0, 1), (milo_ir::CTOR_SOME.0, 0)],
                    _ => &[],
                };
                made.iter().for_each(|(c, i)| self.write(Place::Part(*c, *i), Any));
                Any
            }
            IrExprKind::EarlyReturn { target, value } => {
                let v = self.expr(value, vis);
                match (target, self.me) {
                    (Some(b), _) => self.write(Place::Block(*b), v),
                    (None, Some(f)) => self.write(Place::Result(f), v),
                    _ => {}
                }
                Never
            }
            _ => {
                e.for_each_child(&mut |c| {
                    self.expr(c, vis);
                });
                Any
            }
        }
    }

    fn pattern(&mut self, p: &IrPat, v: &Value) {
        match p {
            IrPat::Bind(s) => self.set(*s, v.clone()),
            IrPat::As { pat, slot } => {
                self.set(*slot, v.clone());
                self.pattern(pat, v);
            }
            IrPat::Tuple(ps) => ps.iter().enumerate().for_each(|(i, p)| self.pattern(p, &part(v, i))),
            IrPat::Ctor { ctor_id, args } => {
                for (i, p) in args.iter().enumerate() {
                    let v = self.part(ctor_id.0, i as u16);
                    self.pattern(p, &v);
                }
            }
            // What fails the test never gets there, so a number that does is one of these.
            IrPat::TypeTest { pat, .. } => self.pattern(pat, v),
            IrPat::Or(ps) => {
                // Each of them gives the same names.
                let mut all: HashMap<u16, Value> = HashMap::new();
                for p in ps {
                    self.pattern(p, v);
                    let mut slots = Vec::new();
                    binders(p, &mut slots);
                    for s in slots {
                        let v = self.local(s);
                        let new = all.get(&s).map_or(v.clone(), |old| old.join(&v));
                        all.insert(s, new);
                    }
                }
                all.into_iter().for_each(|(s, v)| self.set(s, v));
            }
            IrPat::Module(fields) => {
                for f in fields {
                    let mut v = self.field(&f.name);
                    match &f.kind {
                        IrPatFieldKind::Required => {}
                        IrPatFieldKind::Optional => {
                            self.write(Place::Part(milo_ir::CTOR_SOME.0, 0), v);
                            v = Any;
                        }
                        IrPatFieldKind::Default(e) => v = v.join(&self.expr(e, &mut None)),
                    }
                    self.set(f.slot, v);
                }
            }
            _ => {}
        }
    }

    /// `cond` is `when` from here on.
    fn assume(&mut self, cond: &IrExpr, when: bool, undo: &mut Vec<(u16, Value)>) {
        match &cond.kind {
            IrExprKind::Unary { op: IrUnaryOp::Not, expr } => self.assume(expr, !when, undo),
            // `a && b` is `if a then b else False`, and `a || b` is `if a then True else b`.
            IrExprKind::If { cond, then_branch, else_branch } => match (&then_branch.kind, &else_branch.kind) {
                (_, IrExprKind::Bool(e)) if *e != when => {
                    self.assume(cond, true, undo);
                    self.assume(then_branch, when, undo);
                }
                (IrExprKind::Bool(t), _) if *t != when => {
                    self.assume(cond, false, undo);
                    self.assume(else_branch, when, undo);
                }
                _ => {}
            },
            IrExprKind::Binary { op, lhs, rhs } => {
                use IrBinOp::*;
                let op = match (op, when) {
                    (Lt, true) | (Ge, false) => Lt,
                    (Le, true) | (Gt, false) => Le,
                    (Gt, true) | (Le, false) => Gt,
                    (Ge, true) | (Lt, false) => Ge,
                    (Eq, true) | (Ne, false) => Eq,
                    (Ne, true) | (Eq, false) => Ne,
                    _ => return,
                };
                let quiet = |r: &mut Self, e: &IrExpr| r.quiet(e).range();
                let (a, b) = (quiet(self, lhs), quiet(self, rhs));
                let below = |r: Range| (i64::MIN, r.1.saturating_sub(1));
                let above = |r: Range| (r.0.saturating_add(1), i64::MAX);
                let (x, y) = match op {
                    Lt => (below(b), above(a)),
                    Le => ((i64::MIN, b.1), (a.0, i64::MAX)),
                    Gt => (above(b), below(a)),
                    Ge => ((b.0, i64::MAX), (i64::MIN, a.1)),
                    Eq => (b, a),
                    _ => (without(a, b), without(b, a)),
                };
                self.narrow(lhs, x, undo);
                self.narrow(rhs, y, undo);
            }
            _ => {}
        }
    }

    /// The value of something simple, without writing anything.
    fn quiet(&self, e: &IrExpr) -> Value {
        match &e.kind {
            IrExprKind::Int(n) => Int((*n, *n)),
            IrExprKind::Local(s) => self.local(*s),
            IrExprKind::Capture(i) => self.capture(*i),
            IrExprKind::GetField { name, .. } => self.field(name),
            IrExprKind::TupleGet { tuple, index } => part(&self.quiet(tuple), *index as usize),
            IrExprKind::Unary { op: IrUnaryOp::Neg, expr } => arithmetic(IrBinOp::Sub, &Int((0, 0)), &self.quiet(expr)),
            IrExprKind::Binary { op, lhs, rhs } => arithmetic(*op, &self.quiet(lhs), &self.quiet(rhs)),
            _ => Any,
        }
    }

    /// `e` is inside of `r`.
    fn narrow(&mut self, e: &IrExpr, r: Range, undo: &mut Vec<(u16, Value)>) {
        match &e.kind {
            IrExprKind::Local(s) => {
                let old = self.local(*s);
                if let Int(o) = old {
                    let new = (o.0.max(r.0), o.1.min(r.1));
                    // Otherwise nothing gets here, and what is said about it doesn't matter.
                    if new.0 <= new.1 && new != o {
                        undo.push((*s, old));
                        self.set(*s, Int(new));
                    }
                } else if old == Any && r != ALL && r.0 <= r.1 {
                    undo.push((*s, old));
                    self.set(*s, Int(r));
                }
            }
            // `x + 3` was inside, and didn't overflow.
            IrExprKind::Binary { op: op @ (IrBinOp::Add | IrBinOp::Sub), lhs, rhs } => {
                if let IrExprKind::Int(n) = rhs.kind {
                    let n = if *op == IrBinOp::Add { n as i128 } else { -(n as i128) };
                    self.narrow(lhs, (clip(r.0 as i128 - n), clip(r.1 as i128 - n)), undo);
                }
            }
            _ => {}
        }
    }

    fn undo(&mut self, undo: Vec<(u16, Value)>) {
        undo.into_iter().rev().for_each(|(s, v)| self.set(s, v));
    }
}

fn binders(p: &IrPat, out: &mut Vec<u16>) {
    match p {
        IrPat::Bind(s) => out.push(*s),
        IrPat::As { pat, slot } => {
            out.push(*slot);
            binders(pat, out);
        }
        IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => ps.iter().for_each(|p| binders(p, out)),
        IrPat::TypeTest { pat, .. } => binders(pat, out),
        IrPat::Module(fs) => out.extend(fs.iter().map(|f| f.slot)),
        _ => {}
    }
}

/// The numbers that a pattern takes.
fn pattern_range(p: &IrPat) -> Option<Range> {
    match p {
        IrPat::Int(n) => Some((*n, *n)),
        IrPat::Range { inclusive, start, end } => match (&start.kind, &end.kind) {
            (IrExprKind::Int(a), IrExprKind::Int(b)) => Some((*a, if *inclusive { *b } else { b.saturating_sub(1) })),
            _ => None,
        },
        IrPat::Or(ps) => ps.iter().map(pattern_range).reduce(|a, b| Some((a?.0.min(b?.0), a?.1.max(b?.1))))?,
        IrPat::As { pat, .. } => pattern_range(pat),
        _ => None,
    }
}

fn part(v: &Value, i: usize) -> Value {
    match v {
        Tuple(vs) => vs.get(i).cloned().unwrap_or(Any),
        Never => Never,
        _ => Any,
    }
}

/// `a` when it isn't the one number that `b` is.
fn without(a: Range, b: Range) -> Range {
    if b.0 != b.1 || a.0 == a.1 {
        a
    } else if a.0 == b.0 {
        (a.0 + 1, a.1)
    } else if a.1 == b.0 {
        (a.0, a.1 - 1)
    } else {
        a
    }
}

fn clip(n: i128) -> i64 {
    n.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn arithmetic(op: IrBinOp, a: &Value, b: &Value) -> Value {
    if *a == Never || *b == Never {
        return Never;
    }
    let ((a0, a1), (b0, b1)) = (a.range(), b.range());
    let of = |all: &[i128]| Int((clip(*all.iter().min().expect("some")), clip(*all.iter().max().expect("some"))));
    let w = |n: i64| n as i128;
    match op {
        IrBinOp::Add => of(&[w(a0) + w(b0), w(a1) + w(b1)]),
        IrBinOp::Sub => of(&[w(a0) - w(b1), w(a1) - w(b0)]),
        IrBinOp::Mul => of(&[w(a0) * w(b0), w(a0) * w(b1), w(a1) * w(b0), w(a1) * w(b1)]),
        IrBinOp::Div => {
            // The divisor isn't 0. It is closest to it at 1 and at -1.
            let mut by: Vec<i64> = [b0, b1].into_iter().filter(|n| *n != 0).collect();
            by.extend([1, -1].into_iter().filter(|n| (b0..=b1).contains(n)));
            if by.is_empty() {
                return Never;
            }
            let all: Vec<i128> = by.iter().flat_map(|n| [w(a0) / w(*n), w(a1) / w(*n)]).chain((a0 <= 0 && a1 >= 0).then_some(0)).collect();
            of(&all)
        }
        IrBinOp::Rem => {
            // It has the sign of the first, and is closer to 0 than the second.
            let most = w(b0).abs().max(w(b1).abs()) - 1;
            if most < 0 {
                return Never;
            }
            Int((clip(w(a0).min(0).max(-most)), clip(w(a1).max(0).min(most))))
        }
        _ => Any,
    }
}

fn stops() -> Vec<i64> {
    let mut all = vec![i64::MIN, i64::MAX, 0, 1, -1];
    for k in [4, 7, 8, 15, 16, 20, 24, 30, 31, 32, 40, 52, 62] {
        let n = 1i64 << k;
        all.extend([n, n - 1, -n, -n - 1]);
    }
    all.sort();
    all.dedup();
    all
}

/// Goes on to the next number of `stops` where `new` is wider, and at last to the end.
fn grow(old: &Value, new: &Value, stops: &[i64], changes: u32) -> Value {
    match (old, new) {
        (Int(a), Int(b)) => {
            let far = changes > 12;
            let low = if b.0 >= a.0 { b.0 } else if far { i64::MIN } else { stops[stops.partition_point(|s| *s <= b.0) - 1] };
            let high = if b.1 <= a.1 { b.1 } else if far { i64::MAX } else { stops[stops.partition_point(|s| *s < b.1)] };
            Int((low, high))
        }
        (Tuple(a), Tuple(b)) if a.len() == b.len() => Tuple(a.iter().zip(b).map(|(a, b)| grow(a, b, stops, changes)).collect()),
        _ => new.clone(),
    }
}
