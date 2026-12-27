//! Thin native runtime stub embedded by `milo build`.
//!
//! It links only the machine-code loader and runtime helpers (no parser, type checker, optimizer,
//! or Cranelift), so built executables stay small.

mod executable;

use milo_native::{Native, ABI_MARK};
use milo_vm::{RuntimeError, StdIo, Value};
use std::env;
use std::io::Write;
use std::process;

#[used]
static ABI_STAMP: [u8; 24] = ABI_MARK;

fn main() {
    // Keep the ABI stamp live so `milo build` can verify this stub matches the compiler.
    std::hint::black_box(&ABI_STAMP);
    // Match `milo`'s stack size so deeply nested values behave identically.
    const STACK: usize = 1 << 30;
    let run = move || match executable::program_inside() {
        Some(built) => {
            let mut io = StdIo { args: env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect() };
            exit_with(Native::load(&built).run_main(&mut io))
        }
        None => {
            eprintln!("error: `milo-runtime` is the runtime stub for `milo build` and has no program inside");
            process::exit(2);
        }
    };
    let worker = std::thread::Builder::new().stack_size(STACK).spawn(run);
    if worker.expect("a thread can start").join().is_err() {
        process::exit(101);
    }
}

fn exit_status(result: &Value) -> (i32, Option<String>) {
    match (result, result.as_ctor()) {
        (Value::Bool(false), _) => (1, None),
        (_, Some((milo_ir::CTOR_ERR, fields))) => match fields {
            [Value::Unit] | [] => (1, Some("error".into())),
            [e, ..] => (1, Some(format!("error: {e}"))),
        },
        _ => (0, None),
    }
}

fn exit_with(result: Result<Value, RuntimeError>) -> ! {
    let (mut code, mut message) = match result {
        Ok(value) => exit_status(&value),
        Err(e) => (1, Some(e.to_string())),
    };
    if let (Err(e), 0) = (std::io::stdout().flush(), code) {
        (code, message) = (1, Some(format!("error: the output could not be written: {e}")));
    }
    if let Some(message) = message {
        let _ = writeln!(std::io::stderr(), "{message}");
    }
    process::exit(code);
}
