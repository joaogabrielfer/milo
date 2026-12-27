//! `milo-superopt`: the opt-in superoptimizer of Milo programs. See `../README.md`.

mod apply;
mod flow;
mod clif;
mod harvest;
mod ranges;
mod regions;
mod tokens;
mod v4;

use core_lang::Type;
use milo_driver::{all_types, compile_file, exit_status, has_errors, imported_files, render_diagnostics, InMemoryDb, SourceDb};
use milo_ir::IrProgram;
use milo_syntax::FileId;
use milo_opt::{PassPlan, Passes};
use milo_vm::{BufferedIo, StdIo, Vm};
use regions::{apply, find, show, Types};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{exit, Command};
use std::time::{Duration, Instant};

const USAGE: &str = "\
milo-superopt run <file> [--superopt[=egg|hybrid]] [--cache <file>]   run, with what is proven already
milo-superopt optimize <file> [--no-model]                            look for better code and prove it
milo-superopt bench <file> [--rounds <n>]                             time no-opt, egg and hybrid on the VM
milo-superopt report <file>                                           list the regions and the changes
milo-superopt --dump-pure-ir <out.json> <file>... [--pass-plan <p.json>] [--limit <s>]  run each and write what to train on
milo-superopt --dump-v4 <out.json> <file>... [--pass-plan <p.json>] [--limit <s>]       the same with wider regions, for the next model
milo-superopt native <file> [--pass-plan <p.json>] [--rewrites <r.json>] [--rounds <n>] [--sets egg/egg,model]  time wider parts with proven versions, as machine code
milo-superopt --lift <in.json> <out.json>                             tokens back to code
milo-superopt --clif <in.json> <out.json> [--object <o>]              what each function costs as machine code
milo-superopt --tokens <in.json> <out.json>                           lists of functions, as tokens of the model
milo-superopt --versions <in.json> <out.json> [--cache <c>]             what was proven for a harvest, as pairs for Cranelift
milo-superopt --pair <out.json> <before> <after>...                      the functions that are different in other versions";

fn main() {
    let run = std::thread::Builder::new().stack_size(1 << 30).spawn(command).expect("a thread can start");
    if run.join().is_err() {
        exit(101);
    }
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("error: {message}");
    exit(2)
}

struct Args {
    files: Vec<String>,
    options: HashMap<String, String>,
}

fn args() -> Args {
    let (mut files, mut options) = (Vec::new(), HashMap::new());
    let mut rest = std::env::args().skip(1).peekable();
    while let Some(a) = rest.next() {
        match a.strip_prefix("--") {
            Some(o) if ["dump-pure-ir", "dump-v4", "clif", "object", "tokens", "versions", "lift", "rewrites", "sets", "pair", "cache", "rounds", "limit", "pass-plan"].contains(&o) => {
                options.insert(o.to_string(), rest.next().unwrap_or_else(|| fail(format!("--{o} needs a value"))));
            }
            Some(o) => {
                let (name, value) = o.split_once('=').unwrap_or((o, ""));
                options.insert(name.to_string(), value.to_string());
            }
            None => files.push(a),
        }
    }
    Args { files, options }
}

fn command() {
    let mut a = args();
    let mut passes = Passes::default();
    if let Some(plan_path) = a.options.get("pass-plan") {
        let plan = PassPlan::from_file(std::path::Path::new(plan_path)).unwrap_or_else(|e| fail(format!("--pass-plan: {e}")));
        passes.set_plan(plan);
    }
    if let Some(out) = a.options.get("dump-pure-ir") {
        let limit = a.options.get("limit").map_or(60, |n| n.parse().unwrap_or(60));
        return dump(&a.files, out, Duration::from_secs(limit), &passes);
    }
    if let Some(out) = a.options.get("dump-v4") {
        let limit = a.options.get("limit").map_or(60, |n| n.parse().unwrap_or(60));
        let mut h = v4::Harvest::default();
        for path in &a.files {
            let Some((_, program, types)) = load(path, &passes) else { continue };
            h.read(path.trim_end_matches(".milo"), &program, &types, Duration::from_secs(limit));
        }
        return write_list(out, h.functions());
    }
    let list = |file: &String| -> (String, Vec<serde_json::Value>) {
        let [out] = &a.files[..] else { fail(format!("usage:\n{USAGE}")) };
        (out.clone(), serde_json::from_str(&std::fs::read_to_string(file).unwrap_or_else(|e| fail(e))).unwrap_or_else(|e| fail(e)))
    };
    if let Some(file) = a.options.get("tokens") {
        let (out, all) = list(file);
        return write_list(&out, tokens::tokens(&all));
    }
    if let Some(file) = a.options.get("lift") {
        let (out, all) = list(file);
        return write_list(&out, tokens::lift_all(&all));
    }
    if let Some(file) = a.options.get("versions") {
        let (out, all) = list(file);
        let cache = a.options.get("cache").map_or_else(|| home().join("proven.jsonl"), PathBuf::from);
        return write_list(&out, tokens::versions(&all, &Proven::read(&cache).0));
    }
    if let Some(file) = a.options.get("clif") {
        let (out, all) = list(file);
        return write_list(&out, clif::costs(&all, a.options.get("object").map(PathBuf::from)));
    }
    if let Some(out) = a.options.get("pair") {
        return pairs(&a.files, out, &passes);
    }
    if a.files.len() < 2 {
        fail(format!("usage:\n{USAGE}"));
    }
    let what = a.files.remove(0);
    let path = a.files[0].clone();
    let cache = a.options.get("cache").map_or_else(|| home().join("proven.jsonl"), PathBuf::from);
    let (raw, mut program, types) = load(&path, &passes).unwrap_or_else(|| exit(1));
    match what.as_str() {
        "run" => {
            if let Some(mode) = a.options.get("superopt") {
                improve(&mut program, &types, &Proven::read(&cache), mode != "egg", &passes);
            }
            match Vm::compile(&program).run_main(&mut StdIo::default()) {
                Ok(v) => {
                    let (code, message) = exit_status(&v);
                    message.iter().for_each(|m| eprintln!("{m}"));
                    exit(code);
                }
                Err(e) => {
                    eprintln!("{e}");
                    exit(1);
                }
            }
        }
        "optimize" => {
            let work = home().join("target").join(format!("regions-{}.json", std::process::id()));
            let n = write_regions(&find(&program, &types), &work);
            println!("{n} regions of {path}");
            let project = std::env::var("ISONET_JEPA").map_or_else(|_| PathBuf::from(env!("ISONET_JEPA")), PathBuf::from);
            let mut python = Command::new(project.join(".venv/bin/python"));
            python.arg(home().join("optimize.py")).arg(&work).arg(&cache).env("PYTHONPATH", &project).env("ISONET_JEPA", &project);
            if a.options.contains_key("no-model") {
                python.arg("--no-model");
            }
            let status = python.status().unwrap_or_else(|e| fail(format!("can't run {}: {e}", project.display())));
            let _ = std::fs::remove_file(&work);
            exit(status.code().unwrap_or(1));
        }
        "report" => {
            for r in find(&program, &types) {
                println!("{:30} {}", r.milo.name, show(&r.milo.body));
            }
            for (name, model) in [("egg", false), ("hybrid", true)] {
                let mut p = program.clone();
                let r = improve(&mut p, &types, &Proven::read(&cache), model, &passes);
                println!("\n{name}: {} of {} regions are better", r.improved, r.regions);
                r.changes.iter().for_each(|c| println!("  {c}"));
            }
        }
        "native" => {
            let rewrites = match a.options.get("rewrites") {
                Some(file) => {
                    let all: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(file).unwrap_or_else(|e| fail(e))).unwrap_or_else(|e| fail(e));
                    Some(apply::Rewrites::read(&all))
                }
                None if passes.plan().is_some() => None,
                None => fail("it needs --rewrites <file> (or --pass-plan <plan.json>)"),
            };
            let baseline = passes.plan().map(|_| {
                let mut p = raw.clone();
                milo_opt::optimize(&mut p, &Passes::default());
                p
            });
            native(
                baseline.as_ref(),
                &program,
                &types,
                rewrites.as_ref(),
                a.options.get("rounds").map_or(9, |n| n.parse().unwrap_or(9)),
                a.options.contains_key("vm"),
                a.options.get("sets").map(String::as_str),
                &passes,
            );
        }
        "bench" => bench(&program, &types, &cache, a.options.get("rounds").map_or(7, |n| n.parse().unwrap_or(7)), &passes),
        _ => fail(format!("usage:\n{USAGE}")),
    }
}

/// This directory. The tool is used from the repository.
fn home() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The program before the compiler's passes, as it would run, and what the checker says about the types in it.
fn load(path: &str, passes: &Passes) -> Option<(IrProgram, IrProgram, Types)> {
    let read = |p: &str| std::fs::read_to_string(p);
    let mut db = InMemoryDb::new();
    let root = db.add_file(path, read(path).unwrap_or_else(|e| fail(format!("could not read `{path}`: {e}"))));
    let mut waiting = vec![root];
    let mut files = vec![root];
    while let Some(file) = waiting.pop() {
        for name in imported_files(&db, file) {
            for name in [name.clone(), format!("{name}.milo")] {
                if db.find(&name).is_none() {
                    if let Ok(src) = read(&name) {
                        let id = db.add_file(name, src);
                        waiting.push(id);
                        files.push(id);
                    }
                }
            }
        }
    }
    let out = compile_file(&db, root);
    let Some(mut program) = out.program.filter(|_| !has_errors(&out.diagnostics)) else {
        eprint!("{}", render_diagnostics(&db, &out.diagnostics));
        return None;
    };
    let raw = program.clone();
    milo_opt::optimize(&mut program, passes);
    Some((raw, program, types(&db, &files)))
}

fn types(db: &InMemoryDb, files: &[FileId]) -> Types {
    let mut out = Types::new();
    for &f in files {
        // Generated inputs have no regions, and writing the type of a long list takes long.
        if db.file_name(f).ends_with("data.milo") {
            continue;
        }
        for t in all_types(db, f).unwrap_or_default() {
            let ty = match t.ty.as_str() {
                "Int" => Some(Type::Int),
                "Bool" => Some(Type::Bool),
                "Int * Int" => Some(Type::pair(Type::Int, Type::Int)),
                "Int * Bool" => Some(Type::pair(Type::Int, Type::Bool)),
                "Bool * Int" => Some(Type::pair(Type::Bool, Type::Int)),
                "Some Int | None" | "Option Int" => Some(Type::option(Type::Int)),
                // One number, or a few of them.
                other if other.split(" | ").all(|p| p.parse::<i64>().is_ok()) => Some(Type::Int),
                "True" | "False" | "True | False" => Some(Type::Bool),
                _ => None,
            };
            out.entry(t.span).and_modify(|old| if *old != ty { *old = None }).or_insert(ty);
        }
    }
    out
}

/// Better versions that were proven, by the tokens of what they are for.
struct Proven(HashMap<Vec<u8>, Vec<(String, Vec<u8>)>>);

impl Proven {
    fn read(path: &PathBuf) -> Proven {
        let mut all: HashMap<Vec<u8>, Vec<(String, Vec<u8>)>> = HashMap::new();
        for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
            let v: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
            // Only proofs where an overflow stops both.
            if v["trap_overflow"] != true {
                continue;
            }
            let better = v["proven"].as_array().into_iter().flatten().map(|c| (c["by"].as_str().unwrap_or("").to_string(), tokens(&c["tokens"])));
            // It may have been tried more than once.
            all.entry(tokens(&v["orig_tokens"])).or_default().extend(better);
        }
        Proven(all)
    }
}

fn tokens(v: &serde_json::Value) -> Vec<u8> {
    v.as_array().into_iter().flatten().filter_map(|n| n.as_u64()).map(|n| n as u8).collect()
}

fn improve(program: &mut IrProgram, types: &Types, proven: &Proven, model: bool, passes: &Passes) -> regions::Report {
    let report = apply(program, types, &|l| {
        let all = proven.0.get(&l.core_tokens).into_iter().flatten();
        all.filter(|(by, _)| model || by == "egg").map(|(_, t)| t.clone()).collect()
    });
    // Folds what it left behind. In a debug build this also checks the new code.
    milo_opt::optimize(program, passes);
    report
}

fn write_regions(found: &[regions::Region], out: &PathBuf) -> usize {
    let mut seen = HashSet::new();
    let list: Vec<_> = found
        .iter()
        .filter(|r| seen.insert(r.lowered.core_tokens.clone()))
        .map(|r| serde_json::json!({ "name": r.milo.name, "core_tokens": r.lowered.core_tokens, "type_tokens": r.lowered.type_tokens, "show": show(&r.milo.body) }))
        .collect();
    let _ = std::fs::create_dir_all(out.parent().expect("it is in a directory"));
    std::fs::write(out, serde_json::Value::from(list.clone()).to_string()).unwrap_or_else(|e| fail(e));
    list.len()
}

/// Two files: `out`, in the form that `data-gen --milo-kernels` reads, and `out` with `.pairs`.
fn dump(files: &[String], out: &str, limit: Duration, passes: &Passes) {
    let mut h = harvest::Harvest::default();
    for path in files {
        let Some((raw, program, types)) = load(path, passes) else { continue };
        h.read(path.trim_end_matches(".milo"), &raw, &program, &types, limit);
    }
    write_list(out, h.functions());
    write_list(&format!("{}.pairs.json", out.trim_end_matches(".json")), h.pairs);
}

fn write_list(to: &str, all: Vec<serde_json::Value>) {
    let text = all.iter().map(ToString::to_string).collect::<Vec<_>>().join(",\n");
    std::fs::write(to, format!("[\n{text}\n]\n")).unwrap_or_else(|e| fail(e));
    println!("{} in {to}", all.len());
}

fn pairs(files: &[String], out: &str, passes: &Passes) {
    let mut all = Vec::new();
    let mut programs = files.iter().filter_map(|f| load(f, passes).map(|(_, p, t)| (f, find(&p, &t))));
    let Some((_, before)) = programs.next() else { return };
    for (file, after) in programs {
        let some = regions::pair_functions(&before, &after);
        println!("{file}: {} of {} are different, {} of them stop on the same inputs", some.len(), before.len(), some.iter().filter(|p| p.exact).count());
        all.extend(some.iter().map(|p| harvest::entry(file, p).to_string()));
    }
    std::fs::write(out, format!("[\n{}\n]\n", all.join(",\n"))).unwrap_or_else(|e| fail(e));
}

fn bench(program: &IrProgram, types: &Types, cache: &PathBuf, rounds: usize, passes: &Passes) {
    let proven = Proven::read(cache);
    let mut versions = vec![("no-opt", program.clone(), 0)];
    let mut regions = 0;
    for (name, model) in [("egg + Z3", false), ("hybrid", true)] {
        let mut p = program.clone();
        let r = improve(&mut p, types, &proven, model, passes);
        regions = r.regions;
        versions.push((name, p, r.improved));
    }
    let mut best = vec![Duration::MAX; versions.len()];
    let mut printed: Vec<String> = vec![String::new(); versions.len()];
    for _ in 0..rounds {
        for (i, (_, p, _)) in versions.iter().enumerate() {
            let mut vm = Vm::compile(p);
            let mut io = BufferedIo::default();
            let start = Instant::now();
            let end = vm.run_main(&mut io);
            best[i] = best[i].min(start.elapsed());
            printed[i] = format!("{}{}", io.out, end.err().map(|e| e.to_string()).unwrap_or_default());
        }
    }
    println!("{regions} regions");
    for (i, (name, _, improved)) in versions.iter().enumerate() {
        let gain = 100.0 * (1.0 - best[i].as_secs_f64() / best[0].as_secs_f64());
        println!("{name:10} {:9.2} ms  {gain:+5.1}%  {improved} better", best[i].as_secs_f64() * 1e3);
        if printed[i] != printed[0] {
            fail(format!("{name} prints something else"));
        }
    }
}

/// Times the program as machine code: as it is, with small functions put into their callers (`in`),
/// and each of the two with the versions that egg, the model and LLVM found, at last also of parts that end
/// with a call. With `--pass-plan`, `baseline` is the default-optimized program and `program` is the
/// pass-planned one on which rewrites run (2-step sandwich). The order changes in every round.
fn native(
    baseline: Option<&IrProgram>,
    program: &IrProgram,
    types: &Types,
    rewrites: Option<&apply::Rewrites>,
    rounds: usize,
    vm: bool,
    sets: Option<&str>,
    passes: &Passes,
) {
    let mut versions: Vec<(&str, IrProgram, Vec<String>, bool)> = Vec::new();
    if let Some(base) = baseline {
        versions.push(("as it is", base.clone(), Vec::new(), true));
        versions.push(("pass-plan", program.clone(), Vec::new(), false));
    } else {
        versions.push(("as it is", program.clone(), Vec::new(), false));
    }
    if let Some(rewrites) = rewrites {
        let mut inlined = program.clone();
        v4::inline(&mut inlined);
        if baseline.is_none() {
            versions.push(("in", inlined.clone(), Vec::new(), false));
        }
        let (egg, model, all) = (&["egg"][..], &["egg", "model"][..], &["egg", "model", "llvm"][..]);
        let tries = [
            ("egg", program, egg, false),
            ("+ model", program, model, false),
            ("+ LLVM", program, all, false),
            ("+ calls", program, all, true),
            ("in: + LLVM", &inlined, all, false),
            ("in: + calls", &inlined, all, true),
        ];
        // Others in place of those: who found them, by `,`, and the sets by `/`.
        let given: Vec<Vec<&str>> = sets.into_iter().flat_map(|s| s.split('/')).map(|s| s.split(',').collect()).collect();
        let tries: Vec<_> = if given.is_empty() {
            tries.to_vec()
        } else {
            given
                .iter()
                .map(|by| (sets.map_or("", |s| s.split('/').nth(given.iter().position(|g| g == by).unwrap_or(0)).unwrap_or("")), program, &by[..], false))
                .collect()
        };
        for (name, from, by, exits) in tries {
            let mut p = from.clone();
            let changed = apply::apply(&mut p, types, rewrites, by, exits);
            versions.push((name, p, changed, false));
        }
    }
    let default_passes = Passes::default();
    let fold_only = Passes::without("specialize,fuse,inline,unbox").expect("known passes");
    for (_, p, _, is_default_base) in &mut versions {
        let post = if *is_default_base || passes.plan().is_none() { &default_passes } else { &fold_only };
        milo_opt::optimize(p, post);
    }
    let mut times = vec![Vec::new(); versions.len()];
    let mut printed: Vec<String> = vec![String::new(); versions.len()];
    for round in 0..rounds {
        for k in 0..versions.len() {
            let i = (k + round) % versions.len();
            let mut io = BufferedIo::default();
            let (took, end) = if vm {
                let mut code = Vm::compile(&versions[i].1);
                let start = Instant::now();
                let end = code.run_main(&mut io).err();
                (start.elapsed(), end)
            } else {
                let mut code = milo_native::Native::compile(&versions[i].1);
                let start = Instant::now();
                let end = code.run_main(&mut io).err();
                (start.elapsed(), end)
            };
            times[i].push(took);
            printed[i] = format!("{}{}", io.out, end.map(|e| e.to_string()).unwrap_or_default());
        }
    }
    times.iter_mut().for_each(|t| t.sort());
    for (i, (name, _, changed, _)) in versions.iter().enumerate() {
        let (least, middle) = (times[i][0].as_secs_f64() * 1e3, times[i][rounds / 2].as_secs_f64() * 1e3);
        let gain = 100.0 * (1.0 - least / (times[0][0].as_secs_f64() * 1e3));
        println!("{name:12} {least:9.2} ms, median {middle:9.2}  {gain:+5.1}%  {} places", changed.len());
        if printed[i] != printed[0] {
            fail(format!("{name} prints something else"));
        }
    }
}
