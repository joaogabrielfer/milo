//! The native backend: turns the bytecode of a program into machine code with Cranelift, and
//! runs it. `Native` is used as `milo_vm::Vm` is.
//!
//! It starts from the bytecode and not from the IR, so it has what `compile.rs` decides there: how
//! patterns are tested, where a value is read for the last time, and which cells are reused. See
//! `DESIGN.md`.
//!
//! This is the only crate with `unsafe` code. `layout.rs` says what it takes for granted.

mod emit;
mod kinds;
mod layout;
mod parallel;
mod runtime;

use cranelift_codegen::ir::{types, AbiParam};
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use layout::{Raw, NOT_READY, STOPPED};
use milo_ir::{FnId, IrProgram};
use milo_vm::code::Chunk;
use milo_vm::compile::{compile, function, Program};
use milo_vm::{RuntimeError, RuntimeIo, Value};
use runtime::{Entry, Runtime};

type Result<T> = std::result::Result<T, RuntimeError>;

/// A program in machine code. It has to be used in the thread that made it.
pub struct Native {
    /// `None` only while it is dropped.
    module: Option<JITModule>,
    /// `machine code` has pointers into these.
    chunks: Vec<Chunk>,
    runtime: Box<Runtime>,
    /// The top-level values in the order they are computed, with the chunk for each.
    values: Vec<(u16, usize)>,
    main: Option<FnId>,
    /// The chunk that computes the first `@expect`.
    expects: usize,
    code: Vec<*const u8>,
    enter: [*const u8; 2],
}

impl Native {
    /// Compiles what can run from `main ()`.
    pub fn compile(program: &IrProgram) -> Self {
        Self::new(program, false)
    }

    /// Compiles what can run from `main ()`, and from what `milo test` runs.
    pub fn compile_tests(program: &IrProgram) -> Self {
        Self::new(program, true)
    }

    fn new(program: &IrProgram, tests: bool) -> Self {
        layout::check();
        let info = Program::new(program);
        let mut chunks: Vec<Chunk> = program.functions.iter().map(|f| compile(&info, &f.name, f.arity, &f.body)).collect();
        let mut values = Vec::new();
        for &slot in &program.init_order {
            let g = &program.globals[slot as usize];
            values.push((slot, chunks.len()));
            chunks.push(compile(&info, &g.name, 0, g.init.as_ref().expect("only values are listed in `init_order`")));
        }
        let expects = chunks.len();
        let mut roots: Vec<u32> = program.main_fn.iter().map(|id| id.0).collect();
        if tests {
            chunks.extend(program.expects.iter().map(|e| compile(&info, "<eval>", 0, &e.expected)));
            roots.extend(expects as u32..chunks.len() as u32);
            roots.extend(program.tests.iter().map(|t| t.fn_id.0));
        }
        let facts = kinds::Facts::find(
            &kinds::Code { chunks: &chunks, roots, functions: &info.functions, values: &values },
            &info.ctors,
        );

        // What the code has pointers to is made first, and doesn't move after that.
        let globals = program.globals.iter().map(|g| g.fn_id.map_or(Raw::mark(NOT_READY), |id| layout::raw(function(id))));
        let entry = |c: &Chunk| Entry { code: std::ptr::null(), arity: c.arity.into() };
        let runtime = Box::new(Runtime {
            globals: globals.collect(),
            global_names: program.globals.iter().map(|g| g.name.clone()).collect(),
            entries: chunks.iter().map(entry).collect(),
            names: chunks.iter().map(|c| c.name.clone()).collect(),
            error: None,
            io: None,
        });
        let mut native = Native {
            module: None,
            runtime,
            values,
            main: program.main_fn,
            expects,
            code: vec![std::ptr::null(); chunks.len()],
            enter: [std::ptr::null(); 2],
            chunks,
        };
        native.generate(&facts, &info);
        native
    }

    fn generate(&mut self, facts: &kinds::Facts, info: &Program) {
        let isa = machine("speed", "backtracking");
        let mut module = JITModule::new(JITBuilder::with_isa(isa.clone(), default_libcall_names()));

        let ids: Vec<Option<FuncId>> = self.chunks.iter().zip(&facts.used).map(|(c, used)| {
            let sig = emit::signature(c.arity.into());
            used.then(|| module.declare_anonymous_function(&sig).expect("a new function"))
        }).collect();
        let env = emit::Env {
            facts,
            chunks: &self.chunks,
            functions: &info.functions,
            runtime: &*self.runtime,
            stack_end: stack_end(),
            config: module.target_config(),
        };
        let quick = machine("none", "single_pass");
        for f in parallel::compile(&env, &ids, &*isa, &*quick) {
            if let Some(text) = f.text {
                eprintln!("{text}");
            }
            module.define_function_bytes(f.id, f.alignment, &f.bytes, &f.relocs).expect("a new function");
        }
        let mut ctx = module.make_context();
        let mut builder = FunctionBuilderContext::new();
        let enter = [0, 1].map(|arity| {
            let mut sig = module.make_signature();
            sig.params = vec![AbiParam::new(types::I64); 4];
            let id = module.declare_function(&format!("enter{arity}"), Linkage::Local, &sig).expect("a new function");
            ctx.func.signature = sig;
            emit::emit_entry(arity, &mut ctx.func, &mut builder, module.target_config());
            module.define_function(id, &mut ctx).expect("the code to enter is right");
            module.clear_context(&mut ctx);
            id
        });
        module.finalize_definitions().expect("memory for the code");
        self.enter = enter.map(|id| module.get_finalized_function(id));
        for (i, id) in ids.iter().enumerate() {
            if let Some(id) = id {
                self.code[i] = module.get_finalized_function(*id);
                self.runtime.entries[i].code = self.code[i];
            }
        }
        self.module = Some(module);
    }

    pub fn initialize(&mut self, io: &mut dyn RuntimeIo) -> Result<()> {
        for (slot, chunk) in self.values.clone() {
            self.runtime.globals[slot as usize] = layout::raw(self.call(chunk, Vec::new(), io)?);
        }
        Ok(())
    }

    pub fn run_main(&mut self, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.initialize(io)?;
        let Some(main) = self.main else { return Ok(Value::Unit) };
        let args = vec![Value::Unit; self.chunks[main.0 as usize].arity.min(1).into()];
        self.call(main.0 as usize, args, io)
    }

    /// The value that an `@expect` compares with, after `compile_tests`.
    pub fn expected(&mut self, index: usize, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.call(self.expects + index, Vec::new(), io)
    }

    /// Calls `main` or a test.
    pub fn call_fn(&mut self, id: FnId, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value> {
        self.call(id.0 as usize, args, io)
    }

    /// A top-level value, once they are initialized.
    pub fn get_global(&self, slot: u16) -> Value {
        let v = self.runtime.globals[slot as usize];
        assert!(v.kind() != NOT_READY, "`initialize` comes first");
        // SAFETY: a value, which stays where it is: only the copy leaves.
        Value::clone(&std::mem::ManuallyDrop::new(unsafe { layout::own(v) }))
    }

    fn call(&mut self, chunk: usize, args: Vec<Value>, io: &mut dyn RuntimeIo) -> Result<Value> {
        milo_vm::machine::check_arity(&self.chunks[chunk], args.len())?;
        let code = self.code[chunk];
        assert!(!code.is_null(), "`{}` was compiled", self.chunks[chunk].name);
        let args: Vec<Raw> = args.into_iter().map(layout::raw).collect();
        let mut result = Raw::mark(STOPPED);
        // SAFETY: the lifetime ends here, and `io` is only used until the code returns.
        self.runtime.io = Some(unsafe { std::mem::transmute::<&mut dyn RuntimeIo, &'static mut dyn RuntimeIo>(io) });
        // SAFETY: made by `emit_entry` for as many arguments, and `code` by `emit` for them too.
        unsafe {
            let enter: extern "C" fn(*const u8, *const u8, *const Raw, *mut Raw) = std::mem::transmute(self.enter[args.len()]);
            enter(code, std::ptr::null(), args.as_ptr(), &mut result);
        }
        self.runtime.io = None;
        if result.kind() == STOPPED {
            return Err(self.runtime.error.take().expect("it says why it stopped"));
        }
        // SAFETY: the code gives its result away.
        Ok(unsafe { layout::own(result) })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        for v in self.runtime.globals.drain(..) {
            if v.kind() != NOT_READY {
                // SAFETY: nothing runs any more, and these are values.
                drop(unsafe { layout::own(v) });
            }
        }
        if let Some(module) = self.module.take() {
            // SAFETY: values don't have pointers to code, and nothing else could call it.
            unsafe { module.free_memory() };
        }
    }
}

/// What Cranelift knows about this machine, and how hard it tries.
fn machine(optimize: &str, registers: &str) -> OwnedTargetIsa {
    let mut flags = settings::builder();
    let mut set = |name: &str, value: &str| flags.set(name, value).expect("a setting of Cranelift");
    set("opt_level", optimize);
    set("regalloc_algorithm", registers);
    set("is_pic", "false");
    set("use_colocated_libcalls", "false");
    // Tail calls need them.
    set("preserve_frame_pointers", "true");
    // The code checks how much of the stack is left.
    set("enable_probestack", "false");
    set("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" });
    let isa = cranelift_native::builder().expect("Cranelift knows this machine");
    isa.finish(settings::Flags::new(flags)).expect("the settings fit the machine")
}

/// How low the stack of this thread may grow, with room left for `runtime.rs`.
fn stack_end() -> usize {
    const ROOM: usize = 256 << 10;
    #[cfg(target_os = "linux")]
    // SAFETY: only asks about this thread.
    unsafe {
        let mut attributes = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attributes) == 0 {
            let (mut start, mut size) = (std::ptr::null_mut(), 0);
            let found = libc::pthread_attr_getstack(&attributes, &mut start, &mut size) == 0;
            libc::pthread_attr_destroy(&mut attributes);
            if found {
                return start as usize + ROOM.min(size / 2);
            }
        }
    }
    // Every thread has this much below where it is now.
    let here = 0u8;
    std::ptr::from_ref(&here) as usize - ROOM
}
