//! The virtual machine: `compile` turns Core IR into bytecode, and `machine` runs it.

// These are public for `milo-native`, which turns bytecode into machine code and leaves the rest
// to what the VM uses.
#[doc(hidden)]
pub mod cells;
#[doc(hidden)]
pub mod code;
#[doc(hidden)]
pub mod compile;
#[doc(hidden)]
pub mod machine;
mod uses;
#[doc(hidden)]
pub mod value;

#[cfg(debug_assertions)]
pub use cells::reused_cells;
pub use machine::Vm;
pub use value::Value;

use std::fmt;

// ---- Host I/O Trait (real CLI stdout/stderr vs. fake `@test` / Wasm buffer) -

pub trait RuntimeIo {
    fn write_out(&mut self, text: &str);
    fn write_err(&mut self, text: &str);
}

#[derive(Default)]
pub struct StdIo;

impl RuntimeIo for StdIo {
    fn write_out(&mut self, text: &str) {
        print!("{text}");
    }
    fn write_err(&mut self, text: &str) {
        eprint!("{text}");
    }
}

#[derive(Debug, Default, Clone)]
pub struct BufferedIo {
    pub out: String,
    pub err: String,
}

impl RuntimeIo for BufferedIo {
    fn write_out(&mut self, text: &str) {
        self.out.push_str(text);
    }
    fn write_err(&mut self, text: &str) {
        self.err.push_str(text);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    pub message: String,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "runtime error: {}", self.message)
    }
}
