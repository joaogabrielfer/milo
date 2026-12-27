//! Runs bytecode.

use crate::cells::{self, row, set};
use crate::code::{Chunk, Cmp, FieldUse, ModuleSpec, Op, Src};
use crate::compile::{compile, compile_with, function, Program};
use crate::value::{last, list, write_quoted, Captures, ClosureObj, Fields, Internal, ManyFields, ModuleObj, Name, RangeObj, Shape, Tag, Value, CONS, NIL};
use crate::library;
use crate::watch::{Call, Watch};
use crate::{RuntimeError, RuntimeIo};
use milo_ir::{BuiltinId, CtorId, FnId, IrExpr, IrProgram, CTOR_BROKEN_PIPE, CTOR_ERR, CTOR_NONE, CTOR_OTHER, CTOR_SOME};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::mem::take;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) type Result<T> = std::result::Result<T, RuntimeError>;

#[derive(Debug)]
pub struct Vm {
    program: Program,
    /// The functions by id, and then the top-level values.
    chunks: Vec<Chunk>,
    globals: Vec<Value>,
    global_names: Vec<String>,
    /// Which globals have a value yet. Only checked until initialization ends.
    global_ready: Vec<bool>,
    initialized: bool,
    /// The top-level values in evaluation order, with the chunk that computes each.
    value_inits: Vec<(u16, usize)>,
    main_fn: Option<FnId>,
    max_frame_depth: usize,
    /// Whether a `TryFn` has failed. What went wrong is found by going the slow way, and the ones
    /// in there would only try again: each inside of another, that would double the work.
    failed: Cell<bool>,
    /// What the watched functions did, if there are any.
    watch: RefCell<Watch>,
}

/// A function that waits for the one it called.
struct Frame {
    chunk: u32,
    ip: u32,
    /// Where its registers start.
    base: usize,
    /// The register for the result.
    to: u32,
    captures: Captures,
}

/// How many calls can wait for the one that they made, and how many registers they can use
/// together. Without a limit, a recursion that never ends would use all the memory of the
/// machine. This is up to about 1 GB; a tail call doesn't wait, so loops have no limit.
pub const MOST_CALLS: usize = 1_000_000;
const MOST_REGISTERS: usize = 1 << 26;

#[cold]
pub fn too_deep<T>(calls: usize) -> Result<T> {
    fail(format!("stack overflow: {calls} calls are waiting for another one to return"))
}

#[cold]
pub fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(RuntimeError { message: message.into() })
}

impl Vm {
    pub fn compile(program: &IrProgram) -> Self {
        Self::watching(program, |_| false)
    }

    /// `compile`, for a machine that keeps some of the calls of the `watched` functions. All
    /// functions that a watched one calls have to be watched too.
    pub fn watching(program: &IrProgram, watched: impl Fn(FnId) -> bool) -> Self {
        let info = Program::new(program);
        let mut chunks = Vec::with_capacity(program.functions.len() + program.init_order.len());
        chunks.extend(program.functions.iter().map(|f| compile_with(&info, &f.name, f.arity, &f.body, watched(f.id))));
        let mut value_inits = Vec::with_capacity(program.init_order.len());
        for &slot in &program.init_order {
            let g = &program.globals[slot as usize];
            let init = g.init.as_ref().expect("only values are listed in `init_order`");
            value_inits.push((slot, chunks.len()));
            chunks.push(compile(&info, &g.name, 0, init));
        }

        // Functions are ready from the start: a value may call one defined further down.
        let mut globals = vec![Value::Unit; program.globals.len()];
        let mut global_ready = vec![false; program.globals.len()];
        for g in &program.globals {
            if let Some(id) = g.fn_id {
                globals[g.slot as usize] = function(id);
                global_ready[g.slot as usize] = true;
            }
        }
        Self {
            program: info,
            chunks,
            globals,
            global_names: program.globals.iter().map(|g| g.name.clone()).collect(),
            global_ready,
            initialized: false,
            value_inits,
            main_fn: program.main_fn,
            max_frame_depth: 0,
            failed: Cell::new(false),
            watch: RefCell::new(Watch::new(program.functions.len())),
        }
    }

    /// Maximum call-frame depth reached during execution (verifies constant-stack tail calls!).
    pub fn max_frame_depth(&self) -> usize {
        self.max_frame_depth
    }

    pub fn initialize(&mut self, io: &mut dyn RuntimeIo) -> Result<()> {
        for (slot, chunk) in self.value_inits.clone() {
            self.globals[slot as usize] = self.call(chunk, Vec::new(), io)?;
            self.global_ready[slot as usize] = true;
        }
        self.initialized = true;
        Ok(())
    }

    pub fn run_main(&mut self, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.initialize(io)?;
        let Some(main) = self.main_fn else {
            return Ok(Value::Unit);
        };
        let args = if self.chunks[main.0 as usize].arity == 1 { vec![Value::Unit] } else { Vec::new() };
        self.call(main.0 as usize, args, io)
    }

    pub fn eval_expr(&mut self, expr: &IrExpr, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.chunks.push(compile(&self.program, "<eval>", 0, expr));
        let result = self.call(self.chunks.len() - 1, Vec::new(), io);
        // Nothing can refer to it.
        self.chunks.pop();
        result
    }

    pub fn call_fn(&mut self, fn_id: FnId, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.call(fn_id.0 as usize, args, io)
    }

    pub fn get_global(&self, slot: u16) -> &Value {
        &self.globals[slot as usize]
    }

    fn call(&mut self, chunk: usize, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value> {
        check_arity(&self.chunks[chunk], args.len())?;
        let mut depth = self.max_frame_depth;
        self.failed.set(false);
        let result = self.run(chunk, args, io, &mut depth);
        self.max_frame_depth = depth;
        if let Err(e) = &result {
            // How deep calls can go depends on the ones around them, and what has a value yet on
            // when they run.
            let says_why = self.initialized && !e.message.starts_with("stack overflow");
            self.watch.get_mut().stop(&e.message, says_why);
        }
        result
    }

    // These are away from `run`, whose speed depends on its size.
    #[cold]
    #[inline(never)]
    fn enter(&self, function: usize, depth: usize, args: &[Value], captures: &[Value]) {
        self.watch.borrow_mut().enter(function, depth, args, captures);
    }

    #[cold]
    #[inline(never)]
    fn leave(&self, depth: usize, value: &Value) {
        self.watch.borrow_mut().leave(depth, value);
    }

    /// The calls of the watched functions so far, in the order in which they ended.
    pub fn take_calls(&mut self) -> Vec<Call> {
        let functions = self.chunks.len();
        self.watch.replace(Watch::new(functions)).into_calls()
    }

    fn run(&self, entry: usize, args: Vec<Value>, io: &mut dyn RuntimeIo, max_depth: &mut usize) -> Result<Value> {
        // The registers of each function that waits, and then those of the one that runs. A
        // function may have what others left in its registers: it never reads one before
        // writing it.
        let mut stack = args;
        let mut frames: Vec<Frame> = Vec::with_capacity(32);
        *max_depth = (*max_depth).max(1);
        let mut from = Frame { chunk: entry as u32, ip: 0, base: 0, to: 0, captures: None };
        loop {
            match self.run_from(from, &mut stack, &mut frames, io, max_depth) {
                Err(e) => match self.attempted(&mut frames) {
                    Some(f) => from = f,
                    None => return Err(e),
                },
                done => return done,
            }
        }
    }

    /// Where to go on after an error: the innermost `TryFn` that waits, if there is one.
    #[cold]
    fn attempted(&self, frames: &mut Vec<Frame>) -> Option<Frame> {
        while let Some(f) = frames.pop() {
            // It goes on after its call.
            if let Op::TryFn { failed, .. } = self.chunks[f.chunk as usize].code[f.ip as usize - 1] {
                self.failed.set(true);
                return Some(Frame { ip: failed, ..f });
            }
        }
        None
    }

    fn run_from(&self, from: Frame, stack: &mut Vec<Value>, frames: &mut Vec<Frame>, io: &mut dyn RuntimeIo, max_depth: &mut usize) -> Result<Value> {
        let mut current = from.chunk as usize;
        let mut start = from.ip as usize;
        let mut base = from.base;
        let mut captures = from.captures;

        'function: loop {
            let chunk = &self.chunks[current];
            let end = base + chunk.regs as usize;
            if stack.len() < end {
                if end > MOST_REGISTERS && !frames.is_empty() {
                    return too_deep(frames.len());
                }
                stack.resize(end.max(stack.len() * 2), Value::Unit);
            }
            let regs = &mut stack[base..end];
            let (code, consts) = (&chunk.code[..], &chunk.consts[..]);
            let captured = captures.as_ref().map_or(&[][..], |c| &c.0[..]);
            let mut ip = start;

            macro_rules! see {
                ($s:expr) => {
                    see($s, regs, consts, captured)
                };
            }
            macro_rules! get {
                ($s:expr) => {
                    get($s, regs, consts, captured)
                };
            }
            // Runs a function whose arguments are in place.
            macro_rules! enter {
                ($to:expr, $id:expr, $first:expr, $captures:expr) => {{
                    let new = $captures;
                    if frames.len() == MOST_CALLS {
                        return too_deep(MOST_CALLS);
                    }
                    frames.push(Frame { chunk: current as u32, ip: ip as u32, base, to: $to, captures: std::mem::replace(&mut captures, new) });
                    *max_depth = (*max_depth).max(frames.len() + 1);
                    base += $first as usize;
                    current = $id as usize;
                    start = 0;
                    continue 'function;
                }};
            }
            // The same in place of the one that runs.
            macro_rules! replace {
                ($id:expr, $first:expr, $count:expr, $captures:expr) => {{
                    let new = $captures;
                    let (first, count) = ($first as usize, $count as usize);
                    for i in 0..count {
                        regs.swap(i, first + i);
                    }
                    clear(&mut regs[count..]);
                    captures = new;
                    current = $id as usize;
                    start = 0;
                    continue 'function;
                }};
            }
            // A function that calls itself last: a loop.
            macro_rules! again {
                ($first:expr) => {{
                    let (first, count) = ($first as usize, chunk.arity as usize);
                    for i in 0..count {
                        regs.swap(i, first + i);
                    }
                    clear(&mut regs[count..]);
                    ip = 0;
                }};
            }
            macro_rules! give_back {
                ($value:expr) => {{
                    let value = $value;
                    clear(regs);
                    let Some(f) = frames.pop() else { return Ok(value) };
                    (current, start, base, captures) = (f.chunk as usize, f.ip as usize, f.base, f.captures);
                    stack[base + f.to as usize] = value;
                    continue 'function;
                }};
            }
            macro_rules! arithmetic {
                ($to:expr, $a:expr, $b:expr, $checked:ident, $op:tt) => {{
                    let v = match (see!($a), see!($b)) {
                        (Value::Int(x), Value::Int(y)) => match x.$checked(*y) {
                            Some(r) => Value::Int(r),
                            None => return overflow(*x, stringify!($op), *y),
                        },
                        (Value::Float(x), Value::Float(y)) => Value::Float(x $op y),
                        (a, b) => return wrong_operands(stringify!($op), a, b),
                    };
                    set(&mut regs[$to as usize], v);
                }};
            }

            loop {
                let op = &code[ip];
                ip += 1;
                match *op {
                    Op::Move { to, from } => {
                        let v = get!(from);
                        set(&mut regs[to as usize], v);
                    }
                    Op::Global { to, slot } => {
                        // A value stored in a function that runs too early, which the static
                        // check of `$cyclicValue` can't see.
                        if !self.initialized && !self.global_ready[slot as usize] {
                            return fail(format!("`{}` is used before it has a value", self.global_names[slot as usize]));
                        }
                        set(&mut regs[to as usize], self.globals[slot as usize].clone());
                    }
                    Op::Sibling { to, id } => {
                        let closure = ClosureObj { fn_id: FnId(id), captures: captures.clone() };
                        set(&mut regs[to as usize], Value::Closure(Rc::new(closure)));
                    }
                    Op::Closure { to, id, first, count } => {
                        let captures = ManyFields(row(regs, first, count as u32).collect());
                        let closure = ClosureObj { fn_id: FnId(id), captures: Some(Rc::new(captures)) };
                        set(&mut regs[to as usize], Value::Closure(Rc::new(closure)));
                    }

                    Op::Make1 { to, tag, a } => {
                        let a = get!(a);
                        cells::ctor1(&mut regs[to as usize], tag, [a]);
                    }
                    Op::Make2 { to, tag, a, b } => {
                        // `a` first: if both are the same local, `b` is the one that takes it.
                        let a = get!(a);
                        let b = get!(b);
                        cells::ctor2(&mut regs[to as usize], Tag(tag as u32), [a, b]);
                    }
                    Op::Tuple2 { to, a, b } => {
                        let a = get!(a);
                        let b = get!(b);
                        cells::tuple2(&mut regs[to as usize], [a, b]);
                    }
                    Op::Make { to, tag, first, count } => {
                        cells::make(regs, to, Some(tag), first, count as u32);
                    }
                    Op::Tuple { to, first, count } => {
                        cells::make(regs, to, None, first, count);
                    }
                    Op::Module { to, spec, first } => {
                        let spec = &chunk.modules[spec as usize];
                        let mut v = take(&mut regs[to as usize]);
                        if !cells::refill_module(&mut v, spec, regs, first) {
                            v = module(spec, row(regs, first, spec.shape.names.len() as u32));
                        }
                        set(&mut regs[to as usize], v);
                    }
                    Op::Range { to, start, end, inclusive } => {
                        regs[to as usize] = match (see!(start), see!(end)) {
                            (Value::Int(start), Value::Int(end)) => {
                                Value::Range(Rc::new(RangeObj { start: *start, end: *end, inclusive }))
                            }
                            (s, e) => return fail(format!("range bounds must be Int, got `{s}` and `{e}`")),
                        };
                    }
                    Op::ListStart { list } => {
                        set(&mut regs[list as usize], Value::Internal(Box::new(Internal::Elements(Vec::new()))));
                    }
                    Op::ListPush { list, item } => {
                        let item = get!(item);
                        if let Value::Internal(i) = &mut regs[list as usize] && let Internal::Elements(items) = &mut **i {
                            items.push(item);
                        }
                    }
                    Op::ListEnd { to, list: from, tail } => {
                        let tail = get!(tail);
                        if let Value::Internal(i) = take(&mut regs[from as usize]) && let Internal::Elements(items) = *i {
                            set(&mut regs[to as usize], list(items, tail));
                        }
                    }

                    Op::TupleGet { to, tuple, index } => {
                        let tuple = see!(tuple);
                        let Some(items) = tuple.as_tuple() else {
                            return fail(format!("cannot destructure non-tuple `{tuple}`"));
                        };
                        let v = items[index as usize].clone();
                        set(&mut regs[to as usize], v);
                    }
                    Op::GetField { to, module, field } => {
                        let (from, field) = (see!(module), &chunk.fields[field as usize]);
                        let Some(v) = field_of(from, field) else {
                            return fail(format!("`{from}` has no field `{}`", field.name.text()));
                        };
                        set(&mut regs[to as usize], v);
                    }
                    Op::Part { to, of, index } => {
                        let parts = regs[of as usize].payload().expect("a pattern has tested it");
                        let v = parts[index as usize].clone();
                        set(&mut regs[to as usize], v);
                    }

                    Op::Unpack { of, first, mask, .. } => cells::unpack(regs, of, first, mask),

                    Op::JumpNotTuple { value, len, at } => {
                        if regs[value as usize].as_tuple().is_none_or(|t| t.len() != len as usize) {
                            ip = at as usize;
                        }
                    }
                    Op::JumpNotCtor { value, tag, at } => {
                        if regs[value as usize].tag() != Some(tag) {
                            ip = at as usize;
                        }
                    }
                    Op::JumpNotType { value, test, at } => {
                        if !chunk.tests[test as usize].passes(&regs[value as usize]) {
                            ip = at as usize;
                        }
                    }
                    Op::JumpNotModule { value, at } => {
                        if !matches!(regs[value as usize], Value::Module(_) | Value::Range(_)) {
                            ip = at as usize;
                        }
                    }
                    Op::JumpField { value, field, has, at } => {
                        if field_of(&regs[value as usize], &chunk.fields[field as usize]).is_some() == has {
                            ip = at as usize;
                        }
                    }
                    Op::JumpNotInRange { value, first, inclusive, at } => {
                        let first = first as usize;
                        let inside = match (&regs[value as usize], &regs[first], &regs[first + 1]) {
                            (Value::Int(v), Value::Int(s), Value::Int(e)) => v >= s && if inclusive { v <= e } else { v < e },
                            _ => false,
                        };
                        if !inside {
                            ip = at as usize;
                        }
                    }
                    Op::Switch { value, table } => {
                        let table = &chunk.tables[table as usize];
                        let at = regs[value as usize].tag().and_then(|t| table.at.get(t.0.wrapping_sub(table.first) as usize));
                        ip = *at.unwrap_or(&table.other) as usize;
                    }

                    Op::IterInit { to, source } => regs[to as usize] = iterator(get!(source))?,
                    Op::IterNext { iter, to, at } => {
                        let Value::Internal(i) = &mut regs[iter as usize] else {
                            unreachable!("made by `IterInit`");
                        };
                        match next(i)? {
                            Some(v) => set(&mut regs[to as usize], v),
                            None => ip = at as usize,
                        }
                    }
                    Op::ConcatAll { to, first, count } => {
                        let parts = &regs[first as usize..(first + count) as usize];
                        let text = concat_all(parts)?;
                        set(&mut regs[to as usize], text);
                    }
                    Op::MatchFail => return fail("non-exhaustive pattern match"),

                    Op::Neg { to, a } => {
                        regs[to as usize] = match see!(a) {
                            Value::Int(n) => match n.checked_neg() {
                                Some(n) => Value::Int(n),
                                None => return fail("integer overflow in unary negation"),
                            },
                            Value::Float(x) => Value::Float(-x),
                            other => return fail(format!("cannot negate `{other}`")),
                        };
                    }
                    Op::Not { to, a } => {
                        regs[to as usize] = match see!(a) {
                            Value::Bool(b) => Value::Bool(!b),
                            other => return not_bool(other, true),
                        };
                    }
                    Op::Add { to, a, b } => arithmetic!(to, a, b, checked_add, +),
                    Op::Sub { to, a, b } => arithmetic!(to, a, b, checked_sub, -),
                    Op::Mul { to, a, b } => arithmetic!(to, a, b, checked_mul, *),
                    Op::Div { to, a, b } => {
                        if let (Value::Int(_), Value::Int(0)) = (see!(a), see!(b)) {
                            return fail("integer division by zero");
                        }
                        arithmetic!(to, a, b, checked_div, /)
                    }
                    Op::Rem { to, a, b } => {
                        if let (Value::Int(_), Value::Int(0)) = (see!(a), see!(b)) {
                            return fail("integer remainder by zero");
                        }
                        arithmetic!(to, a, b, checked_rem, %)
                    }
                    Op::Bits { op, to, a, b } => {
                        let v = match (see!(a), see!(b)) {
                            (Value::Int(x), Value::Int(y)) => Value::Int(op.of(*x, *y)),
                            (a, b) => return wrong_operands("a bit operation", a, b),
                        };
                        set(&mut regs[to as usize], v);
                    }
                    Op::Concat { to, a, b } => {
                        let a = get!(a);
                        let v = concat(a, see!(b))?;
                        set(&mut regs[to as usize], v);
                    }
                    Op::Compare { cmp, to, a, b } => {
                        let v = compare(cmp, see!(a), see!(b))?;
                        set(&mut regs[to as usize], Value::Bool(v));
                    }

                    Op::Jump { at } => ip = at as usize,
                    Op::JumpBool { value, when, not, at } => match see!(value) {
                        Value::Bool(b) => {
                            if *b == when {
                                ip = at as usize;
                            }
                        }
                        other => return not_bool(other, not),
                    },
                    Op::JumpCompare { cmp, when, a, b, at } => {
                        if compare(cmp, see!(a), see!(b))? == when {
                            ip = at as usize;
                        }
                    }

                    Op::Call { to, callee, first, count } => match see!(callee) {
                        Value::Closure(c) => {
                            check_arity(&self.chunks[c.fn_id.0 as usize], count as usize)?;
                            let (id, new) = (c.fn_id.0, c.captures.clone());
                            enter!(to, id, first, new)
                        }
                        other => {
                            let callee = other.clone();
                            let v = apply(callee, row(regs, first, count as u32).collect(), io)?;
                            set(&mut regs[to as usize], v);
                        }
                    },
                    Op::CallFn { to, id, first } => enter!(to, id, first, None),
                    Op::TryFn { failed, .. } if self.failed.get() => ip = failed as usize,
                    Op::TryFn { id, first, .. } => enter!(first, id, first, None),
                    Op::CallSibling { to, id, first } => enter!(to, id, first, captures.clone()),
                    Op::CallBuiltin { to, builtin, arg } => {
                        let v = run_builtin(builtin, see!(arg), io)?;
                        set(&mut regs[to as usize], v);
                    }
                    Op::TailCall { callee, first, count } => match see!(callee) {
                        Value::Closure(c) => {
                            check_arity(&self.chunks[c.fn_id.0 as usize], count as usize)?;
                            let (id, new) = (c.fn_id.0, c.captures.clone());
                            replace!(id, first, count, new)
                        }
                        other => {
                            let callee = other.clone();
                            give_back!(apply(callee, row(regs, first, count as u32).collect(), io)?)
                        }
                    },
                    // With the same id, the captures are the same too.
                    Op::TailFn { id, first } | Op::TailSibling { id, first } if id as usize == current => again!(first),
                    Op::TailFn { id, first } => replace!(id, first, self.chunks[id as usize].arity, None),
                    Op::TailSibling { id, first } => {
                        replace!(id, first, self.chunks[id as usize].arity, take(&mut captures))
                    }
                    Op::Return { value } => give_back!(get!(value)),
                    Op::Enter => {
                        self.enter(current, frames.len(), &regs[..chunk.arity as usize], captured);
                    }
                    Op::Leave { value } => self.leave(frames.len(), see!(value)),
                    Op::Todo => return fail("todo: not yet implemented"),
                    Op::TodoText { text } => return fail(format!("todo: {}", see!(text))),
                }
            }
        }
    }
}

/// Looks at an operand.
#[inline(always)]
fn see<'a>(s: Src, regs: &'a [Value], consts: &'a [Value], captured: &'a [Value]) -> &'a Value {
    match s.kind() {
        Src::COPY | Src::TAKE => &regs[s.index()],
        Src::CONST => &consts[s.index()],
        _ => &captured[s.index()],
    }
}

/// Reads an operand, and moves it out of its register if it can.
#[inline(always)]
fn get(s: Src, regs: &mut [Value], consts: &[Value], captured: &[Value]) -> Value {
    match s.kind() {
        Src::TAKE => take(&mut regs[s.index()]),
        _ => see(s, regs, consts, captured).clone(),
    }
}

/// Lets go of what is in the registers.
#[inline(always)]
fn clear(regs: &mut [Value]) {
    for r in regs {
        if r.is_shared() {
            *r = Value::Unit;
        }
    }
}

pub fn check_arity(chunk: &Chunk, count: usize) -> Result<()> {
    if count == chunk.arity as usize {
        return Ok(());
    }
    wrong_arity(&chunk.name, chunk.arity, count)
}

#[cold]
pub fn wrong_arity<T>(name: &str, arity: u16, count: usize) -> Result<T> {
    fail(format!("function `{name}` expects {arity} argument(s), got {count}"))
}

#[cold]
pub fn overflow<T>(a: i64, op: &str, b: i64) -> Result<T> {
    fail(format!("integer overflow in `{a} {op} {b}`"))
}

#[cold]
pub fn wrong_operands<T>(op: &str, a: &Value, b: &Value) -> Result<T> {
    fail(match op {
        "+" => format!("cannot add `{a}` and `{b}`"),
        "-" => format!("cannot subtract `{a}` and `{b}`"),
        "*" => format!("cannot multiply `{a}` and `{b}`"),
        "/" => format!("cannot divide `{a}` by `{b}`"),
        _ => format!("cannot compute `{a} % {b}`"),
    })
}

#[cold]
pub fn not_bool<T>(v: &Value, not: bool) -> Result<T> {
    let what = if not { "`not`" } else { "`if` condition" };
    fail(format!("{what} expects Bool, got `{v}`"))
}

#[inline(always)]
pub fn compare(cmp: Cmp, a: &Value, b: &Value) -> Result<bool> {
    let order = match (a, b) {
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        _ => return compare_others(cmp, a, b),
    };
    Ok(holds(cmp, order))
}

#[inline(always)]
fn holds(cmp: Cmp, order: Ordering) -> bool {
    match cmp {
        Cmp::Eq => order.is_eq(),
        Cmp::Ne => order.is_ne(),
        Cmp::Lt => order.is_lt(),
        Cmp::Le => order.is_le(),
        Cmp::Gt => order.is_gt(),
        Cmp::Ge => order.is_ge(),
    }
}

pub fn compare_others(cmp: Cmp, a: &Value, b: &Value) -> Result<bool> {
    let order = match (a, b) {
        _ if cmp == Cmp::Eq => return Ok(a == b),
        _ if cmp == Cmp::Ne => return Ok(a != b),
        (Value::Float(a), Value::Float(b)) => match a.partial_cmp(b) {
            Some(order) => order,
            // A NaN has no order.
            None => return Ok(false),
        },
        (Value::String(a), Value::String(b)) => a.cmp(b),
        _ => return fail(format!("cannot compare `{a}` and `{b}`")),
    };
    Ok(holds(cmp, order))
}

pub fn concat_all(parts: &[Value]) -> Result<Value> {
    let mut text = String::with_capacity(parts.iter().map(|p| if let Value::String(s) = p { s.len() } else { 0 }).sum());
    for p in parts {
        let Value::String(s) = p else {
            return fail(format!("cannot interpolate non-string `{p}`"));
        };
        text.push_str(s);
    }
    Ok(Value::string(text))
}

pub fn concat(a: Value, b: &Value) -> Result<Value> {
    match (a, b) {
        (Value::String(mut a), Value::String(b)) => {
            // Text that nobody else has can grow where it is.
            if let Some(text) = Rc::get_mut(&mut a) {
                text.push_str(b);
                return Ok(Value::String(a));
            }
            let mut text = String::with_capacity(a.len() + b.len());
            text.push_str(&a);
            text.push_str(b);
            Ok(Value::string(text))
        }
        (a, b) => match a.as_proper_list() {
            // Only `Nil` and other lists are ever at the end of a list, so its start is enough.
            Some(items) if matches!(b.tag(), Some(NIL | CONS)) => Ok(list(items.into_iter().cloned(), b.clone())),
            _ => fail(format!("cannot concatenate `{a}` and `{b}`")),
        },
    }
}

/// Reads a field. The ones of a module are always in the same place if it has the same shape.
#[inline]
pub fn field_of(v: &Value, field: &FieldUse) -> Option<Value> {
    let Value::Module(m) = v else { return v.field(field.name) };
    let [shape, at] = field.seen.get();
    if shape == m.shape.id {
        return Some(m.values.0[at as usize].clone());
    }
    let at = m.shape.index(field.name)?;
    field.seen.set([m.shape.id, at as u32]);
    Some(m.values.0[at].clone())
}

pub fn module(spec: &ModuleSpec, values: impl Iterator<Item = Value>) -> Value {
    if spec.if_present.is_empty() {
        return Value::Module(Rc::new(ModuleObj { shape: spec.shape.clone(), values: ManyFields(values.collect()) }));
    }
    let (mut names, mut found): (Vec<Name>, Vec<Value>) = (Vec::new(), Vec::new());
    for ((v, name), copy) in values.zip(&spec.shape.names).zip(&spec.if_present) {
        if let Some(v) = if *copy { v.field(*name) } else { Some(v) } {
            names.push(*name);
            found.push(v);
        }
    }
    let shape = if names.len() == spec.shape.names.len() { spec.shape.clone() } else { Rc::new(Shape::new(names)) };
    Value::Module(Rc::new(ModuleObj { shape, values: ManyFields(found.into()) }))
}

/// How many bytes the first grapheme of `s` has: what a reader sees as one character, which can be
/// several code points (`é` as `e` and an accent, or a flag). `s` isn't empty.
pub(crate) fn first_piece(s: &str) -> usize {
    match s.as_bytes() {
        // Nothing joins two of these but the end of a line.
        [a] | [a, 0..=127, ..] if a.is_ascii() && !(s.starts_with("\r\n")) => 1,
        _ => s.graphemes(true).next().map_or(0, str::len),
    }
}

/// What a `for` keeps while it goes through `source`.
pub fn iterator(source: Value) -> Result<Value> {
    let numbers = |next, end, inclusive| {
        let done = if inclusive { next > end } else { next >= end };
        Internal::Numbers { next, end, inclusive, done }
    };
    let i = match source {
        Value::Range(r) => numbers(r.start, r.end, r.inclusive),
        Value::Ctor0(NIL) | Value::Ctor2(CONS, _) => Internal::List(source),
        Value::String(text) => Internal::Text { text, at: 0 },
        // A range that was written as a module.
        other => match (other.field(Name::new("first")), other.field(Name::new("last"))) {
            (Some(Value::Int(start)), Some(Value::Int(end))) => numbers(start, end, true),
            _ => return fail(format!("cannot iterate over `{other}` in `for`")),
        },
    };
    Ok(Value::Internal(Box::new(i)))
}

#[inline]
pub fn next(i: &mut Internal) -> Result<Option<Value>> {
    Ok(match i {
        Internal::Numbers { done: true, .. } => None,
        Internal::Numbers { next, end, inclusive, done } => {
            let n = *next;
            *done = n == last(*end, *inclusive);
            *next = n.wrapping_add(1);
            Some(Value::Int(n))
        }
        Internal::List(rest) => match take(rest) {
            Value::Ctor2(CONS, mut cell) => {
                // A cell that nobody else has is about to go, so its fields can move out.
                let [head, tail] = match Rc::get_mut(&mut cell) {
                    Some(Fields(own)) => own.each_mut().map(take),
                    None => cell.0.clone(),
                };
                *rest = tail;
                Some(head)
            }
            Value::Ctor0(NIL) => None,
            other => return fail(format!("malformed list tail `{other}` in `for`")),
        },
        Internal::Text { text, at } => (*at < text.len()).then(|| {
            let start = *at;
            *at += first_piece(&text[start..]);
            Value::string(&text[start..*at])
        }),
        Internal::Elements(_) => unreachable!("not an iterator"),
    })
}

/// Calls something that isn't a closure.
pub fn apply(callee: Value, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value> {
    match callee {
        Value::Builtin(b) => match &args[..] {
            [arg] => run_builtin(b, arg, io),
            _ => fail(format!("`{}` expects 1 argument, got {}", b.name(), args.len())),
        },
        Value::CtorFn(tag, arity) if args.len() == arity as usize => Ok(Value::ctor(tag, args.into_iter())),
        Value::CtorFn(tag, arity) => {
            fail(format!("constructor `{}` expects {arity} argument(s), got {}", tag.name(), args.len()))
        }
        other => fail(format!("cannot call non-function value `{other}`")),
    }
}

pub fn run_builtin(b: BuiltinId, arg: &Value, io: &mut dyn RuntimeIo) -> Result<Value> {
    let line = || {
        let mut text = arg.show_text();
        text.push('\n');
        text
    };
    match b {
        BuiltinId::Println => Ok(status(io.write_out(&line()))),
        BuiltinId::Eprintln => Ok(status(io.write_err(&line()))),
        BuiltinId::PrintOut | BuiltinId::PrintErr => {
            let Value::String(s) = arg else { return fail(format!("`{}` expects a string, got {arg}", b.name())) };
            Ok(status(if b == BuiltinId::PrintOut { io.write_out(s) } else { io.write_err(s) }))
        }
        BuiltinId::ReadLine => Ok(match io.read_line() {
            Ok(Some(line)) => constructed(CTOR_SOME, "Some", [Value::string(line)]),
            Ok(None) => constructed(CTOR_NONE, "None", []),
            Err(e) => failed(&e),
        }),
        BuiltinId::Args => Ok(list(io.args().into_iter().map(Value::string), Value::Ctor0(NIL))),
        BuiltinId::Now => Ok(Value::Int(io.now())),
        BuiltinId::Entropy => Ok(Value::Int(io.entropy())),
        BuiltinId::Show => Ok(match arg {
            Value::String(_) => arg.clone(),
            _ => Value::string(arg.show_text()),
        }),
        BuiltinId::Quoted => {
            let Value::String(s) = arg else { return fail(format!("`quoted` expects a string, got {arg}")) };
            let mut text = String::with_capacity(s.len() + 2);
            write_quoted(s, &mut text);
            Ok(Value::string(text))
        }
        BuiltinId::FirstPiece => {
            let Value::String(s) = arg else { return fail(format!("`first_piece` expects a string, got {arg}")) };
            if s.is_empty() {
                return Ok(Value::Ctor0(NIL));
            }
            let (first, rest) = s.split_at(first_piece(s));
            Ok(Value::ctor(CONS, [Value::string(first), Value::string(rest)].into_iter()))
        }
        BuiltinId::HashOf => hash_of(arg),
        BuiltinId::Panic => fail(format!("panic: {arg}")),
        of_std => library::run(of_std, arg),
    }
}

fn constructed<const N: usize>(id: CtorId, name: &str, fields: [Value; N]) -> Value {
    Value::ctor(Tag::new(id, name), fields.into_iter())
}

/// A `Status IoError`.
fn status(written: std::io::Result<()>) -> Value {
    written.map_or_else(|e| failed(&e), |()| Value::Unit)
}

/// `Err` with an `IoError`.
fn failed(why: &std::io::Error) -> Value {
    let why = match why.kind() {
        std::io::ErrorKind::BrokenPipe => constructed(CTOR_BROKEN_PIPE, "BrokenPipe", []),
        _ => constructed(CTOR_OTHER, "Other", [Value::string(why.to_string())]),
    };
    constructed(CTOR_ERR, "Err", [why])
}

/// The same for the same value in every run.
fn hash_of(v: &Value) -> Result<Value> {
    // FNV-1a.
    let of = |bytes: &[u8]| bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    let n = match v {
        Value::Int(n) => of(&n.to_le_bytes()),
        // `0.0 == -0.0`.
        Value::Float(x) => of(&if *x == 0.0 { 0.0f64 } else { *x }.to_bits().to_le_bytes()),
        Value::String(s) => of(s.as_bytes()),
        Value::Atom(a) => of(a.text().as_bytes()),
        other => return fail(format!("`{other}` can't be hashed")),
    };
    Ok(Value::Int((n >> 33) as i64))
}
