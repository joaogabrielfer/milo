//! Puts the body of a small function in place of its call. The arguments that aren't constants or
//! locals already go to new locals, so they are still evaluated once, in order, before the body.

use crate::{after_items, bottom_up};
use crate::fold::is_constant;
use milo_ir::{BlockId, CaptureSource, FnId, IrExpr, IrExprKind, IrFn, IrPat, IrProgram, IrStmt};
use std::collections::HashMap;

/// The most expressions in a body that is worth copying: about as many instructions as a call
/// takes to begin and end. What only moves a value
/// doesn't count, see [`only_moves`].
const SMALL: usize = 12;
/// A function doesn't get more of them than this from calls.
const MOST_ADDED: usize = 400;

pub(crate) fn run(program: &mut IrProgram) {
    let functions: Vec<Option<FnId>> = {
        let mut by_slot = vec![None; program.globals.len()];
        program.globals.iter().for_each(|g| by_slot[g.slot as usize] = g.fn_id);
        by_slot
    };
    let mut small: Vec<Option<Small>> = program.functions.iter().map(|f| Small::new(f, &functions)).collect();
    if small.iter().all(Option::is_none) {
        return;
    }
    let mut blocks = first_free_block(program);
    // The small ones first, so that what they call is in the copies too.
    for i in callees_first(&small) {
        let f = &mut program.functions[i];
        Inliner { functions: &functions, small: &small, blocks: &mut blocks, locals: &mut f.num_locals, left: SMALL, me: Some(f.id) }
            .expr(&mut f.body);
        small[i] = Small::new(f, &functions);
    }
    let is_small: Vec<bool> = small.iter().map(Option::is_some).collect();
    for (f, _) in program.functions.iter_mut().zip(is_small).filter(|(_, small)| !small) {
        Inliner { functions: &functions, small: &small, blocks: &mut blocks, locals: &mut f.num_locals, left: MOST_ADDED, me: Some(f.id) }
            .expr(&mut f.body);
    }
    for init in program.globals.iter_mut().filter_map(|g| g.init.as_mut()) {
        let mut locals = locals_of(init);
        Inliner { functions: &functions, small: &small, blocks: &mut blocks, locals: &mut locals, left: MOST_ADDED, me: None }
            .expr(init);
    }
}

/// The small functions, each after the ones it calls. If some call each other, one of them has to
/// come before a function that it calls, which stays a call there.
fn callees_first(small: &[Option<Small>]) -> Vec<usize> {
    let mut order = Vec::new();
    let mut seen: Vec<bool> = small.iter().map(Option::is_none).collect();
    for start in 0..small.len() {
        // Functions to visit, and to list once everything that they call is.
        let mut left = vec![(start, false)];
        while let Some((i, done)) = left.pop() {
            if done {
                order.push(i);
            } else if !std::mem::replace(&mut seen[i], true) {
                left.push((i, true));
                left.extend(small[i].iter().flat_map(|s| &s.calls).map(|id| (id.0 as usize, false)));
            }
        }
    }
    order
}

/// A function whose calls can be replaced.
struct Small {
    arity: u16,
    num_locals: u16,
    size: usize,
    /// The functions that it refers to.
    calls: Vec<FnId>,
    body: IrExpr,
    /// The parameters that a closure in the body captures: they have to be locals.
    captured: Vec<bool>,
}

impl Small {
    fn new(f: &IrFn, functions: &[Option<FnId>]) -> Option<Small> {
        let mut found = Small {
            arity: f.arity,
            num_locals: f.num_locals.max(f.arity),
            size: 0,
            calls: Vec::new(),
            body: IrExprKind::Unit.at(f.span),
            captured: vec![false; f.arity as usize],
        };
        if !found.add(&f.body, f.id, functions) {
            return None;
        }
        found.body = f.body.clone();
        Some(found)
    }

    /// Counts the expressions in `e`; `false` if there are too many or one can't move.
    fn add(&mut self, e: &IrExpr, me: FnId, functions: &[Option<FnId>]) -> bool {
        self.size += 1;
        let can_move = match &e.kind {
            // They mean something else in another function.
            IrExprKind::Capture(_) | IrExprKind::Sibling(_) | IrExprKind::EarlyReturn { target: None, .. } => false,
            IrExprKind::Global(g) => {
                let function = functions[*g as usize];
                self.calls.extend(function);
                function != Some(me)
            }
            IrExprKind::MakeClosure { captures, .. } => captures.iter().all(|c| match c {
                CaptureSource::Local(s) => {
                    if let Some(c) = self.captured.get_mut(*s as usize) {
                        *c = true;
                    }
                    true
                }
                _ => false,
            }),
            _ => true,
        };
        let mut ok = can_move && self.size <= SMALL;
        e.for_each_child(&mut |x| ok = ok && (only_moves(e, x) || self.add(x, me, functions)));
        ok
    }
}

/// Whether `x`, a part of `e`, is a field that a record keeps in `{ ..p; x = 1 }`, or a local that
/// a block gives another name. They cost less than passing the record to a function.
fn only_moves(e: &IrExpr, x: &IrExpr) -> bool {
    match (&e.kind, &x.kind) {
        (IrExprKind::MakeModule(_), IrExprKind::GetField { module, .. }) => matches!(module.kind, IrExprKind::Local(_)),
        (IrExprKind::Block { .. }, IrExprKind::Local(_)) => true,
        _ => false,
    }
}

struct Inliner<'a> {
    functions: &'a [Option<FnId>],
    small: &'a [Option<Small>],
    /// The next block id that nobody uses.
    blocks: &'a mut u32,
    /// How many locals the function has.
    locals: &'a mut u16,
    /// How many more expressions it can get.
    left: usize,
    me: Option<FnId>,
}

impl Inliner<'_> {
    fn expr(&mut self, e: &mut IrExpr) {
        // The inner calls first. The copies aren't looked at again.
        let e = after_items(e, &mut |x| self.expr(x));
        // It has to stay a call, and what is next to it hardly ever runs.
        if let IrExprKind::Attempt { .. } = e.kind {
            return;
        }
        e.for_each_child_mut(&mut |x| self.expr(x));
        let IrExprKind::Call { callee, args, is_tail } = &mut e.kind else { return };
        let IrExprKind::Global(g) = callee.kind else { return };
        let Some(id) = self.functions[g as usize].filter(|id| Some(*id) != self.me) else { return };
        let Some(f) = self.small[id.0 as usize].as_ref() else { return };
        let more_locals = self.locals.checked_add(f.num_locals);
        let (Some(end), true) = (more_locals, f.arity as usize == args.len() && f.size <= self.left) else { return };
        self.left -= f.size;
        let base = *self.locals;
        *self.locals = end;

        let mut body = f.body.clone();
        let mut renamed: Vec<IrExprKind> = Vec::with_capacity(args.len());
        let mut stmts = Vec::new();
        for (i, arg) in args.drain(..).enumerate() {
            let slot = base + i as u16;
            let stays = match arg.kind {
                IrExprKind::Local(_) => true,
                ref k => is_constant(k) && !f.captured[i],
            };
            if stays {
                renamed.push(arg.kind);
            } else {
                renamed.push(IrExprKind::Local(slot));
                stmts.push(IrStmt::StoreLocal { slot, value: arg });
            }
        }
        self.rename(&mut body, base, &renamed, *is_tail);
        e.kind = if stmts.is_empty() {
            body.kind
        } else {
            *self.blocks += 1;
            IrExprKind::Block { id: BlockId(*self.blocks - 1), stmts, result: Box::new(body) }
        };
    }

    /// Gives the copy of a body the names of its new place.
    fn rename(&mut self, body: &mut IrExpr, base: u16, args: &[IrExprKind], is_tail: bool) {
        let mut ids: HashMap<BlockId, BlockId> = HashMap::new();
        let mut block = |id: &mut BlockId| {
            *id = *ids.entry(*id).or_insert_with(|| {
                *self.blocks += 1;
                BlockId(*self.blocks - 1)
            });
        };
        bottom_up(body, &mut |e| match &mut e.kind {
            IrExprKind::Local(s) => match args.get(*s as usize) {
                Some(arg) => e.kind = arg.clone(),
                None => *s += base,
            },
            IrExprKind::MakeClosure { captures, .. } => {
                for c in captures {
                    let CaptureSource::Local(s) = c else { continue };
                    *s = match args.get(*s as usize) {
                        Some(IrExprKind::Local(new)) => *new,
                        Some(_) => unreachable!("a captured argument is a local"),
                        None => *s + base,
                    };
                }
            }
            IrExprKind::Block { id, stmts, .. } => {
                block(id);
                for s in stmts {
                    if let IrStmt::StoreLocal { slot, .. } = s {
                        *slot += base;
                    }
                }
            }
            IrExprKind::EarlyReturn { target: Some(id), .. } => block(id),
            IrExprKind::For { pat, .. } => rename_slots(pat, base),
            IrExprKind::Loop { slot, .. } => *slot += base,
            IrExprKind::Case { branches, .. } => branches.iter_mut().for_each(|b| rename_slots(&mut b.pat, base)),
            // What was last in the body isn't last in the caller.
            IrExprKind::Call { is_tail: t, .. } => *t &= is_tail,
            _ => {}
        });
    }
}

fn rename_slots(p: &mut IrPat, base: u16) {
    p.for_each_slot_mut(&mut |s| *s += base);
}

pub(crate) fn first_free_block(program: &mut IrProgram) -> u32 {
    let mut next = 0;
    crate::each_body(program, &mut |e| {
        bottom_up(e, &mut |x| {
            if let IrExprKind::Block { id, .. } = &x.kind {
                next = next.max(id.0 + 1);
            }
        });
    });
    next
}

/// How many locals a top-level value uses.
pub(crate) fn locals_of(e: &mut IrExpr) -> u16 {
    let mut next = 0;
    bottom_up(e, &mut |x| {
        let mut see = |s: u16| next = next.max(s + 1);
        match &mut x.kind {
            IrExprKind::Local(s) => see(*s),
            IrExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let IrStmt::StoreLocal { slot, .. } = s {
                        see(*slot);
                    }
                }
            }
            IrExprKind::For { pat, .. } => pat.for_each_slot_mut(&mut |s| see(*s)),
            IrExprKind::Loop { slot, .. } => see(*slot),
            IrExprKind::Case { branches, .. } => branches.iter_mut().for_each(|b| b.pat.for_each_slot_mut(&mut |s| see(*s))),
            _ => {}
        }
    });
    next
}
