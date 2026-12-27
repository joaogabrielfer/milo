//! From Core IR to bytecode.
//!
//! Registers are given out like a stack: a local gets one when it is defined and keeps it until
//! the block or branch that defines it ends, and values on their way to an instruction get the
//! ones above.

use crate::code::{Chunk, Cmp, FieldUse, ModuleSpec, Op, Reg, Src, Table};
use crate::uses::{binder, count_locals, long_list, split_scrutinee, Uses};
use crate::value::{ClosureObj, Name, Shape, Tag, Test, Value};
use milo_ir::{
    BlockId, CaptureSource, CtorId, FnId, IrBinOp, IrBranch, IrExpr, IrExprKind, IrPat, IrPatField, IrPatFieldKind,
    IrProgram, IrStmt, IrTypeTag, IrUnaryOp, CTOR_NONE, CTOR_SOME,
};
use std::cell::Cell;
use std::rc::Rc;

/// What the code of a function needs to know about the rest of the program.
#[derive(Debug)]
pub struct Program {
    /// Each constructor, and how many arguments it takes.
    pub ctors: Vec<(Tag, u16)>,
    /// How many arguments each function takes.
    pub arities: Vec<u16>,
    /// The functions among the globals.
    pub functions: Vec<Option<FnId>>,
}

impl Program {
    pub fn new(program: &IrProgram) -> Self {
        let mut functions = vec![None; program.globals.len()];
        for g in &program.globals {
            functions[g.slot as usize] = g.fn_id;
        }
        Self {
            ctors: program.constructors.iter().map(|c| (Tag::new(c.id, &c.name), c.arity)).collect(),
            arities: program.functions.iter().map(|f| f.arity).collect(),
            functions,
        }
    }

    fn tag(&self, id: CtorId) -> Tag {
        self.ctors[id.0 as usize].0
    }
}

pub fn function(id: FnId) -> Value {
    Value::Closure(Rc::new(ClosureObj { fn_id: id, captures: None }))
}

/// Compiles the body of a function, or a top-level value if `arity` is 0.
pub fn compile(program: &Program, name: &str, arity: u16, body: &IrExpr) -> Chunk {
    compile_with(program, name, arity, body, false)
}

/// `compile`, which also makes the function say when it is called and what it gives, if it is
/// `watched`.
pub fn compile_with(program: &Program, name: &str, arity: u16, body: &IrExpr, watched: bool) -> Chunk {
    let locals = count_locals(body).max(arity as u32);
    let uses = Uses::find(body, locals);
    let mut regs = vec![None; uses.locals as usize];
    regs.iter_mut().zip(0..arity as u32).for_each(|(r, i)| *r = Some(i));
    let mut c = Compiler {
        program,
        chunk: Chunk {
            name: name.into(),
            arity,
            regs: arity as u32,
            code: Vec::new(),
            consts: Vec::new(),
            tests: Vec::new(),
            fields: Vec::new(),
            modules: Vec::new(),
            tables: Vec::new(),
        },
        known: vec![None; uses.locals as usize],
        uses,
        regs,
        defined: Vec::new(),
        top: arity as u32,
        exits: Vec::new(),
        cells: Cells::default(),
        watched,
    };
    if watched {
        c.emit(Op::Enter);
    }
    c.expr(body, Out::Return);
    c.chunk.regs = c.chunk.regs.max(c.top);
    follow_jumps(&mut c.chunk);
    c.chunk
}

/// A jump to a jump goes where that one goes.
fn follow_jumps(chunk: &mut Chunk) {
    // From the end, so that most of them are followed already.
    for i in (0..chunk.code.len()).rev() {
        if let Some(at) = target(&mut chunk.code[i]).copied() {
            if let Some(Op::Jump { at: next }) = chunk.code.get(at as usize).copied() {
                *target(&mut chunk.code[i]).expect("it has one") = next;
            }
        }
    }
}

/// Where an instruction may jump to.
fn target(op: &mut Op) -> Option<&mut u32> {
    match op {
        Op::Jump { at }
        | Op::JumpBool { at, .. }
        | Op::JumpCompare { at, .. }
        | Op::JumpNotTuple { at, .. }
        | Op::JumpNotCtor { at, .. }
        | Op::JumpNotType { at, .. }
        | Op::JumpNotModule { at, .. }
        | Op::JumpField { at, .. }
        | Op::JumpNotInRange { at, .. }
        | Op::IterNext { at, .. }
        | Op::TryFn { failed: at, .. } => Some(at),
        _ => None,
    }
}

/// What happens with the value of an expression.
#[derive(Debug, Clone, Copy)]
enum Out {
    Into(Reg),
    /// The function returns it.
    Return,
}

/// Jumps whose target isn't known yet.
type Jumps = Vec<usize>;

/// A field with a default, and the module that may have it.
type PendingDefault<'a> = (Reg, &'a IrPatField, &'a IrExpr);

struct Compiler<'p> {
    program: &'p Program,
    chunk: Chunk,
    uses: Uses,
    /// The register of each local that is defined here, and its function if it always is the
    /// same one, with no captures.
    regs: Vec<Option<Reg>>,
    known: Vec<Option<FnId>>,
    /// The locals that have a register, in order.
    defined: Vec<u32>,
    /// The first free register.
    top: Reg,
    /// The open blocks, and the jumps to the end of each.
    exits: Vec<(BlockId, Out, Jumps)>,
    cells: Cells,
    watched: bool,
}

/// The cells of constructors and tuples that later ones may be built in. This only says where to
/// look: when the program runs, there is one if nothing else had the value. A register is in one
/// of the two lists at most, and only once. If it were in `empty` twice, a second value could
/// replace the first one before anything reads that.
#[derive(Debug, Clone, Default)]
struct Cells {
    /// The registers of values that were taken apart, and how many parts each had.
    empty: Vec<(Reg, usize)>,
    /// Values that a pattern has matched but may still be read: the local, its register, and the
    /// number of parts.
    whole: Vec<(u32, Reg, usize)>,
}

impl Cells {
    /// Nobody needs the value in `r` any more.
    fn add_empty(&mut self, r: Reg, size: usize) {
        self.whole.retain(|w| w.1 != r);
        if self.empty.iter().all(|e| e.0 != r) {
            self.empty.push((r, size));
        }
    }

    fn add_whole(&mut self, local: u32, r: Reg, size: usize) {
        if self.whole.iter().all(|w| w.1 != r) {
            self.whole.push((local, r, size));
        }
    }

    /// The register of an empty cell with this size.
    fn take(&mut self, size: usize) -> Option<Reg> {
        let i = self.empty.iter().rposition(|e| e.1 == size)?;
        Some(self.empty.remove(i).0)
    }

    /// Forgets the registers from `top` on.
    fn release(&mut self, top: Reg) {
        self.empty.retain(|e| e.0 < top);
        self.whole.retain(|w| w.1 < top);
    }
}

/// A value to take apart once the whole pattern matches: what `Op::Unpack` needs, and the size.
struct Unpack {
    of: Reg,
    first: Reg,
    mask: u32,
    size: usize,
}

/// A place to go back to in `top` and `defined`.
#[derive(Clone, Copy)]
struct Mark(Reg, usize);

impl Compiler<'_> {
    // ---- Registers and code --------------------------------------------------------------------

    fn emit(&mut self, op: Op) -> usize {
        if let (true, Op::Return { value }) = (self.watched, op) {
            self.chunk.code.push(Op::Leave { value });
        }
        self.chunk.code.push(op);
        self.chunk.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.chunk.code.len() as u32
    }

    /// Makes `jumps` go to the next instruction.
    fn land(&mut self, jumps: Jumps) {
        let here = self.here();
        for j in jumps {
            *target(&mut self.chunk.code[j]).expect("only jumps are listed") = here;
        }
    }

    fn mark(&self) -> Mark {
        Mark(self.top, self.defined.len())
    }

    /// Frees the registers given out since `mark`.
    fn release(&mut self, mark: Mark) {
        self.top = mark.0;
        for local in self.defined.drain(mark.1..) {
            self.regs[local as usize] = None;
        }
        self.cells.release(mark.0);
    }

    fn temp(&mut self) -> Reg {
        self.top += 1;
        self.chunk.regs = self.chunk.regs.max(self.top);
        self.top - 1
    }

    /// The register of a local, which gets one if it has none yet.
    fn define(&mut self, local: u32) -> Reg {
        if let Some(r) = self.regs[local as usize] {
            return r;
        }
        let r = self.temp();
        self.regs[local as usize] = Some(r);
        self.defined.push(local);
        r
    }

    fn slot(&mut self, slot: u16) -> Reg {
        self.define(self.uses.home(slot))
    }

    fn constant(&mut self, v: Value) -> Src {
        self.chunk.consts.push(v);
        Src::constant(self.chunk.consts.len() - 1)
    }

    fn field(&mut self, name: &str) -> u32 {
        self.chunk.fields.push(FieldUse { name: Name::new(name), seen: Cell::new([0, 0]) });
        self.chunk.fields.len() as u32 - 1
    }

    fn test(&mut self, tag: &IrTypeTag) -> u32 {
        self.chunk.tests.push(Test::new(tag, &self.program.ctors));
        self.chunk.tests.len() as u32 - 1
    }

    // ---- Expressions ---------------------------------------------------------------------------

    /// An expression that is a value already.
    fn literal(&self, e: &IrExpr) -> Option<Value> {
        Some(match &e.kind {
            IrExprKind::Int(n) => Value::Int(*n),
            IrExprKind::Float(x) => Value::Float(*x),
            IrExprKind::Bool(b) => Value::Bool(*b),
            IrExprKind::String(s) => Value::string(s.as_str()),
            IrExprKind::Atom(a) => Value::Atom(Name::new(a)),
            IrExprKind::Unit => Value::Unit,
            IrExprKind::Builtin(b) => Value::Builtin(*b),
            IrExprKind::MakeCtor { ctor_id, args } if args.is_empty() => Value::Ctor0(self.program.tag(*ctor_id)),
            IrExprKind::CtorFn(id) => {
                let (tag, arity) = self.program.ctors[id.0 as usize];
                Value::CtorFn(tag, arity)
            }
            IrExprKind::Global(g) => function(self.program.functions[*g as usize]?),
            IrExprKind::MakeClosure { fn_id, captures } if captures.is_empty() => function(*fn_id),
            _ => return None,
        })
    }

    /// Where an instruction can read `e`. A local isn't read before the instruction runs.
    fn operand(&mut self, e: &IrExpr) -> Src {
        if let Some(v) = self.literal(e) {
            return self.constant(v);
        }
        match &e.kind {
            IrExprKind::Local(s) => {
                let r = self.slot(*s);
                if self.uses.is_last(e) { Src::take(r) } else { Src::copy(r) }
            }
            IrExprKind::Capture(i) => Src::capture(*i),
            IrExprKind::MakeCtor { .. } | IrExprKind::Tuple(_) => {
                let mark = self.mark();
                let to = self.temp();
                let s = self.make(e, to);
                if s != Src::take(to) {
                    self.release(mark);
                }
                s
            }
            _ => {
                let to = self.temp();
                self.expr(e, Out::Into(to));
                Src::take(to)
            }
        }
    }

    /// The values of `es` in registers in a row; the first of them.
    fn in_row<'e>(&mut self, es: impl IntoIterator<Item = &'e IrExpr>) -> Reg {
        let first = self.top;
        for e in es {
            let to = self.temp();
            self.expr(e, Out::Into(to));
        }
        first
    }

    fn move_to(&mut self, to: Reg, from: Src) {
        if from != Src::copy(to) && from != Src::take(to) {
            self.emit(Op::Move { to, from });
        }
    }

    /// A constructor or a tuple. It is a constant, or in `to`, or where it found an empty cell.
    fn make(&mut self, e: &IrExpr, to: Reg) -> Src {
        let mark = self.mark();
        let (tag, args) = match &e.kind {
            IrExprKind::MakeCtor { ctor_id, args } => (Some(self.program.tag(*ctor_id)), args),
            IrExprKind::Tuple(args) => (None, args),
            _ => unreachable!("only constructors and tuples are made here"),
        };
        if let Some((items, rest)) = long_list(e) {
            return self.long_list(items, rest, to);
        }
        let build = |fields: Vec<Value>| match tag {
            Some(tag) => Value::ctor(tag, fields.into_iter()),
            None => Value::tuple(fields.into_iter()),
        };
        let to = if let [_] | [_, _] = &args[..] {
            let srcs: Vec<Src> = args.iter().map(|a| self.operand(a)).collect();
            if srcs.iter().all(|s| s.kind() == Src::CONST) {
                let v = build(srcs.iter().map(|s| self.chunk.consts[s.index()].clone()).collect());
                self.release(mark);
                return self.constant(v);
            }
            let to = self.cells.take(args.len()).unwrap_or(to);
            let op = match (tag, &srcs[..]) {
                (Some(tag), [a]) => Op::Make1 { to, tag, a: *a },
                (Some(tag), [a, b]) if tag.0 <= u16::MAX as u32 => Op::Make2 { to, tag: tag.0 as u16, a: *a, b: *b },
                (None, [a, b]) => Op::Tuple2 { to, a: *a, b: *b },
                _ => {
                    // Rare, and the operands may be anywhere.
                    let first = self.top;
                    for s in srcs {
                        let to = self.temp();
                        self.emit(Op::Move { to, from: s });
                    }
                    self.make_row(tag, first, args.len(), to)
                }
            };
            self.emit(op);
            to
        } else if let Some(values) = args.iter().map(|a| self.literal(a)).collect() {
            return self.constant(build(values));
        } else {
            let first = self.in_row(args);
            let to = self.cells.take(args.len()).unwrap_or(to);
            let op = self.make_row(tag, first, args.len(), to);
            self.emit(op);
            to
        };
        self.release(mark);
        Src::take(to)
    }

    /// Before a branch starts, frees the parts of the matched values that it doesn't read. What
    /// is inside them may have no other owner then, so it can be reused too.
    fn reclaim(&mut self, branch: &IrExpr) {
        if matches!(branch.kind, IrExprKind::Local(_)) || self.literal(branch).is_some() {
            return;
        }
        for (local, of, size) in self.cells.whole.clone() {
            if self.uses.is_dead(branch, local) {
                self.unpack(Unpack { of, first: 0, mask: 0, size });
            }
        }
    }

    fn unpack(&mut self, Unpack { of, first, mask, size }: Unpack) {
        self.emit(Op::Unpack { of, first, mask, size: size.try_into().unwrap_or(u8::MAX) });
        self.cells.add_empty(of, size);
    }

    fn make_row(&self, tag: Option<Tag>, first: Reg, count: usize, to: Reg) -> Op {
        match tag {
            Some(tag) => Op::Make { to, tag, first, count: count as u16 },
            None => Op::Tuple { to, first, count: count as u32 },
        }
    }

    fn long_list(&mut self, items: Vec<&IrExpr>, rest: &IrExpr, to: Reg) -> Src {
        let mark = self.mark();
        let values: Option<Vec<Value>> = items.iter().map(|x| self.literal(x)).collect();
        if let (Some(values), Some(rest)) = (values, self.literal(rest)) {
            return self.constant(crate::value::list(values, rest));
        }
        let list = self.temp();
        self.emit(Op::ListStart { list });
        for x in items {
            let mark = self.mark();
            let item = self.operand(x);
            self.emit(Op::ListPush { list, item });
            self.release(mark);
        }
        let tail = self.operand(rest);
        self.emit(Op::ListEnd { to, list, tail });
        self.release(mark);
        Src::take(to)
    }

    fn expr(&mut self, e: &IrExpr, out: Out) {
        let mark = self.mark();
        match (&e.kind, out) {
            (IrExprKind::If { cond, then_branch, else_branch }, _) => {
                let mut to_else = Vec::new();
                self.branch(cond, false, &mut to_else);
                let before = self.cells.clone();
                self.reclaim(then_branch);
                self.expr(then_branch, out);
                let to_end = self.jump_over(out);
                self.land(to_else);
                self.cells = before.clone();
                self.reclaim(else_branch);
                self.expr(else_branch, out);
                self.cells = before;
                self.land(to_end);
            }
            // Every call that a watched function makes has to end.
            (IrExprKind::Attempt { slow, .. }, _) if self.watched => self.expr(slow, out),
            (IrExprKind::Attempt { fast, slow }, _) => {
                let IrExprKind::Call { callee, args, .. } = &fast.kind else { unreachable!("`fast` is a call") };
                let IrExprKind::Global(g) = callee.kind else { unreachable!("of a function at the top") };
                let FnId(id) = self.program.functions[g as usize].expect("of a function at the top");
                let before = self.cells.clone();
                let first = self.in_row(args);
                let failed = self.emit(Op::TryFn { id, first, failed: 0 });
                match out {
                    Out::Into(to) => self.move_to(to, Src::take(first)),
                    Out::Return => {
                        self.emit(Op::Return { value: Src::take(first) });
                    }
                }
                let to_end = self.jump_over(out);
                self.land(vec![failed]);
                self.release(mark);
                self.cells = before.clone();
                self.expr(slow, out);
                self.cells = before;
                self.land(to_end);
            }
            (IrExprKind::Case { branches, pass_through, .. }, _) => self.case(e, branches, *pass_through, out),
            (IrExprKind::Block { id, stmts, result }, _) => {
                self.exits.push((*id, out, Vec::new()));
                for s in stmts {
                    match s {
                        IrStmt::StoreLocal { slot, value } => self.store(*slot, value),
                        IrStmt::Expr(e) => self.discard(e),
                    }
                }
                self.expr(result, out);
                let (_, _, jumps) = self.exits.pop().expect("pushed above");
                self.land(jumps);
            }
            (IrExprKind::EarlyReturn { target, value }, _) => {
                // Without its block, it returns from the function.
                let block = target.and_then(|t| self.exits.iter().rposition(|(id, ..)| *id == t));
                let out = block.map_or(Out::Return, |b| self.exits[b].1);
                self.expr(value, out);
                let jump = self.jump_over(out);
                if let Some(b) = block {
                    self.exits[b].2.extend(jump);
                }
            }
            (IrExprKind::Call { callee, args, is_tail }, _) => self.call(callee, args, *is_tail, out),
            (_, Out::Return) => {
                let value = self.operand(e);
                self.emit(Op::Return { value });
            }
            (_, Out::Into(to)) => self.simple(e, to),
        }
        self.release(mark);
    }

    /// The end of a branch: jumps over the others, unless it has returned.
    fn jump_over(&mut self, out: Out) -> Jumps {
        match out {
            Out::Into(_) => vec![self.emit(Op::Jump { at: 0 })],
            Out::Return => Vec::new(),
        }
    }

    fn store(&mut self, slot: u16, value: &IrExpr) {
        if let IrExprKind::MakeClosure { fn_id, captures } = &value.kind {
            if captures.is_empty() {
                self.known[self.uses.home(slot) as usize] = Some(*fn_id);
            }
        }
        let to = self.slot(slot);
        self.expr(value, Out::Into(to));
    }

    fn discard(&mut self, e: &IrExpr) {
        if self.literal(e).is_none() {
            let mark = self.mark();
            let to = self.temp();
            self.expr(e, Out::Into(to));
            self.release(mark);
        }
    }

    /// The expressions that don't decide where to go next.
    fn simple(&mut self, e: &IrExpr, to: Reg) {
        match &e.kind {
            IrExprKind::Sibling(id) => {
                self.emit(Op::Sibling { to, id: id.0 });
            }
            IrExprKind::Global(slot) if self.program.functions[*slot as usize].is_none() => {
                self.emit(Op::Global { to, slot: *slot as u32 });
            }
            IrExprKind::MakeClosure { fn_id, captures } if !captures.is_empty() => {
                let first = self.top;
                for (i, c) in captures.iter().enumerate() {
                    let at = self.temp();
                    match c {
                        CaptureSource::Local(s) => {
                            let r = self.slot(*s);
                            let from = if self.uses.is_last_capture(e, i) { Src::take(r) } else { Src::copy(r) };
                            self.emit(Op::Move { to: at, from });
                        }
                        CaptureSource::Capture(i) => {
                            self.emit(Op::Move { to: at, from: Src::capture(*i) });
                        }
                        CaptureSource::Sibling(id) => {
                            self.emit(Op::Sibling { to: at, id: id.0 });
                        }
                    }
                }
                self.emit(Op::Closure { to, id: fn_id.0, first, count: captures.len() as u16 });
            }
            IrExprKind::MakeCtor { .. } | IrExprKind::Tuple(_) => {
                let from = self.make(e, to);
                self.move_to(to, from);
            }
            IrExprKind::ConcatAll(parts) => {
                let first = self.in_row(parts);
                self.emit(Op::ConcatAll { to, first, count: parts.len() as u32 });
            }
            IrExprKind::Range { inclusive, start, end } => {
                let (start, end) = (self.operand(start), self.operand(end));
                self.emit(Op::Range { to, start, end, inclusive: *inclusive });
            }
            IrExprKind::For { pat, source, body } => self.for_loop(e, pat, source, body, to),
            IrExprKind::Loop { slot, init, body } => {
                let state = self.slot(*slot);
                self.expr(init, Out::Into(state));
                // A round doesn't know which cells the one before it has used.
                self.cells = Cells::default();
                let start = self.here();
                let mark = self.mark();
                self.expr(body, Out::Into(state));
                self.release(mark);
                self.emit(Op::Jump { at: start });
                self.cells = Cells::default();
            }
            IrExprKind::TupleGet { tuple, index } => {
                let tuple = self.operand(tuple);
                self.emit(Op::TupleGet { to, tuple, index: *index as u32 });
            }
            IrExprKind::MakeModule(fields) => {
                let first = self.in_row(fields.iter().map(|f| &f.value));
                let any = fields.iter().any(|f| f.if_present);
                self.chunk.modules.push(ModuleSpec {
                    shape: Rc::new(Shape::new(fields.iter().map(|f| Name::new(&f.name)).collect())),
                    if_present: if any { fields.iter().map(|f| f.if_present).collect() } else { Vec::new() },
                });
                let spec = self.chunk.modules.len() as u32 - 1;
                // `{ ..p; x = … }` can be built in `p` if this is the last time that `p` is read.
                let old = fields.iter().find_map(|f| match &f.value.kind {
                    IrExprKind::GetField { module, .. } if self.uses.is_last(module) => match module.kind {
                        IrExprKind::Local(s) => Some(self.slot(s)),
                        _ => None,
                    },
                    _ => None,
                });
                let cell = old.unwrap_or(to);
                self.emit(Op::Module { to: cell, spec, first });
                self.move_to(to, Src::take(cell));
            }
            IrExprKind::GetField { module, name } => {
                let module = self.operand(module);
                let field = self.field(name);
                self.emit(Op::GetField { to, module, field });
            }
            IrExprKind::Unary { op, expr } => {
                let a = self.operand(expr);
                self.emit(match op {
                    IrUnaryOp::Neg => Op::Neg { to, a },
                    IrUnaryOp::Not => Op::Not { to, a },
                });
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                let (a, b) = (self.operand(lhs), self.operand(rhs));
                self.emit(match op {
                    IrBinOp::Add => Op::Add { to, a, b },
                    IrBinOp::Sub => Op::Sub { to, a, b },
                    IrBinOp::Mul => Op::Mul { to, a, b },
                    IrBinOp::Div => Op::Div { to, a, b },
                    IrBinOp::Rem => Op::Rem { to, a, b },
                    IrBinOp::Bits(op) => Op::Bits { op: *op, to, a, b },
                    IrBinOp::Concat => Op::Concat { to, a, b },
                    _ => Op::Compare { cmp: comparison(*op).expect("the others are above"), to, a, b },
                });
            }
            IrExprKind::Todo(None) => {
                self.emit(Op::Todo);
            }
            IrExprKind::Todo(Some(text)) => {
                let text = self.operand(text);
                self.emit(Op::TodoText { text });
            }
            // Literals, locals and captures.
            _ => {
                let from = self.operand(e);
                self.move_to(to, from);
            }
        }
    }

    fn call(&mut self, callee: &IrExpr, args: &[IrExpr], is_tail: bool, out: Out) {
        // A call that isn't a tail call but whose value is returned needs a place for it.
        let to = match out {
            Out::Into(to) => to,
            Out::Return => self.temp(),
        };
        let count = args.len() as u16;
        let takes_them = |id: &FnId| self.program.arities[id.0 as usize] == count;
        let known = match &callee.kind {
            IrExprKind::Global(g) => self.program.functions[*g as usize],
            IrExprKind::MakeClosure { fn_id, captures } if captures.is_empty() => Some(*fn_id),
            IrExprKind::Local(s) => self.known[self.uses.home(*s) as usize],
            _ => None,
        };
        let mut returned = is_tail;
        if let Some(FnId(id)) = known.filter(takes_them) {
            let first = self.in_row(args);
            self.emit(if is_tail { Op::TailFn { id, first } } else { Op::CallFn { to, id, first } });
        } else if let IrExprKind::Sibling(FnId(id)) = callee.kind && takes_them(&FnId(id)) {
            let first = self.in_row(args);
            self.emit(if is_tail { Op::TailSibling { id, first } } else { Op::CallSibling { to, id, first } });
        } else if let (IrExprKind::Builtin(builtin), [arg]) = (&callee.kind, args) {
            let arg = self.operand(arg);
            self.emit(Op::CallBuiltin { to, builtin: *builtin, arg });
            returned = false;
        } else {
            let callee = self.operand(callee);
            let first = self.in_row(args);
            // What isn't a function of the program wouldn't say what it gives.
            let is_tail = is_tail && !self.watched;
            returned = is_tail;
            self.emit(if is_tail { Op::TailCall { callee, first, count } } else { Op::Call { to, callee, first, count } });
        }
        if matches!(out, Out::Return) && !returned {
            self.emit(Op::Return { value: Src::take(to) });
        }
    }

    fn for_loop(&mut self, e: &IrExpr, pat: &IrPat, source: &IrExpr, body: &IrExpr, to: Reg) {
        let iter = self.temp();
        let mark = self.mark();
        let source = self.operand(source);
        self.emit(Op::IterInit { to: iter, source });
        self.release(mark);

        let element = self.define(self.uses.scrutinees(e)[0]);
        let start = self.here();
        let next = self.emit(Op::IterNext { iter, to: element, at: 0 });
        let mut fails = Vec::new();
        self.pattern(pat, element, &mut fails);
        if !fails.is_empty() {
            let matched = vec![self.emit(Op::Jump { at: 0 })];
            self.land(fails);
            self.emit(Op::MatchFail);
            self.land(matched);
        }
        self.discard(body);
        self.emit(Op::Jump { at: start });
        self.land(vec![next]);
        let unit = self.constant(Value::Unit);
        self.move_to(to, unit);
    }

    // ---- Conditions ----------------------------------------------------------------------------

    /// Jumps if the condition `e` is `when`, and goes on if it isn't.
    fn branch(&mut self, e: &IrExpr, when: bool, jumps: &mut Jumps) {
        let mark = self.mark();
        match &e.kind {
            IrExprKind::Bool(b) => {
                if *b == when {
                    jumps.push(self.emit(Op::Jump { at: 0 }));
                }
            }
            IrExprKind::Unary { op: IrUnaryOp::Not, expr } => match &expr.kind {
                // What is inside has its own errors if it isn't a Bool.
                k if gives_bool(k) => self.branch(expr, !when, jumps),
                _ => {
                    let value = self.operand(expr);
                    jumps.push(self.emit(Op::JumpBool { value, when: !when, not: true, at: 0 }));
                }
            },
            IrExprKind::If { cond, then_branch, else_branch } => {
                // `a and b` is `if a then b else False`, and `a or b` is `if a then True else b`.
                let (other, rest, first) = match (&then_branch.kind, &else_branch.kind) {
                    (_, IrExprKind::Bool(b)) => (*b, then_branch, false),
                    (IrExprKind::Bool(b), _) => (*b, else_branch, true),
                    _ => {
                        let mut to_else = Vec::new();
                        self.branch(cond, false, &mut to_else);
                        self.branch(then_branch, when, jumps);
                        let to_end = vec![self.emit(Op::Jump { at: 0 })];
                        self.land(to_else);
                        self.branch(else_branch, when, jumps);
                        self.land(to_end);
                        return self.release(mark);
                    }
                };
                // If `cond` is `first`, the answer is `other`.
                if other == when {
                    self.branch(cond, first, jumps);
                    self.branch(rest, when, jumps);
                } else {
                    let mut to_end = Vec::new();
                    self.branch(cond, first, &mut to_end);
                    self.branch(rest, when, jumps);
                    self.land(to_end);
                }
            }
            IrExprKind::Binary { op, lhs, rhs } if comparison(*op).is_some() => {
                let cmp = comparison(*op).expect("checked above");
                let (a, b) = (self.operand(lhs), self.operand(rhs));
                jumps.push(self.emit(Op::JumpCompare { cmp, when, a, b, at: 0 }));
            }
            _ => {
                let value = self.operand(e);
                jumps.push(self.emit(Op::JumpBool { value, when, not: false, at: 0 }));
            }
        }
        self.release(mark);
    }

    // ---- Patterns ------------------------------------------------------------------------------

    fn case(&mut self, e: &IrExpr, branches: &[IrBranch], pass_through: bool, out: Out) {
        let IrExprKind::Case { scrutinee, .. } = &e.kind else { unreachable!("called with a `case`") };
        let parts = split_scrutinee(scrutinee, branches.iter().map(|b| &b.pat), pass_through);
        let split = parts.is_some();
        let parts: Vec<&IrExpr> = parts.map_or(vec![&**scrutinee], |xs| xs.iter().collect());
        let homes = self.uses.scrutinees(e).to_vec();
        let mut regs = Vec::with_capacity(parts.len());
        for (x, &home) in parts.iter().zip(&homes) {
            let r = self.define(home);
            if !matches!(x.kind, IrExprKind::Local(_)) {
                self.expr(x, Out::Into(r));
            }
            regs.push(r);
        }

        let table = self.table(branches, split);
        if let Some(t) = &table {
            self.emit(Op::Switch { value: regs[0], table: t.index });
        }
        let mut ends = Vec::new();
        let mut may_fail = true;
        let before = self.cells.clone();
        for (i, b) in branches.iter().enumerate() {
            self.cells = before.clone();
            if let Some(t) = &table {
                t.land(&mut self.chunk, i);
            }
            let mark = self.mark();
            let mut fails = Vec::new();
            let columns = columns(&b.pat, split);
            // The parts of the scrutinee that nobody reads once the pattern matches.
            let free: Vec<bool> = columns
                .iter()
                .zip(&homes)
                .map(|(p, home)| {
                    let once = homes.iter().filter(|h| *h == home).count() == 1;
                    once && b.guard.is_none() && parts_of(p) > 0 && can_take_apart(p) && self.uses.is_dead(&b.body, *home)
                })
                .collect();
            if free.contains(&true) {
                let (mut defaults, mut unpack) = (Vec::new(), Vec::new());
                for ((p, value), free) in columns.iter().zip(&regs).zip(&free) {
                    if *free {
                        self.take_apart(p, *value, &mut unpack, &mut fails);
                    } else {
                        self.tests(p, *value, &mut defaults, &mut fails);
                    }
                }
                self.defaults(&mut defaults);
                unpack.into_iter().for_each(|u| self.unpack(u));
            } else if split {
                self.parts(&b.pat, &regs, &mut fails);
            } else {
                self.pattern(&b.pat, regs[0], &mut fails);
            }
            if let Some(g) = &b.guard {
                self.branch(g, false, &mut fails);
            }
            for (i, p) in columns.iter().enumerate() {
                if parts_of(p) > 0 && !free[i] {
                    self.cells.add_whole(homes[i], regs[i], parts_of(p));
                }
            }
            self.reclaim(&b.body);
            self.expr(&b.body, out);
            may_fail = !fails.is_empty();
            if may_fail || table.is_some() || i + 1 < branches.len() {
                ends.extend(self.jump_over(out));
            }
            self.land(fails);
            self.release(mark);
        }
        self.cells = before;
        if let Some(t) = &table {
            t.land(&mut self.chunk, branches.len());
        }
        if may_fail || table.is_some() {
            if pass_through {
                let is_local = matches!(scrutinee.kind, IrExprKind::Local(_));
                let value = if is_local { Src::copy(regs[0]) } else { Src::take(regs[0]) };
                match out {
                    Out::Into(to) => self.move_to(to, value),
                    Out::Return => {
                        self.emit(Op::Return { value });
                    }
                }
            } else {
                self.emit(Op::MatchFail);
            }
        }
        self.land(ends);
    }

    /// A table of where to go for each constructor, if several branches start with one.
    fn table(&mut self, branches: &[IrBranch], split: bool) -> Option<Switch> {
        const MOST: u32 = 256;
        let first_part = |p| if split { first_of_tuple(p) } else { Some(p) };
        let heads: Vec<Option<Vec<u32>>> = branches
            .iter()
            .map(|b| {
                let mut tags = Vec::new();
                self.heads(&b.pat, split, &mut tags).then_some(tags)
            })
            .collect();
        if heads.iter().flatten().count() < 3 {
            return None;
        }
        let tags = || heads.iter().flatten().flatten().copied();
        let (first, last) = (tags().min()?, tags().max()?);
        if last - first >= MOST {
            return None;
        }
        // For each constructor, the first branch that may match.
        let branch = |tag: Option<u32>| {
            let may = |h: &Option<Vec<u32>>| h.as_ref().is_none_or(|tags| tag.is_some_and(|t| tags.contains(&t)));
            heads.iter().position(may).unwrap_or(heads.len())
        };
        let to: Vec<usize> = (first..=last).map(|t| branch(Some(t))).chain([branch(None)]).collect();
        // The first instruction of such a branch tests for the constructor, which is known by then.
        let skips = branches.iter().map(|b| first_part(&b.pat).is_some_and(starts_with_ctor)).collect();
        self.chunk.tables.push(Table { first, at: vec![0; to.len() - 1], other: 0 });
        Some(Switch { index: self.chunk.tables.len() as u32 - 1, to, skips })
    }

    /// Finds the constructors that a value needs for `p` to match; `false` if it can have others.
    fn heads(&self, p: &IrPat, split: bool, tags: &mut Vec<u32>) -> bool {
        match p {
            IrPat::Or(ps) => !ps.is_empty() && ps.iter().all(|p| self.heads(p, split, tags)),
            IrPat::Tuple(ps) if split => ps.first().is_some_and(|p| self.heads(p, false, tags)),
            _ if split => false,
            IrPat::Ctor { ctor_id, .. } => {
                tags.push(self.program.tag(*ctor_id).0);
                true
            }
            IrPat::As { pat, .. } => self.heads(pat, false, tags),
            _ => false,
        }
    }

    /// Jumps to one of `fails` if the value in `value` doesn't match.
    fn pattern(&mut self, p: &IrPat, value: Reg, fails: &mut Jumps) {
        let mut defaults = Vec::new();
        self.tests(p, value, &mut defaults, fails);
        self.defaults(&mut defaults);
    }

    /// The same for a tuple whose parts are in `values`.
    fn parts(&mut self, p: &IrPat, values: &[Reg], fails: &mut Jumps) {
        match p {
            IrPat::Tuple(ps) => {
                let mut defaults = Vec::new();
                for (p, v) in ps.iter().zip(values) {
                    self.tests(p, *v, &mut defaults, fails);
                }
                self.defaults(&mut defaults);
            }
            IrPat::Or(ps) => self.either(ps, fails, &mut |c, p, fails| c.parts(p, values, fails)),
            _ => {}
        }
    }

    /// Jumps to one of `fails` if none of `ps` matches.
    fn either(&mut self, ps: &[IrPat], fails: &mut Jumps, test: &mut dyn FnMut(&mut Self, &IrPat, &mut Jumps)) {
        // What they bind has to stay in its place whichever of them matches.
        for p in ps {
            self.define_all(p);
        }
        let Some((last, others)) = ps.split_last() else { return };
        let mut matched = Vec::new();
        for p in others {
            let mark = self.mark();
            let mut next = Vec::new();
            test(self, p, &mut next);
            matched.push(self.emit(Op::Jump { at: 0 }));
            self.land(next);
            self.release(mark);
        }
        let mark = self.mark();
        test(self, last, fails);
        self.release(mark);
        self.land(matched);
    }

    fn define_all(&mut self, p: &IrPat) {
        match p {
            IrPat::Bind(s) => {
                self.slot(*s);
            }
            IrPat::As { pat, slot } => {
                self.slot(*slot);
                self.define_all(pat);
            }
            IrPat::Tuple(ps) | IrPat::Ctor { args: ps, .. } | IrPat::Or(ps) => ps.iter().for_each(|p| self.define_all(p)),
            IrPat::TypeTest { pat, .. } => self.define_all(pat),
            IrPat::Module(fields) => {
                for f in fields {
                    self.slot(f.slot);
                }
            }
            _ => {}
        }
    }

    /// Evaluates the defaults of the fields that are absent. They can do anything, so they wait
    /// until nothing else can make the pattern fail.
    fn defaults(&mut self, defaults: &mut Vec<PendingDefault<'_>>) {
        for (value, f, default) in defaults.drain(..) {
            let field = self.field(&f.name);
            let present = vec![self.emit(Op::JumpField { value, field, has: true, at: 0 })];
            let to = self.slot(f.slot);
            self.expr(default, Out::Into(to));
            self.land(present);
        }
    }

    /// Tests a value and binds what doesn't need a default.
    fn tests<'a>(&mut self, p: &'a IrPat, value: Reg, defaults: &mut Vec<PendingDefault<'a>>, fails: &mut Jumps) {
        let literal = match p {
            IrPat::Int(n) => Value::Int(*n),
            IrPat::Float(x) => Value::Float(*x),
            IrPat::Bool(b) => Value::Bool(*b),
            IrPat::String(s) => Value::string(s.as_str()),
            IrPat::Atom(a) => Value::Atom(Name::new(a)),
            IrPat::Unit => Value::Unit,

            IrPat::Wild => return,
            IrPat::Bind(slot) => {
                let to = self.slot(*slot);
                return self.move_to(to, Src::copy(value));
            }
            IrPat::As { pat, slot } => {
                self.tests(pat, value, defaults, fails);
                let to = self.slot(*slot);
                return self.move_to(to, Src::copy(value));
            }
            IrPat::Tuple(ps) => {
                fails.push(self.emit(Op::JumpNotTuple { value, len: ps.len() as u32, at: 0 }));
                return self.inside(ps, value, defaults, fails);
            }
            IrPat::Ctor { ctor_id, args } => {
                fails.push(self.emit(Op::JumpNotCtor { value, tag: self.program.tag(*ctor_id), at: 0 }));
                return self.inside(args, value, defaults, fails);
            }
            IrPat::TypeTest { pat, tag } => {
                self.type_test(tag, value, fails);
                return self.tests(pat, value, defaults, fails);
            }
            IrPat::Range { inclusive, start, end } => {
                // The bounds may use a name with a default.
                self.defaults(defaults);
                let mark = self.mark();
                let first = self.in_row([&**start, &**end]);
                fails.push(self.emit(Op::JumpNotInRange { value, first, inclusive: *inclusive, at: 0 }));
                return self.release(mark);
            }
            IrPat::Module(fields) => {
                fails.push(self.emit(Op::JumpNotModule { value, at: 0 }));
                for f in fields {
                    self.module_field(f, value, defaults, fails);
                }
                return;
            }
            IrPat::Or(ps) => return self.either(ps, fails, &mut |c, p, fails| c.pattern(p, value, fails)),
        };
        let b = self.constant(literal);
        fails.push(self.emit(Op::JumpCompare { cmp: Cmp::Eq, when: false, a: Src::copy(value), b, at: 0 }));
    }

    /// The parts of a tuple or a constructor.
    fn inside<'a>(&mut self, ps: &'a [IrPat], of: Reg, defaults: &mut Vec<PendingDefault<'a>>, fails: &mut Jumps) {
        for (i, p) in ps.iter().enumerate() {
            if !matches!(p, IrPat::Wild) {
                let to = match binder(p) {
                    Some(s) => self.slot(s),
                    None => self.temp(),
                };
                self.emit(Op::Part { to, of, index: i as u32 });
                self.tests(p, to, defaults, fails);
            }
        }
    }

    fn type_test(&mut self, tag: &IrTypeTag, value: Reg, fails: &mut Jumps) {
        if *tag != IrTypeTag::Any {
            let test = self.test(tag);
            fails.push(self.emit(Op::JumpNotType { value, test, at: 0 }));
        }
    }

    /// Tests a value that nobody reads later. Its parts move out once everything has matched,
    /// because the next branch needs them if something doesn't.
    fn take_apart(&mut self, p: &IrPat, value: Reg, unpack: &mut Vec<Unpack>, fails: &mut Jumps) {
        let (test, parts) = match p {
            IrPat::Wild | IrPat::Bind(_) => return,
            IrPat::TypeTest { pat, tag } => {
                self.type_test(tag, value, fails);
                return self.take_apart(pat, value, unpack, fails);
            }
            IrPat::Tuple(ps) => (Op::JumpNotTuple { value, len: ps.len() as u32, at: 0 }, ps),
            IrPat::Ctor { ctor_id, args } => (Op::JumpNotCtor { value, tag: self.program.tag(*ctor_id), at: 0 }, args),
            _ => return self.tests(p, value, &mut Vec::new(), fails),
        };
        fails.push(self.emit(test));
        if parts.is_empty() {
            return;
        }
        let first = self.top;
        let mut mask = 0;
        for (i, p) in parts.iter().enumerate() {
            let at = self.temp();
            let binder = binder(p);
            if let Some(s) = binder {
                let local = self.uses.home(s);
                self.regs[local as usize] = Some(at);
                self.defined.push(local);
            }
            if binder.is_some() || parts_of(p) > 0 {
                mask |= 1 << i;
            }
        }
        // Before the ones inside it: they only have one owner once they have moved out.
        unpack.push(Unpack { of: value, first, mask, size: parts.len() });
        for (i, p) in parts.iter().enumerate() {
            if !matches!(p, IrPat::Wild | IrPat::Bind(_)) {
                let to = first + i as u32;
                self.emit(Op::Part { to, of: value, index: i as u32 });
                self.take_apart(p, to, unpack, fails);
            }
        }
    }

    fn module_field<'a>(
        &mut self,
        f: &'a IrPatField,
        value: Reg,
        defaults: &mut Vec<PendingDefault<'a>>,
        fails: &mut Jumps,
    ) {
        let field = self.field(&f.name);
        let absent = self.emit(Op::JumpField { value, field, has: false, at: 0 });
        let to = self.slot(f.slot);
        self.emit(Op::GetField { to, module: Src::copy(value), field });
        if let Some(tag) = &f.tag {
            let test = self.test(tag);
            fails.push(self.emit(Op::JumpNotType { value: to, test, at: 0 }));
        }
        match &f.kind {
            IrPatFieldKind::Required => fails.push(absent),
            IrPatFieldKind::Default(default) => {
                self.land(vec![absent]);
                defaults.push((value, f, default));
            }
            IrPatFieldKind::Optional => {
                self.emit(Op::Make1 { to, tag: self.program.tag(CTOR_SOME), a: Src::take(to) });
                let done = vec![self.emit(Op::Jump { at: 0 })];
                self.land(vec![absent]);
                let none = self.constant(Value::Ctor0(self.program.tag(CTOR_NONE)));
                self.emit(Op::Move { to, from: none });
                self.land(done);
            }
        }
    }
}

/// The pattern for each part of the scrutinee; none if there isn't one for each.
fn columns(p: &IrPat, split: bool) -> Vec<&IrPat> {
    match p {
        IrPat::Tuple(ps) if split => ps.iter().collect(),
        _ if split => Vec::new(),
        _ => vec![p],
    }
}

/// How many parts a value has if `p` matches it; 0 if the pattern doesn't say.
fn parts_of(p: &IrPat) -> usize {
    match p {
        IrPat::Tuple(ps) | IrPat::Ctor { args: ps, .. } => ps.len(),
        IrPat::As { pat, .. } | IrPat::TypeTest { pat, .. } => parts_of(pat),
        _ => 0,
    }
}

/// Whether `take_apart` knows this pattern and the ones inside it.
fn can_take_apart(p: &IrPat) -> bool {
    use IrPat::*;
    match p {
        // `Op::Unpack` has a bit for each part.
        Tuple(ps) | Ctor { args: ps, .. } => ps.len() <= 32 && ps.iter().all(can_take_apart),
        Wild | Bind(_) | Int(_) | Float(_) | Bool(_) | String(_) | Atom(_) | Unit => true,
        TypeTest { pat, .. } => can_take_apart(pat),
        As { .. } | Range { .. } | Module(_) | Or(_) => false,
    }
}

/// A table that is being filled.
struct Switch {
    index: u32,
    /// The branch for each entry, and for the values that have none.
    to: Vec<usize>,
    /// Whether the first instruction of each branch only tests for the constructor.
    skips: Vec<bool>,
}

impl Switch {
    /// Makes the entries for a branch go to the next instruction.
    fn land(&self, chunk: &mut Chunk, branch: usize) {
        let here = chunk.code.len() as u32;
        let table = &mut chunk.tables[self.index as usize];
        let skip = self.skips.get(branch).copied().unwrap_or(false);
        for (at, b) in table.at.iter_mut().zip(&self.to) {
            if *b == branch {
                *at = here + skip as u32;
            }
        }
        if self.to.last() == Some(&branch) {
            table.other = here;
        }
    }
}

fn first_of_tuple(p: &IrPat) -> Option<&IrPat> {
    match p {
        IrPat::Tuple(ps) => ps.first(),
        _ => None,
    }
}

fn starts_with_ctor(p: &IrPat) -> bool {
    match p {
        IrPat::Ctor { .. } => true,
        IrPat::As { pat, .. } => starts_with_ctor(pat),
        _ => false,
    }
}

fn comparison(op: IrBinOp) -> Option<Cmp> {
    Some(match op {
        IrBinOp::Eq => Cmp::Eq,
        IrBinOp::Ne => Cmp::Ne,
        IrBinOp::Lt => Cmp::Lt,
        IrBinOp::Le => Cmp::Le,
        IrBinOp::Gt => Cmp::Gt,
        IrBinOp::Ge => Cmp::Ge,
        _ => return None,
    })
}

/// Whether an expression can only be a Bool, if it is anything.
fn gives_bool(e: &IrExprKind) -> bool {
    match e {
        IrExprKind::Bool(_) | IrExprKind::Unary { op: IrUnaryOp::Not, .. } => true,
        IrExprKind::Binary { op, .. } => comparison(*op).is_some(),
        IrExprKind::If { then_branch, else_branch, .. } => gives_bool(&then_branch.kind) && gives_bool(&else_branch.kind),
        _ => false,
    }
}
