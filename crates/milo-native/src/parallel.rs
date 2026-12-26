//! Makes the machine code of many functions at once, since that is most of the time that it takes to
//! start a program.

use crate::emit::{self, Env};
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{ExtFuncData, ExternalName, FuncRef, Function, UserExternalName, UserFuncName};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_module::{FuncId, ModuleReloc};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// More threads than this don't make it faster.
const MOST_THREADS: usize = 8;
/// A thread for fewer instructions of the VM than this doesn't make it faster either.
const WORK: usize = 300;
/// From this many instructions of Cranelift on, a function takes too long to compile well: twice as
/// many take more than twice as long.
const LONG: usize = 5000;

/// The machine code of a function.
pub struct Compiled {
    pub id: FuncId,
    pub bytes: Vec<u8>,
    pub alignment: u64,
    pub relocs: Vec<ModuleReloc>,
    /// To read, if `MILO_CLIF` is set.
    pub text: Option<String>,
}

/// What the threads share.
struct Shared<'a>(&'a Env<'a>);

// SAFETY: it has values, with `Rc` and `Cell` in them, but `emit` only reads them and takes their
// addresses. It doesn't make or drop an owner, and nothing runs or writes to a `Cell` until the
// threads have ended.
unsafe impl Sync for Shared<'_> {}

impl<'a> Shared<'a> {
    fn env(&self) -> &'a Env<'a> {
        self.0
    }
}

/// Compiles the functions that have an id, with `quick` if they are long. The result has the same
/// order in every run.
pub fn compile(env: &Env, ids: &[Option<FuncId>], good: &dyn TargetIsa, quick: &dyn TargetIsa) -> Vec<Compiled> {
    let used: Vec<usize> = (0..ids.len()).filter(|i| ids[*i].is_some()).collect();
    let work: usize = used.iter().map(|i| env.chunks[*i].code.len()).sum();
    let threads = thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(1 + work / WORK);
    let print = std::env::var_os("MILO_CLIF").is_some();
    let shared = Shared(env);
    let next = AtomicUsize::new(0);
    let work = || {
        let env = shared.env();
        let mut builder = FunctionBuilderContext::new();
        let mut done = Vec::new();
        while let Some(i) = used.get(next.fetch_add(1, Ordering::Relaxed)) {
            let mut ctx = Context::new();
            let id = ids[*i].expect("only these are used");
            ctx.func.signature = emit::signature(env.chunks[*i].arity.into());
            ctx.func.name = UserFuncName::user(0, id.as_u32());
            emit::emit(env, *i, &mut ctx.func, &mut builder, &mut |func, callee| {
                let id = ids[callee as usize].expect("what is called is used");
                reference(func, id, env.chunks[callee as usize].arity.into())
            });
            let ir = print.then(|| format!("; {}\n{}", env.chunks[*i].name, ctx.func));
            ctx.set_disasm(print);
            let isa = if ctx.func.dfg.num_insts() >= LONG { quick } else { good };
            done.push(one(isa, id, ctx, ir));
        }
        done
    };
    let mut all = thread::scope(|s| {
        let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect();
        let mut all = work();
        for t in others {
            all.extend(t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        all
    });
    all.sort_by_key(|f| f.id);
    all
}

/// As `Module::declare_func_in_func`, which wants the module for itself.
fn reference(func: &mut Function, id: FuncId, arity: usize) -> FuncRef {
    let signature = func.import_signature(emit::signature(arity));
    let name = func.declare_imported_user_function(UserExternalName { namespace: 0, index: id.as_u32() });
    func.import_function(ExtFuncData { name: ExternalName::user(name), signature, colocated: true, patchable: false })
}

fn one(isa: &dyn TargetIsa, id: FuncId, mut ctx: Context, ir: Option<String>) -> Compiled {
    if let Err(e) = ctx.compile(isa, &mut ControlPlane::default()) {
        panic!("Cranelift can't compile this: {:?}\n{}", e.inner, e.func);
    }
    let code = ctx.compiled_code().expect("it was compiled");
    let align = isa.function_alignment().minimum.into();
    Compiled {
        id,
        bytes: code.code_buffer().to_vec(),
        alignment: u64::from(code.buffer.min_alignment).max(align).max(isa.symbol_alignment()),
        relocs: code.buffer.relocs().iter().map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, id)).collect(),
        text: ir.map(|ir| ir + code.vcode.as_deref().unwrap_or_default()),
    }
}
