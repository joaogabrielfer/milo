//! Flow-sensitive Perceus-style borrowed parameter inference for `milo-native`.
//!
//! A non-escaping function parameter that is only read (never overwritten for cell/module reuse
//! and never consumed as owned) can be passed **borrowed**: the caller keeps ownership across the
//! call and the callee skips releasing it.
//!
//! Within each function, ownership is tracked flow-sensitively per basic block (`Empty`,
//! `Borrowed`, or `Owned`). Registers derived from borrowed parameters (through `Unpack`, `Part`,
//! `GetField`, `TupleGet`, and `Move`) stay `Borrowed`, eliminating refcount traffic inside
//! read-only traversals such as `memory.find`, `array.find`, list walks, and record inspectors.

use crate::kinds::{each_target, Facts, Kinds, SHARED};
use milo_vm::code::{Chunk, Op, Reg, Src};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Per-register ownership state during flow-sensitive analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Own {
    /// Holds `Unit` / uninitialized / moved-out value (no refcount).
    Empty,
    /// Holds borrowed parameter `param` directly (possibly via `Move`s).
    /// `src_at` is `Some(at)` if copied by instruction `at`, or `None` for the parameter slot.
    BorrowedParam { param: usize, src_at: Option<usize> },
    /// Holds a borrowed sub-value derived via `Unpack`/`Part`/`GetField`/`TupleGet` or `CONST`.
    BorrowedDerived(usize),
    /// Holds an owned value that must be released on overwrite or exit.
    Owned,
}

impl Own {
    fn is_borrowed(self) -> bool {
        matches!(self, Own::BorrowedParam { .. } | Own::BorrowedDerived(_))
    }

    fn src_at(self) -> Option<usize> {
        match self {
            Own::BorrowedParam { src_at, .. } => src_at,
            Own::BorrowedDerived(at) => Some(at),
            _ => None,
        }
    }

    fn borrowed_param(self) -> Option<usize> {
        match self {
            Own::BorrowedParam { param, .. } => Some(param),
            _ => None,
        }
    }
}

/// Borrowing decisions for every function in a program.
pub struct BorrowPlan {
    /// For each function and parameter, whether the parameter is passed borrowed.
    pub params: Vec<Vec<bool>>,
    /// For each function, at each block start (same keys as `Facts::starts`), whether each
    /// register currently holds a borrowed value.
    pub block_starts: Vec<BTreeMap<u32, Vec<bool>>>,
    /// For each function and instruction index, whether that instruction produces borrowed
    /// output(s) (true only for `Move`/`Part`/`GetField`/`TupleGet`/`Unpack` from a borrowed
    /// source when no downstream merge conflicts with `Owned`).
    pub write_borrowed: Vec<Vec<bool>>,
    /// For each function, maps a `Move` instruction index to `(call_at, arg_idx)` when that
    /// `Move` can skip `retain` because it directly feeds a borrowed argument of a `CallFn` or
    /// `CallSibling` in the same basic block.
    pub skip_retain: Vec<HashMap<usize, (usize, u32)>>,
    /// For each function, maps a `CallFn`/`CallSibling` instruction index to a mask of which
    /// arguments had their `retain` skipped (so the caller must NOT release them after the call).
    pub skipped_args: Vec<HashMap<usize, Vec<bool>>>,
    /// For each function, set of acyclic `TailFn`/`TailSibling` instruction indices that pass an
    /// owned argument to a borrowed parameter and must therefore call + release + return.
    pub tail_as_call: Vec<HashMap<usize, bool>>,
}

impl BorrowPlan {
    pub fn find(chunks: &[Chunk], facts: &Facts) -> Self {
        let n = chunks.len();
        let mut params: Vec<Vec<bool>> = (0..n)
            .map(|id| {
                let arity = chunks[id].arity as usize;
                if !facts.used[id] || facts.escapes[id] {
                    vec![false; arity]
                } else {
                    (0..arity).map(|p| facts.params[id][p] & SHARED != 0).collect()
                }
            })
            .collect();

        // What is attempted takes all it gets, so that nothing is left to release when it fails.
        for id in (0..n).filter(|id| facts.used[*id]) {
            for op in &chunks[id].code {
                if let Op::TryFn { id: callee, .. } = op {
                    params[*callee as usize].fill(false);
                }
            }
        }

        // Precompute block starts from `facts` and register kinds at tail calls.
        let mut starts_all: Vec<BTreeMap<u32, Vec<Kinds>>> = vec![BTreeMap::new(); n];
        let mut op_kinds: Vec<Vec<Option<Vec<Kinds>>>> = vec![Vec::new(); n];
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            let chunk = &chunks[id];
            let starts = facts.starts(chunk, id);
            let mut kinds = vec![None; chunk.code.len()];
            for (start, regs) in &starts {
                let mut regs = regs.clone();
                let mut at = *start as usize;
                while at < chunk.code.len() {
                    if at as u32 != *start && starts.contains_key(&(at as u32)) {
                        break;
                    }
                    let op = chunk.code[at];
                    if matches!(op, Op::TailFn { .. } | Op::TailSibling { .. }) {
                        kinds[at] = Some(regs.clone());
                    }
                    if !facts.step(chunk, id, op, &mut regs, &mut |_, _| {}) {
                        break;
                    }
                    at += 1;
                }
            }
            starts_all[id] = starts;
            op_kinds[id] = kinds;
        }

        // Local per-function disqualifiers for parameters.
        for id in 0..n {
            if !facts.used[id] || facts.escapes[id] {
                continue;
            }
            let chunk = &chunks[id];
            let arity = chunk.arity as u32;
            // Any register that receives a copy of parameter `p` and is targeted by `Module` or
            // `Make*`/`Tuple*` (in-place cell/module reuse!) requires `p` to stay owned.
            let mut from_param: Vec<Vec<u32>> = vec![Vec::new(); chunk.regs as usize];
            for p in 0..arity {
                from_param[p as usize].push(p);
            }
            let mut fp_changed = true;
            while fp_changed {
                fp_changed = false;
                for &op in &chunk.code {
                    if let Op::Move { to, from } = op {
                        if matches!(from.kind(), Src::COPY | Src::TAKE) {
                            let src_ps = from_param[from.index()].clone();
                            for p in src_ps {
                                if !from_param[to as usize].contains(&p) {
                                    from_param[to as usize].push(p);
                                    fp_changed = true;
                                }
                            }
                        }
                    }
                }
            }
            for &op in &chunk.code {
                each_written(op, |r| {
                    if r < arity {
                        params[id][r as usize] = false;
                    }
                });
                if let Op::Module { to, .. }
                | Op::Make1 { to, .. }
                | Op::Make2 { to, .. }
                | Op::Make { to, .. }
                | Op::Tuple2 { to, .. }
                | Op::Tuple { to, .. } = op
                {
                    for &p in &from_param[to as usize] {
                        params[id][p as usize] = false;
                    }
                }
                each_owned_direct(chunk, op, |r| {
                    if r < arity {
                        params[id][r as usize] = false;
                    }
                });
            }
        }

        // Precompute direct call graph reachability + indirect-call reachability so we know which
        // `TailFn`/`TailSibling` edges are strictly acyclic (safe to emit as a 1-frame call +
        // release + return when passing an owned argument to a borrowed parameter, without ever
        // breaking self- or mutual-tail-call stack guarantees).
        let mut direct_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut has_indirect = vec![false; n];
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            for &op in &chunks[id].code {
                match op {
                    Op::CallFn { id: c, .. }
                    | Op::TryFn { id: c, .. }
                    | Op::CallSibling { id: c, .. }
                    | Op::TailFn { id: c, .. }
                    | Op::TailSibling { id: c, .. } => direct_edges[id].push(c as usize),
                    Op::Call { .. } | Op::TailCall { .. } => has_indirect[id] = true,
                    _ => {}
                }
            }
        }
        let can_reach = |from: usize, target: usize, target_escapes: bool| -> bool {
            let mut seen = vec![false; n];
            let mut stack = vec![from];
            seen[from] = true;
            while let Some(u) = stack.pop() {
                if u == target {
                    return true;
                }
                if target_escapes && has_indirect[u] {
                    return true;
                }
                for &v in &direct_edges[u] {
                    if !seen[v] {
                        seen[v] = true;
                        stack.push(v);
                    }
                }
            }
            false
        };

        // Fixed point: flow-sensitive ownership per function, tail-call soundness, and
        // owned-call-arg / reuse preservation.
        let mut block_starts: Vec<BTreeMap<u32, Vec<bool>>> = vec![BTreeMap::new(); n];
        let mut write_borrowed: Vec<Vec<bool>> = vec![Vec::new(); n];
        let mut op_borrowed: Vec<Vec<Option<Vec<bool>>>> = vec![Vec::new(); n];
        let mut op_own: Vec<Vec<Option<Vec<Own>>>> = vec![Vec::new(); n];
        let mut tail_needs_release: Vec<HashMap<usize, bool>> = vec![HashMap::new(); n];

        loop {
            let mut changed = false;
            for m in &mut tail_needs_release {
                m.clear();
            }
            for id in 0..n {
                if !facts.used[id] {
                    continue;
                }
                let (bs, wb, ob, oo, demoted) =
                    solve_function(&chunks[id], chunks, &starts_all[id], &params[id]);
                for p in demoted {
                    if params[id][p] {
                        params[id][p] = false;
                        changed = true;
                    }
                }
                block_starts[id] = bs;
                write_borrowed[id] = wb;
                op_borrowed[id] = ob;
                op_own[id] = oo;
            }

            // Enforce tail-call soundness and preserve `rc == 1` ownership whenever a parameter
            // itself (`Own::BorrowedParam`) flows into ANY owned consumer.
            for id in 0..n {
                if !facts.used[id] {
                    continue;
                }
                let chunk = &chunks[id];

                for (at, &op) in chunk.code.iter().enumerate() {
                    let Some(state) = op_own[id][at].as_ref() else { continue };
                    // If a parameter itself is consumed as owned directly (e.g. returned, stored
                    // in a heap cell/module/closure, or passed to an indirect call), demote it so
                    // we never pay an extra retain or break `rc == 1` in-place reuse.
                    each_owned_direct(chunk, op, |r| {
                        if let Some(p) = state[r as usize].borrowed_param() {
                            if params[id][p] {
                                params[id][p] = false;
                                changed = true;
                            }
                        }
                    });
                    match op {
                        Op::TailFn { id: callee, first } | Op::TailSibling { id: callee, first } => {
                            let callee = callee as usize;
                            let callee_arity = chunks[callee].arity as usize;
                            let cyclic = can_reach(callee, id, facts.escapes[id]);
                            let mut any_owned_to_borrowed = false;
                            for k in 0..callee_arity {
                                let arg_reg = first + k as u32;
                                if params[callee][k] {
                                    let is_plain = op_kinds[id][at]
                                        .as_ref()
                                        .is_some_and(|ks| ks[arg_reg as usize] & SHARED == 0);
                                    if !state[arg_reg as usize].is_borrowed() && !is_plain {
                                        if cyclic {
                                            params[callee][k] = false;
                                            changed = true;
                                        } else {
                                            any_owned_to_borrowed = true;
                                        }
                                    }
                                } else if let Some(p) = state[arg_reg as usize].borrowed_param() {
                                    if params[id][p] {
                                        params[id][p] = false;
                                        changed = true;
                                    }
                                }
                            }
                            if any_owned_to_borrowed {
                                tail_needs_release[id].insert(at, true);
                            }
                        }
                        Op::CallFn { id: callee, first, .. }
                        | Op::TryFn { id: callee, first, .. }
                        | Op::CallSibling { id: callee, first, .. } => {
                            let callee = callee as usize;
                            let callee_arity = chunks[callee].arity as usize;
                            for k in 0..callee_arity {
                                if !params[callee][k] {
                                    let arg_reg = first + k as u32;
                                    if let Some(p) = state[arg_reg as usize].borrowed_param() {
                                        if params[id][p] {
                                            params[id][p] = false;
                                            changed = true;
                                        }
                                    }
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

        // Compute same-basic-block skipped retains for calls to borrowed parameters.
        let mut skip_retain = vec![HashMap::new(); n];
        let mut skipped_args = vec![HashMap::new(); n];
        for id in 0..n {
            if !facts.used[id] {
                continue;
            }
            let (skips, args) = find_skipped_retains(
                &chunks[id],
                chunks,
                &starts_all[id],
                &params,
                &op_borrowed[id],
                &write_borrowed[id],
            );
            skip_retain[id] = skips;
            skipped_args[id] = args;
        }

        BorrowPlan { params, block_starts, write_borrowed, skip_retain, skipped_args, tail_as_call: tail_needs_release }
    }
}

/// Solves flow-sensitive per-block ownership for one function.
/// Any `Borrowed` vs `Owned` conflict at a block merge is resolved monotonically by disabling
/// `can_borrow` on the conflicting writer (or demoting a parameter if the conflict came from one).
fn solve_function(
    chunk: &Chunk,
    all_chunks: &[Chunk],
    kind_starts: &BTreeMap<u32, Vec<Kinds>>,
    borrowed_params: &[bool],
) -> (BTreeMap<u32, Vec<bool>>, Vec<bool>, Vec<Option<Vec<bool>>>, Vec<Option<Vec<Own>>>, Vec<usize>) {
    let num_regs = chunk.regs as usize;
    let arity = chunk.arity as usize;
    let mut can_borrow = vec![true; chunk.code.len()];
    let mut active_params = borrowed_params.to_vec();
    let mut demoted = Vec::new();

    // If the function has no borrowed parameters at all, nothing inside can be borrowed.
    if !active_params.iter().any(|&b| b) {
        let bs = kind_starts.keys().map(|&k| (k, vec![false; num_regs])).collect();
        let wb = vec![false; chunk.code.len()];
        let ob = vec![Some(vec![false; num_regs]); chunk.code.len()];
        let oo = vec![Some(vec![Own::Owned; num_regs]); chunk.code.len()];
        return (bs, wb, ob, oo, demoted);
    }

    loop {
        let mut entry = vec![Own::Empty; num_regs];
        for p in 0..arity {
            entry[p] = if active_params[p] { Own::BorrowedParam { param: p, src_at: None } } else { Own::Owned };
        }
        let mut starts: BTreeMap<u32, Vec<Own>> = BTreeMap::from([(0, entry)]);
        let mut work: BTreeSet<u32> = BTreeSet::from([0]);
        let mut conflict: Option<(usize, Option<usize>)> = None;

        'propagate: while let Some(start) = work.pop_first() {
            let mut state = starts[&start].clone();
            let mut at = start as usize;
            while at < chunk.code.len() {
                if at as u32 != start && kind_starts.contains_key(&(at as u32)) {
                    if let Some(c) = join_state(&mut starts, &mut work, at as u32, &state) {
                        conflict = Some(c);
                        break 'propagate;
                    }
                    break;
                }
                let op = chunk.code[at];
                let mut jump_conflict = None;
                // `IterNext` jumps on exhaustion BEFORE writing `to`, matching `kinds.rs`.
                if let Op::IterNext { at: target, .. } = op {
                    if kind_starts.contains_key(&target) {
                        jump_conflict = join_state(&mut starts, &mut work, target, &state);
                    }
                }
                // `TryFn` jumps after taking its arguments, and before writing `first`.
                if let Op::TryFn { id: callee, first, failed } = op
                    && kind_starts.contains_key(&failed)
                {
                    let mut state = state.clone();
                    let count = all_chunks[callee as usize].arity as usize;
                    state[first as usize..][..count].iter_mut().filter(|s| **s == Own::Owned).for_each(|s| *s = Own::Empty);
                    jump_conflict = join_state(&mut starts, &mut work, failed, &state);
                }
                let goes_on = step_own(chunk, all_chunks, op, at, &mut state, &can_borrow);
                if !matches!(op, Op::IterNext { .. } | Op::TryFn { .. }) {
                    each_target(chunk, op, &mut |target| {
                        if jump_conflict.is_none() && kind_starts.contains_key(&target) {
                            jump_conflict = join_state(&mut starts, &mut work, target, &state);
                        }
                    });
                }
                if let Some(c) = jump_conflict {
                    conflict = Some(c);
                    break 'propagate;
                }
                at += 1;
                if !goes_on {
                    break;
                }
                if at < chunk.code.len() && kind_starts.contains_key(&(at as u32)) {
                    if let Some(c) = join_state(&mut starts, &mut work, at as u32, &state) {
                        conflict = Some(c);
                        break 'propagate;
                    }
                    break;
                }
            }
        }

        if let Some((reg, src_at)) = conflict {
            match src_at {
                Some(at) if can_borrow[at] => {
                    can_borrow[at] = false;
                }
                _ => {
                    // Conflict came from a parameter or couldn't be resolved locally: demote.
                    if reg < arity && active_params[reg] {
                        active_params[reg] = false;
                        demoted.push(reg);
                    } else {
                        // Disable borrowing for all writers to `reg`.
                        let mut disabled_any = false;
                        for (at, &op) in chunk.code.iter().enumerate() {
                            each_written(op, |w| {
                                if w as usize == reg && can_borrow[at] {
                                    can_borrow[at] = false;
                                    disabled_any = true;
                                }
                            });
                        }
                        if !disabled_any {
                            // Fallback: demote all active params to guarantee termination.
                            for p in 0..arity {
                                if active_params[p] {
                                    active_params[p] = false;
                                    demoted.push(p);
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }

        // Converged cleanly with zero conflicts! Compute final `block_starts`, `write_borrowed`,
        // `op_borrowed`, and `op_own`.
        let mut bs: BTreeMap<u32, Vec<bool>> = BTreeMap::new();
        let mut wb = vec![false; chunk.code.len()];
        let mut ob: Vec<Option<Vec<bool>>> = vec![None; chunk.code.len()];
        let mut oo: Vec<Option<Vec<Own>>> = vec![None; chunk.code.len()];
        for &start in kind_starts.keys() {
            let init = starts.get(&start).cloned().unwrap_or_else(|| vec![Own::Empty; num_regs]);
            bs.insert(start, init.iter().map(|o| o.is_borrowed()).collect());
            let mut state = init;
            let mut at = start as usize;
            while at < chunk.code.len() {
                if at as u32 != start && kind_starts.contains_key(&(at as u32)) {
                    break;
                }
                ob[at] = Some(state.iter().map(|o| o.is_borrowed()).collect());
                oo[at] = Some(state.clone());
                let op = chunk.code[at];
                wb[at] = op_writes_borrowed(op, at, &state, &can_borrow);
                if !step_own(chunk, all_chunks, op, at, &mut state, &can_borrow) {
                    break;
                }
                at += 1;
            }
        }
        return (bs, wb, ob, oo, demoted);
    }
}

/// Joins `incoming` into `starts[to]`. Returns `Some((reg, src_at))` if a `Borrowed` vs `Owned`
/// conflict occurs on `reg`.
fn join_state(
    starts: &mut BTreeMap<u32, Vec<Own>>,
    work: &mut BTreeSet<u32>,
    to: u32,
    incoming: &[Own],
) -> Option<(usize, Option<usize>)> {
    match starts.get_mut(&to) {
        None => {
            starts.insert(to, incoming.to_vec());
            work.insert(to);
            None
        }
        Some(old) => {
            let mut changed = false;
            for (r, (o, &inc)) in old.iter_mut().zip(incoming).enumerate() {
                match (*o, inc) {
                    (_, Own::Empty) => {}
                    (Own::Empty, x) => {
                        *o = x;
                        changed = true;
                    }
                    (Own::Owned, Own::Owned) => {}
                    (a, b) if a.is_borrowed() && b.is_borrowed() => {
                        // Merging two different borrowed params/derived values keeps BorrowedDerived.
                        if a != b {
                            let merged = match (a, b) {
                                (Own::BorrowedParam { param: p1, .. }, Own::BorrowedParam { param: p2, .. })
                                    if p1 == p2 => a,
                                _ => Own::BorrowedDerived(a.src_at().or(b.src_at()).unwrap_or(0)),
                            };
                            if *o != merged {
                                *o = merged;
                                changed = true;
                            }
                        }
                    }
                    (a, Own::Owned) if a.is_borrowed() => return Some((r, a.src_at())),
                    (Own::Owned, b) if b.is_borrowed() => return Some((r, b.src_at())),
                    _ => unreachable!(),
                }
            }
            if changed {
                work.insert(to);
            }
            None
        }
    }
}

/// Whether `op` at `at` produces borrowed output(s) given `state` before `op`.
fn op_writes_borrowed(op: Op, at: usize, state: &[Own], can_borrow: &[bool]) -> bool {
    if !can_borrow[at] {
        return false;
    }
    match op {
        Op::Move { from, .. } => match from.kind() {
            Src::CONST => true,
            Src::COPY | Src::TAKE => state[from.index()].is_borrowed(),
            _ => false,
        },
        Op::Part { of, .. } => state[of as usize].is_borrowed(),
        Op::GetField { module, .. } => {
            matches!(module.kind(), Src::COPY | Src::TAKE) && state[module.index()].is_borrowed()
        }
        Op::TupleGet { tuple, .. } => {
            matches!(tuple.kind(), Src::COPY | Src::TAKE) && state[tuple.index()].is_borrowed()
        }
        Op::Unpack { of, .. } => state[of as usize].is_borrowed(),
        _ => false,
    }
}

/// Steps flow-sensitive ownership across one instruction. Returns `true` if execution may fall
/// through to `at + 1`.
fn step_own(
    chunk: &Chunk,
    all_chunks: &[Chunk],
    op: Op,
    at: usize,
    state: &mut [Own],
    can_borrow: &[bool],
) -> bool {
    let take_src = |s: Src, state: &mut [Own]| {
        if s.kind() == Src::TAKE && state[s.index()] == Own::Owned {
            state[s.index()] = Own::Empty;
        }
    };
    let take_row = |first: Reg, count: usize, state: &mut [Own]| {
        for r in first as usize..first as usize + count {
            if state[r] == Own::Owned {
                state[r] = Own::Empty;
            }
        }
    };
    let wb = op_writes_borrowed(op, at, state, can_borrow);
    match op {
        Op::Move { to, from } => {
            if wb {
                let next = match from.kind() {
                    Src::COPY | Src::TAKE => match state[from.index()] {
                        Own::BorrowedParam { param, .. } => Own::BorrowedParam { param, src_at: Some(at) },
                        _ => Own::BorrowedDerived(at),
                    },
                    _ => Own::BorrowedDerived(at),
                };
                state[to as usize] = next;
            } else {
                take_src(from, state);
                state[to as usize] = Own::Owned;
            }
        }
        Op::Part { to, .. } | Op::GetField { to, .. } | Op::TupleGet { to, .. } => {
            state[to as usize] = if wb { Own::BorrowedDerived(at) } else { Own::Owned };
        }
        Op::Unpack { of, first, mask, .. } => {
            let of_borrowed = state[of as usize].is_borrowed();
            let elem_own = if of_borrowed && wb { Own::BorrowedDerived(at) } else { Own::Owned };
            for i in 0..32 {
                if (mask >> i) & 1 == 1 {
                    state[(first + i) as usize] = elem_own;
                }
            }
        }
        Op::Make1 { to, a, .. } | Op::IterInit { to, source: a } => {
            take_src(a, state);
            state[to as usize] = Own::Owned;
        }
        Op::Make2 { to, a, b, .. } | Op::Tuple2 { to, a, b } => {
            take_src(a, state);
            take_src(b, state);
            state[to as usize] = Own::Owned;
        }
        Op::Concat { to, a, .. } => {
            take_src(a, state);
            state[to as usize] = Own::Owned;
        }
        Op::ListPush { item, .. } => take_src(item, state),
        Op::ListEnd { to, list, tail } => {
            take_src(tail, state);
            if state[list as usize] == Own::Owned {
                state[list as usize] = Own::Empty;
            }
            state[to as usize] = Own::Owned;
        }
        Op::Closure { to, first, count, .. }
        | Op::Make { to, first, count, .. }
        | Op::Call { to, first, count, .. } => {
            take_row(first, count as usize, state);
            state[to as usize] = Own::Owned;
        }
        Op::Tuple { to, first, count } => {
            take_row(first, count as usize, state);
            state[to as usize] = Own::Owned;
        }
        Op::Module { to, spec, first } => {
            take_row(first, chunk.modules[spec as usize].shape.names.len(), state);
            state[to as usize] = Own::Owned;
        }
        Op::CallFn { to, id, first } | Op::CallSibling { to, id, first } => {
            take_row(first, all_chunks[id as usize].arity as usize, state);
            state[to as usize] = Own::Owned;
        }
        Op::TryFn { id, first, .. } => {
            take_row(first, all_chunks[id as usize].arity as usize, state);
            state[first as usize] = Own::Owned;
        }
        Op::Global { to, .. }
        | Op::Sibling { to, .. }
        | Op::Range { to, .. }
        | Op::IterNext { to, .. }
        | Op::ConcatAll { to, .. }
        | Op::Neg { to, .. }
        | Op::Not { to, .. }
        | Op::Add { to, .. }
        | Op::Sub { to, .. }
        | Op::Mul { to, .. }
        | Op::Div { to, .. }
        | Op::Rem { to, .. }
        | Op::Bits { to, .. }
        | Op::Compare { to, .. }
        | Op::CallBuiltin { to, .. } => {
            state[to as usize] = Own::Owned;
        }
        Op::ListStart { list } => {
            state[list as usize] = Own::Owned;
        }
        Op::Jump { .. }
        | Op::Switch { .. }
        | Op::MatchFail
        | Op::Todo
        | Op::TodoText { .. }
        | Op::TailCall { .. }
        | Op::TailFn { .. }
        | Op::TailSibling { .. }
        | Op::Return { .. } => return false,
        _ => {}
    }
    true
}

/// Step the runtime `borrowed: &mut [bool]` bitset in `emit.rs` across one instruction.
pub fn step_borrowed(
    chunk: &Chunk,
    op: Op,
    writes_borrowed: bool,
    borrowed: &mut [bool],
) {
    match op {
        Op::Move { to, .. }
        | Op::Part { to, .. }
        | Op::GetField { to, .. }
        | Op::TupleGet { to, .. } => {
            borrowed[to as usize] = writes_borrowed;
        }
        Op::Unpack { of, first, mask, .. } => {
            let elem_b = borrowed[of as usize] && writes_borrowed;
            for i in 0..32 {
                if (mask >> i) & 1 == 1 {
                    borrowed[(first + i) as usize] = elem_b;
                }
            }
        }
        Op::Module { to, .. } => {
            borrowed[to as usize] = false;
        }
        _ => {
            let _ = chunk;
            each_written(op, |r| {
                borrowed[r as usize] = false;
            });
        }
    }
}

/// Finds `Op::Move { to, from: COPY(src) }` (or `TAKE(src)` from a borrowed reg) that directly
/// populate a borrowed argument of a `CallFn`/`CallSibling` in the same basic block, with `src`
/// guaranteed live and unmodified until the call.
fn find_skipped_retains(
    chunk: &Chunk,
    all_chunks: &[Chunk],
    kind_starts: &BTreeMap<u32, Vec<Kinds>>,
    borrowed_params: &[Vec<bool>],
    op_borrowed: &[Option<Vec<bool>>],
    write_borrowed: &[bool],
) -> (HashMap<usize, (usize, u32)>, HashMap<usize, Vec<bool>>) {
    let mut skips = HashMap::new();
    let mut call_skips: HashMap<usize, Vec<bool>> = HashMap::new();
    if chunk.code.is_empty() {
        return (skips, call_skips);
    }

    let mut leaders = vec![false; chunk.code.len() + 1];
    leaders[0] = true;
    leaders[chunk.code.len()] = true;
    for &start in kind_starts.keys() {
        if (start as usize) < leaders.len() {
            leaders[start as usize] = true;
        }
    }
    for (at, &op) in chunk.code.iter().enumerate() {
        each_target(chunk, op, &mut |t| {
            leaders[t as usize] = true;
            leaders[at + 1] = true;
        });
        if matches!(
            op,
            Op::Return { .. }
                | Op::TailCall { .. }
                | Op::TailFn { .. }
                | Op::TailSibling { .. }
                | Op::MatchFail
                | Op::Todo
                | Op::TodoText { .. }
        ) {
            leaders[at + 1] = true;
        }
    }

    let mut block_start = 0;
    while block_start < chunk.code.len() {
        let mut block_end = block_start + 1;
        while block_end < chunk.code.len() && !leaders[block_end] {
            block_end += 1;
        }
        for i in block_start..block_end {
            let Op::Move { to, from } = chunk.code[i] else { continue };
            if write_borrowed[i] {
                continue;
            }
            let Some(reg_b) = op_borrowed[i].as_ref() else { continue };
            let src = match from.kind() {
                Src::COPY => from.index() as Reg,
                Src::TAKE if reg_b[from.index()] => from.index() as Reg,
                _ => continue,
            };
            if src == to {
                continue;
            }
            for j in (i + 1)..block_end {
                let op = chunk.code[j];
                if let Op::CallFn { id: callee, first, .. } | Op::CallSibling { id: callee, first, .. } = op {
                    let arity = all_chunks[callee as usize].arity as u32;
                    if to >= first && to < first + arity {
                        let k = to - first;
                        let src_taken_here = (src >= first && src < first + arity)
                            && !borrowed_params[callee as usize][(src - first) as usize];
                        if borrowed_params[callee as usize][k as usize] && !src_taken_here {
                            skips.insert(i, (j, k));
                            call_skips
                                .entry(j)
                                .or_insert_with(|| vec![false; arity as usize])[k as usize] = true;
                        }
                        break;
                    }
                }
                if touches_reg(chunk, all_chunks, op, to) || modifies_or_takes(chunk, all_chunks, op, src) {
                    break;
                }
            }
        }
        block_start = block_end;
    }

    (skips, call_skips)
}

/// Calls `f` for every register written by `op`.
fn each_written(op: Op, mut f: impl FnMut(Reg)) {
    match op {
        Op::Move { to, .. }
        | Op::Global { to, .. }
        | Op::Sibling { to, .. }
        | Op::Closure { to, .. }
        | Op::Make1 { to, .. }
        | Op::Make2 { to, .. }
        | Op::Make { to, .. }
        | Op::Tuple2 { to, .. }
        | Op::Tuple { to, .. }
        | Op::Module { to, .. }
        | Op::Range { to, .. }
        | Op::ListEnd { to, .. }
        | Op::TupleGet { to, .. }
        | Op::GetField { to, .. }
        | Op::Part { to, .. }
        | Op::IterInit { to, .. }
        | Op::IterNext { to, .. }
        | Op::ConcatAll { to, .. }
        | Op::Neg { to, .. }
        | Op::Not { to, .. }
        | Op::Add { to, .. }
        | Op::Sub { to, .. }
        | Op::Mul { to, .. }
        | Op::Div { to, .. }
        | Op::Rem { to, .. }
        | Op::Bits { to, .. }
        | Op::Concat { to, .. }
        | Op::Compare { to, .. }
        | Op::Call { to, .. }
        | Op::CallFn { to, .. }
        | Op::CallSibling { to, .. }
        | Op::TryFn { first: to, .. }
        | Op::CallBuiltin { to, .. } => f(to),
        Op::ListStart { list } => f(list),
        Op::Unpack { first, mask, .. } => {
            for i in 0..32 {
                if (mask >> i) & 1 == 1 {
                    f(first + i);
                }
            }
        }
        _ => {}
    }
}

/// Registers directly consumed as owned by `op`.
fn each_owned_direct(chunk: &Chunk, op: Op, mut f: impl FnMut(Reg)) {
    let mut src_reg = |s: Src| {
        if matches!(s.kind(), Src::COPY | Src::TAKE) {
            f(s.index() as Reg);
        }
    };
    match op {
        Op::Return { value }
        | Op::Make1 { a: value, .. }
        | Op::ListPush { item: value, .. }
        | Op::ListEnd { tail: value, .. }
        | Op::IterInit { source: value, .. }
        | Op::Concat { a: value, .. } => src_reg(value),
        Op::Make2 { a, b, .. } | Op::Tuple2 { a, b, .. } => {
            src_reg(a);
            src_reg(b);
        }
        Op::Closure { first, count, .. }
        | Op::Make { first, count, .. }
        | Op::Call { first, count, .. }
        | Op::TailCall { first, count, .. } => {
            for r in first..first + u32::from(count) {
                f(r);
            }
        }
        Op::Tuple { first, count, .. } => {
            for r in first..first + count {
                f(r);
            }
        }
        Op::Module { spec, first, .. } => {
            let count = chunk.modules[spec as usize].shape.names.len() as u32;
            for r in first..first + count {
                f(r);
            }
        }
        _ => {}
    }
}

/// Whether `op` reads or writes register `r`.
fn touches_reg(chunk: &Chunk, all_chunks: &[Chunk], op: Op, r: Reg) -> bool {
    let mut found = false;
    each_written(op, |w| found |= w == r);
    if found {
        return true;
    }
    let is_src = |s: Src| matches!(s.kind(), Src::COPY | Src::TAKE) && s.index() as Reg == r;
    match op {
        Op::Move { from: a, .. }
        | Op::Make1 { a, .. }
        | Op::ListPush { item: a, .. }
        | Op::TupleGet { tuple: a, .. }
        | Op::GetField { module: a, .. }
        | Op::IterInit { source: a, .. }
        | Op::Neg { a, .. }
        | Op::Not { a, .. }
        | Op::JumpBool { value: a, .. }
        | Op::CallBuiltin { arg: a, .. }
        | Op::Return { value: a }
        | Op::Leave { value: a }
        | Op::TodoText { text: a } => is_src(a),
        Op::ListEnd { list, tail, .. } => list == r || is_src(tail),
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
        | Op::JumpCompare { a, b, .. } => is_src(a) || is_src(b),
        Op::Part { of, .. } | Op::Unpack { of, .. } => of == r,
        Op::JumpNotTuple { value, .. }
        | Op::JumpNotCtor { value, .. }
        | Op::JumpNotType { value, .. }
        | Op::JumpNotModule { value, .. }
        | Op::JumpField { value, .. }
        | Op::Switch { value, .. } => value == r,
        Op::JumpNotInRange { value, first, .. } => value == r || r == first || r == first + 1,
        Op::IterNext { iter, .. } => iter == r,
        Op::Closure { first, count, .. } | Op::Make { first, count, .. } => {
            r >= first && r < first + u32::from(count)
        }
        Op::Tuple { first, count, .. } | Op::ConcatAll { first, count, .. } => r >= first && r < first + count,
        Op::Module { spec, first, .. } => {
            let count = chunk.modules[spec as usize].shape.names.len() as u32;
            r >= first && r < first + count
        }
        Op::Call { callee, first, count, .. } | Op::TailCall { callee, first, count } => {
            is_src(callee) || (r >= first && r < first + u32::from(count))
        }
        Op::CallFn { id, first, .. }
        | Op::CallSibling { id, first, .. }
        | Op::TryFn { id, first, .. }
        | Op::TailFn { id, first }
        | Op::TailSibling { id, first } => {
            let count = all_chunks[id as usize].arity as u32;
            r >= first && r < first + count
        }
        _ => false,
    }
}

/// Whether `op` modifies or consumes (`TAKE` / `Unpack` / `take_row`) register `r`.
fn modifies_or_takes(chunk: &Chunk, all_chunks: &[Chunk], op: Op, r: Reg) -> bool {
    let mut written = false;
    each_written(op, |w| written |= w == r);
    if written {
        return true;
    }
    let is_take = |s: Src| s.kind() == Src::TAKE && s.index() as Reg == r;
    match op {
        Op::Move { from: a, .. }
        | Op::Make1 { a, .. }
        | Op::ListPush { item: a, .. }
        | Op::IterInit { source: a, .. }
        | Op::Concat { a, .. }
        | Op::Return { value: a } => is_take(a),
        Op::ListEnd { list, tail, .. } => list == r || is_take(tail),
        Op::Make2 { a, b, .. } | Op::Tuple2 { a, b, .. } => is_take(a) || is_take(b),
        Op::Unpack { of, .. } => of == r,
        Op::Closure { first, count, .. } | Op::Make { first, count, .. } => {
            r >= first && r < first + u32::from(count)
        }
        Op::Tuple { first, count, .. } => r >= first && r < first + count,
        Op::Module { spec, first, .. } => {
            let count = chunk.modules[spec as usize].shape.names.len() as u32;
            r >= first && r < first + count
        }
        Op::Call { first, count, .. } | Op::TailCall { first, count, .. } => {
            r >= first && r < first + u32::from(count)
        }
        Op::CallFn { id, first, .. }
        | Op::CallSibling { id, first, .. }
        | Op::TryFn { id, first, .. }
        | Op::TailFn { id, first }
        | Op::TailSibling { id, first } => {
            let count = all_chunks[id as usize].arity as u32;
            r >= first && r < first + count
        }
        _ => false,
    }
}
