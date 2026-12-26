//! How long calls take in machine code, for tools that learn what is fast.

use milo_ir::{BlockId, FnId, IrBinOp, IrExpr, IrExprKind, IrFn, IrProgram, IrStmt, IrTest};
use milo_native::Native;
use milo_syntax::Span;
use milo_vm::watch::Call;
use milo_vm::{BufferedIo, Value};
use std::time::{Duration, Instant};

/// A program in which each call has a function that makes it again and again.
pub struct Costs {
    native: Native,
    /// For each call, if it can be measured.
    loops: Vec<Option<FnId>>,
    /// Nanoseconds that a loop takes each time around, with a call of a function that does nothing.
    empty: f64,
}

/// A loop has to take this long for the clock to be good enough.
const LONG_ENOUGH: Duration = Duration::from_micros(50);
/// Other programs only ever make a loop slower, so the fastest one of these is the best.
const TRIES: usize = 5;

impl Costs {
    pub fn new(mut program: IrProgram, calls: &[Call]) -> Self {
        let nothing = add(&mut program, "~nothing", 0, IrExprKind::Unit);
        let empty = add_loop(&mut program, nothing, &[]);
        let mut loops = Vec::new();
        for c in calls {
            // The time to make a closure isn't a part of its call, and an error ends the program.
            let can_repeat = c.captures.is_empty() && c.result.is_ok();
            loops.push(can_repeat.then(|| add_loop(&mut program, FnId(c.function as u32), &c.args)));
        }
        let mut native = Native::compile_tests(&program);
        // Without them there is nothing to measure.
        if native.initialize(&mut BufferedIo::default()).is_err() {
            loops.fill(None);
        }
        let mut costs = Self { native, loops, empty: 0.0 };
        costs.empty = costs.time(empty).unwrap_or(0.0);
        costs
    }

    /// Nanoseconds for the call with this index.
    pub fn call(&mut self, index: usize) -> Option<f64> {
        let time = self.time(self.loops[index]?)?;
        Some((time - self.empty).max(0.0))
    }

    /// How many instructions of each kind the function has in bytecode, by name.
    pub fn bytecode(&self, id: FnId) -> Vec<(String, usize)> {
        let mut counts = std::collections::BTreeMap::new();
        for op in &self.native.bytecode(id).code {
            let name = format!("{op:?}");
            let name = name.split(' ').next().unwrap_or(&name);
            *counts.entry(name.to_string()).or_insert(0) += 1;
        }
        counts.into_iter().collect()
    }

    /// How many bytes of machine code it has, if anything calls it.
    pub fn machine_code(&self, id: FnId) -> Option<usize> {
        self.native.code_size(id)
    }

    fn time(&mut self, id: FnId) -> Option<f64> {
        let mut times: i64 = 1;
        loop {
            let once = self.run(id, times)?;
            if once >= LONG_ENOUGH {
                let mut best = once;
                // A call that takes that long by itself doesn't have to be measured as well.
                for _ in 1..if once > 100 * LONG_ENOUGH { 1 } else { TRIES } {
                    best = best.min(self.run(id, times)?);
                }
                return Some(best.as_nanos() as f64 / times as f64);
            }
            times *= 4;
        }
    }

    fn run(&mut self, id: FnId, times: i64) -> Option<Duration> {
        let start = Instant::now();
        self.native.call_fn(id, vec![Value::Int(times)], &mut BufferedIo::default()).ok()?;
        Some(start.elapsed())
    }
}

fn at(kind: IrExprKind) -> IrExpr {
    kind.at(Span::default())
}

fn add(program: &mut IrProgram, name: &str, arity: u16, body: IrExprKind) -> FnId {
    let id = FnId(program.functions.len() as u32);
    program.functions.push(IrFn { id, name: name.into(), arity, num_locals: arity, body: at(body), span: Span::default() });
    id
}

fn call(id: FnId, args: Vec<IrExpr>, is_tail: bool) -> IrExpr {
    at(IrExprKind::Call { callee: Box::new(at(IrExprKind::MakeClosure { fn_id: id, captures: Vec::new() })), args, is_tail })
}

/// `again n := if n == 0 then () else (f …; again (n - 1))`. The arguments are constants, which
/// are made once and stay, so `f` can't update them in place.
fn add_loop(program: &mut IrProgram, f: FnId, args: &[IrExpr]) -> FnId {
    let id = FnId(program.functions.len() as u32);
    let left = |op, n| at(IrExprKind::Binary { op, lhs: Box::new(at(IrExprKind::Local(0))), rhs: Box::new(at(IrExprKind::Int(n))) });
    let body = IrExprKind::If {
        cond: Box::new(left(IrBinOp::Eq, 0)),
        then_branch: Box::new(at(IrExprKind::Unit)),
        else_branch: Box::new(at(IrExprKind::Block {
            id: BlockId(u32::MAX),
            stmts: vec![IrStmt::Expr(call(f, args.to_vec(), false))],
            result: Box::new(call(id, vec![left(IrBinOp::Sub, 1)], true)),
        })),
    };
    add(program, "~again", 1, body);
    // It has to be compiled too.
    program.tests.push(IrTest { name: String::new(), fn_id: id, span: Span::default() });
    id
}
