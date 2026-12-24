//! Puts the constants among the top-level values where they are used.

use crate::fold::{fold, is_constant};
use crate::{bottom_up, each_body};
use milo_ir::{IrExpr, IrExprKind, IrProgram};

pub(crate) fn run(program: &mut IrProgram) {
    each_body(program, &mut fold);
    let mut known: Vec<Option<IrExprKind>> = vec![None; program.globals.len()];
    let put = |e: &mut IrExpr, known: &[Option<IrExprKind>]| {
        bottom_up(e, &mut |x| {
            if let IrExprKind::Global(g) = x.kind {
                if let Some(value) = &known[g as usize] {
                    x.kind = value.clone();
                }
            }
        });
        fold(e);
    };
    for slot in program.init_order.clone() {
        let Some(init) = &mut program.globals[slot as usize].init else { continue };
        put(init, &known);
        if is_constant(&init.kind) {
            known[slot as usize] = Some(init.kind.clone());
        } else if has_call(init) {
            // A function that runs now may read a value from further down, through one that is
            // stored somewhere, and that stops the program.
            break;
        }
    }
    if known.iter().any(Option::is_some) {
        each_body(program, &mut |e| put(e, &known));
    }
}

fn has_call(e: &mut IrExpr) -> bool {
    let mut found = false;
    bottom_up(e, &mut |x| found |= matches!(x.kind, IrExprKind::Call { .. }));
    found
}
