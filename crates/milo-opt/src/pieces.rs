//! Finds the pure parts of functions that aren't pure themselves, and makes each one a function.
//!
//! The program does the same, but isn't faster. It is for tools that learn from pure code: most of
//! what `main ()` computes is between things that it writes.

use crate::{after_items, bottom_up, EffectsOf};
use milo_ir::{CaptureSource, FnId, IrExpr, IrExprKind, IrFn, IrProgram, IrStmt};
use std::collections::{HashMap, HashSet};

/// Gives the function that each one is a part of, by id, for the ones that this makes. They come
/// after all others.
pub fn split(program: &mut IrProgram) -> Vec<Option<FnId>> {
    let effects = EffectsOf::new(program);
    let mut new = Vec::new();
    let mut changed = Vec::new();
    for f in program.functions.iter().filter(|f| !effects.function(f.id).is_pure()) {
        let before = new.len();
        let mut body = f.body.clone();
        Split { effects: &effects, inside: f, first: program.functions.len(), new: &mut new }.expr(&mut body);
        if new.len() > before {
            changed.push((f.id, body));
        }
    }
    let mut part_of = vec![None; program.functions.len()];
    for (id, body) in changed {
        program.functions[id.0 as usize].body = body;
    }
    for (f, of) in new {
        program.functions.push(f);
        part_of.push(Some(of));
    }
    part_of
}

struct Split<'a> {
    effects: &'a EffectsOf<'a>,
    inside: &'a IrFn,
    /// The id of the first new function.
    first: usize,
    new: &'a mut Vec<(IrFn, FnId)>,
}

impl Split<'_> {
    /// Takes the largest parts that it can.
    fn expr(&mut self, e: &mut IrExpr) {
        if self.effects.of(self.inside.id, e).is_pure() && let Some(params) = inputs(e) {
            return self.take(e, &params);
        }
        let e = after_items(e, &mut |x| self.expr(x));
        e.for_each_child_mut(&mut |x| self.expr(x));
    }

    fn take(&mut self, e: &mut IrExpr, params: &[u16]) {
        let span = e.span;
        let id = FnId((self.first + self.new.len()) as u32);
        let callee = IrExprKind::MakeClosure { fn_id: id, captures: Vec::new() }.at(span);
        let args = params.iter().map(|s| IrExprKind::Local(*s).at(span)).collect();
        let call = IrExprKind::Call { callee: Box::new(callee), args, is_tail: false }.at(span);
        let mut body = std::mem::replace(e, call);

        let mut slots: HashMap<u16, u16> = params.iter().copied().zip(0..).collect();
        each_slot(&mut body, &mut |s, _| {
            let next = slots.len() as u16;
            *s = *slots.entry(*s).or_insert(next);
        });
        let name = format!("{}.part{}", self.inside.name, self.new.iter().filter(|(_, of)| *of == self.inside.id).count() + 1);
        let f = IrFn { id, name, arity: params.len() as u16, num_locals: slots.len() as u16, body, span };
        self.new.push((f, self.inside.id));
    }
}

/// The locals that `e` reads from outside, or `None` if it can't be a function of its own, or is
/// too little for one.
fn inputs(e: &mut IrExpr) -> Option<Vec<u16>> {
    let (mut work, mut can_move) = (0, true);
    let (mut blocks, mut left) = (HashSet::new(), HashSet::new());
    let mut called = Vec::new();
    bottom_up(e, &mut |x| match &x.kind {
        // They mean something else in another function.
        IrExprKind::Capture(_) | IrExprKind::Sibling(_) | IrExprKind::EarlyReturn { target: None, .. } => can_move = false,
        IrExprKind::MakeClosure { captures, .. } => can_move &= captures.iter().all(|c| matches!(c, CaptureSource::Local(_))),
        IrExprKind::EarlyReturn { target: Some(id), .. } => {
            left.insert(*id);
        }
        IrExprKind::Block { id, .. } => {
            blocks.insert(*id);
        }
        IrExprKind::Call { callee, .. } => {
            work += 1;
            if let IrExprKind::Local(s) = callee.kind {
                called.push(s);
            }
        }
        IrExprKind::Unary { .. } | IrExprKind::Binary { .. } | IrExprKind::ConcatAll(_) | IrExprKind::If { .. } | IrExprKind::Case { .. } | IrExprKind::For { .. } | IrExprKind::Loop { .. } => work += 1,
        _ => {}
    });
    // One call or one `+` says nothing that the function that is called doesn't.
    if !can_move || work < 2 || !left.is_subset(&blocks) {
        return None;
    }
    let (mut defined, mut read) = (HashSet::new(), Vec::new());
    each_slot(e, &mut |s, is_defined| {
        if is_defined {
            defined.insert(*s);
        } else if !read.contains(s) {
            read.push(*s);
        }
    });
    read.retain(|s| !defined.contains(s));
    // Nobody would know which function an argument is.
    (read.len() <= 16 && !called.iter().any(|s| read.contains(s))).then_some(read)
}

/// Shows `f` each local in `e`, with whether it gets its value there.
pub(crate) fn each_slot(e: &mut IrExpr, f: &mut dyn FnMut(&mut u16, bool)) {
    bottom_up(e, &mut |x| match &mut x.kind {
        IrExprKind::Local(s) => f(s, false),
        IrExprKind::MakeClosure { captures, .. } => captures.iter_mut().for_each(|c| {
            if let CaptureSource::Local(s) = c {
                f(s, false);
            }
        }),
        IrExprKind::Block { stmts, .. } => stmts.iter_mut().for_each(|s| {
            if let IrStmt::StoreLocal { slot, .. } = s {
                f(slot, true);
            }
        }),
        IrExprKind::For { pat, .. } => pat.for_each_slot_mut(&mut |s| f(s, true)),
        IrExprKind::Loop { slot, .. } => f(slot, true),
        IrExprKind::Case { branches, .. } => branches.iter_mut().for_each(|b| b.pat.for_each_slot_mut(&mut |s| f(s, true))),
        _ => {}
    });
}
