//! From bytecode to Cranelift's IR.
//!
//! Each register of the VM is two variables, for the words of its value, so Cranelift keeps them
//! where it wants. Who owns what is as in the VM: writing to a register frees what is there,
//! `Src::TAKE` moves out of one, and a function frees what is left when it returns.

use crate::kinds::{self, ctor, only, tuple, Facts, Kinds, ANY, CTORS, FULL, MANYS, PAIRS, PLAIN, QUADS, SHARED, TRIPLES, TUPLES};
use crate::layout::*;
use crate::image::Address;
use crate::runtime::Helper;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, ExtFuncData, ExternalName, FuncRef, Function, GlobalValue, GlobalValueData,
    InstBuilder, MemFlagsData, SigRef, Signature, StackSlot, StackSlotData, StackSlotKind, TrapCode, UserExternalName,
    Value as V,
};
use cranelift_codegen::isa::{CallConv, TargetFrontendConfig};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use milo_ir::BitOp;
use milo_vm::code::{Chunk, Cmp, Op, Reg, Src};
use milo_vm::machine::MOST_CALLS;
use milo_vm::value::Tag;
use std::collections::HashMap;

const I64: types::Type = types::I64;
const I32: types::Type = types::I32;
/// For reading and writing what is known to be there.
const TRUSTED: MemFlagsData = MemFlagsData::trusted();
/// For loads of data that lives for the whole program and never changes after it starts: the
/// `Runtime.entries` table.
const IMMUTABLE: MemFlagsData = MemFlagsData::trusted().with_readonly(true).with_can_move(true);
/// For loads of an object's fields that never change, but whose object the function may free (a
/// closure's captures) or whose address is only valid after a kind check (a closure's fields):
/// `readonly`, but not `can_move`, so the load is not rematerialized after a free or hoisted above
/// the check.
const READONLY: MemFlagsData = MemFlagsData::trusted().with_readonly(true);
/// Where only a mistake of the compiler gets.
const NEVER: TrapCode = TrapCode::unwrap_user(1);
/// Values with more parts than this are filled and emptied by `runtime.rs`: the code for each
/// part costs more than it gives.
const MOST_INLINE: u32 = 8;

/// What the code of every function needs.
pub struct Env<'a> {
    pub facts: &'a Facts,
    pub borrow: &'a crate::borrow::BorrowPlan,
    pub returns: &'a crate::unbox_ret::ReturnPlan,
    pub chunks: &'a [Chunk],
    pub functions: &'a [Option<milo_ir::FnId>],
    pub config: TargetFrontendConfig,
}

/// The signature of a function: how many calls wait, its captures, and two words for each
/// argument. `ret_count` is `1` for normal returns, or `2`/`3` for unboxed tuple returns.
/// Everything is a jump away from its tail calls, as `CallConv::Tail` promises.
pub fn signature(arity: usize, ret_count: usize) -> Signature {
    let mut sig = Signature::new(CallConv::Tail);
    sig.params = vec![AbiParam::new(I64); 2 + 2 * arity];
    sig.returns = vec![AbiParam::new(I64); 2 * ret_count];
    sig
}

/// A value: its two words, and what they can be.
#[derive(Clone, Copy)]
struct Val {
    w0: V,
    w1: V,
    k: Kinds,
}

struct Emit<'a, 'b> {
    env: &'a Env<'a>,
    chunk: &'a Chunk,
    id: usize,
    b: FunctionBuilder<'b>,
    vars: Vec<Option<(Variable, Variable)>>,
    regs: Vec<Kinds>,
    borrowed: Vec<bool>,
    /// The registers that the current instruction has moved the value out of.
    taken: Vec<Reg>,
    blocks: HashMap<u32, Block>,
    depth: V,
    captures: V,
    stop: Option<Block>,
    deep: Option<Block>,
    /// What the code has the addresses of, in the order of the numbers that it uses for them.
    addresses: &'a mut Vec<Address>,
    symbols: HashMap<Address, GlobalValue>,
    helpers: HashMap<u32, FuncRef>,
    signatures: HashMap<(usize, usize), SigRef>,
    direct: HashMap<u32, FuncRef>,
    /// For values that go to `runtime.rs` in a row.
    slot: Option<(StackSlot, u32)>,
}

/// The names that the code of a function has for other ones are in this namespace, by number.
pub const FUNCTIONS: u32 = 0;
/// And its names for `Address`es are in this one, by their place in the list.
pub const ADDRESSES: u32 = 1;

/// Emits the code of a function, and returns the addresses in it.
pub fn emit(env: &Env, id: usize, func: &mut Function, ctx: &mut FunctionBuilderContext) -> Vec<Address> {
    let mut addresses = Vec::new();
    let chunk = &env.chunks[id];
    let starts = env.facts.starts(chunk, id);
    let mut b = FunctionBuilder::new(func, ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let params = b.block_params(entry).to_vec();
    let elided = env.returns.elided_return_blocks[id].clone();
    let blocks = starts.keys().filter(|at| !elided.contains(at)).map(|at| (*at, b.create_block())).collect();
    let mut e = Emit {
        env,
        chunk,
        id,
        b,
        vars: vec![None; chunk.regs as usize],
        regs: Vec::new(),
        borrowed: Vec::new(),
        taken: Vec::new(),
        blocks,
        depth: params[0],
        captures: params[1],
        stop: None,
        deep: None,
        addresses: &mut addresses,
        symbols: HashMap::new(),
        helpers: HashMap::new(),
        signatures: HashMap::new(),
        direct: HashMap::new(),
        slot: None,
    };
    for i in 0..chunk.arity as usize {
        e.write(i as Reg, params[2 + 2 * i], params[3 + 2 * i]);
    }
    let first = e.blocks[&0];
    e.b.ins().jump(first, &[]);
    for (start, regs) in &starts {
        if elided.contains(start) {
            continue;
        }
        e.b.switch_to_block(e.blocks[start]);
        e.regs = regs.clone();
        e.borrowed = env.borrow.block_starts[id][start].clone();
        let mut at = *start as usize;
        loop {
            let op = chunk.code[at];
            if env.returns.fused_return[id].contains(&at) {
                e.emit_fused_return(op);
                e.taken.clear();
                break;
            }
            if !env.returns.skip_op[id].contains(&at) {
                e.op(op, at, at as u32 + 1);
            }
            e.taken.clear();
            let mut regs = std::mem::take(&mut e.regs);
            let goes_on = env.facts.step(chunk, id, op, &mut regs, &mut |_, _| {});
            e.regs = regs;
            crate::borrow::step_borrowed(chunk, op, env.borrow.write_borrowed[id][at], &mut e.borrowed);
            at += 1;
            if !goes_on || ends_block(op) {
                break;
            }
            if let Some(next) = e.blocks.get(&(at as u32)) {
                let next = *next;
                e.b.ins().jump(next, &[]);
                break;
            }
        }
    }
    if let Some(deep) = e.deep {
        e.b.switch_to_block(deep);
        let runtime = e.runtime();
        let args = [runtime, e.depth];
        e.helper(Helper::too_deep, &args, 0);
        e.stop_here_raw();
    }
    if let Some(stop) = e.stop {
        e.b.switch_to_block(stop);
        let ret_count = env.returns.ret_arity[id];
        let kind = e.int(u64::from(STOPPED));
        let zero = e.int(0);
        let mut vals = vec![zero; 2 * ret_count];
        vals[0] = kind;
        e.b.ins().return_(&vals);
    }
    e.b.seal_all_blocks();
    e.b.finalize(env.config);
    addresses
}

/// The instructions that go to one of two places. They end with both jumps.
fn ends_block(op: Op) -> bool {
    matches!(
        op,
        Op::JumpBool { .. }
            | Op::JumpCompare { .. }
            | Op::JumpNotTuple { .. }
            | Op::JumpNotCtor { .. }
            | Op::JumpNotType { .. }
            | Op::JumpNotModule { .. }
            | Op::JumpField { .. }
            | Op::JumpNotInRange { .. }
            | Op::IterNext { .. }
            | Op::TryFn { .. }
    )
}

/// The first word of a value of these kinds, if it is always the same.
fn first_word(k: Kinds) -> Option<u64> {
    let k = k & !FULL;
    let same = only(UNIT) | only(INT) | only(FLOAT) | (SHARED & !CTORS);
    (k.count_ones() == 1 && k & same != 0).then(|| u64::from(k.trailing_zeros()))
}

/// Makes the function that Rust calls: `(code, captures, arguments, result)`.
pub fn emit_entry(arity: usize, func: &mut Function, ctx: &mut FunctionBuilderContext, config: TargetFrontendConfig) {
    func.signature = Signature::new(config.default_call_conv);
    func.signature.params = vec![AbiParam::new(I64); 4];
    let mut b = FunctionBuilder::new(func, ctx);
    let sig = b.import_signature(signature(arity, 1));
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let &[code, captures, from, to] = b.block_params(entry) else { unreachable!("four parameters") };
    let mut args = vec![b.ins().iconst(I64, 0), captures];
    for i in 0..2 * arity as i32 {
        args.push(b.ins().load(I64, TRUSTED, from, 8 * i));
    }
    let call = b.ins().call_indirect(sig, code, &args);
    let &[w0, w1] = b.inst_results(call) else { unreachable!("two results") };
    b.ins().store(TRUSTED, w0, to, 0);
    b.ins().store(TRUSTED, w1, to, 8);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize(config);
}

macro_rules! helper {
    ($e:expr, $f:ident, [$($arg:expr),*], $results:expr) => {{
        let args = [$($arg),*];
        $e.helper(Helper::$f, &args, $results)
    }};
}

impl Emit<'_, '_> {
    // ---- Small things --------------------------------------------------------------------------

    fn int(&mut self, n: u64) -> V {
        self.b.ins().iconst(I64, n as i64)
    }

    /// The code has a number for an address, because it isn't known until the program runs.
    fn name(&mut self, of: Address) -> ExternalName {
        let index = self.addresses.len() as u32;
        self.addresses.push(of);
        ExternalName::user(self.b.func.declare_imported_user_function(UserExternalName { namespace: ADDRESSES, index }))
    }

    fn address(&mut self, of: Address) -> V {
        let symbol = match self.symbols.get(&of) {
            Some(s) => *s,
            None => {
                let name = self.name(of);
                let data = GlobalValueData::Symbol { name, offset: 0.into(), colocated: false, tls: false };
                let symbol = self.b.create_global_value(data);
                self.symbols.insert(of, symbol);
                symbol
            }
        };
        self.b.ins().symbol_value(I64, symbol)
    }

    fn runtime(&mut self) -> V {
        self.address(Address::Runtime)
    }

    fn load(&mut self, at: V, offset: i32) -> V {
        self.b.ins().load(I64, TRUSTED, at, offset)
    }

    /// Reads an object's field that never changes, without moving the load.
    fn load_readonly(&mut self, at: V, offset: i32) -> V {
        self.b.ins().load(I64, READONLY, at, offset)
    }

    fn store(&mut self, v: V, at: V, offset: i32) {
        self.b.ins().store(TRUSTED, v, at, offset);
    }

    fn cold(&mut self) -> Block {
        let block = self.b.create_block();
        self.b.set_cold_block(block);
        block
    }

    /// A block with two parameters, for a value.
    fn join(&mut self) -> Block {
        let block = self.b.create_block();
        self.b.append_block_param(block, I64);
        self.b.append_block_param(block, I64);
        block
    }

    fn joined(&mut self, block: Block, k: Kinds) -> Val {
        self.b.switch_to_block(block);
        let &[w0, w1] = self.b.block_params(block) else { unreachable!("made by `join`") };
        self.val(w0, w1, k)
    }

    /// The first word is made again if it is known, so nobody keeps it.
    fn val(&mut self, w0: V, w1: V, k: Kinds) -> Val {
        let w0 = first_word(k).map_or(w0, |w| self.int(w));
        Val { w0, w1, k }
    }

    fn give(&mut self, to: Block, w0: V, w1: V) {
        self.b.ins().jump(to, &[BlockArg::Value(w0), BlockArg::Value(w1)]);
    }

    /// Calls a function of `runtime.rs`.
    fn helper(&mut self, f: Helper, args: &[V], results: usize) -> Vec<V> {
        let signature = *self.signatures.entry((args.len(), results)).or_insert_with(|| {
            let mut sig = Signature::new(self.env.config.default_call_conv);
            sig.params = vec![AbiParam::new(I64); args.len()];
            sig.returns = vec![AbiParam::new(I64); results];
            self.b.import_signature(sig)
        });
        let f = match self.helpers.get(&(f as u32)) {
            Some(f) => *f,
            None => {
                let name = self.name(Address::Helper(f as u32));
                let r = self.b.import_function(ExtFuncData { name, signature, colocated: true, patchable: false });
                self.helpers.insert(f as u32, r);
                r
            }
        };
        let call = self.b.ins().call(f, args);
        self.b.inst_results(call).to_vec()
    }

    /// Where the code goes when the program has stopped.
    fn stop(&mut self) -> Block {
        match self.stop {
            Some(b) => b,
            None => {
                let b = self.cold();
                self.stop = Some(b);
                b
            }
        }
    }

    /// Releases everything the function owns, plus `extra` values that the caller has moved out
    /// of registers but still owns (such as arguments passed to borrowed parameters).
    fn release_frame(&mut self, extra: &[Val]) {
        if !self.env.returns.release_on_stop[self.id] {
            return;
        }
        for &v in extra {
            if v.k & SHARED != 0 {
                helper!(self, drop_any, [v.w0, v.w1], 0);
            }
        }
        for r in 0..self.regs.len() as Reg {
            let shared = !self.is_borrowed(r)
                && !self.is_elided(r)
                && self.regs[r as usize] & SHARED != 0
                && !self.taken.contains(&r);
            if shared {
                let v = self.reg(r);
                helper!(self, drop_any, [v.w0, v.w1], 0);
            }
        }
        if self.env.facts.captured[self.id] {
            helper!(self, drop_captures_any, [self.captures], 0);
        }
    }

    fn stop_here(&mut self) {
        self.release_frame(&[]);
        self.stop_here_raw();
    }

    fn stop_here_raw(&mut self) {
        let stop = self.stop();
        self.b.ins().jump(stop, &[]);
    }

    /// Where the code goes when calls are too deep.
    fn deep_block(&mut self) -> Block {
        match self.deep {
            Some(b) => b,
            None => {
                let b = self.cold();
                self.deep = Some(b);
                b
            }
        }
    }

    /// Goes on if a call that gave `w0` didn't stop. If it stopped, releases `extra` and the
    /// rest of this frame before returning `STOPPED`.
    fn go_on_releasing(&mut self, w0: V, extra: &[Val]) {
        if !self.env.returns.release_on_stop[self.id] {
            let (stop, next) = (self.stop(), self.b.create_block());
            let kind = self.b.ins().ireduce(I32, w0);
            let stopped = self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(STOPPED));
            self.b.ins().brif(stopped, stop, &[], next, &[]);
            self.b.switch_to_block(next);
            return;
        }
        let (stop_path, next) = (self.cold(), self.b.create_block());
        let kind = self.b.ins().ireduce(I32, w0);
        let stopped = self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(STOPPED));
        self.b.ins().brif(stopped, stop_path, &[], next, &[]);
        self.b.switch_to_block(stop_path);
        self.release_frame(extra);
        self.stop_here_raw();
        self.b.switch_to_block(next);
    }

    fn go_on(&mut self, w0: V) {
        self.go_on_releasing(w0, &[]);
    }

    fn checked(&mut self, words: Vec<V>, k: Kinds) -> Val {
        self.go_on(words[0]);
        self.val(words[0], words[1], k)
    }

    fn kind(&mut self, v: Val) -> V {
        self.b.ins().ireduce(I32, v.w0)
    }

    /// The tag, name or `Bool` in the first word.
    fn second_half(&mut self, w0: V) -> V {
        let high = self.b.ins().ushr_imm_s(w0, 32);
        self.b.ins().ireduce(I32, high)
    }

    /// Whether a value is of one of the kinds in `of`, or `None` if it always is.
    fn is(&mut self, v: Val, of: Kinds) -> Option<V> {
        if v.k & !of & !FULL == 0 {
            return None;
        }
        // Only what it can be has to be told apart.
        let of = of & v.k & !FULL;
        let kind = self.kind(v);
        Some(if of.count_ones() <= 1 {
            let kind_of = if of == 0 { 255 } else { of.trailing_zeros() };
            self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(kind_of))
        } else {
            let set = self.b.ins().iconst(I32, i64::from(of));
            let bit = self.b.ins().ushr(set, kind);
            self.b.ins().band_imm_s(bit, 1)
        })
    }

    /// Goes on in a new block if `v` is of one of these kinds, and to `other` if it isn't.
    fn expect(&mut self, v: Val, of: Kinds, other: &mut Option<Block>) {
        if let Some(is) = self.is(v, of) {
            let other = *other.get_or_insert_with(|| {
                let block = self.b.create_block();
                self.b.set_cold_block(block);
                block
            });
            let next = self.b.create_block();
            self.b.ins().brif(is, next, &[], other, &[]);
            self.b.switch_to_block(next);
        }
    }

    // ---- Registers -----------------------------------------------------------------------------

    fn is_borrowed(&self, r: Reg) -> bool {
        self.borrowed[r as usize]
    }

    fn writes_borrowed(&self, at: usize) -> bool {
        self.env.borrow.write_borrowed[self.id][at]
    }

    fn param_borrowed(&self, id: u32, k: usize) -> bool {
        self.env.borrow.params[id as usize][k]
    }

    fn skip_retain_at(&self, at: usize) -> bool {
        self.env.borrow.skip_retain[self.id].contains_key(&at)
    }

    fn skipped_args_at(&self, at: usize) -> Option<&[bool]> {
        self.env.borrow.skipped_args[self.id].get(&at).map(Vec::as_slice)
    }

    fn tail_as_call_at(&self, at: usize) -> bool {
        self.env.borrow.tail_as_call[self.id].contains_key(&at)
    }

    fn write(&mut self, r: Reg, w0: V, w1: V) {
        let b = &mut self.b;
        let (v0, v1) = *self.vars[r as usize].get_or_insert_with(|| (b.declare_var(I64), b.declare_var(I64)));
        self.b.def_var(v0, w0);
        self.b.def_var(v1, w1);
    }

    fn reg(&mut self, r: Reg) -> Val {
        let k = if self.taken.contains(&r) { only(UNIT) } else { self.regs[r as usize] };
        let b = &mut self.b;
        let (v0, v1) = *self.vars[r as usize].get_or_insert_with(|| (b.declare_var(I64), b.declare_var(I64)));
        let w0 = match first_word(k) {
            Some(w) => self.int(w),
            None => self.b.use_var(v0),
        };
        let w1 = if k & !FULL == only(UNIT) { self.int(0) } else { self.b.use_var(v1) };
        Val { w0, w1, k }
    }

    /// Looks at an operand. It keeps its owner.
    fn see(&mut self, s: Src) -> Val {
        match s.kind() {
            Src::COPY | Src::TAKE => self.reg(s.index() as Reg),
            Src::CONST => {
                let v = &self.chunk.consts[s.index()];
                let (w0, w1) = words(v);
                let w1 = match w1 {
                    Some(n) => self.int(n),
                    None => self.address(Address::Const(s.index() as u32)),
                };
                Val { w0: self.int(w0), w1, k: kinds::of_value(v) }
            }
            _ => {
                let k = self.env.facts.read(self.chunk, self.id, &self.regs, s);
                let all = self.load_readonly(self.captures, MANY);
                let w0 = self.load_readonly(all, 16 * s.index() as i32);
                let w1 = self.load_readonly(all, 16 * s.index() as i32 + 8);
                self.val(w0, w1, k)
            }
        }
    }

    fn value_at(&mut self, at: V, offset: i32, k: Kinds) -> Val {
        let w0 = self.load(at, offset);
        let w1 = self.load(at, offset + 8);
        self.val(w0, w1, k)
    }

    /// Reads an operand to keep it.
    fn get(&mut self, s: Src) -> Val {
        let v = self.see(s);
        if matches!(s.kind(), Src::COPY | Src::TAKE) && self.is_borrowed(s.index() as Reg) {
            self.retain(v);
        } else if s.kind() == Src::TAKE {
            self.taken(s.index() as Reg);
        } else {
            self.retain(v);
        }
        v
    }

    /// Says that a register has nothing any more.
    fn taken(&mut self, r: Reg) {
        if self.regs[r as usize] & SHARED != 0 {
            let zero = self.int(0);
            self.write(r, zero, zero);
        }
        self.taken.push(r);
    }

    fn is_elided(&self, r: Reg) -> bool {
        self.env.returns.elided_regs[self.id][r as usize]
    }

    fn set(&mut self, r: Reg, v: Val) {
        if !self.is_borrowed(r) && !self.is_elided(r) {
            let old = self.reg(r);
            self.release(old);
        }
        self.write(r, v.w0, v.w1);
    }

    /// Another owner for a value.
    fn retain(&mut self, v: Val) {
        if v.k & SHARED == 0 {
            return;
        }
        let done = self.b.create_block();
        if v.k & PLAIN != 0 {
            let shared = self.b.create_block();
            self.if_shared(v, shared, done);
            self.b.switch_to_block(shared);
        }
        self.one_more(v.w1);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    fn if_shared(&mut self, v: Val, shared: Block, plain: Block) {
        let kind = self.kind(v);
        let is = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, kind, i64::from(STRING));
        self.b.ins().brif(is, shared, &[], plain, &[]);
    }

    fn one_more(&mut self, at: V) {
        let owners = self.load(at, 0);
        let more = self.b.ins().iadd_imm_s(owners, 1);
        self.store(more, at, 0);
    }

    /// One owner less, and frees the value if it was the last one.
    fn release(&mut self, v: Val) {
        if v.k & SHARED == 0 {
            return;
        }
        let done = self.b.create_block();
        if v.k & PLAIN != 0 {
            let shared = self.b.create_block();
            self.if_shared(v, shared, done);
            self.b.switch_to_block(shared);
        }
        if v.k & only(INTERNAL) != 0 {
            helper!(self, drop_value, [v.w0, v.w1], 0);
        } else {
            let last = self.b.create_block();
            self.one_less(v.w1, last, done);
            self.b.switch_to_block(last);
            helper!(self, drop_last, [v.w0, v.w1], 0);
        }
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    /// Takes one owner away. Goes to `last` if that was the last one, and to `done` if not.
    fn one_less(&mut self, at: V, last: Block, done: Block) {
        let owners = self.load(at, 0);
        let fewer = self.b.ins().iadd_imm_s(owners, -1);
        self.store(fewer, at, 0);
        self.b.ins().brif(fewer, done, &[], last, &[]);
    }

    /// Frees everything that the function has.
    fn release_all(&mut self) {
        for r in 0..self.regs.len() as Reg {
            let shared = !self.is_borrowed(r)
                && !self.is_elided(r)
                && self.regs[r as usize] & SHARED != 0
                && !self.taken.contains(&r);
            if shared {
                let v = self.reg(r);
                self.release(v);
            }
        }
    }

    fn release_captures(&mut self) {
        if !self.env.facts.captured[self.id] {
            return;
        }
        let (some, last, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(self.captures, some, &[], done, &[]);
        self.b.switch_to_block(some);
        self.one_less(self.captures, last, done);
        self.b.switch_to_block(last);
        helper!(self, drop_captures, [self.captures], 0);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    // ---- Values in a row -----------------------------------------------------------------------

    /// Memory for `count` values. There is only one, for one call at a time.
    fn row(&mut self, count: u32) -> V {
        let count = count.max(1);
        let slot = match self.slot {
            Some((slot, size)) if size >= count => slot,
            _ => {
                let slot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16 * count, 3));
                self.slot = Some((slot, count));
                slot
            }
        };
        self.b.ins().stack_addr(I64, slot, 0)
    }

    fn put_row(&mut self, vals: &[Val]) -> V {
        let at = self.row(vals.len() as u32);
        for (i, v) in vals.iter().enumerate() {
            self.store(v.w0, at, 16 * i as i32);
            self.store(v.w1, at, 16 * i as i32 + 8);
        }
        at
    }

    /// Moves values out of registers in a row as owned values.
    fn take_row(&mut self, first: Reg, count: u32) -> Vec<Val> {
        (first..first + count)
            .map(|r| {
                let v = self.reg(r);
                if self.is_borrowed(r) {
                    self.retain(v);
                } else {
                    self.taken(r);
                }
                v
            })
            .collect()
    }

    // ---- Cells ---------------------------------------------------------------------------------

    /// A cell of 1 to 4 values, in the place of the one that is in `to` if it has no other
    /// owner. Then `to` has nothing any more.
    fn cell(&mut self, to: Reg, vals: &[Val]) -> V {
        let same = [only(CTOR1), PAIRS, TRIPLES, QUADS][vals.len() - 1];
        if self.is_borrowed(to) {
            return self.new_cell(vals);
        }
        let old = self.reg(to);
        if old.k & same == 0 {
            self.release(old);
            return self.new_cell(vals);
        }
        let done = self.b.create_block();
        self.b.append_block_param(done, I64);
        let (reuse, other) = (self.b.create_block(), self.b.create_block());
        if let Some(is) = self.is(old, same) {
            let next = self.b.create_block();
            self.b.ins().brif(is, next, &[], other, &[]);
            self.b.switch_to_block(next);
        }
        let owners = self.load(old.w1, 0);
        let one = self.b.ins().icmp_imm_s(IntCC::Equal, owners, 1);
        self.b.ins().brif(one, reuse, &[], other, &[]);

        self.b.switch_to_block(reuse);
        if old.k & FULL != 0 {
            let fields = self.b.ins().iadd_imm_s(old.w1, i64::from(OWNED));
            let count = self.int(vals.len() as u64);
            helper!(self, empty_fields, [fields, count], 0);
        }
        for (i, v) in vals.iter().enumerate() {
            self.store(v.w0, old.w1, OWNED + 16 * i as i32);
            self.store(v.w1, old.w1, OWNED + 16 * i as i32 + 8);
        }
        self.b.ins().jump(done, &[BlockArg::Value(old.w1)]);

        self.b.switch_to_block(other);
        self.release(old);
        let new = self.new_cell(vals);
        self.b.ins().jump(done, &[BlockArg::Value(new)]);
        self.b.switch_to_block(done);
        self.b.block_params(done)[0]
    }

    /// `cell` for more values. The one that is there has to have as many.
    fn large_cell(&mut self, to: Reg, tag: Option<Tag>, vals: &[Val]) -> V {
        let old = if self.is_borrowed(to) {
            Val { w0: self.int(0), w1: self.int(0), k: only(UNIT) }
        } else {
            self.reg(to)
        };
        let done = self.b.create_block();
        self.b.append_block_param(done, I64);
        if old.k & MANYS != 0 && vals.len() as u32 <= MOST_INLINE {
            let (large, own, reuse, other) = (self.b.create_block(), self.b.create_block(), self.b.create_block(), self.b.create_block());
            match self.is(old, MANYS) {
                Some(is) => self.b.ins().brif(is, large, &[], other, &[]),
                None => self.b.ins().jump(large, &[]),
            };
            self.b.switch_to_block(large);
            let owners = self.load(old.w1, 0);
            let one = self.b.ins().icmp_imm_s(IntCC::Equal, owners, 1);
            self.b.ins().brif(one, own, &[], other, &[]);
            self.b.switch_to_block(own);
            let has = self.load(old.w1, MANY_COUNT);
            let same = self.b.ins().icmp_imm_s(IntCC::Equal, has, vals.len() as i64);
            self.b.ins().brif(same, reuse, &[], other, &[]);

            self.b.switch_to_block(reuse);
            let at = self.load(old.w1, MANY);
            if old.k & FULL != 0 {
                let count = self.int(vals.len() as u64);
                helper!(self, empty_fields, [at, count], 0);
            }
            for (i, v) in vals.iter().enumerate() {
                self.store(v.w0, at, 16 * i as i32);
                self.store(v.w1, at, 16 * i as i32 + 8);
            }
            self.b.ins().jump(done, &[BlockArg::Value(old.w1)]);
            self.b.switch_to_block(other);
        }
        let at = self.put_row(vals);
        let (tag, count) = (self.int(u64::from(tag.map_or(u32::MAX, |t| t.0))), self.int(vals.len() as u64));
        let v = helper!(self, many, [tag, at, count, old.w0, old.w1], 2);
        self.b.ins().jump(done, &[BlockArg::Value(v[1])]);
        self.b.switch_to_block(done);
        self.b.block_params(done)[0]
    }

    fn new_cell(&mut self, vals: &[Val]) -> V {
        match vals {
            [a] => helper!(self, cell1, [a.w0, a.w1], 1)[0],
            [a, b] => helper!(self, cell2, [a.w0, a.w1, b.w0, b.w1], 1)[0],
            [_, _, _] => {
                let at = self.put_row(vals);
                helper!(self, cell3, [at], 1)[0]
            }
            [_, _, _, _] => {
                let at = self.put_row(vals);
                helper!(self, cell4, [at], 1)[0]
            }
            _ => unreachable!("a cell has 1 to 4 values"),
        }
    }

    /// Puts a constructor or a tuple in a register.
    fn make(&mut self, to: Reg, tag: Option<Tag>, vals: &[Val]) {
        let count = vals.len() as u32;
        let kind = if tag.is_some() { ctor(count) } else { tuple(count) };
        let w0 = u64::from(kind) | u64::from(tag.map_or(0, |t| t.0)) << 32;
        let v = match count {
            0 => {
                if !self.is_borrowed(to) {
                    let old = self.reg(to);
                    self.release(old);
                }
                Val { w0: self.int(w0), w1: self.int(0), k: only(kind) }
            }
            1..=4 => {
                let w1 = self.cell(to, vals);
                Val { w0: self.int(w0), w1, k: only(kind) | FULL }
            }
            _ => {
                let w1 = self.large_cell(to, tag, vals);
                Val { w0: self.int(w0), w1, k: only(kind) | FULL }
            }
        };
        self.write(to, v.w0, v.w1);
    }

    fn unpack(&mut self, at: usize, of: Reg, first: Reg, mask: u32, size: u32) {
        if self.is_borrowed(of) {
            return self.unpack_borrowed(at, of, first, mask);
        }
        let v = self.reg(of);
        self.taken(of);
        let parts: Vec<Reg> = (0..32).filter(|i| mask >> i & 1 == 1).collect();
        for i in &parts {
            if !self.is_borrowed(first + i) {
                let old = self.reg(first + i);
                self.release(old);
            }
        }
        let k = v.k & !FULL;
        let small = [(only(CTOR1), 1), (PAIRS, 2), (TRIPLES, 3), (QUADS, 4)].into_iter().find(|(of, _)| k & !of == 0);
        // Where the parts start, and how many there are.
        let (at, offset, count) = match small {
            Some((_, count)) => (v.w1, OWNED, count),
            None if k & !MANYS == 0 && parts.len() <= 16 => (self.load(v.w1, MANY), 0, size),
            None => return self.unpack_any(v, of, first, &parts, mask),
        };
        let (own, copy, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        let owners = self.load(v.w1, 0);
        let one = self.b.ins().icmp_imm_s(IntCC::Equal, owners, 1);
        self.b.ins().brif(one, own, &[], copy, &[]);

        self.b.switch_to_block(own);
        if count > MOST_INLINE {
            self.unpack_any(v, of, first, &parts, mask);
        } else {
            for i in 0..count {
                let offset = offset + 16 * i as i32;
                let part = self.value_at(at, offset, ANY);
                // `Unit`, which has nothing in its other bytes.
                let unit = self.b.ins().iconst(I32, 0);
                self.b.ins().store(TRUSTED, unit, at, offset);
                if parts.contains(&i) {
                    self.write(first + i, part.w0, part.w1);
                } else {
                    self.release(part);
                }
            }
            self.write(of, v.w0, v.w1);
        }
        self.b.ins().jump(done, &[]);

        self.b.switch_to_block(copy);
        for i in &parts {
            let part = self.value_at(at, offset + 16 * *i as i32, ANY);
            self.retain(part);
            self.write(first + i, part.w0, part.w1);
        }
        let fewer = self.b.ins().iadd_imm_s(owners, -1);
        self.store(fewer, v.w1, 0);
        let unit = self.int(0);
        self.write(of, unit, unit);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    /// Unpacks fields from a borrowed value without touching its refcount or emptying its cell.
    fn unpack_borrowed(&mut self, at: usize, of: Reg, first: Reg, mask: u32) {
        let v = self.reg(of);
        let parts: Vec<Reg> = (0..32).filter(|i| mask >> i & 1 == 1).collect();
        let out_borrowed = self.writes_borrowed(at);
        let k = v.k & !FULL;
        let small = only(CTOR1) | PAIRS | TRIPLES | QUADS;
        let (ptr, offset) = if k & !small == 0 {
            (Some(v.w1), OWNED)
        } else if k & !MANYS == 0 {
            (Some(self.load(v.w1, MANY)), 0)
        } else {
            (None, 0)
        };
        for i in parts {
            let part = match ptr {
                Some(ptr) => self.value_at(ptr, offset + 16 * i as i32, ANY),
                None => {
                    let idx = self.int(i.into());
                    let w = helper!(self, part_borrowed, [v.w0, v.w1, idx], 2);
                    self.val(w[0], w[1], ANY)
                }
            };
            let dst = first + i;
            if !out_borrowed {
                self.retain(part);
            }
            self.set(dst, part);
        }
    }

    /// The same for a value that can be of several sizes, or that has many parts.
    fn unpack_any(&mut self, v: Val, of: Reg, first: Reg, parts: &[Reg], mask: u32) {
        // The first register of the row is for the value.
        let count = parts.last().map_or(0, |i| i + 1);
        let at = self.row(count + 1);
        for i in 0..count + 1 {
            let unit = self.int(0);
            self.store(unit, at, 16 * i as i32);
        }
        let (n, mask) = (self.int(u64::from(count + 1)), self.int(u64::from(mask)));
        let left = helper!(self, unpack, [v.w0, v.w1, at, n, mask], 2);
        self.write(of, left[0], left[1]);
        for i in parts {
            let part = self.value_at(at, 16 * (*i as i32 + 1), ANY);
            self.write(first + i, part.w0, part.w1);
        }
    }

    // ---- Calls ---------------------------------------------------------------------------------

    /// Stops the program if too many calls wait.
    fn check_depth(&mut self) -> V {
        let deep = self.deep_block();
        let (shallow, next) = (self.b.create_block(), self.b.create_block());
        let most = self.b.ins().icmp_imm_s(IntCC::Equal, self.depth, MOST_CALLS as i64);
        if self.env.returns.release_on_stop[self.id] {
            let cleanup = self.cold();
            self.b.ins().brif(most, cleanup, &[], shallow, &[]);
            self.b.switch_to_block(shallow);
            let sp = self.b.ins().get_stack_pointer(I64);
            let end = self.address(Address::StackEnd);
            let low = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, end);
            self.b.ins().brif(low, cleanup, &[], next, &[]);
            self.b.switch_to_block(cleanup);
            self.release_frame(&[]);
            self.b.ins().jump(deep, &[]);
        } else {
            self.b.ins().brif(most, deep, &[], shallow, &[]);
            self.b.switch_to_block(shallow);
            let sp = self.b.ins().get_stack_pointer(I64);
            let end = self.address(Address::StackEnd);
            let low = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, end);
            self.b.ins().brif(low, deep, &[], next, &[]);
        }
        self.b.switch_to_block(next);
        self.b.ins().iadd_imm_s(self.depth, 1)
    }

    fn function(&mut self, id: u32) -> FuncRef {
        match self.direct.get(&id) {
            Some(f) => *f,
            None => {
                let arity = self.env.chunks[id as usize].arity.into();
                let ret_count = self.env.returns.ret_arity[id as usize];
                let signature = self.b.import_signature(signature(arity, ret_count));
                let name = UserExternalName { namespace: FUNCTIONS, index: id };
                let name = ExternalName::user(self.b.func.declare_imported_user_function(name));
                let f = self.b.import_function(ExtFuncData { name, signature, colocated: true, patchable: false });
                self.direct.insert(id, f);
                f
            }
        }
    }

    fn call_known(&mut self, at: usize, to: Reg, id: u32, first: Reg, captures: V, own_captures: bool) {
        let frees = self.env.returns.release_on_stop[self.id];
        let mut captures = if !frees && own_captures { self.own_captures() } else { captures };
        let depth_early = frees.then(|| self.check_depth());
        let arity = self.env.chunks[id as usize].arity as usize;
        let skipped = self.skipped_args_at(at).map(|s| s.to_vec());
        let mut vals = Vec::with_capacity(arity);
        let mut release_after = Vec::new();
        for k in 0..arity {
            let r = first + k as Reg;
            let v = self.reg(r);
            if self.param_borrowed(id, k) {
                if !self.is_borrowed(r) {
                    self.taken(r);
                    let was_skipped = skipped.as_ref().is_some_and(|s| s[k]);
                    if !was_skipped {
                        release_after.push(v);
                    }
                }
            } else if self.is_borrowed(r) {
                self.retain(v);
            } else {
                self.taken(r);
            }
            vals.push(v);
        }
        let depth = depth_early.unwrap_or_else(|| self.check_depth());
        if frees && own_captures {
            captures = self.own_captures();
        }
        let mut args = vec![depth, captures];
        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
        let f = self.function(id);
        let call = self.b.ins().call(f, &args);
        let words = self.b.inst_results(call).to_vec();
        let ret_count = self.env.returns.ret_arity[id as usize];
        if ret_count == 1 {
            self.go_on_releasing(words[0], &release_after);
            let v = self.val(words[0], words[1], self.env.facts.results[id as usize]);
            for arg in release_after {
                self.release(arg);
            }
            self.set(to, v);
        } else {
            self.go_on_releasing(words[0], &release_after);
            for arg in release_after {
                self.release(arg);
            }
            if let Some(fused) = self.env.returns.call_fused[self.id].get(&at).cloned() {
                match fused {
                    crate::unbox_ret::FusedCall::Unpack { dst, mask } => {
                        let to_overwritten = (0..ret_count)
                            .any(|i| (mask >> i) & 1 == 1 && dst + i as Reg == to);
                        if !to_overwritten {
                            let zero = self.int(0);
                            self.set(to, Val { w0: zero, w1: zero, k: only(UNIT) });
                            self.taken.push(to);
                        }
                        for i in 0..ret_count {
                            let elem = Val { w0: words[2 * i], w1: words[2 * i + 1], k: ANY };
                            if (mask >> i) & 1 == 1 {
                                self.set(dst + i as Reg, elem);
                            } else {
                                self.release(elem);
                            }
                        }
                    }
                    crate::unbox_ret::FusedCall::TupleGets { gets } => {
                        // `to` is completely elided (`is_elided(to) == true`).
                        for i in 0..ret_count {
                            let elem = Val { w0: words[2 * i], w1: words[2 * i + 1], k: ANY };
                            let dsts: Vec<Reg> = gets.iter().filter(|&&(_, idx)| idx == i).map(|&(d, _)| d).collect();
                            if dsts.is_empty() {
                                self.release(elem);
                            } else {
                                for &dst in &dsts[1..] {
                                    self.retain(elem);
                                    self.set(dst, elem);
                                }
                                self.set(dsts[0], elem);
                            }
                        }
                    }
                }
            } else {
                let elems: Vec<Val> = (0..ret_count)
                    .map(|i| Val { w0: words[2 * i], w1: words[2 * i + 1], k: ANY })
                    .collect();
                self.make(to, None, &elems);
            }
        }
    }

    /// Emits a fused `Tuple2`/`Tuple` + `Return` for an unboxed-tuple-returning function, avoiding
    /// heap allocation of the returned tuple cell.
    fn emit_fused_return(&mut self, op: Op) {
        let vals = match op {
            Op::Tuple2 { a, b, .. } => vec![self.get(a), self.get(b)],
            Op::Tuple { first, count, .. } => self.take_row(first, count),
            _ => unreachable!("only Tuple2/Tuple are fused with Return"),
        };
        self.release_all();
        self.release_captures();
        let words: Vec<V> = vals.iter().flat_map(|v| [v.w0, v.w1]).collect();
        self.b.ins().return_(&words);
    }

    /// Unpacks an already-boxed `Tuple2`/`Tuple3` and returns its elements unboxed.
    fn return_unboxed_tuple(&mut self, value: Src, k: usize) {
        let v = self.get(value);
        let (own, copy, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        for _ in 0..2 * k {
            self.b.append_block_param(done, I64);
        }
        let owners = self.load(v.w1, 0);
        let one = self.b.ins().icmp_imm_s(IntCC::Equal, owners, 1);
        self.b.ins().brif(one, own, &[], copy, &[]);

        self.b.switch_to_block(own);
        let mut own_args = Vec::with_capacity(2 * k);
        for i in 0..k {
            let offset = OWNED + 16 * i as i32;
            let part = self.value_at(v.w1, offset, ANY);
            let unit = self.b.ins().iconst(I32, 0);
            self.b.ins().store(TRUSTED, unit, v.w1, offset);
            own_args.push(BlockArg::Value(part.w0));
            own_args.push(BlockArg::Value(part.w1));
        }
        helper!(self, drop_value, [v.w0, v.w1], 0);
        self.b.ins().jump(done, &own_args);

        self.b.switch_to_block(copy);
        let mut copy_args = Vec::with_capacity(2 * k);
        for i in 0..k {
            let offset = OWNED + 16 * i as i32;
            let part = self.value_at(v.w1, offset, ANY);
            self.retain(part);
            copy_args.push(BlockArg::Value(part.w0));
            copy_args.push(BlockArg::Value(part.w1));
        }
        let fewer = self.b.ins().iadd_imm_s(owners, -1);
        self.store(fewer, v.w1, 0);
        self.b.ins().jump(done, &copy_args);

        self.b.switch_to_block(done);
        let words = self.b.block_params(done).to_vec();
        self.release_all();
        self.release_captures();
        self.b.ins().return_(&words);
    }

    fn take_tail_args(&mut self, id: u32, first: Reg) -> Vec<Val> {
        let arity = self.env.chunks[id as usize].arity as usize;
        (0..arity)
            .map(|k| {
                let r = first + k as Reg;
                let v = self.reg(r);
                if self.param_borrowed(id, k) {
                    // Soundness guarantees `r` is already borrowed or plain.
                    v
                } else if self.is_borrowed(r) {
                    self.retain(v);
                    v
                } else {
                    self.taken(r);
                    v
                }
            })
            .collect()
    }

    /// Acyclic tail call that passes owned argument(s) to borrowed parameter(s): calls `id`,
    /// releases those arguments and the caller's frame after `id` returns, and returns the result.
    fn tail_call_releasing(&mut self, id: u32, first: Reg, captures: V, own_captures: bool) {
        let frees = self.env.returns.release_on_stop[self.id];
        let mut captures = if !frees && own_captures { self.own_captures() } else { captures };
        let depth_early = frees.then(|| self.check_depth());
        let arity = self.env.chunks[id as usize].arity as usize;
        let mut vals = Vec::with_capacity(arity);
        let mut release_after = Vec::new();
        for k in 0..arity {
            let r = first + k as Reg;
            let v = self.reg(r);
            if self.param_borrowed(id, k) {
                if !self.is_borrowed(r) {
                    self.taken(r);
                    release_after.push(v);
                }
            } else if self.is_borrowed(r) {
                self.retain(v);
            } else {
                self.taken(r);
            }
            vals.push(v);
        }
        let depth = depth_early.unwrap_or_else(|| self.check_depth());
        if frees && own_captures {
            captures = self.own_captures();
        }
        let mut args = vec![depth, captures];
        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
        let f = self.function(id);
        let call = self.b.ins().call(f, &args);
        let words = self.b.inst_results(call).to_vec();
        self.go_on_releasing(words[0], &release_after);
        for arg in release_after {
            self.release(arg);
        }
        self.release_all();
        self.release_captures();
        self.b.ins().return_(&words);
    }

    fn tail_call_known(&mut self, at: usize, id: u32, first: Reg, captures: V) {
        if self.tail_as_call_at(at) {
            return self.tail_call_releasing(id, first, captures, false);
        }
        let vals = self.take_tail_args(id, first);
        self.release_all();
        if id as usize == self.id {
            // What was freed must not be there when the function starts again.
            for r in 0..self.regs.len() as Reg {
                if self.regs[r as usize] & SHARED != 0 {
                    let zero = self.int(0);
                    self.write(r, zero, zero);
                }
            }
            for (i, v) in vals.iter().enumerate() {
                self.write(i as Reg, v.w0, v.w1);
            }
            let start = self.blocks[&0];
            self.b.ins().jump(start, &[]);
            return;
        }
        let mut args = vec![self.depth, captures];
        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
        let f = self.function(id);
        self.b.ins().return_call(f, &args);
    }

    /// Captures for a function that takes the ones of this one.
    fn own_captures(&mut self) -> V {
        let captures = self.captures;
        if self.env.facts.captured[self.id] {
            self.retain_if_captures(captures);
        }
        self.captures
    }

    /// Another owner for `captures`, if there are any.
    fn retain_if_captures(&mut self, captures: V) -> V {
        let (some, done) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(captures, some, &[], done, &[]);
        self.b.switch_to_block(some);
        self.one_more(captures);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        captures
    }

    /// Gets ready to call a closure with `count` arguments. Returns its code and its captures
    /// (borrowed from the closure). Anything else goes to `other`.
    fn closure(&mut self, callee: Val, count: u32, other: &mut Option<Block>) -> (V, V) {
        self.expect(callee, only(CLOSURE), other);
        let id = self.b.ins().uload32(READONLY, callee.w1, CLOSURE_FN);
        let captures = self.load_readonly(callee.w1, CLOSURE_CAPTURES);
        let entries = self.address(Address::Entries);
        let offset = self.b.ins().ishl_imm_s(id, 4);
        let entry = self.b.ins().iadd(entries, offset);
        let arity = self.b.ins().load(I64, IMMUTABLE, entry, 8);
        let (right, wrong) = (self.b.create_block(), self.cold());
        let same = self.b.ins().icmp_imm_s(IntCC::Equal, arity, i64::from(count));
        self.b.ins().brif(same, right, &[], wrong, &[]);
        self.b.switch_to_block(wrong);
        let (runtime, count) = (self.runtime(), self.int(count.into()));
        helper!(self, wrong_arity, [runtime, id, count], 0);
        self.stop_here();

        self.b.switch_to_block(right);
        let code = self.b.ins().load(I64, IMMUTABLE, entry, 0);
        (code, captures)
    }

    fn apply(&mut self, callee: Val, vals: &[Val]) -> Vec<V> {
        let at = self.put_row(vals);
        let (runtime, count) = (self.runtime(), self.int(vals.len() as u64));
        helper!(self, apply, [runtime, callee.w0, callee.w1, at, count], 2)
    }

    // ---- Operators -----------------------------------------------------------------------------

    fn arithmetic(&mut self, op: u8, to: Reg, a: Src, b: Src) {
        let constant = |s: Src| match s.kind() {
            Src::CONST => match &self.chunk.consts[s.index()] {
                milo_vm::Value::Int(n) => Some(*n),
                _ => None,
            },
            _ => None,
        };
        let divisor = constant(b);
        let (a, b) = (self.see(a), self.see(b));
        let both = a.k & b.k & (only(INT) | only(FLOAT));
        let done = self.join();
        let mut other = None;
        if both & only(INT) != 0 {
            let mut floats = None;
            let not_ints = if both & only(FLOAT) != 0 { &mut floats } else { &mut other };
            self.expect(a, only(INT), not_ints);
            self.expect(b, only(INT), not_ints);
            let slow = *other.get_or_insert_with(|| {
                let block = self.b.create_block();
                self.b.set_cold_block(block);
                block
            });
            let result = match op {
                b'/' | b'%' => {
                    // Not 0, and not -1, which can overflow.
                    if divisor.is_none_or(|n| n == 0 || n == -1) {
                        let next = self.b.create_block();
                        let more = self.b.ins().iadd_imm_s(b.w1, 1);
                        let bad = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThanOrEqual, more, 1);
                        self.b.ins().brif(bad, slow, &[], next, &[]);
                        self.b.switch_to_block(next);
                    }
                    if op == b'/' { self.b.ins().sdiv(a.w1, b.w1) } else { self.b.ins().srem(a.w1, b.w1) }
                }
                _ => {
                    let (result, too_big) = match op {
                        b'+' => self.b.ins().sadd_overflow(a.w1, b.w1),
                        b'-' => self.b.ins().ssub_overflow(a.w1, b.w1),
                        _ => self.b.ins().smul_overflow(a.w1, b.w1),
                    };
                    let next = self.b.create_block();
                    self.b.ins().brif(too_big, slow, &[], next, &[]);
                    self.b.switch_to_block(next);
                    result
                }
            };
            let kind = self.int(INT.into());
            self.give(done, kind, result);
            if let Some(floats) = floats {
                self.b.switch_to_block(floats);
            }
            if both & only(FLOAT) != 0 {
                self.floats(op, a, b, done, &mut other);
            }
        } else if both != 0 {
            self.floats(op, a, b, done, &mut other);
        } else {
            let block = self.b.create_block();
            self.b.ins().jump(block, &[]);
            other = Some(block);
        }
        if let Some(other) = other {
            self.b.switch_to_block(other);
            let (runtime, op) = (self.runtime(), self.int(op.into()));
            let v = helper!(self, arithmetic, [runtime, op, a.w0, a.w1, b.w0, b.w1], 2);
            self.go_on(v[0]);
            self.give(done, v[0], v[1]);
        }
        let v = self.joined(done, both);
        self.set(to, v);
    }

    fn bits(&mut self, op: BitOp, to: Reg, a: Src, b: Src) {
        let (a, b) = (self.see(a), self.see(b));
        let done = self.join();
        let mut other = None;
        self.expect(a, only(INT), &mut other);
        self.expect(b, only(INT), &mut other);
        let (x, y) = (a.w1, b.w1);
        let i = self.b.ins();
        let result = match op {
            BitOp::And => i.band(x, y),
            BitOp::Or => i.bor(x, y),
            BitOp::Xor => i.bxor(x, y),
            BitOp::Shl => i.ishl(x, y),
            BitOp::Shr => i.sshr(x, y),
            BitOp::Min => i.smin(x, y),
            BitOp::Max => i.smax(x, y),
        };
        let kind = self.int(INT.into());
        self.give(done, kind, result);
        if let Some(other) = other {
            self.b.switch_to_block(other);
            let (runtime, op) = (self.runtime(), self.int(b'&'.into()));
            helper!(self, arithmetic, [runtime, op, a.w0, a.w1, b.w0, b.w1], 2);
            self.stop_here();
        }
        let v = self.joined(done, only(INT));
        self.set(to, v);
    }

    fn floats(&mut self, op: u8, a: Val, b: Val, done: Block, other: &mut Option<Block>) {
        // There is no instruction for the remainder.
        if op == b'%' {
            let block = *other.get_or_insert_with(|| self.b.create_block());
            self.b.ins().jump(block, &[]);
            return;
        }
        self.expect(a, only(FLOAT), other);
        self.expect(b, only(FLOAT), other);
        let (x, y) = (self.float(a), self.float(b));
        let result = match op {
            b'+' => self.b.ins().fadd(x, y),
            b'-' => self.b.ins().fsub(x, y),
            b'*' => self.b.ins().fmul(x, y),
            _ => self.b.ins().fdiv(x, y),
        };
        let kind = self.int(FLOAT.into());
        let result = self.b.ins().bitcast(I64, MemFlagsData::new(), result);
        self.give(done, kind, result);
    }

    fn float(&mut self, v: Val) -> V {
        self.b.ins().bitcast(types::F64, MemFlagsData::new(), v.w1)
    }

    /// Compares, and goes to one of the two blocks.
    fn compare(&mut self, cmp: Cmp, a: Src, b: Src, yes: Block, no: Block) {
        let (a, b) = (self.see(a), self.see(b));
        let equality = matches!(cmp, Cmp::Eq | Cmp::Ne);
        let both = a.k & b.k & !FULL;
        let code = match cmp {
            Cmp::Eq => IntCC::Equal,
            Cmp::Ne => IntCC::NotEqual,
            Cmp::Lt => IntCC::SignedLessThan,
            Cmp::Le => IntCC::SignedLessThanOrEqual,
            Cmp::Gt => IntCC::SignedGreaterThan,
            Cmp::Ge => IntCC::SignedGreaterThanOrEqual,
        };
        let all = (a.k | b.k) & !FULL;
        // One of these has everything in its first word.
        if equality && all.count_ones() == 1 && all & (only(ATOM) | only(BOOL) | only(CTOR0)) != 0 {
            let is = self.b.ins().bxor(a.w0, b.w0);
            let is = if all == only(BOOL) { self.b.ins().band_imm_s(is, 1 << 32) } else { is };
            let is = self.b.ins().icmp_imm_s(code, is, 0);
            self.b.ins().brif(is, yes, &[], no, &[]);
            return;
        }
        let mut other = None;
        if both & only(INT) != 0 {
            let mut floats = None;
            let not_ints = if both & only(FLOAT) != 0 { &mut floats } else { &mut other };
            self.expect(a, only(INT), not_ints);
            self.expect(b, only(INT), not_ints);
            let is = self.b.ins().icmp(code, a.w1, b.w1);
            self.b.ins().brif(is, yes, &[], no, &[]);
            match floats {
                Some(floats) => self.b.switch_to_block(floats),
                None if both & only(FLOAT) != 0 => unreachable!("both are always `Int`"),
                None => {}
            }
        }
        if both & only(FLOAT) != 0 {
            self.expect(a, only(FLOAT), &mut other);
            self.expect(b, only(FLOAT), &mut other);
            let (x, y) = (self.float(a), self.float(b));
            // With a NaN, only `!=` holds.
            let code = match cmp {
                Cmp::Eq => FloatCC::Equal,
                Cmp::Ne => FloatCC::NotEqual,
                Cmp::Lt => FloatCC::LessThan,
                Cmp::Gt => FloatCC::GreaterThan,
                Cmp::Le => FloatCC::LessThanOrEqual,
                Cmp::Ge => FloatCC::GreaterThanOrEqual,
            };
            let is = self.b.ins().fcmp(code, x, y);
            self.b.ins().brif(is, yes, &[], no, &[]);
        }
        if both & (only(INT) | only(FLOAT)) == 0 {
            let block = self.b.create_block();
            self.b.ins().jump(block, &[]);
            other = Some(block);
        }
        if let Some(other) = other {
            self.b.switch_to_block(other);
            let (runtime, cmp) = (self.runtime(), self.int(cmp as u64));
            let is = helper!(self, compare, [runtime, cmp, a.w0, a.w1, b.w0, b.w1], 1)[0];
            if self.env.returns.release_on_stop[self.id] {
                let (stop_path, next) = (self.cold(), self.b.create_block());
                let stopped = self.b.ins().icmp_imm_s(IntCC::Equal, is, 2);
                self.b.ins().brif(stopped, stop_path, &[], next, &[]);
                self.b.switch_to_block(stop_path);
                self.release_frame(&[]);
                self.stop_here_raw();
                self.b.switch_to_block(next);
            } else {
                let (stop, next) = (self.stop(), self.b.create_block());
                let stopped = self.b.ins().icmp_imm_s(IntCC::Equal, is, 2);
                self.b.ins().brif(stopped, stop, &[], next, &[]);
                self.b.switch_to_block(next);
            }
            self.b.ins().brif(is, yes, &[], no, &[]);
        }
    }

    /// Whether a `Bool` is `True`, as a number that isn't 0. Stops the program if it is
    /// something else.
    fn truth(&mut self, v: Val, not: bool) -> V {
        let mut other = None;
        self.expect(v, only(BOOL), &mut other);
        if let Some(other) = other {
            let here = self.b.current_block().expect("a block");
            self.b.switch_to_block(other);
            let (runtime, not) = (self.runtime(), self.int(not.into()));
            helper!(self, not_bool, [runtime, v.w0, v.w1, not], 0);
            self.stop_here();
            self.b.switch_to_block(here);
        }
        self.b.ins().band_imm_s(v.w0, 1 << 32)
    }

    fn bool(&mut self, bit: V) -> Val {
        let bit = self.b.ins().uextend(I64, bit);
        let high = self.b.ins().ishl_imm_s(bit, 32);
        let w0 = self.b.ins().bor_imm_s(high, i64::from(BOOL));
        Val { w0, w1: self.int(0), k: only(BOOL) }
    }

    /// The place of a field, if the module has the shape that was seen last. Goes to `other` if
    /// not.
    fn field(&mut self, module: Val, field: u32, other: &mut Option<Block>) -> V {
        self.expect(module, only(MODULE), other);
        let seen = self.address(Address::Seen(field));
        let seen = self.load(seen, 0);
        let shape = self.load(module.w1, MODULE_SHAPE);
        let shape = self.b.ins().load(I32, TRUSTED, shape, SHAPE_ID);
        let last = self.b.ins().ireduce(I32, seen);
        let same = self.b.ins().icmp(IntCC::Equal, shape, last);
        let next = self.b.create_block();
        let block = *other.get_or_insert_with(|| {
            let block = self.b.create_block();
            self.b.set_cold_block(block);
            block
        });
        self.b.ins().brif(same, next, &[], block, &[]);
        self.b.switch_to_block(next);
        self.b.ins().ushr_imm_s(seen, 32)
    }

    // ---- Instructions --------------------------------------------------------------------------

    /// Goes to `at` if `is` isn't 0, and to the next instruction if it is.
    fn jump_if(&mut self, is: Option<V>, when: bool, at: u32, next: u32) {
        let (at, next) = (self.blocks[&at], self.blocks[&next]);
        let (yes, no) = if when { (at, next) } else { (next, at) };
        match is {
            Some(is) => self.b.ins().brif(is, yes, &[], no, &[]),
            None => self.b.ins().jump(yes, &[]),
        };
    }

    fn op(&mut self, op: Op, at: usize, next: u32) {
        match op {
            Op::Move { to, from } => {
                if self.writes_borrowed(at) || self.skip_retain_at(at) {
                    let v = self.see(from);
                    self.set(to, v);
                } else {
                    let v = self.get(from);
                    self.set(to, v);
                }
            }
            Op::Global { to, slot } => {
                let k = self.env.facts.globals[slot as usize];
                let v = if self.env.functions[slot as usize].is_some() {
                    Val { w0: self.int(CLOSURE.into()), w1: self.address(Address::Closure(slot)), k }
                } else {
                    let at = self.address(Address::Global(slot));
                    let (w0, w1) = (self.load(at, 0), self.load(at, 8));
                    if self.env.facts.early[self.id] {
                        let (ready, not) = (self.b.create_block(), self.cold());
                        let kind = self.b.ins().ireduce(I32, w0);
                        let is = self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(NOT_READY));
                        self.b.ins().brif(is, not, &[], ready, &[]);
                        self.b.switch_to_block(not);
                        let (runtime, slot) = (self.runtime(), self.int(slot.into()));
                        helper!(self, not_ready, [runtime, slot], 0);
                        self.stop_here();
                        self.b.switch_to_block(ready);
                    }
                    self.val(w0, w1, k)
                };
                self.retain(v);
                self.set(to, v);
            }
            Op::Sibling { to, id } => {
                let captures = self.own_captures();
                let id = self.int(id.into());
                let w1 = helper!(self, sibling, [id, captures], 1)[0];
                let v = Val { w0: self.int(CLOSURE.into()), w1, k: only(CLOSURE) | FULL };
                self.set(to, v);
            }
            Op::Closure { to, id, first, count } => {
                let vals = self.take_row(first, count.into());
                let at = self.put_row(&vals);
                let (id, count) = (self.int(id.into()), self.int(count.into()));
                let w1 = helper!(self, closure, [id, at, count], 1)[0];
                let v = Val { w0: self.int(CLOSURE.into()), w1, k: only(CLOSURE) | FULL };
                self.set(to, v);
            }

            Op::Make1 { to, tag, a } => {
                let a = self.get(a);
                self.make(to, Some(tag), &[a]);
            }
            Op::Make2 { to, tag, a, b } => {
                let a = self.get(a);
                let b = self.get(b);
                self.make(to, Some(Tag(tag.into())), &[a, b]);
            }
            Op::Tuple2 { to, a, b } => {
                let a = self.get(a);
                let b = self.get(b);
                self.make(to, None, &[a, b]);
            }
            Op::Make { to, tag, first, count } => {
                let vals = self.take_row(first, count.into());
                self.make(to, Some(tag), &vals);
            }
            Op::Tuple { to, first, count } => {
                let vals = self.take_row(first, count);
                self.make(to, None, &vals);
            }
            Op::Module { to, spec, first } => {
                let fields = self.chunk.modules[spec as usize].shape.names.len() as u32;
                let vals = self.take_row(first, fields);
                let old = if self.is_borrowed(to) {
                    Val { w0: self.int(0), w1: self.int(0), k: only(UNIT) }
                } else {
                    self.reg(to)
                };
                let at = self.put_row(&vals);
                let spec = self.address(Address::Module(spec));
                let v = helper!(self, module, [spec, at, old.w0, old.w1], 2);
                self.write(to, v[0], v[1]);
            }
            Op::Range { to, start, end, inclusive } => {
                let (a, b) = (self.see(start), self.see(end));
                let (runtime, inclusive) = (self.runtime(), self.int(inclusive.into()));
                let v = helper!(self, range, [runtime, a.w0, a.w1, b.w0, b.w1, inclusive], 2);
                let v = self.checked(v, only(RANGE) | FULL);
                self.set(to, v);
            }
            Op::ListStart { list } => {
                let v = helper!(self, list_start, [], 2);
                let v = self.val(v[0], v[1], only(INTERNAL) | FULL);
                self.set(list, v);
            }
            Op::ListPush { list, item } => {
                let item = self.get(item);
                let list = self.reg(list);
                helper!(self, list_push, [list.w1, item.w0, item.w1], 0);
            }
            Op::ListEnd { to, list, tail } => {
                let tail = self.get(tail);
                let from = self.reg(list);
                self.taken(list);
                let v = helper!(self, list_end, [from.w0, from.w1, tail.w0, tail.w1], 2);
                let v = self.val(v[0], v[1], ANY);
                self.set(to, v);
            }

            Op::TupleGet { to, tuple: from, index } => {
                let v = self.see(from);
                let done = self.join();
                for of in [only(TUPLE2) | only(TUPLE3) | only(TUPLE4), only(TUPLE_N)].into_iter().filter(|of| v.k & of != 0) {
                    if index >= 4 && of != only(TUPLE_N) {
                        continue;
                    }
                    let next = self.b.create_block();
                    if let Some(is) = self.is(v, of) {
                        let block = self.b.create_block();
                        self.b.ins().brif(is, block, &[], next, &[]);
                        self.b.switch_to_block(block);
                    }
                    // Shorter ones have been ruled out by the type checker, as in the VM.
                    if index >= 4 {
                        let len = self.load(v.w1, MANY_COUNT);
                        let long = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, i64::from(index));
                        self.b.ins().trapz(long, NEVER);
                    }
                    let (ptr, offset) = if of == only(TUPLE_N) { (self.load(v.w1, MANY), 0) } else { (v.w1, OWNED) };
                    let part = self.value_at(ptr, offset + 16 * index as i32, ANY);
                    if !self.writes_borrowed(at) {
                        self.retain(part);
                    }
                    self.give(done, part.w0, part.w1);
                    self.b.switch_to_block(next);
                }
                // Nothing gets here if all that it can be was above.
                if v.k & !TUPLES & !FULL != 0 {
                    let (runtime, index) = (self.runtime(), self.int(index.into()));
                    let part = helper!(self, tuple_get, [runtime, v.w0, v.w1, index], 2);
                    self.go_on(part[0]);
                    self.give(done, part[0], part[1]);
                } else {
                    self.b.ins().trap(NEVER);
                }
                let v = self.joined(done, ANY);
                self.set(to, v);
            }
            Op::GetField { to, module, field } => {
                let v = self.see(module);
                let borrowed = self.writes_borrowed(at);
                let done = self.join();
                let mut other = None;
                if v.k & only(MODULE) != 0 {
                    let index = self.field(v, field, &mut other);
                    let values = self.load(v.w1, MODULE_VALUES);
                    let offset = self.b.ins().ishl_imm_s(index, 4);
                    let ptr = self.b.ins().iadd(values, offset);
                    let part = self.value_at(ptr, 0, ANY);
                    if !borrowed {
                        self.retain(part);
                    }
                    self.give(done, part.w0, part.w1);
                } else {
                    let block = self.b.create_block();
                    self.b.ins().jump(block, &[]);
                    other = Some(block);
                }
                self.b.switch_to_block(other.expect("the shape may be another one"));
                let (runtime, field) = (self.runtime(), self.address(Address::Field(field)));
                let part = if borrowed {
                    helper!(self, get_field_borrowed, [runtime, v.w0, v.w1, field], 2)
                } else {
                    helper!(self, get_field, [runtime, v.w0, v.w1, field], 2)
                };
                self.go_on(part[0]);
                self.give(done, part[0], part[1]);
                let v = self.joined(done, ANY);
                self.set(to, v);
            }
            Op::Part { to, of, index } => {
                let v = self.reg(of);
                let borrowed = self.writes_borrowed(at);
                let small = only(CTOR1) | PAIRS | TRIPLES | QUADS;
                let part = if v.k & !small & !FULL == 0 {
                    let part = self.value_at(v.w1, OWNED + 16 * index as i32, ANY);
                    if !borrowed {
                        self.retain(part);
                    }
                    part
                } else if v.k & !MANYS & !FULL == 0 {
                    let ptr = self.load(v.w1, MANY);
                    let part = self.value_at(ptr, 16 * index as i32, ANY);
                    if !borrowed {
                        self.retain(part);
                    }
                    part
                } else {
                    let index = self.int(index.into());
                    let part = if borrowed {
                        helper!(self, part_borrowed, [v.w0, v.w1, index], 2)
                    } else {
                        helper!(self, part, [v.w0, v.w1, index], 2)
                    };
                    self.val(part[0], part[1], ANY)
                };
                self.set(to, part);
            }
            Op::Unpack { of, first, mask, size } => self.unpack(at, of, first, mask, size.into()),

            Op::JumpNotTuple { value, len, at } => {
                let v = self.reg(value);
                let is = self.is(v, only(tuple(len)));
                if len > 4 && v.k & only(TUPLE_N) != 0 {
                    if let Some(is) = is {
                        let many = self.b.create_block();
                        let at = self.blocks[&at];
                        self.b.ins().brif(is, many, &[], at, &[]);
                        self.b.switch_to_block(many);
                    }
                    let count = self.load(v.w1, MANY_COUNT);
                    let same = self.b.ins().icmp_imm_s(IntCC::Equal, count, i64::from(len));
                    self.jump_if(Some(same), false, at, next);
                } else {
                    self.jump_if(is, false, at, next);
                }
            }
            Op::JumpNotCtor { value, tag, at } => {
                let v = self.reg(value);
                let w0 = u64::from(self.env.facts.of_ctor(tag)) | u64::from(tag.0) << 32;
                let w0 = self.int(w0);
                let is = self.b.ins().icmp(IntCC::Equal, v.w0, w0);
                self.jump_if(Some(is), false, at, next);
            }
            Op::JumpNotType { value, test, at } => {
                let v = self.reg(value);
                let (k, all) = kinds::of_test(&self.chunk.tests[test as usize]);
                let is = if all {
                    self.is(v, k)
                } else {
                    let test = self.address(Address::Test(test));
                    Some(helper!(self, passes, [test, v.w0, v.w1], 1)[0])
                };
                self.jump_if(is, false, at, next);
            }
            Op::JumpNotModule { value, at } => {
                let v = self.reg(value);
                let is = self.is(v, only(MODULE) | only(RANGE));
                self.jump_if(is, false, at, next);
            }
            Op::JumpField { value, field, has, at } => {
                let v = self.reg(value);
                let mut other = None;
                if v.k & only(MODULE) != 0 {
                    self.field(v, field, &mut other);
                    self.jump_if(None, has, at, next);
                    self.b.switch_to_block(other.expect("the shape may be another one"));
                }
                let field = self.address(Address::Field(field));
                let is = helper!(self, has_field, [v.w0, v.w1, field], 1)[0];
                self.jump_if(Some(is), has, at, next);
            }
            Op::JumpNotInRange { value, first, inclusive, at } => {
                let vals = [self.reg(value), self.reg(first), self.reg(first + 1)];
                let out = self.blocks[&at];
                for v in vals {
                    self.expect(v, only(INT), &mut Some(out));
                }
                let more = self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, vals[0].w1, vals[1].w1);
                let code = if inclusive { IntCC::SignedLessThanOrEqual } else { IntCC::SignedLessThan };
                let less = self.b.ins().icmp(code, vals[0].w1, vals[2].w1);
                let is = self.b.ins().band(more, less);
                self.jump_if(Some(is), false, at, next);
            }
            Op::Switch { value, table } => {
                let v = self.reg(value);
                let table = &self.chunk.tables[table as usize];
                let other = self.blocks[&table.other];
                if v.k & !CTORS & !FULL != 0 {
                    self.expect(v, CTORS, &mut Some(other));
                }
                let tag = self.second_half(v.w0);
                let mut switch = Switch::new();
                for (i, at) in table.at.iter().enumerate() {
                    if *at != table.other {
                        // A constructor that can't get here has no block.
                        if let Some(block) = self.blocks.get(at) {
                            switch.set_entry(u128::from(table.first) + i as u128, *block);
                        }
                    }
                }
                switch.emit(&mut self.b, tag, other);
            }

            Op::IterInit { to, source } => {
                let source = self.get(source);
                let runtime = self.runtime();
                let v = helper!(self, iterator, [runtime, source.w0, source.w1], 2);
                let v = self.checked(v, only(INTERNAL) | FULL);
                self.set(to, v);
            }
            Op::IterNext { iter, to, at } => {
                let iter = self.reg(iter);
                let runtime = self.runtime();
                let v = helper!(self, next, [runtime, iter.w1], 2);
                self.go_on(v[0]);
                let more = self.b.create_block();
                let kind = self.b.ins().ireduce(I32, v[0]);
                let end = self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(NOTHING));
                let at = self.blocks[&at];
                self.b.ins().brif(end, at, &[], more, &[]);
                self.b.switch_to_block(more);
                let v = Val { w0: v[0], w1: v[1], k: ANY };
                self.set(to, v);
                let next = self.blocks[&next];
                self.b.ins().jump(next, &[]);
            }
            Op::ConcatAll { to, first, count } => {
                let vals: Vec<Val> = (first..first + count).map(|r| self.reg(r)).collect();
                let at = self.put_row(&vals);
                let (runtime, count) = (self.runtime(), self.int(count.into()));
                let v = helper!(self, concat_all, [runtime, at, count], 2);
                let v = self.checked(v, only(STRING) | FULL);
                self.set(to, v);
            }
            Op::MatchFail => {
                let runtime = self.runtime();
                helper!(self, match_fail, [runtime], 0);
                self.stop_here();
            }

            Op::Neg { to, a } => {
                let v = self.see(a);
                let k = v.k & (only(INT) | only(FLOAT));
                let v = if k == only(FLOAT) && v.k == k {
                    let x = self.float(v);
                    let x = self.b.ins().fneg(x);
                    let w1 = self.b.ins().bitcast(I64, MemFlagsData::new(), x);
                    Val { w1, ..v }
                } else if v.k == only(INT) {
                    let (slow, done) = (self.b.create_block(), self.join());
                    self.b.set_cold_block(slow);
                    let next = self.b.create_block();
                    let zero = self.int(0);
                    let (w1, too_big) = self.b.ins().ssub_overflow(zero, v.w1);
                    self.b.ins().brif(too_big, slow, &[], next, &[]);
                    self.b.switch_to_block(next);
                    self.give(done, v.w0, w1);
                    self.b.switch_to_block(slow);
                    let runtime = self.runtime();
                    let failed = helper!(self, negate, [runtime, v.w0, v.w1], 2);
                    self.go_on(failed[0]);
                    self.give(done, failed[0], failed[1]);
                    self.joined(done, k)
                } else {
                    let runtime = self.runtime();
                    let v = helper!(self, negate, [runtime, v.w0, v.w1], 2);
                    self.checked(v, k)
                };
                self.set(to, v);
            }
            Op::Not { to, a } => {
                let v = self.see(a);
                let bit = self.truth(v, true);
                let not = self.b.ins().icmp_imm_s(IntCC::Equal, bit, 0);
                let v = self.bool(not);
                self.set(to, v);
            }
            Op::Add { to, a, b } => self.arithmetic(b'+', to, a, b),
            Op::Sub { to, a, b } => self.arithmetic(b'-', to, a, b),
            Op::Mul { to, a, b } => self.arithmetic(b'*', to, a, b),
            Op::Div { to, a, b } => self.arithmetic(b'/', to, a, b),
            Op::Rem { to, a, b } => self.arithmetic(b'%', to, a, b),
            Op::Bits { op, to, a, b } => self.bits(op, to, a, b),
            Op::Concat { to, a, b } => {
                let a = self.get(a);
                let b = self.see(b);
                let runtime = self.runtime();
                let v = helper!(self, concat, [runtime, a.w0, a.w1, b.w0, b.w1], 2);
                let v = self.checked(v, ANY);
                self.set(to, v);
            }
            Op::Compare { cmp, to, a, b } => {
                let (yes, no, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
                self.b.append_block_param(done, I64);
                self.compare(cmp, a, b, yes, no);
                for (block, bit) in [(yes, 1u64), (no, 0)] {
                    self.b.switch_to_block(block);
                    let w0 = self.int(bit << 32 | u64::from(BOOL));
                    self.b.ins().jump(done, &[BlockArg::Value(w0)]);
                }
                self.b.switch_to_block(done);
                let v = Val { w0: self.b.block_params(done)[0], w1: self.int(0), k: only(BOOL) };
                self.set(to, v);
            }

            Op::Jump { at } => {
                let at = self.blocks[&at];
                self.b.ins().jump(at, &[]);
            }
            Op::JumpBool { value, when, not, at } => {
                let v = self.see(value);
                let bit = self.truth(v, not);
                self.jump_if(Some(bit), when, at, next);
            }
            Op::JumpCompare { cmp, when, a, b, at } => {
                let (at, next) = (self.blocks[&at], self.blocks[&next]);
                let (yes, no) = if when { (at, next) } else { (next, at) };
                self.compare(cmp, a, b, yes, no);
            }

            Op::Call { to, callee, first, count } => {
                let callee = self.see(callee);
                let frees = self.env.returns.release_on_stop[self.id];
                let mut other = None;
                if frees {
                    let done = self.join();
                    let taken_before = self.taken.clone();
                    if callee.k & only(CLOSURE) != 0 {
                        let (code, captures) = self.closure(callee, count.into(), &mut other);
                        let depth = self.check_depth();
                        let captures = self.retain_if_captures(captures);
                        let vals = self.take_row(first, count.into());
                        let mut args = vec![depth, captures];
                        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
                        let sig = self.b.import_signature(signature(count.into(), 1));
                        let call = self.b.ins().call_indirect(sig, code, &args);
                        let v = self.b.inst_results(call).to_vec();
                        self.go_on(v[0]);
                        self.give(done, v[0], v[1]);
                    } else {
                        let block = self.b.create_block();
                        self.b.ins().jump(block, &[]);
                        other = Some(block);
                    }
                    if let Some(other) = other {
                        self.taken = taken_before;
                        self.b.switch_to_block(other);
                        let vals = self.take_row(first, count.into());
                        let v = self.apply(callee, &vals);
                        self.go_on(v[0]);
                        self.give(done, v[0], v[1]);
                    }
                    let v = self.joined(done, ANY);
                    self.set(to, v);
                } else {
                    let vals = self.take_row(first, count.into());
                    let done = self.join();
                    if callee.k & only(CLOSURE) != 0 {
                        let (code, captures) = self.closure(callee, count.into(), &mut other);
                        let captures = self.retain_if_captures(captures);
                        let depth = self.check_depth();
                        let mut args = vec![depth, captures];
                        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
                        let sig = self.b.import_signature(signature(count.into(), 1));
                        let call = self.b.ins().call_indirect(sig, code, &args);
                        let v = self.b.inst_results(call).to_vec();
                        self.go_on(v[0]);
                        self.give(done, v[0], v[1]);
                    } else {
                        let block = self.b.create_block();
                        self.b.ins().jump(block, &[]);
                        other = Some(block);
                    }
                    if let Some(other) = other {
                        self.b.switch_to_block(other);
                        let v = self.apply(callee, &vals);
                        self.go_on(v[0]);
                        self.give(done, v[0], v[1]);
                    }
                    let v = self.joined(done, ANY);
                    self.set(to, v);
                }
            }
            Op::CallFn { to, id, first } => {
                let none = self.int(0);
                self.call_known(at, to, id, first, none, false);
            }
            Op::TryFn { id, first, failed } => {
                let arity = self.env.chunks[id as usize].arity as usize;
                let failed = self.blocks[&failed];
                let (runtime, call, careful) = (self.runtime(), self.b.create_block(), self.cold());
                let has_failed = self.b.ins().uload8(I64, TRUSTED, runtime, std::mem::offset_of!(crate::runtime::Runtime, failed) as i32);
                self.b.ins().brif(has_failed, careful, &[], call, &[]);
                self.b.switch_to_block(careful);
                for k in 0..arity {
                    let r = first + k as Reg;
                    if !self.is_borrowed(r) {
                        let v = self.reg(r);
                        self.release(v);
                        if self.regs[r as usize] & SHARED != 0 {
                            let zero = self.int(0);
                            self.write(r, zero, zero);
                        }
                    }
                }
                self.b.ins().jump(failed, &[]);

                self.b.switch_to_block(call);
                let depth = self.check_depth();
                let mut vals = Vec::with_capacity(arity);
                let mut release_after = Vec::new();
                for k in 0..arity {
                    let r = first + k as Reg;
                    let v = self.reg(r);
                    if self.param_borrowed(id, k) {
                        if !self.is_borrowed(r) {
                            self.taken(r);
                            release_after.push(v);
                        }
                    } else if self.is_borrowed(r) {
                        self.retain(v);
                    } else {
                        self.taken(r);
                    }
                    vals.push(v);
                }
                let mut args = vec![depth, self.int(0)];
                args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
                let f = self.function(id);
                let call = self.b.ins().call(f, &args);
                let words = self.b.inst_results(call).to_vec();
                let ret_count = self.env.returns.ret_arity[id as usize];
                let (stopped, done) = (self.cold(), self.b.create_block());
                let kind = self.b.ins().ireduce(I32, words[0]);
                let is = self.b.ins().icmp_imm_s(IntCC::Equal, kind, i64::from(STOPPED));
                self.b.ins().brif(is, stopped, &[], done, &[]);
                self.b.switch_to_block(stopped);
                for v in &release_after {
                    self.release(*v);
                }
                helper!(self, attempt_failed, [runtime], 0);
                self.b.ins().jump(failed, &[]);

                self.b.switch_to_block(done);
                for v in &release_after {
                    self.release(*v);
                }
                if ret_count == 1 {
                    let v = self.val(words[0], words[1], self.env.facts.results[id as usize]);
                    self.set(first, v);
                    let next = self.blocks[&next];
                    self.b.ins().jump(next, &[]);
                } else if self.env.returns.try_return[self.id].contains(&at) {
                    self.release_all();
                    self.release_captures();
                    self.b.ins().return_(&words);
                } else {
                    let elems: Vec<Val> = (0..ret_count)
                        .map(|i| Val { w0: words[2 * i], w1: words[2 * i + 1], k: ANY })
                        .collect();
                    self.make(first, None, &elems);
                    let next = self.blocks[&next];
                    self.b.ins().jump(next, &[]);
                }
            }
            Op::CallSibling { to, id, first } => {
                self.call_known(at, to, id, first, self.captures, true);
            }
            Op::CallBuiltin { to, builtin, arg } => {
                let v = self.see(arg);
                // SAFETY: an enum without payloads is a byte.
                let id = unsafe { std::mem::transmute::<milo_ir::BuiltinId, u8>(builtin) };
                let (runtime, id) = (self.runtime(), self.int(id.into()));
                let v = helper!(self, builtin, [runtime, id, v.w0, v.w1], 2);
                let v = self.checked(v, ANY);
                self.set(to, v);
            }
            Op::TailCall { callee, first, count } => {
                let callee = self.see(callee);
                let frees = self.env.returns.release_on_stop[self.id];
                let mut other = None;
                if frees {
                    let taken_before = self.taken.clone();
                    if callee.k & only(CLOSURE) != 0 {
                        let (code, captures) = self.closure(callee, count.into(), &mut other);
                        let captures = self.retain_if_captures(captures);
                        let vals = self.take_row(first, count.into());
                        self.release_all();
                        self.release_captures();
                        let mut args = vec![self.depth, captures];
                        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
                        let sig = self.b.import_signature(signature(count.into(), 1));
                        self.b.ins().return_call_indirect(sig, code, &args);
                    } else {
                        let block = self.b.create_block();
                        self.b.ins().jump(block, &[]);
                        other = Some(block);
                    }
                    if let Some(other) = other {
                        self.taken = taken_before;
                        self.b.switch_to_block(other);
                        let vals = self.take_row(first, count.into());
                        let v = self.apply(callee, &vals);
                        self.go_on(v[0]);
                        self.release_all();
                        self.release_captures();
                        self.b.ins().return_(&v);
                    }
                } else {
                    let vals = self.take_row(first, count.into());
                    if callee.k & only(CLOSURE) != 0 {
                        let (code, captures) = self.closure(callee, count.into(), &mut other);
                        let captures = self.retain_if_captures(captures);
                        self.release_all();
                        self.release_captures();
                        let mut args = vec![self.depth, captures];
                        args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
                        let sig = self.b.import_signature(signature(count.into(), 1));
                        self.b.ins().return_call_indirect(sig, code, &args);
                    } else {
                        let block = self.b.create_block();
                        self.b.ins().jump(block, &[]);
                        other = Some(block);
                    }
                    if let Some(other) = other {
                        self.b.switch_to_block(other);
                        let v = self.apply(callee, &vals);
                        self.go_on(v[0]);
                        self.release_all();
                        self.release_captures();
                        self.b.ins().return_(&v);
                    }
                }
            }
            Op::TailFn { id, first } => {
                // A function that calls itself keeps its captures.
                if id as usize != self.id {
                    self.tail_call_other(at, id, first);
                } else {
                    self.tail_call_known(at, id, first, self.captures);
                }
            }
            Op::TailSibling { id, first } => {
                if self.tail_as_call_at(at) {
                    self.tail_call_releasing(id, first, self.captures, true);
                } else {
                    self.tail_call_known(at, id, first, self.captures);
                }
            }
            Op::Return { value } => {
                let k = self.env.returns.ret_arity[self.id];
                if k > 1 {
                    self.return_unboxed_tuple(value, k);
                } else {
                    let v = self.get(value);
                    self.release_all();
                    self.release_captures();
                    self.b.ins().return_(&[v.w0, v.w1]);
                }
            }
            Op::Enter | Op::Leave { .. } => unreachable!("only the VM watches functions"),
            Op::Todo => {
                let runtime = self.runtime();
                helper!(self, todo, [runtime], 0);
                self.stop_here();
            }
            Op::TodoText { text } => {
                let v = self.see(text);
                let runtime = self.runtime();
                helper!(self, todo_text, [runtime, v.w0, v.w1], 0);
                self.stop_here();
            }
        }
    }

    /// A tail call of a function without captures, from one that may have some.
    fn tail_call_other(&mut self, at: usize, id: u32, first: Reg) {
        let none = self.int(0);
        if self.tail_as_call_at(at) {
            self.tail_call_releasing(id, first, none, false);
        } else if self.env.facts.captured[self.id] {
            let vals = self.take_tail_args(id, first);
            self.release_all();
            self.release_captures();
            let mut args = vec![self.depth, none];
            args.extend(vals.iter().flat_map(|v| [v.w0, v.w1]));
            let f = self.function(id);
            self.b.ins().return_call(f, &args);
        } else {
            self.tail_call_known(at, id, first, none);
        }
    }
}
