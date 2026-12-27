//! Makes the machine code of many functions at once, since that is most of the time that it takes to
//! start a program.

use crate::emit::{self, Env, FUNCTIONS};
use crate::image::{Address, Code, Hole, Target};
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{ExternalName, UserFuncName};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{Context, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// More threads than this don't make it faster.
const MOST_THREADS: usize = 8;
/// A thread for fewer instructions of the VM than this doesn't make it faster either.
const WORK: usize = 300;
/// From this many instructions of Cranelift on, a function takes too long to compile well: twice as
/// many take more than twice as long.
const LONG: usize = 5000;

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

/// Compiles the functions that are used, with `quick` if they are long. The others are `None`.
pub fn compile(env: &Env, good: &dyn TargetIsa, quick: &dyn TargetIsa) -> Vec<Option<Code>> {
    let used: Vec<usize> = (0..env.chunks.len()).filter(|i| env.facts.used[*i]).collect();
    let work: usize = used.iter().map(|i| env.chunks[*i].code.len()).sum();
    let threads = thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(1 + work / WORK);
    let print = std::env::var_os("MILO_CLIF").is_some();
    let shared = Shared(env);
    let next = AtomicUsize::new(0);
    let work = || {
        let env = shared.env();
        let mut builder = FunctionBuilderContext::new();
        let mut done = Vec::new();
        while let Some(&i) = used.get(next.fetch_add(1, Ordering::Relaxed)) {
            let mut ctx = Context::new();
            ctx.func.signature = emit::signature(env.chunks[i].arity.into(), env.returns.ret_arity[i]);
            ctx.func.name = UserFuncName::user(FUNCTIONS, i as u32);
            let addresses = emit::emit(env, i, &mut ctx.func, &mut builder);
            let ir = print.then(|| ctx.func.to_string());
            ctx.set_disasm(print);
            let isa = if ctx.func.dfg.num_insts() >= LONG { quick } else { good };
            let code = one(isa, &mut ctx, &addresses);
            if let Some(ir) = ir {
                let asm = ctx.compiled_code().and_then(|c| c.vcode.as_deref()).unwrap_or_default();
                eprintln!("; {}\n{ir}\n{asm}", env.chunks[i].name);
            }
            done.push((i, code));
        }
        done
    };
    let all = thread::scope(|s| {
        let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect();
        let mut all = work();
        for t in others {
            all.extend(t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        all
    });
    let mut code: Vec<Option<Code>> = env.chunks.iter().map(|_| None).collect();
    all.into_iter().for_each(|(i, c)| code[i] = Some(c));
    code
}

/// Compiles a function whose names for addresses are places in `addresses`.
pub fn one(isa: &dyn TargetIsa, ctx: &mut Context, addresses: &[Address]) -> Code {
    if let Err(e) = ctx.compile(isa, &mut ControlPlane::default()) {
        panic!("Cranelift can't compile this: {:?}\n{}", e.inner, e.func);
    }
    let code = ctx.compiled_code().expect("it was compiled");
    let align = isa.function_alignment().minimum.into();
    let holes = code.buffer.relocs().iter().map(|r| {
        let RelocTarget::ExternalName(ExternalName::User(name)) = r.target else {
            panic!("the code needs something that Milo doesn't have: {r:?}")
        };
        let name = &ctx.func.params.user_named_funcs()[name];
        let of = match name.namespace {
            FUNCTIONS => Target::Function(name.index),
            _ => Target::Address(addresses[name.index as usize]),
        };
        Hole { offset: r.offset, kind: crate::image::Reloc::from_cranelift(r.kind), of, addend: r.addend }
    });
    Code {
        bytes: code.code_buffer().to_vec(),
        alignment: u64::from(code.buffer.min_alignment).max(align).max(isa.symbol_alignment()),
        holes: holes.collect(),
    }
}
