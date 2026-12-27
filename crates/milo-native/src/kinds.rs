//! What can be in each register at each instruction: a set of kinds.
//!
//! The types of a program aren't in its bytecode, but most of them come back from what the
//! instructions do. Where a register can only have an `Int`, machine code tests nothing, and
//! where it can't have anything shared, there is nothing to count or to free.
//!
//! This looks at the whole program: what a function gets from its calls, if it is only called
//! directly, and what it returns. It is always safe to say more than there is.

use crate::layout::*;
use milo_ir::BuiltinId;
use milo_vm::code::{Chunk, Cmp, Op, Src};
use milo_vm::value::{Tag, Test, Value};
use std::collections::{BTreeMap, VecDeque};

/// A bit for each kind, and `FULL`.
pub type Kinds = u32;

pub const fn only(kind: u32) -> Kinds {
    1 << kind
}

/// A cell may have values in it. Without it, whatever cell is there has been emptied.
pub const FULL: Kinds = 1 << 31;
/// The kinds that have an owner count, and `INTERNAL`.
pub const SHARED: Kinds = (1 << (INTERNAL + 1)) - (1 << STRING);
pub const PLAIN: Kinds = (1 << STRING) - 1;
/// Any value of a program.
pub const ANY: Kinds = (1 << INTERNAL) - 1 | FULL;
/// Anything that a register can have.
const ALL: Kinds = ANY | 1 << INTERNAL;
pub const CTORS: Kinds = only(CTOR0) | only(CTOR1) | only(CTOR2) | only(CTOR3) | only(CTOR4) | only(CTOR_N);
pub const TUPLES: Kinds = only(TUPLE2) | only(TUPLE3) | only(TUPLE4) | only(TUPLE_N);
/// Those that have their parts in a place of their own.
pub const MANYS: Kinds = only(CTOR_N) | only(TUPLE_N);
pub const PAIRS: Kinds = only(CTOR2) | only(TUPLE2);
pub const TRIPLES: Kinds = only(CTOR3) | only(TUPLE3);
pub const QUADS: Kinds = only(CTOR4) | only(TUPLE4);
const LISTS: Kinds = only(CTOR0) | only(CTOR2);
const NUMBERS: Kinds = only(INT) | only(FLOAT);

pub fn of_value(v: &Value) -> Kinds {
    let k = only(kind_of(v));
    if k & SHARED != 0 { k | FULL } else { k }
}

pub fn ctor(arity: u32) -> u32 {
    if arity == 0 { CTOR0 } else { CTOR0 + 3 + arity.min(5) }
}

pub fn tuple(len: u32) -> u32 {
    TUPLE2 + len.clamp(2, 5) - 2
}

/// `k` where a value of it passed a test for `of`.
fn narrow(k: Kinds, of: Kinds) -> Kinds {
    k & (of | FULL)
}

/// What passes a test, and whether everything of these kinds does.
pub fn of_test(t: &Test) -> (Kinds, bool) {
    match t {
        Test::Any => (ANY, true),
        Test::Int => (only(INT), true),
        Test::Float => (only(FLOAT), true),
        Test::Number => (NUMBERS, true),
        Test::Bool => (only(BOOL), true),
        Test::String => (only(STRING), true),
        Test::Atom => (only(ATOM), true),
        Test::Unit => (only(UNIT), true),
        Test::List => (LISTS, false),
        Test::Fn => (only(CLOSURE) | only(BUILTIN) | only(CTOR_FN), true),
        // A module can be equal to a range, but no literal is a module.
        Test::Is(v) => (only(kind_of(v)), false),
        Test::Ctor(_) | Test::CtorOf(..) => (CTORS, false),
        Test::Tuple(ts) => (only(tuple(ts.len() as u32)), false),
        Test::Module(_) => (only(MODULE) | only(RANGE), false),
        Test::Union(ts) => ts.iter().map(of_test).fold((0, true), |(a, x), (b, y)| (a | b, x && y)),
        Test::All(ts) => ts.iter().map(of_test).fold((ANY, true), |(a, x), (b, y)| (a & b, x && y)),
        Test::Not(t) => match of_test(t) {
            (k, true) => (ANY & !k, true),
            _ => (ANY, false),
        },
    }
}

/// What is known about the whole program.
pub struct Facts {
    /// By constructor.
    arities: BTreeMap<u32, u32>,
    /// By function. The top-level values come after the functions, and what `@expect` compares
    /// with after those.
    pub params: Vec<Vec<Kinds>>,
    pub results: Vec<Kinds>,
    pub captures: Vec<Vec<Kinds>>,
    /// Whether a function can have captures. Its code frees them.
    pub captured: Vec<bool>,
    /// Whether anything can call it, with any arguments.
    pub escapes: Vec<bool>,
    pub globals: Vec<Kinds>,
    /// Whether it can run before every top-level value is ready.
    pub early: Vec<bool>,
    /// Whether anything can run it.
    pub used: Vec<bool>,
}

/// The kinds of the registers where the blocks of a function start. Only those that run.
pub type Starts = BTreeMap<u32, Vec<Kinds>>;

/// The parts of a program that have code: the functions, the top-level values, and the rest.
pub struct Code<'a> {
    pub chunks: &'a [Chunk],
    /// The functions that are called from outside.
    pub roots: Vec<u32>,
    /// The function of each global that is one.
    pub functions: &'a [Option<milo_ir::FnId>],
    /// Which chunk computes each global that isn't.
    pub values: &'a [(u16, usize)],
}

impl Facts {
    pub fn find(code: &Code, ctors: &[(Tag, u16)]) -> Facts {
        let n = code.chunks.len();
        let mut f = Facts {
            arities: ctors.iter().map(|(t, n)| (t.0, u32::from(*n))).collect(),
            params: code.chunks.iter().map(|c| vec![0; c.arity as usize]).collect(),
            results: vec![0; n],
            captures: vec![Vec::new(); n],
            captured: vec![false; n],
            escapes: vec![false; n],
            globals: vec![0; code.functions.len()],
            early: vec![false; n],
            used: vec![false; n],
        };
        for (g, id) in f.globals.iter_mut().zip(code.functions) {
            if id.is_some() {
                *g = only(CLOSURE) | FULL;
            }
        }
        f.reach(code);

        // Reverse dependencies so we only re-visit functions affected by a change.
        let mut callers: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut global_readers: Vec<Vec<usize>> = vec![Vec::new(); code.functions.len()];
        for id in 0..n {
            if !f.used[id] {
                continue;
            }
            for &op in &code.chunks[id].code {
                match op {
                    Op::Global { slot, .. } => global_readers[slot as usize].push(id),
                    Op::CallFn { id: callee, .. }
                    | Op::TryFn { id: callee, .. }
                    | Op::CallSibling { id: callee, .. }
                    | Op::TailFn { id: callee, .. }
                    | Op::TailSibling { id: callee, .. } => callers[callee as usize].push(id),
                    _ => {}
                }
            }
        }
        for list in &mut callers {
            list.sort_unstable();
            list.dedup();
        }
        for list in &mut global_readers {
            list.sort_unstable();
            list.dedup();
        }

        let used = f.used.clone();
        let mut work: VecDeque<usize> = VecDeque::new();
        let mut in_work = vec![false; n];
        let enqueue = |id: usize, work: &mut VecDeque<usize>, in_work: &mut [bool]| {
            if used[id] && !in_work[id] {
                in_work[id] = true;
                work.push_back(id);
            }
        };
        for &id in &code.roots {
            f.escape(id, &mut |x| enqueue(x, &mut work, &mut in_work));
        }
        // Start with top-level value initializers and roots, then any remaining used functions.
        for &(_, c) in code.values {
            enqueue(c, &mut work, &mut in_work);
        }
        for &id in &code.roots {
            enqueue(id as usize, &mut work, &mut in_work);
        }
        for id in 0..n {
            enqueue(id, &mut work, &mut in_work);
        }

        // Monotonic bitset worklist: converges for arbitrarily deep call chains.
        let limit = n.saturating_mul(64).saturating_add(4096);
        let mut steps = 0;
        while let Some(id) = work.pop_front() {
            in_work[id] = false;
            steps += 1;
            if steps > limit {
                // Pathological graph: fall back safely to `ANY`.
                f.params.iter_mut().flatten().for_each(|k| *k = ANY);
                f.captures.iter_mut().flatten().for_each(|k| *k = ANY);
                f.results.fill(ANY);
                for (g, id) in f.globals.iter_mut().zip(code.functions) {
                    if id.is_none() {
                        *g = ANY;
                    }
                }
                return f;
            }
            let (result_changed, global_changed) = f.look(code, id, &mut |x| enqueue(x, &mut work, &mut in_work));
            if result_changed {
                for &caller in &callers[id] {
                    enqueue(caller, &mut work, &mut in_work);
                }
            }
            for slot in global_changed {
                for &reader in &global_readers[slot] {
                    enqueue(reader, &mut work, &mut in_work);
                }
            }
        }
        f
    }

    /// Finds what can run, and what can run early.
    fn reach(&mut self, code: &Code) {
        let first = code.values.iter().map(|(_, c)| *c as u32);
        let mentions = |id: u32, f: &mut dyn FnMut(u32)| {
            for op in &code.chunks[id as usize].code {
                match *op {
                    Op::Global { slot, .. } => code.functions[slot as usize].iter().for_each(|id| f(id.0)),
                    Op::Sibling { id, .. }
                    | Op::Closure { id, .. }
                    | Op::CallFn { id, .. }
                    | Op::TryFn { id, .. }
                    | Op::CallSibling { id, .. }
                    | Op::TailFn { id, .. }
                    | Op::TailSibling { id, .. } => f(id),
                    _ => {}
                }
            }
            code.chunks[id as usize].consts.iter().for_each(|v| in_value(v, f));
        };
        let walk = |from: Vec<u32>, seen: &mut [bool]| {
            let mut work = from;
            while let Some(id) = work.pop() {
                if !std::mem::replace(&mut seen[id as usize], true) {
                    mentions(id, &mut |id| work.push(id));
                }
            }
        };
        walk(first.clone().collect(), &mut self.early);
        walk(first.chain(code.roots.iter().copied()).collect(), &mut self.used);
    }

    fn escape(&mut self, id: u32, dirty: &mut dyn FnMut(usize)) {
        if !std::mem::replace(&mut self.escapes[id as usize], true) {
            self.params[id as usize].fill(ANY);
            dirty(id as usize);
        }
    }

    fn add(changed: &mut bool, to: &mut Kinds, more: Kinds) {
        *changed |= *to | more != *to;
        *to |= more;
    }

    /// Goes through a function once, and notes what it gives to others.
    fn look(&mut self, code: &Code, id: usize, dirty: &mut dyn FnMut(usize)) -> (bool, Vec<usize>) {
        let chunk = &code.chunks[id];
        let starts = self.starts(chunk, id);
        let mut result = 0;
        for (start, regs) in &starts {
            let mut regs = regs.clone();
            for at in *start as usize..chunk.code.len() {
                if at as u32 != *start && starts.contains_key(&(at as u32)) {
                    break;
                }
                result |= self.note(code, chunk, id, chunk.code[at], &regs, dirty);
                if !self.step(chunk, id, chunk.code[at], &mut regs, &mut |_, _| {}) {
                    break;
                }
            }
        }
        let mut result_changed = false;
        Self::add(&mut result_changed, &mut self.results[id], result);
        let mut global_changed = Vec::new();
        for (slot, c) in code.values {
            if *c == id {
                let mut g_changed = false;
                Self::add(&mut g_changed, &mut self.globals[*slot as usize], result);
                if g_changed {
                    global_changed.push(*slot as usize);
                }
            }
        }
        (result_changed, global_changed)
    }

    fn note(&mut self, code: &Code, chunk: &Chunk, me: usize, op: Op, regs: &[Kinds], dirty: &mut dyn FnMut(usize)) -> Kinds {
        let read = |f: &Facts, s: Src| f.read(chunk, me, regs, s);
        each_source(op, &mut |s| {
            if s.kind() == Src::CONST {
                in_value(&chunk.consts[s.index()], &mut |id| self.escape(id, dirty));
            }
        });
        match op {
            Op::Global { slot, .. } => {
                if let Some(id) = code.functions[slot as usize] {
                    self.escape(id.0, dirty);
                }
            }
            Op::Closure { id, first, count, .. } => {
                self.escape(id, dirty);
                let given = &regs[first as usize..first as usize + count as usize];
                self.capture(id, given, dirty);
            }
            Op::Sibling { id, .. } => {
                self.escape(id, dirty);
                let mine = self.captures[me].clone();
                self.capture(id, &mine, dirty);
            }
            Op::CallFn { id, first, .. } | Op::TryFn { id, first, .. } | Op::TailFn { id, first } => self.pass(code, id, first, regs, dirty),
            Op::CallSibling { id, first, .. } | Op::TailSibling { id, first } => {
                self.pass(code, id, first, regs, dirty);
                let mine = self.captures[me].clone();
                if self.captured[me] {
                    self.capture(id, &mine, dirty);
                }
            }
            _ => {}
        }
        match op {
            Op::Return { value } => read(self, value),
            Op::TailCall { .. } => ANY,
            Op::TailFn { id, .. } | Op::TailSibling { id, .. } => self.results[id as usize],
            _ => 0,
        }
    }

    fn pass(&mut self, code: &Code, id: u32, first: u32, regs: &[Kinds], dirty: &mut dyn FnMut(usize)) {
        let mut changed = false;
        for i in 0..code.chunks[id as usize].arity as usize {
            Self::add(&mut changed, &mut self.params[id as usize][i], regs[first as usize + i]);
        }
        if changed {
            dirty(id as usize);
        }
    }

    fn capture(&mut self, id: u32, given: &[Kinds], dirty: &mut dyn FnMut(usize)) {
        let id = id as usize;
        let mut changed = !std::mem::replace(&mut self.captured[id], true);
        if self.captures[id].len() < given.len() {
            self.captures[id].resize(given.len(), 0);
        }
        for (to, k) in self.captures[id].iter_mut().zip(given) {
            Self::add(&mut changed, to, *k);
        }
        if changed {
            dirty(id);
        }
    }

    // ---- One function --------------------------------------------------------------------------

    /// Where the blocks that run start, and with what.
    pub fn starts(&self, chunk: &Chunk, id: usize) -> Starts {
        let mut first = self.params[id].clone();
        first.resize(chunk.regs as usize, only(UNIT));
        let mut leaders = vec![false; chunk.code.len() + 1];
        for (at, op) in chunk.code.iter().enumerate() {
            each_target(chunk, *op, &mut |t| {
                leaders[t as usize] = true;
                leaders[at + 1] = true;
            });
        }
        let blocks = leaders.iter().filter(|l| **l).count();
        if blocks * chunk.regs as usize > 4_000_000 {
            let all = vec![ALL; chunk.regs as usize];
            let others = leaders.iter().enumerate().filter(|(at, l)| **l && *at < chunk.code.len());
            let first = if leaders[0] { all.clone() } else { first };
            return others.map(|(at, _)| (at as u32, all.clone())).chain([(0, first)]).collect();
        }
        let mut starts = Starts::from([(0, first)]);
        let mut work = std::collections::BTreeSet::from([0u32]);
        while let Some(start) = work.pop_first() {
            let mut regs = starts[&start].clone();
            let mut at = start as usize;
            loop {
                let mut join = |to: u32, regs: &[Kinds]| match starts.get_mut(&to) {
                    None => {
                        starts.insert(to, regs.to_vec());
                        work.insert(to);
                    }
                    Some(old) => {
                        let mut more = false;
                        old.iter_mut().zip(regs).for_each(|(o, k)| Self::add(&mut more, o, *k));
                        if more {
                            work.insert(to);
                        }
                    }
                };
                let goes_on = self.step(chunk, id, chunk.code[at], &mut regs, &mut join);
                at += 1;
                if !goes_on {
                    break;
                }
                if leaders[at] {
                    join(at as u32, &regs);
                    break;
                }
            }
        }
        starts
    }

    pub fn read(&self, chunk: &Chunk, id: usize, regs: &[Kinds], s: Src) -> Kinds {
        match s.kind() {
            Src::COPY | Src::TAKE => regs[s.index()],
            Src::CONST => of_value(&chunk.consts[s.index()]),
            _ => self.captures[id].get(s.index()).copied().unwrap_or(ANY),
        }
    }

    pub fn of_ctor(&self, tag: Tag) -> u32 {
        ctor(self.arities.get(&tag.0).copied().unwrap_or(0))
    }

    /// What an instruction does to the registers. `jump` gets the places that it may go to other
    /// than the next one, which it goes to if this returns `true`.
    pub fn step(&self, chunk: &Chunk, id: usize, op: Op, regs: &mut [Kinds], jump: &mut dyn FnMut(u32, &[Kinds])) -> bool {
        macro_rules! see {
            ($s:expr) => {
                self.read(chunk, id, regs, $s)
            };
        }
        macro_rules! get {
            ($s:expr) => {{
                let s: Src = $s;
                let k = see!(s);
                if s.kind() == Src::TAKE {
                    regs[s.index()] = only(UNIT);
                }
                k
            }};
        }
        macro_rules! set {
            ($r:expr, $k:expr) => {{
                let k: Kinds = $k;
                regs[$r as usize] = if k & SHARED != 0 { k | FULL } else { k & !FULL };
            }};
        }
        macro_rules! take_row {
            ($first:expr, $count:expr) => {
                regs[$first as usize..$first as usize + $count as usize].fill(only(UNIT))
            };
        }
        // An operand that has to be one of `of`, or the program has stopped.
        macro_rules! refine {
            ($s:expr, $of:expr) => {{
                let s: Src = $s;
                if s.kind() <= Src::TAKE {
                    regs[s.index()] = narrow(regs[s.index()], $of);
                }
            }};
        }
        match op {
            Op::Move { to, from } => {
                let k = get!(from);
                set!(to, k);
            }
            Op::Global { to, slot } => set!(to, self.globals[slot as usize]),
            Op::Sibling { to, .. } => set!(to, only(CLOSURE)),
            Op::Closure { to, first, count, .. } => {
                take_row!(first, count);
                set!(to, only(CLOSURE));
            }
            Op::Make1 { to, a, .. } => {
                get!(a);
                set!(to, only(CTOR1));
            }
            Op::Make2 { to, a, b, .. } => {
                get!(a);
                get!(b);
                set!(to, only(CTOR2));
            }
            Op::Tuple2 { to, a, b } => {
                get!(a);
                get!(b);
                set!(to, only(TUPLE2));
            }
            Op::Make { to, first, count, .. } => {
                take_row!(first, count);
                set!(to, only(ctor(u32::from(count))));
            }
            Op::Tuple { to, first, count } => {
                take_row!(first, count);
                set!(to, only(tuple(count)));
            }
            Op::Module { to, spec, first } => {
                take_row!(first, chunk.modules[spec as usize].shape.names.len());
                set!(to, only(MODULE));
            }
            Op::Range { to, .. } => set!(to, only(RANGE)),
            Op::ListStart { list } => set!(list, only(INTERNAL)),
            Op::ListPush { item, .. } => {
                get!(item);
            }
            Op::ListEnd { to, list, tail } => {
                let k = get!(tail);
                take_row!(list, 1);
                set!(to, k | LISTS);
            }
            Op::TupleGet { to, tuple, .. } => {
                refine!(tuple, TUPLES);
                set!(to, ANY);
            }
            Op::GetField { to, module, .. } => {
                refine!(module, only(MODULE) | only(RANGE));
                set!(to, ANY);
            }
            Op::Part { to, .. } => set!(to, ANY),
            Op::Unpack { of, first, mask, .. } => {
                regs[of as usize] = regs[of as usize] & (CTORS | TUPLES) & SHARED | only(UNIT);
                for i in (0..32).filter(|i| mask >> i & 1 == 1) {
                    regs[(first + i) as usize] = ANY;
                }
            }
            Op::JumpNotTuple { value, len, at } => {
                jump(at, regs);
                regs[value as usize] = narrow(regs[value as usize], only(tuple(len)));
            }
            Op::JumpNotCtor { value, tag, at } => {
                jump(at, regs);
                regs[value as usize] = narrow(regs[value as usize], only(self.of_ctor(tag)));
            }
            Op::JumpNotType { value, test, at } => {
                let (k, all) = of_test(&chunk.tests[test as usize]);
                let before = regs[value as usize];
                if all {
                    regs[value as usize] = before & (!k | FULL);
                }
                jump(at, regs);
                regs[value as usize] = narrow(before, k);
            }
            Op::JumpNotModule { value, at } => {
                jump(at, regs);
                regs[value as usize] = narrow(regs[value as usize], only(MODULE) | only(RANGE));
            }
            Op::JumpField { at, .. } => jump(at, regs),
            Op::JumpNotInRange { value, at, .. } => {
                jump(at, regs);
                regs[value as usize] = narrow(regs[value as usize], only(INT));
            }
            Op::Switch { value, table } => {
                let table = &chunk.tables[table as usize];
                let before = regs[value as usize];
                for (i, at) in table.at.iter().enumerate() {
                    if *at != table.other {
                        regs[value as usize] = narrow(before, only(self.of_ctor(Tag(table.first + i as u32))));
                        jump(*at, regs);
                    }
                }
                regs[value as usize] = before;
                jump(table.other, regs);
                return false;
            }
            Op::IterInit { to, source } => {
                get!(source);
                set!(to, only(INTERNAL));
            }
            Op::IterNext { to, at, .. } => {
                jump(at, regs);
                set!(to, ANY);
            }
            Op::ConcatAll { to, .. } => set!(to, only(STRING)),
            Op::MatchFail | Op::Todo | Op::TodoText { .. } => return false,
            Op::Enter | Op::Leave { .. } => unreachable!("only the VM watches functions"),
            Op::Neg { to, a } => {
                let k = see!(a) & NUMBERS;
                refine!(a, NUMBERS);
                set!(to, k);
            }
            Op::Not { to, a } => {
                refine!(a, only(BOOL));
                set!(to, only(BOOL));
            }
            Op::Add { to, a, b }
            | Op::Sub { to, a, b }
            | Op::Mul { to, a, b }
            | Op::Div { to, a, b }
            | Op::Rem { to, a, b } => {
                let k = see!(a) & see!(b) & NUMBERS;
                refine!(a, k);
                refine!(b, k);
                set!(to, k);
            }
            Op::Bits { to, a, b, .. } => {
                refine!(a, only(INT));
                refine!(b, only(INT));
                set!(to, only(INT));
            }
            Op::Concat { to, a, b } => {
                let (a, b) = (get!(a), see!(b));
                // `[]` and `[x]` are of different kinds.
                let lists = if a & LISTS != 0 && b & LISTS != 0 { LISTS } else { 0 };
                set!(to, a & b & only(STRING) | lists);
            }
            Op::Compare { cmp, to, a, b } => {
                let k = compared(cmp, see!(a), see!(b));
                refine!(a, k);
                refine!(b, k);
                set!(to, only(BOOL));
            }
            Op::Jump { at } => {
                jump(at, regs);
                return false;
            }
            Op::JumpBool { value, at, .. } => {
                refine!(value, only(BOOL));
                jump(at, regs);
            }
            Op::JumpCompare { cmp, a, b, at, .. } => {
                let k = compared(cmp, see!(a), see!(b));
                refine!(a, k);
                refine!(b, k);
                jump(at, regs);
            }
            Op::Call { to, first, count, .. } => {
                take_row!(first, count);
                set!(to, ANY);
            }
            Op::CallFn { to, id, first } | Op::CallSibling { to, id, first } => {
                take_row!(first, self.params[id as usize].len());
                set!(to, self.results[id as usize]);
            }
            Op::TryFn { id, first, failed } => {
                take_row!(first, self.params[id as usize].len());
                jump(failed, regs);
                set!(first, self.results[id as usize]);
            }
            Op::CallBuiltin { to, builtin, .. } => {
                let k = match builtin {
                    BuiltinId::Show | BuiltinId::Quoted => only(STRING),
                    BuiltinId::FirstPiece => LISTS,
                    BuiltinId::HashOf | BuiltinId::Now | BuiltinId::Entropy => only(INT),
                    BuiltinId::Println | BuiltinId::Eprintln | BuiltinId::PrintOut | BuiltinId::PrintErr => only(UNIT) | only(CTOR1),
                    BuiltinId::Panic => only(UNIT),
                    BuiltinId::ReadLine => only(CTOR0) | only(CTOR1),
                    BuiltinId::Args => LISTS,
                    // A program can't tell, and little is gained from knowing.
                    _ => ANY,
                };
                set!(to, k);
            }
            Op::TailCall { .. } | Op::TailFn { .. } | Op::TailSibling { .. } | Op::Return { .. } => return false,
        }
        true
    }
}

/// What both sides of a comparison can be. Anything can be compared with `==`.
fn compared(cmp: Cmp, a: Kinds, b: Kinds) -> Kinds {
    match cmp {
        Cmp::Eq | Cmp::Ne => ANY,
        _ => a & b & (NUMBERS | only(STRING)),
    }
}

/// The functions in a value.
fn in_value(v: &Value, f: &mut dyn FnMut(u32)) {
    let mut work = vec![v];
    while let Some(v) = work.pop() {
        if let Value::Closure(c) = v {
            f(c.fn_id.0);
        }
        if let Value::Module(m) = v {
            work.extend(&m.values.0);
        }
        work.extend(v.payload().into_iter().flatten());
    }
}

pub fn each_target(chunk: &Chunk, op: Op, f: &mut dyn FnMut(u32)) {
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
        | Op::TryFn { failed: at, .. } => f(at),
        Op::Switch { table, .. } => {
            let table = &chunk.tables[table as usize];
            table.at.iter().for_each(|at| f(*at));
            f(table.other);
        }
        _ => {}
    }
}

fn each_source(op: Op, f: &mut dyn FnMut(Src)) {
    match op {
        Op::Move { from: a, .. }
        | Op::Make1 { a, .. }
        | Op::ListPush { item: a, .. }
        | Op::ListEnd { tail: a, .. }
        | Op::TupleGet { tuple: a, .. }
        | Op::GetField { module: a, .. }
        | Op::IterInit { source: a, .. }
        | Op::Neg { a, .. }
        | Op::Not { a, .. }
        | Op::JumpBool { value: a, .. }
        | Op::Call { callee: a, .. }
        | Op::TailCall { callee: a, .. }
        | Op::CallBuiltin { arg: a, .. }
        | Op::Return { value: a }
        | Op::TodoText { text: a } => f(a),
        Op::Make2 { a, b, .. }
        | Op::Tuple2 { a, b, .. }
        | Op::Range { start: a, end: b, .. }
        | Op::Add { a, b, .. }
        | Op::Sub { a, b, .. }
        | Op::Mul { a, b, .. }
        | Op::Div { a, b, .. }
        | Op::Rem { a, b, .. }
        | Op::Bits { a, b, .. }
        | Op::Concat { a, b, .. }
        | Op::Compare { a, b, .. }
        | Op::JumpCompare { a, b, .. } => {
            f(a);
            f(b);
        }
        _ => {}
    }
}
