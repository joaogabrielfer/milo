//! Passes over Core IR. Each one takes a program and gives back one that does the same: the same
//! output, results and errors, evaluated in the same order. A pass can't see types yet, so it
//! only does what is right for any value.
//!
//! A new pass is a `Pass` in `PASSES`. `check` finds what a wrong pass breaks first; it runs after
//! each one in debug builds, so in every test.

mod check;
mod constants;
mod fold;
mod inline;
mod specialize;

pub use check::check;

use milo_ir::{IrExpr, IrExprKind, IrProgram, CTOR_CONS};

pub struct Pass {
    pub name: &'static str,
    pub run: fn(&mut IrProgram),
}

/// The passes in order.
pub const PASSES: &[Pass] = &[
    Pass { name: "constants", run: constants::run },
    Pass { name: "specialize", run: specialize::run },
    Pass { name: "inline", run: inline::run },
    // Arguments that were constants are in the middle of expressions now.
    Pass { name: "fold", run: fold::run },
];

pub fn optimize(program: &mut IrProgram) {
    if cfg!(debug_assertions) {
        verify(program, "lowering");
    }
    for pass in PASSES {
        (pass.run)(program);
        if cfg!(debug_assertions) {
            verify(program, pass.name);
        }
    }
}

fn verify(program: &IrProgram, after: &str) {
    if let Err(problem) = check(program) {
        panic!("the IR is broken after `{after}`: {problem}");
    }
}

/// Changes the body of each function and top-level value.
fn each_body(program: &mut IrProgram, f: &mut dyn FnMut(&mut IrExpr)) {
    program.functions.iter_mut().for_each(|x| f(&mut x.body));
    program.globals.iter_mut().filter_map(|g| g.init.as_mut()).for_each(f);
}

/// Goes through the elements of a list literal, and gives what is at its end. A long list is as
/// deep as it is long, and going into it like into the rest would need as much stack.
fn after_items<'a>(mut e: &'a mut IrExpr, f: &mut dyn FnMut(&mut IrExpr)) -> &'a mut IrExpr {
    while is_cell(e) {
        let IrExprKind::MakeCtor { args, .. } = &mut e.kind else { unreachable!("checked above") };
        let [head, tail] = &mut args[..] else { unreachable!("checked above") };
        f(head);
        e = tail;
    }
    e
}

fn is_cell(e: &IrExpr) -> bool {
    matches!(&e.kind, IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args } if args.len() == 2)
}

/// Changes the expressions in `e`, the inner ones first, and then `e`. No pass changes the `Cons`
/// of a list, so `f` doesn't see them.
fn bottom_up(e: &mut IrExpr, f: &mut dyn FnMut(&mut IrExpr)) {
    let e = after_items(e, &mut |x| bottom_up(x, f));
    e.for_each_child_mut(&mut |x| bottom_up(x, f));
    f(e);
}
