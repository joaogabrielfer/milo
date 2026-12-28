//! What runs a program.

use milo_ir::{FnId, IrProgram};
use milo_native::{Native, NativeOptions};
use milo_opt::Passes;
use milo_vm::{RuntimeError, RuntimeIo, Value, Vm};

/// Both give the same results. `milo run --native` and `milo test --native` choose the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Starts at once.
    Vm,
    /// Makes machine code first, which then runs faster.
    Native,
}

impl Default for Backend {
    /// The VM, unless the environment has `MILO_BACKEND=native`.
    fn default() -> Self {
        match std::env::var_os("MILO_BACKEND") {
            Some(v) if v == "native" => Backend::Native,
            _ => Backend::Vm,
        }
    }
}

/// How to run a program: where, and what is done to it before. A `Backend` alone has all passes.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    pub backend: Backend,
    pub passes: Passes,
    pub native: NativeOptions,
}

impl From<Backend> for Setup {
    fn from(backend: Backend) -> Self {
        Self { backend, passes: Passes::default(), native: NativeOptions::default() }
    }
}

pub(crate) enum Machine {
    Vm(Box<Vm>),
    Native(Box<Native>),
}

impl Machine {
    pub(crate) fn new_with(backend: Backend, program: &IrProgram, options: &NativeOptions) -> Self {
        match backend {
            Backend::Vm => Machine::Vm(Box::new(Vm::compile(program))),
            Backend::Native => Machine::Native(Box::new(Native::compile_with(program, options))),
        }
    }

    /// For what `milo test` runs.
    pub(crate) fn for_tests_with(backend: Backend, program: &IrProgram, options: &NativeOptions) -> Self {
        match backend {
            Backend::Vm => Machine::Vm(Box::new(Vm::compile(program))),
            Backend::Native => Machine::Native(Box::new(Native::compile_tests_with(program, options))),
        }
    }

    pub(crate) fn initialize(&mut self, io: &mut dyn RuntimeIo) -> Result<(), RuntimeError> {
        match self {
            Machine::Vm(vm) => vm.initialize(io),
            Machine::Native(n) => n.initialize(io),
        }
    }

    pub(crate) fn run_main(&mut self, io: &mut dyn RuntimeIo) -> Result<Value, RuntimeError> {
        match self {
            Machine::Vm(vm) => vm.run_main(io),
            Machine::Native(n) => n.run_main(io),
        }
    }

    pub(crate) fn call_fn(&mut self, id: FnId, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value, RuntimeError> {
        match self {
            Machine::Vm(vm) => vm.call_fn(id, args, io),
            Machine::Native(n) => n.call_fn(id, args, io),
        }
    }

    pub(crate) fn global(&self, slot: u16) -> Value {
        match self {
            Machine::Vm(vm) => vm.get_global(slot).clone(),
            Machine::Native(n) => n.get_global(slot),
        }
    }

    /// The value that the `@expect` number `index` of the program compares with.
    pub(crate) fn expected(&mut self, program: &IrProgram, index: usize, io: &mut dyn RuntimeIo) -> Result<Value, RuntimeError> {
        match self {
            Machine::Vm(vm) => vm.eval_expr(&program.expects[index].expected, io),
            Machine::Native(n) => n.expected(index, io),
        }
    }

    /// The most calls that waited at the same time. Only the VM counts them.
    pub(crate) fn max_frame_depth(&self) -> usize {
        match self {
            Machine::Vm(vm) => vm.max_frame_depth(),
            Machine::Native(_) => 0,
        }
    }
}
