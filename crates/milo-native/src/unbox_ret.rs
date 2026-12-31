//! Unboxed tuple returns for `milo-native`.
//!
//! Non-escaping direct functions whose result is always a 2-tuple or 3-tuple (such as `(mem, val)`
//! in translated C programs or `(q, r)` in idiomatic Milo) return their elements directly in
//! multiple Cranelift `I64` return registers instead of allocating a heap `Tuple2`/`Tuple3`.
//!
//! - At return sites: `Tuple2`/`Tuple` immediately followed by `Return` is fused so no tuple cell
//!   is allocated.
//! - At call sites: `CallFn`/`CallSibling` immediately followed by `(JumpNotTuple +) Unpack` writes
//!   the returned elements directly into the destination registers with zero boxing and zero
//!   `Unpack`/`drop_last` traffic.

use crate::borrow::BorrowPlan;
use crate::kinds::{each_target, only, Facts, FULL};
use crate::layout::{TUPLE2, TUPLE3};
use milo_vm::code::{Chunk, Op, Reg, Src};
use std::collections::{HashMap, HashSet};

/// Fused call-site unpacking info for an unboxed-tuple-returning call.
#[derive(Debug, Clone)]
pub enum FusedCall {
    /// `CallFn/CallSibling { to }` -> `[JumpNotTuple]` -> `Unpack { of: to, first: dst, mask }`
    Unpack { dst: Reg, mask: u32 },
    /// `CallFn/CallSibling { to }` -> consecutive `TupleGet { to: dst_j, tuple: to, index: idx_j }`
    /// where `to` is otherwise dead and elided (`elided_regs[id][to] == true`).
    TupleGets { gets: Vec<(Reg, usize)> },
}

/// Unboxed return plan for the whole program.
pub struct ReturnPlan {
    /// Number of `Value`s returned by each function: `1` (normal), `2` (`Tuple2`), or `3` (`Tuple3`).
    pub ret_arity: Vec<usize>,
    /// For each function, instruction indices of `Tuple2`/`Tuple` fused with the immediately
    /// following `Return` (which is skipped when emitted).
    pub fused_return: Vec<HashSet<usize>>,
    /// For each function, call site index -> fused downstream unpack/`TupleGet` info.
    pub call_fused: Vec<HashMap<usize, FusedCall>>,
    /// For each function, instruction indices (`Unpack` or `TupleGet`) already performed by a
    /// fused call site and therefore skipped.
    pub skip_op: Vec<HashSet<usize>>,
    /// For each function, registers whose tuple allocation was completely elided by `TupleGets`
    /// fusion (never hold a live heap value anywhere in the function).
    pub elided_regs: Vec<Vec<bool>>,
    /// For each function, instruction indices of `TryFn` immediately followed by a matching
    /// `Return` (same unboxed tuple arity), so the success path returns its elements directly.
    pub try_return: Vec<HashSet<usize>>,
    /// For each function, block start indices of `Return` instructions elided by `try_return`.
    pub elided_return_blocks: Vec<HashSet<u32>>,
    /// Whether each function has to release its frame when it stops (when the program has any
    /// `TryFn`, whose callee returns to a caller that goes on).
    pub release_on_stop: Vec<bool>,
}

impl ReturnPlan {
    pub fn find(
        chunks: &[Chunk],
        functions: &[Option<milo_ir::FnId>],
        num_functions: usize,
        facts: &Facts,
        borrow: &BorrowPlan,
    ) -> Self {
        let n = chunks.len();
        let mut ret_arity = vec![1usize; n];
        // Only Milo functions (`id < num_functions`) can use unboxed returns; top-level value
        // initializers and `@expect` chunks are called directly from Rust via `emit_entry`.
        for id in 0..num_functions {
            if !facts.used[id] || facts.escapes[id] {
                continue;
            }
            if facts.results[id] == (only(TUPLE2) | FULL) {
                ret_arity[id] = 2;
            } else if facts.results[id] == (only(TUPLE3) | FULL) {
                ret_arity[id] = 3;
            }
        }

        // Precompute jump targets per function so fusion only spans straight-line code.
        let jump_targets: Vec<HashSet<u32>> = (0..n)
            .map(|id| {
                let mut targets = HashSet::new();
                if facts.used[id] {
                    for &op in &chunks[id].code {
                        each_target(&chunks[id], op, &mut |t| {
                            targets.insert(t);
                        });
                    }
                }
                targets
            })
            .collect();

        // Enforce tail-call signature compatibility: `return_call` requires caller and callee to
        // have the same return arity. Indirect `TailCall` always returns 1 value.
        loop {
            let mut changed = false;
            for id in 0..n {
                if !facts.used[id] {
                    continue;
                }
                for &op in &chunks[id].code {
                    match op {
                        Op::TailCall { .. } => {
                            if ret_arity[id] != 1 {
                                ret_arity[id] = 1;
                                changed = true;
                            }
                        }
                        Op::TailFn { id: callee, .. } | Op::TailSibling { id: callee, .. } => {
                            let callee = callee as usize;
                            // Note: even for `tail_as_call`, keeping matching arities simplifies
                            // `tail_call_releasing` (no boxing/unboxing needed on return).
                            let _ = borrow;
                            if ret_arity[id] != ret_arity[callee] {
                                if ret_arity[id] != 1 {
                                    ret_arity[id] = 1;
                                    changed = true;
                                }
                                if ret_arity[callee] != 1 {
                                    ret_arity[callee] = 1;
                                    changed = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Require every unboxed-return function to actually have at least one fused tuple return
        // or a tail call to another unboxed-return function (so we never unpack+rebox for nothing).
        let mut fused_return = vec![HashSet::new(); n];
        for id in 0..n {
            if ret_arity[id] <= 1 {
                continue;
            }
            let k = ret_arity[id];
            let chunk = &chunks[id];
            for at in 0..chunk.code.len().saturating_sub(1) {
                if jump_targets[id].contains(&(at as u32 + 1)) {
                    continue;
                }
                let tuple_to = match chunk.code[at] {
                    Op::Tuple2 { to, .. } if k == 2 => Some(to),
                    Op::Tuple { to, count, .. } if count as usize == k => Some(to),
                    _ => None,
                };
                if let (Some(to), Op::Return { value }) = (tuple_to, chunk.code[at + 1]) {
                    if matches!(value.kind(), Src::COPY | Src::TAKE) && value.index() as Reg == to {
                        fused_return[id].insert(at);
                    }
                }
            }
        }

        // A `TryFn` directly followed by `Return` of the same tuple arity returns the callee's
        // unboxed elements straight from the caller's success path.
        let mut try_return = vec![HashSet::new(); n];
        let mut elided_return_blocks = vec![HashSet::new(); n];
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            let chunk = &chunks[id];
            if ret_arity[id] <= 1 {
                continue;
            }
            for at in 0..chunk.code.len().saturating_sub(1) {
                let Op::TryFn { id: callee, first, .. } = chunk.code[at] else { continue };
                if ret_arity[callee as usize] != ret_arity[id] {
                    continue;
                }
                if jump_targets[id].contains(&(at as u32 + 1)) {
                    continue;
                }
                let Op::Return { value } = chunk.code[at + 1] else { continue };
                if value.kind() == Src::TAKE && value.index() as Reg == first {
                    try_return[id].insert(at);
                    elided_return_blocks[id].insert(at as u32 + 1);
                }
            }
        }

        // Find fused call -> [JumpNotTuple] -> Unpack AND call -> TupleGet+ sites.
        let mut call_fused = vec![HashMap::new(); n];
        let mut skip_op = vec![HashSet::new(); n];
        let mut elided_regs: Vec<Vec<bool>> = (0..n).map(|id| vec![false; chunks[id].regs as usize]).collect();
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            let chunk = &chunks[id];
            // First pass: collect candidate `TupleGets` fusions (which require `to` to be used
            // exclusively by fused call+TupleGets across the function).
            let mut tg_candidates: Vec<(usize, Reg, Vec<(usize, Reg, usize)>)> = Vec::new();
            let mut tg_op_set: HashSet<usize> = HashSet::new();
            let mut tg_call_set: HashSet<usize> = HashSet::new();

            for at in 0..chunk.code.len() {
                let (Op::CallFn { to, id: callee, .. } | Op::CallSibling { to, id: callee, .. }) = chunk.code[at] else {
                    continue;
                };
                let k = ret_arity[callee as usize];
                if k <= 1 {
                    continue;
                }
                // Pattern 1: `CallFn { to }` -> `[JumpNotTuple]` -> `Unpack { of: to, size: k }`
                let unpack_at = if at + 1 < chunk.code.len() && !jump_targets[id].contains(&(at as u32 + 1)) {
                    match chunk.code[at + 1] {
                        Op::Unpack { of, size, .. } if of == to && size as usize == k => Some(at + 1),
                        Op::JumpNotTuple { value, len, .. }
                            if value == to
                                && len as usize == k
                                && at + 2 < chunk.code.len()
                                && !jump_targets[id].contains(&(at as u32 + 2)) =>
                        {
                            match chunk.code[at + 2] {
                                Op::Unpack { of, size, .. } if of == to && size as usize == k => Some(at + 2),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(u_at) = unpack_at {
                    let Op::Unpack { first: dst, mask, .. } = chunk.code[u_at] else { unreachable!() };
                    call_fused[id].insert(at, FusedCall::Unpack { dst, mask });
                    skip_op[id].insert(u_at);
                    continue;
                }

                // Pattern 2: `CallFn { to }` followed immediately by `TupleGet`s on `to`, ending
                // with `Src::TAKE(to)` (meaning `to` is dead afterward).
                let mut gets = Vec::new();
                let mut saw_take = false;
                let mut j = at + 1;
                while j < chunk.code.len() && !jump_targets[id].contains(&(j as u32)) {
                    match chunk.code[j] {
                        Op::TupleGet { to: dst, tuple, index }
                            if dst != to
                                && (index as usize) < k
                                && matches!(tuple.kind(), Src::COPY | Src::TAKE)
                                && tuple.index() as Reg == to =>
                        {
                            gets.push((j, dst, index as usize));
                            if tuple.kind() == Src::TAKE {
                                saw_take = true;
                                break;
                            }
                            j += 1;
                        }
                        _ => break,
                    }
                }
                if saw_take && !gets.is_empty() && (to as usize) >= chunk.arity as usize {
                    tg_call_set.insert(at);
                    for &(g_at, _, _) in &gets {
                        tg_op_set.insert(g_at);
                    }
                    tg_candidates.push((at, to, gets));
                }
            }

            // Confirm which `to` registers are ONLY touched by these candidate fused calls and
            // their `TupleGet`s (so eliding `to` completely is 100% safe across all blocks).
            let mut bad_regs: HashSet<Reg> = HashSet::new();
            for (op_at, &op) in chunk.code.iter().enumerate() {
                if tg_call_set.contains(&op_at) || tg_op_set.contains(&op_at) {
                    // Check if a fused call ALSO reads a candidate `to` as an argument.
                    if let Op::CallFn { id: callee, first, .. } | Op::CallSibling { id: callee, first, .. } = op {
                        let arity = chunks[callee as usize].arity as u32;
                        for r in first..first + arity {
                            bad_regs.insert(r);
                        }
                    }
                    continue;
                }
                each_touched_reg(chunk, chunks, op, |r| {
                    bad_regs.insert(r);
                });
            }
            for (at, to, gets) in tg_candidates {
                if bad_regs.contains(&to) {
                    continue;
                }
                // Also ensure no `dst` in `gets` is itself an elided `to`!
                if gets.iter().any(|&(_, dst, _)| dst == to) {
                    continue;
                }
                elided_regs[id][to as usize] = true;
                for &(g_at, _, _) in &gets {
                    skip_op[id].insert(g_at);
                }
                let pairs = gets.into_iter().map(|(_, dst, idx)| (dst, idx)).collect();
                call_fused[id].insert(at, FusedCall::TupleGets { gets: pairs });
            }
        }

        // Stopping frames free what they own when a STOPPED can return to a caller that goes on
        // (a `TryFn` callee and what it calls), and around the function that contains the attempt
        // (whose slow path runs after the failure). Other functions keep the old, smaller exit.
        let mut fwd: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut rev: Vec<Vec<usize>> = vec![Vec::new(); n];
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            for &op in &chunks[id].code {
                let mut edge = |to: usize| {
                    if !fwd[id].contains(&to) {
                        fwd[id].push(to);
                        rev[to].push(id);
                    }
                };
                match op {
                    Op::CallFn { id: c, .. }
                    | Op::TryFn { id: c, .. }
                    | Op::CallSibling { id: c, .. }
                    | Op::TailFn { id: c, .. }
                    | Op::TailSibling { id: c, .. }
                    | Op::Closure { id: c, .. }
                    | Op::Sibling { id: c, .. } => edge(c as usize),
                    Op::Global { slot, .. } => {
                        if let Some(f) = functions.get(slot as usize).copied().flatten() {
                            edge(f.0 as usize);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut release_on_stop = vec![false; n];
        let mut todo = Vec::new();
        let mut hosts = Vec::new();
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            for &op in &chunks[id].code {
                if let Op::TryFn { id: callee, .. } = op {
                    if facts.used[callee as usize] && !release_on_stop[callee as usize] {
                        release_on_stop[callee as usize] = true;
                        todo.push(callee as usize);
                    }
                    if !hosts.contains(&id) {
                        hosts.push(id);
                        release_on_stop[id] = true;
                    }
                }
            }
        }
        // Callers of an attempt's function also have frames on the stack if its slow path stops.
        let mut back = hosts.clone();
        while let Some(id) = back.pop() {
            for &caller in &rev[id] {
                if !release_on_stop[caller] {
                    release_on_stop[caller] = true;
                    back.push(caller);
                }
            }
        }
        // A callee's callees (and closures it makes) also stop before returning to its attempt.
        // The slow path after a failed attempt can run up to the end of its function, so mark
        // what it calls too.
        for &host in &hosts {
            let chunk = &chunks[host];
            let mut slow = vec![false; chunk.code.len()];
            for &op in &chunk.code {
                if let Op::TryFn { failed, .. } = op {
                    let mut stack = vec![failed as usize];
                    while let Some(at) = stack.pop() {
                        if at >= chunk.code.len() || slow[at] {
                            continue;
                        }
                        slow[at] = true;
                        let op = chunk.code[at];
                        each_target(chunk, op, &mut |t| stack.push(t as usize));
                        let falls = !matches!(
                            op,
                            Op::Jump { .. }
                                | Op::Switch { .. }
                                | Op::Return { .. }
                                | Op::TailCall { .. }
                                | Op::TailFn { .. }
                                | Op::TailSibling { .. }
                                | Op::MatchFail
                                | Op::Todo
                                | Op::TodoText { .. }
                        );
                        if falls {
                            stack.push(at + 1);
                        }
                    }
                }
            }
            for (at, &op) in chunk.code.iter().enumerate() {
                let from_slow = slow[at];
                let mut add = |id: usize| {
                    if facts.used[id] && !release_on_stop[id] {
                        release_on_stop[id] = true;
                        todo.push(id);
                    }
                };
                match op {
                    Op::Closure { id, .. } | Op::Sibling { id, .. } => add(id as usize),
                    Op::CallFn { id, .. }
                    | Op::TryFn { id, .. }
                    | Op::CallSibling { id, .. }
                    | Op::TailFn { id, .. }
                    | Op::TailSibling { id, .. }
                        if from_slow =>
                    {
                        add(id as usize)
                    }
                    Op::Global { slot, .. } if from_slow => {
                        if let Some(f) = functions.get(slot as usize).copied().flatten() {
                            add(f.0 as usize);
                        }
                    }
                    _ => {}
                }
            }
        }
        while let Some(id) = todo.pop() {
            for &to in &fwd[id] {
                if facts.used[to] && !release_on_stop[to] {
                    release_on_stop[to] = true;
                    todo.push(to);
                }
            }
        }
        ReturnPlan {
            ret_arity,
            fused_return,
            call_fused,
            skip_op,
            elided_regs,
            try_return,
            elided_return_blocks,
            release_on_stop,
        }
    }
}

/// Calls `f` for every register read or written by `op`.
fn each_touched_reg(chunk: &Chunk, all_chunks: &[Chunk], op: Op, mut f: impl FnMut(Reg)) {
    macro_rules! src {
        ($s:expr) => {{
            let s: Src = $s;
            if matches!(s.kind(), Src::COPY | Src::TAKE) {
                f(s.index() as Reg);
            }
        }};
    }
    match op {
        Op::Move { to, from } => { f(to); src!(from); }
        Op::Global { to, .. } | Op::Sibling { to, .. } | Op::ListStart { list: to } => f(to),
        Op::Closure { to, first, count, .. } | Op::Make { to, first, count, .. } => {
            f(to);
            for r in first..first + u32::from(count) { f(r); }
        }
        Op::Make1 { to, a, .. }
        | Op::TupleGet { to, tuple: a, .. }
        | Op::GetField { to, module: a, .. }
        | Op::IterInit { to, source: a }
        | Op::Neg { to, a }
        | Op::Not { to, a }
        | Op::CallBuiltin { to, arg: a, .. } => { f(to); src!(a); }
        Op::Make2 { to, a, b, .. }
        | Op::Tuple2 { to, a, b }
        | Op::Range { to, start: a, end: b, .. }
        | Op::Add { to, a, b }
        | Op::Sub { to, a, b }
        | Op::Mul { to, a, b }
        | Op::Div { to, a, b }
        | Op::Rem { to, a, b }
        | Op::Bits { to, a, b, .. }
        | Op::Concat { to, a, b }
        | Op::Compare { to, a, b, .. } => { f(to); src!(a); src!(b); }
        Op::Tuple { to, first, count } | Op::ConcatAll { to, first, count } => {
            f(to);
            for r in first..first + count { f(r); }
        }
        Op::Module { to, spec, first } => {
            f(to);
            let count = chunk.modules[spec as usize].shape.names.len() as u32;
            for r in first..first + count { f(r); }
        }
        Op::ListPush { list, item } => { f(list); src!(item); }
        Op::ListEnd { to, list, tail } => { f(to); f(list); src!(tail); }
        Op::Part { to, of, .. } => { f(to); f(of); }
        Op::Unpack { of, first, mask, .. } => {
            f(of);
            for i in 0..32 {
                if (mask >> i) & 1 == 1 { f(first + i); }
            }
        }
        Op::JumpNotTuple { value, .. }
        | Op::JumpNotCtor { value, .. }
        | Op::JumpNotType { value, .. }
        | Op::JumpNotModule { value, .. }
        | Op::JumpField { value, .. }
        | Op::Switch { value, .. } => f(value),
        Op::JumpNotInRange { value, first, .. } => { f(value); f(first); f(first + 1); }
        Op::IterNext { iter, to, .. } => { f(iter); f(to); }
        Op::JumpBool { value, .. } | Op::Return { value } | Op::Leave { value } | Op::TodoText { text: value } => src!(value),
        Op::JumpCompare { a, b, .. } => { src!(a); src!(b); }
        Op::Call { to, callee, first, count } => {
            f(to);
            src!(callee);
            for r in first..first + u32::from(count) { f(r); }
        }
        Op::TailCall { callee, first, count } => {
            src!(callee);
            for r in first..first + u32::from(count) { f(r); }
        }
        Op::CallFn { to, id, first } | Op::CallSibling { to, id, first } => {
            f(to);
            let count = all_chunks[id as usize].arity as u32;
            for r in first..first + count { f(r); }
        }
        Op::TryFn { id, first, .. } | Op::TailFn { id, first } | Op::TailSibling { id, first } => {
            let count = all_chunks[id as usize].arity as u32;
            for r in first..first + count { f(r); }
        }
        Op::Jump { .. } | Op::MatchFail | Op::Enter | Op::Todo => {}
    }
}
