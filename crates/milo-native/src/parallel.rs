//! Makes the machine code of many functions at once, since that is most of the time that it takes to
//! start a program.

use crate::emit::{self, Env, ADDRESSES, FUNCTIONS, WRAPPERS};
use crate::hooks;
use crate::image::{Address, Code, Hole, Target};
use crate::NativeOptions;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{ExternalName, Function, GlobalValueData, UserFuncName};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{Context, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;
use std::path::Path;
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

struct Dump {
    fn_id: usize,
    name: String,
    clif_hash: String,
    clif_ir: String,
    num_insts: usize,
    code_bytes: usize,
}

fn write_dumps(path: &Path, mut dumps: Vec<Dump>) {
    dumps.sort_by_key(|d| d.fn_id);
    let mut out = String::new();
    for d in &dumps {
        let line = hooks::dump_line(d.fn_id, &d.name, &d.clif_hash, &d.clif_ir, d.num_insts, d.code_bytes);
        out.push_str(&line);
    }
    if let Err(e) = std::fs::write(path, out) {
        panic!("could not write CLIF dump `{}`: {e}", path.display());
    }
}

/// Compiles the functions that are used, with `quick` if they are long. The others are `None`.
pub fn compile(env: &Env, good: &dyn TargetIsa, quick: &dyn TargetIsa, options: &NativeOptions) -> Vec<Option<Code>> {
    let used: Vec<usize> = (0..env.chunks.len()).filter(|i| env.facts.used[*i]).collect();
    let work: usize = used.iter().map(|i| env.chunks[*i].code.len()).sum();
    let threads = thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(1 + work / WORK);
    let print = std::env::var_os("MILO_CLIF").is_some();
    let dump = options.dump_clif.is_some();
    let shared = Shared(env);
    let next = AtomicUsize::new(0);
    let work = || {
        let env = shared.env();
        let mut builder = FunctionBuilderContext::new();
        let mut done = Vec::new();
        let mut dumps = Vec::new();
        while let Some(&i) = used.get(next.fetch_add(1, Ordering::Relaxed)) {
            let mut ctx = Context::new();
            ctx.func.signature = emit::signature(env.chunks[i].arity.into(), env.returns.ret_arity[i]);
            ctx.func.name = UserFuncName::user(FUNCTIONS, i as u32);
            let addresses = emit::emit(env, i, &mut ctx.func, &mut builder);
            let need_ir = print || dump || options.clif_rewrites.is_some();
            let ir = need_ir.then(|| ctx.func.to_string());
            let hash = ir.as_ref().map(|ir| hooks::sha256_16(ir.as_bytes()));
            let num_insts = ctx.func.dfg.num_insts();
            let isa = if num_insts >= LONG { quick } else { good };
            if let (Some(rewrites), Some(_ir), Some(hash)) = (&options.clif_rewrites, &ir, &hash) {
                if let Some(replacement) = rewrites.lookup(&env.chunks[i].name, hash) {
                    match replacement_function(&ctx.func, replacement, env, isa, &addresses) {
                        Ok(parsed) => ctx.func = parsed,
                        Err(e) => eprintln!(
                            "warning: ignoring CLIF rewrite for `{}` (hash {hash}): {e}; using the emitted CLIF",
                            env.chunks[i].name
                        ),
                    }
                }
            }
            ctx.set_disasm(print);
            let code = one(isa, &mut ctx, &addresses);
            if let Some(ir) = ir {
                if dump {
                    dumps.push(Dump {
                        fn_id: i,
                        name: env.chunks[i].name.clone(),
                        clif_hash: hash.clone().expect("a hash for the IR"),
                        clif_ir: ir.clone(),
                        num_insts,
                        code_bytes: code.bytes.len(),
                    });
                }
                if print {
                    let asm = ctx.compiled_code().and_then(|c| c.vcode.as_deref()).unwrap_or_default();
                    eprintln!("; {}\n{ir}\n{asm}", env.chunks[i].name);
                }
            }
            done.push((i, code));
        }
        (done, dumps)
    };
    let (all, dumps) = thread::scope(|s| {
        let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect();
        let (mut all, mut dumps) = work();
        for t in others {
            let (done, more) = t.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
            all.extend(done);
            dumps.extend(more);
        }
        (all, dumps)
    });
    if let Some(path) = &options.dump_clif {
        write_dumps(path, dumps);
    }
    let mut code: Vec<Option<Code>> = env.chunks.iter().map(|_| None).collect();
    all.into_iter().for_each(|(i, c)| code[i] = Some(c));
    code
}

/// Parses and checks a replacement CLIF function for `original`.
fn replacement_function(
    original: &Function,
    replacement: &str,
    env: &Env,
    isa: &dyn TargetIsa,
    addresses: &[Address],
) -> Result<Function, String> {
    let parsed = hooks::parse_replacement(replacement, original)?;
    if parsed.signature != original.signature {
        return Err(format!("signature mismatch: expected `{}`, found `{}`", original.signature, parsed.signature));
    }
    for name in parsed.params.user_named_funcs().values() {
        match name.namespace {
            FUNCTIONS => {
                let i = name.index as usize;
                if i >= env.chunks.len() || !env.facts.used[i] {
                    return Err(format!("reference to function {} which is not a used function", name.index));
                }
            }
            ADDRESSES => {
                if name.index as usize >= addresses.len() {
                    return Err(format!(
                        "reference to address {}, but the function has only {} address name(s)",
                        name.index,
                        addresses.len()
                    ));
                }
            }
            WRAPPERS => {
                if name.index >= emit::WRAPPER_COUNT {
                    return Err(format!("reference to wrapper {}, but there are only {}", name.index, emit::WRAPPER_COUNT));
                }
            }
            namespace => {
                return Err(format!("external name `u{namespace}:{}` is in unknown namespace {namespace}", name.index));
            }
        }
    }
    let check_name = |name: &ExternalName| -> Result<(), String> {
        match name {
            ExternalName::User(r) => {
                if parsed.params.user_named_funcs().get(*r).is_some() {
                    Ok(())
                } else {
                    Err(format!("external name reference `{r:?}` is not declared"))
                }
            }
            other => Err(format!("external name `{other:?}` is not a user-defined name")),
        }
    };
    for (_, data) in &parsed.global_values {
        if let GlobalValueData::Symbol { name, .. } = data {
            check_name(name)?;
        }
    }
    for (_, data) in &parsed.dfg.ext_funcs {
        check_name(&data.name)?;
    }
    cranelift_codegen::verify_function(&parsed, isa).map_err(|e| format!("verification failed:\n{e}"))?;
    Ok(parsed)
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
            WRAPPERS => Target::Wrapper(name.index),
            _ => Target::Address(addresses[name.index as usize]),
        };
        Hole { offset: r.offset, kind: crate::image::Reloc::from_cranelift(r.kind), of, addend: r.addend }
    });
    Code {
        bytes: code.code_buffer().to_vec(),
        alignment: u64::from(code.buffer.min_alignment).max(align).max(isa.symbol_alignment()).max(32),
        holes: holes.collect(),
    }
}
