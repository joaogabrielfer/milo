//! Passes over Core IR. Each one takes a program and gives back one that does the same: the same
//! output, results and errors, evaluated in the same order. A pass can't see types yet, so it
//! only does what is right for any value.
//!
//! A new pass is a `Pass` in `PASSES`. `check` finds what a wrong pass breaks first; it runs after
//! each one in debug builds, so in every test.

mod check;
mod constants;
mod effects;
mod fold;
mod fuse;
mod inline;
mod pieces;
mod plan;
mod specialize;
mod unbox;

pub use check::check;
pub use effects::{EffectsOf, Effects};
pub use pieces::split;
pub use plan::{body_hash, FnPlan, PassPlan};

use milo_ir::{IrExpr, IrExprKind, IrProgram, CTOR_CONS};

pub struct Pass {
    pub name: &'static str,
    pub run: fn(&mut IrProgram, Option<&PassPlan>),
}

/// The passes in order.
pub const PASSES: &[Pass] = &[
    Pass { name: "constants", run: |p, _| constants::run(p) },
    Pass { name: "specialize", run: specialize::run },
    Pass { name: "fuse", run: |p, _| fuse::run(p) },
    Pass { name: "inline", run: inline::run },
    Pass { name: "unbox", run: |p, _| unbox::run(p) },
    // Arguments that were constants are in the middle of expressions now.
    Pass { name: "fold", run: |p, _| fold::run(p) },
];

/// Which passes run, and any per-function hints from `--pass-plan`.
#[derive(Debug, Clone, Default)]
pub struct Passes {
    without: Vec<&'static str>,
    plan: Option<PassPlan>,
}

impl Passes {
    /// All but the ones in `names`, which has commas between them. `all` leaves out every one.
    pub fn without(names: &str) -> Result<Self, String> {
        let mut passes = Self::default();
        passes.disable(names)?;
        Ok(passes)
    }

    /// Leaves out the passes in `names`, which has commas between them. `all` leaves out every one.
    pub fn disable(&mut self, names: &str) -> Result<(), String> {
        let known = || PASSES.iter().map(|p| p.name);
        for name in names.split(',') {
            match known().find(|n| *n == name) {
                Some(n) => self.without.push(n),
                None if name == "all" => self.without.extend(known()),
                None => return Err(format!("there is no pass `{name}`; they are {} and `all`", known().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", "))),
            }
        }
        Ok(())
    }

    pub fn with_plan(mut self, plan: PassPlan) -> Self {
        self.plan = Some(plan);
        self
    }

    pub fn set_plan(&mut self, plan: PassPlan) {
        self.plan = Some(plan);
    }

    pub fn plan(&self) -> Option<&PassPlan> {
        self.plan.as_ref()
    }

    fn chosen(&self) -> impl Iterator<Item = &'static Pass> {
        PASSES.iter().filter(|p| !self.without.contains(&p.name))
    }
}

pub fn optimize(program: &mut IrProgram, passes: &Passes) {
    if cfg!(debug_assertions) {
        verify(program, "lowering");
    }
    let plan = passes.plan.as_ref();
    for pass in passes.chosen() {
        (pass.run)(program, plan);
        if cfg!(debug_assertions) {
            verify(program, pass.name);
        }
    }
}

/// `optimize`, which shows `seen` the program after each pass. Two that follow each other do the
/// same, so each function that a pass changed is a pair of versions of one function.
pub fn optimize_and_see(program: &mut IrProgram, passes: &Passes, seen: &mut dyn FnMut(&'static str, &IrProgram)) {
    seen("lowering", program);
    let plan = passes.plan.as_ref();
    for pass in passes.chosen() {
        (pass.run)(program, plan);
        seen(pass.name, program);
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
