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
mod library;
pub mod machine;
mod uses;
#[doc(hidden)]
pub mod value;
pub mod watch;

#[cfg(debug_assertions)]
pub use cells::reused_cells;
pub use machine::Vm;
pub use value::Value;

use std::collections::VecDeque;
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ---- What the root does --------------------------------------------------------------------

/// The world outside of a program: a real one, or a fake one for tests.
pub trait RuntimeIo {
    fn write_out(&mut self, text: &str) -> io::Result<()>;
    fn write_err(&mut self, text: &str) -> io::Result<()>;
    /// The next line of the input without its end, or `None` after the last one.
    fn read_line(&mut self) -> io::Result<Option<String>>;
    fn args(&self) -> Vec<String>;
    /// Milliseconds since the start of 1970.
    fn now(&self) -> i64;
    /// Never negative.
    fn entropy(&mut self) -> i64;
}

/// The real one.
#[derive(Default)]
pub struct StdIo {
    /// What the program was started with, without its name.
    pub args: Vec<String>,
}

impl RuntimeIo for StdIo {
    fn write_out(&mut self, text: &str) -> io::Result<()> {
        io::stdout().write_all(text.as_bytes())
    }

    fn write_err(&mut self, text: &str) -> io::Result<()> {
        io::stderr().write_all(text.as_bytes())
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        // A question without a new line at its end has to be seen before it is answered. If it
        // can't be written, the program still gets its input.
        let _ = io::stdout().flush();
        let mut line = String::new();
        let size = io::stdin().read_line(&mut line)?;
        Ok((size > 0).then(|| without_end(line)))
    }

    fn args(&self) -> Vec<String> {
        self.args.clone()
    }

    fn now(&self) -> i64 {
        let millis = |d: Duration| i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
        SystemTime::now().duration_since(UNIX_EPOCH).map_or_else(|before| -millis(before.duration()), millis)
    }

    fn entropy(&mut self) -> i64 {
        // The keys of a `RandomState` come from the operating system.
        (RandomState::new().build_hasher().finish() >> 1) as i64
    }
}

fn without_end(mut line: String) -> String {
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    line
}

/// A fake one, the same in every run: it keeps what is written, its clock stands still at 0, and
/// its random numbers are always the same ones.
#[derive(Debug, Default, Clone)]
pub struct BufferedIo {
    pub out: String,
    pub err: String,
    /// The lines that are left to read.
    pub input: VecDeque<String>,
    pub args: Vec<String>,
    /// How many random numbers it gave.
    given: u64,
}

impl RuntimeIo for BufferedIo {
    fn write_out(&mut self, text: &str) -> io::Result<()> {
        self.out.push_str(text);
        Ok(())
    }

    fn write_err(&mut self, text: &str) -> io::Result<()> {
        self.err.push_str(text);
        Ok(())
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        Ok(self.input.pop_front())
    }

    fn args(&self) -> Vec<String> {
        self.args.clone()
    }

    fn now(&self) -> i64 {
        0
    }

    fn entropy(&mut self) -> i64 {
        // SplitMix64.
        self.given += 1;
        let mut z = self.given.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 1) as i64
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
