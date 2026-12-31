//! The native backend: turns the bytecode of a program into machine code with Cranelift, and
//! runs it. `Native` is used as `milo_vm::Vm` is.
//!
//! It starts from the bytecode and not from the IR, so it has what `compile.rs` decides there: how
//! patterns are tested, where a value is read for the last time, and which cells are reused. See
//! `DESIGN.md`.
//!
//! This is the only crate with `unsafe` code. `layout.rs` says what it takes for granted.

mod borrow;
mod emit;
mod hooks;
mod image;
mod kinds;
mod layout;
mod loader;
mod parallel;
mod runtime;
mod unbox_ret;

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;
use image::{Address, Image};
use layout::{Raw, NOT_READY, STOPPED};
use loader::CodeMemory;
use milo_ir::{FnId, IrProgram};
use milo_vm::code::Chunk;
use milo_vm::compile::{compile, function, Program};
use milo_vm::{RuntimeError, RuntimeIo, Value};
pub use hooks::ClifRewrites;
pub use runtime::ABI_MARK;
use runtime::{Entry, Runtime};
use std::path::PathBuf;
use std::sync::Arc;

type Result<T> = std::result::Result<T, RuntimeError>;

/// A program in machine code. It has to be used in the thread that made it.
pub struct Native {
    /// Executable memory holding the machine code. Dropped last after globals are freed.
    _memory: CodeMemory,
    /// Machine code has pointers into these.
    chunks: Vec<Chunk>,
    runtime: Box<Runtime>,
    /// The top-level values in the order they are computed, with the chunk for each.
    values: Vec<(u16, usize)>,
    main: Option<FnId>,
    /// The chunk that computes the first `@expect`.
    expects: usize,
    code: Vec<*const u8>,
    /// How many bytes each function has.
    sizes: Vec<Option<usize>>,
    /// To call code with 0 arguments, and with 1.
    enter: [*const u8; 2],
}

/// Options for compiling machine code.
#[derive(Debug, Clone, Default)]
pub struct NativeOptions {
    /// Make code for this machine's native CPU features instead of the portable baseline.
    pub cpu_native: bool,
    /// Write one JSON line per compiled function to this file.
    pub dump_clif: Option<PathBuf>,
    /// Replace emitted CLIF with the matching functions from this table before compiling.
    pub clif_rewrites: Option<Arc<ClifRewrites>>,
}

/// Compiles what can run from `main ()`, for `Native::load` in another process. It takes the time
/// to compile everything well, and the code runs on every machine like this one.
pub fn build(program: &IrProgram) -> Vec<u8> {
    build_with(program, &NativeOptions::default())
}

/// `build` with options for the CPU and the CLIF hooks.
pub fn build_with(program: &IrProgram, options: &NativeOptions) -> Vec<u8> {
    let good = machine("speed", "backtracking", options.cpu_native);
    image(program, false, &good, &good, options).save()
}

fn image(program: &IrProgram, tests: bool, good: &OwnedTargetIsa, quick: &OwnedTargetIsa, options: &NativeOptions) -> Image {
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
    let borrow = borrow::BorrowPlan::find(&chunks, &facts);
    let returns = unbox_ret::ReturnPlan::find(&chunks, program.functions.len(), &facts, &borrow);
    let env = emit::Env {
        facts: &facts,
        borrow: &borrow,
        returns: &returns,
        chunks: &chunks,
        functions: &info.functions,
        config: good.frontend_config(),
    };
    let mut code = parallel::compile(&env, &**good, &**quick, options);
    for arity in [0, 1] {
        let mut ctx = Context::new();
        emit::emit_entry(arity, &mut ctx.func, &mut FunctionBuilderContext::new(), good.frontend_config());
        code.push(Some(parallel::one(&**good, &mut ctx, &[])));
    }
    for id in 0..emit::WRAPPER_COUNT {
        let mut ctx = Context::new();
        let addresses = emit::emit_wrapper(id, &mut ctx.func, &mut FunctionBuilderContext::new(), good.frontend_config());
        code.push(Some(parallel::one(&**good, &mut ctx, &addresses)));
    }
    let globals = program.globals.iter().map(|g| (g.name.clone(), g.fn_id)).collect();
    Image { chunks, code, globals, values, main: program.main_fn, expects }
}

impl Native {
    /// Compiles what can run from `main ()`.
    pub fn compile(program: &IrProgram) -> Self {
        Self::compile_with(program, &NativeOptions::default())
    }

    /// `compile` with options for the CLIF hooks. The machine code still targets this CPU.
    pub fn compile_with(program: &IrProgram, options: &NativeOptions) -> Self {
        Self::new(program, false, options)
    }

    /// Compiles what can run from `main ()`, and from what `milo test` runs.
    pub fn compile_tests(program: &IrProgram) -> Self {
        Self::compile_tests_with(program, &NativeOptions::default())
    }

    /// `compile_tests` with options for the CLIF hooks.
    pub fn compile_tests_with(program: &IrProgram, options: &NativeOptions) -> Self {
        Self::new(program, true, options)
    }

    fn new(program: &IrProgram, tests: bool, options: &NativeOptions) -> Self {
        let good = machine("speed", "backtracking", true);
        Self::start(image(program, tests, &good, &machine("none", "single_pass", true), options))
    }

    /// Gets a program from `build` ready. It has to be the first one in its thread.
    pub fn load(built: &[u8]) -> Self {
        layout::check();
        Self::start(Image::load(built))
    }

    /// Fills in the addresses.
    fn start(image: Image) -> Self {
        let Image { chunks, code, globals, values, main, expects } = image;
        // What the code has pointers to is made first, and doesn't move after that.
        let values_of = globals.iter().map(|(_, id)| id.map_or(Raw::mark(NOT_READY), |id| layout::raw(function(id))));
        let mut runtime = Box::new(Runtime {
            globals: values_of.collect(),
            entries: chunks.iter().map(|c| Entry { code: std::ptr::null(), arity: c.arity.into() }).collect(),
            names: chunks.iter().map(|c| c.name.clone()).collect(),
            global_names: globals.into_iter().map(|(name, _)| name).collect(),
            error: None,
            failed: false,
            io: None,
        });
        let stack_end = stack_end();
        let (at_runtime, at_entries) = (std::ptr::from_mut(&mut *runtime) as usize, runtime.entries.as_ptr() as usize);
        let address = |of: Address, chunk: usize| match of {
            Address::Runtime => at_runtime,
            Address::Entries => at_entries,
            Address::StackEnd => stack_end,
            Address::Global(slot) => std::ptr::from_ref(&runtime.globals[slot as usize]) as usize,
            Address::Closure(slot) => runtime.globals[slot as usize].pointer(),
            Address::Const(i) => layout::pointer(&chunks[chunk].consts[i as usize]),
            Address::Field(i) => std::ptr::from_ref(&chunks[chunk].fields[i as usize]) as usize,
            Address::Seen(i) => chunks[chunk].fields[i as usize].seen.as_ptr() as usize,
            Address::Module(i) => std::ptr::from_ref(&chunks[chunk].modules[i as usize]) as usize,
            Address::Test(i) => std::ptr::from_ref(&chunks[chunk].tests[i as usize]) as usize,
            Address::Helper(n) => runtime::helper(n),
        };

        let mut sizes: Vec<_> = code.iter().map(|c| c.as_ref().map(|c| c.bytes.len())).collect();
        let wrapper_base = chunks.len() + 2;
        let (memory, mut addrs) = CodeMemory::load(&code, wrapper_base, address);
        if std::env::var_os("MILO_PERF_MAP").is_some() {
            let names: Vec<String> = chunks
                .iter()
                .map(|c| c.name.clone())
                .chain(["<entry0>".to_string(), "<entry1>".to_string()])
                .collect();
            let text = perf_map_lines(&names, &addrs, &sizes);
            let path = format!("/tmp/perf-{}.map", std::process::id());
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("warning: could not write perf map `{path}`: {e}");
            }
        }
        let enter = [addrs[chunks.len()], addrs[chunks.len() + 1]];
        addrs.truncate(chunks.len());
        sizes.truncate(chunks.len());
        runtime.entries.iter_mut().zip(&addrs).for_each(|(e, c)| e.code = *c);
        Native { _memory: memory, chunks, runtime, values, main, expects, code: addrs, sizes, enter }
    }

    /// What the machine code of a function was made from.
    pub fn bytecode(&self, id: FnId) -> &Chunk {
        &self.chunks[id.0 as usize]
    }

    /// How many bytes the machine code of a function has, if anything can call it.
    pub fn code_size(&self, id: FnId) -> Option<usize> {
        self.sizes[id.0 as usize]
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
        self.runtime.failed = false;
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
    }
}

/// Lines of a Linux perf map for the compiled functions and entry stubs.
fn perf_map_lines(names: &[String], addrs: &[*const u8], sizes: &[Option<usize>]) -> String {
    let mut out = String::new();
    for (i, ((name, &addr), size)) in names.iter().zip(addrs).zip(sizes).enumerate() {
        let Some(size) = *size else { continue };
        if addr.is_null() || size == 0 {
            continue;
        }
        out.push_str(&format!("{:x} {:x} milo::{name}#{i}\n", addr as usize, size));
    }
    out
}

/// What Cranelift knows about this machine, and how hard it tries. Without `all`, it uses only the
/// instructions that every machine like this one has.
fn machine(optimize: &str, registers: &str, all: bool) -> OwnedTargetIsa {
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
    let isa = cranelift_native::builder_with_options(all).expect("Cranelift knows this machine");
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

#[cfg(test)]
mod tests {
    use super::*;
    use milo_vm::BufferedIo;

    #[test]
    fn helper_trampolines_load_and_run_and_perf_map_formats_lines() {
        let mut db = milo_driver::InMemoryDb::new();
        let file = db.add_file("test.milo", "main () := println (show (1 + 2))\n");
        let compiled = milo_driver::compile_file(&db, file);
        let mut program = compiled.program.unwrap_or_else(|| panic!("compiles: {:?}", compiled.diagnostics));
        milo_opt::optimize(&mut program, &milo_opt::Passes::default());
        let good = machine("speed", "backtracking", false);
        let img = image(&program, false, &good, &good, &NativeOptions::default());
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            #[cfg(target_arch = "x86_64")]
            let call = image::Reloc::X86CallPCRel4;
            #[cfg(target_arch = "aarch64")]
            let call = image::Reloc::Arm64Call;
            let helper_calls = img
                .code
                .iter()
                .flatten()
                .flat_map(|c| &c.holes)
                .filter(|h| matches!(h.of, image::Target::Address(Address::Helper(_))) && h.kind == call)
                .count();
            assert!(helper_calls > 0, "the program calls a helper directly");
        }
        let mut native = Native::start(img);
        let mut io = BufferedIo::default();
        native.run_main(&mut io).unwrap();
        assert_eq!(io.out, "3\n");

        let names: Vec<String> = native.chunks.iter().map(|c| c.name.clone()).collect();
        let text = perf_map_lines(&names, &native.code, &native.sizes);
        let lines: Vec<&str> = text.lines().collect();
        let expected = native.sizes.iter().filter(|s| matches!(s, Some(n) if *n > 0)).count();
        assert_eq!(lines.len(), expected);
        for line in &lines {
            let mut parts = line.splitn(3, ' ');
            let addr = parts.next().unwrap();
            let size = parts.next().unwrap();
            let symbol = parts.next().unwrap();
            let addr = u64::from_str_radix(addr, 16).unwrap();
            assert!(addr > 0, "{line}");
            assert!(u64::from_str_radix(size, 16).unwrap() > 0, "{line}");
            assert!(symbol.starts_with("milo::") && symbol.contains('#'), "{line}");
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            assert_eq!(addr % 32, 0, "functions are 32-byte aligned: {line}");
        }
    }
}
