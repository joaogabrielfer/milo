mod executable;

use milo_driver::{
    all_types, build_program_with, compile_file, compile_stages, exit_status, has_errors, imported_files, infer_types, lex_file, optimized_file_with, parse_file, passes_as_json, pure_as_json,
    render_diagnostics_with, run_built, run_stages, test_file_with, type_at, Backend, ClifRewrites, EffectsOf, InMemoryDb, PassPlan, RunFailure, Setup, SourceDb, TypeAt,
};
use milo_syntax::{FileId, LineIndex, RenderConfig, Span};
use milo_vm::{RuntimeError, StdIo, Value};
use std::env;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use std::time::Duration;

fn render_cfg() -> RenderConfig {
    let color = env::var_os("NO_COLOR").is_none()
        && env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
        && std::io::stderr().is_terminal();
    RenderConfig { color }
}

fn main() {
    // The compiler goes through nested expressions and types with calls, so a long list literal
    // or a deep type needs more than the 8 MB of the main thread. Pages that aren't touched
    // cost nothing.
    const STACK: usize = 1 << 30;
    // What `milo build` makes is this program, with another one in it.
    let main = move || match executable::program_inside() {
        Some(built) => exit_with(run_built(&built, &mut StdIo { args: arguments().collect() })),
        None => run_command(),
    };
    let compiler = std::thread::Builder::new().stack_size(STACK).spawn(main);
    if compiler.expect("a thread can start").join().is_err() {
        // The panic has been printed already.
        process::exit(101);
    }
}

/// Ends the process with the result of `main ()`.
fn exit_with(result: Result<Value, RuntimeError>) -> ! {
    let (mut code, mut message) = match result {
        Ok(value) => exit_status(&value),
        Err(e) => (1, Some(e.to_string())),
    };
    // Text without a new line at its end may still wait to be written.
    if let (Err(e), 0) = (std::io::stdout().flush(), code) {
        (code, message) = (1, Some(format!("error: the output could not be written: {e}")));
    }
    if let Some(message) = message {
        // There may be nobody to read it.
        let _ = writeln!(std::io::stderr(), "{message}");
    }
    process::exit(code);
}

fn print_times(stages: &[(&'static str, Duration)]) {
    let line = |name: &str, time: Duration| eprintln!("{name:<14} {:>10.2} ms", time.as_secs_f64() * 1000.0);
    let (run, compile) = stages.split_last().expect("running is a stage");
    compile.iter().for_each(|(name, time)| line(name, *time));
    line("= compile", compile.iter().map(|(_, time)| *time).sum());
    line("= run", run.1);
}

/// What the process was started with, without its name.
fn arguments() -> impl Iterator<Item = String> {
    env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned())
}

fn run_command() {
    let mut args: Vec<String> = arguments().collect();
    // What comes after these is a file.
    let (mut setup, mut times) = (Setup::default(), false);
    loop {
        match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
            (Some("run" | "test"), Some("--native")) => setup.backend = Backend::Native,
            (Some("run"), Some("--time")) => times = true,
            (Some("run" | "test" | "build" | "dump"), Some("--without")) => {
                args.remove(1);
                setup.passes.disable(args.get(1).map_or("", String::as_str)).unwrap_or_else(|e| {
                    eprintln!("error: `--without`: {e}");
                    process::exit(2);
                });
            }
            (Some("run" | "test" | "build" | "dump"), Some("--pass-plan")) => {
                args.remove(1);
                let Some(path) = args.get(1) else {
                    eprintln!("error: `--pass-plan` needs the path to a JSON plan file");
                    process::exit(2);
                };
                let plan = PassPlan::from_file(std::path::Path::new(path)).unwrap_or_else(|e| {
                    eprintln!("error: `--pass-plan`: {e}");
                    process::exit(2);
                });
                setup.passes.set_plan(plan);
            }
            (Some("run" | "test"), Some("--clif-rewrites")) => {
                args.remove(1);
                let Some(path) = args.get(1) else {
                    eprintln!("error: `--clif-rewrites` needs the path to a JSONL file");
                    process::exit(2);
                };
                setup.native.clif_rewrites = Some(load_rewrites(path));
            }
            (Some("run" | "test"), Some(arg)) if arg.starts_with("--clif-rewrites=") => {
                let path = arg["--clif-rewrites=".len()..].to_string();
                if path.is_empty() {
                    eprintln!("error: `--clif-rewrites` needs the path to a JSONL file");
                    process::exit(2);
                }
                setup.native.clif_rewrites = Some(load_rewrites(&path));
            }
            _ => break,
        }
        args.remove(1);
    }
    if args.is_empty() {
        print_usage();
        process::exit(2);
    }

    match args[0].as_str() {
        "check" => {
            let path = require_path(&args, 1);
            let (db, file) = load_file(&path);
            let out = compile_file(&db, file);
            print_diagnostics(&db, &out.diagnostics);
            if has_errors(&out.diagnostics) {
                process::exit(1);
            }
            println!("ok: {path}");
        }
        "parse" => {
            let path = require_path(&args, 1);
            let (db, file) = load_file(&path);
            let out = parse_file(&db, file);
            print_diagnostics(&db, &out.diagnostics);
            if has_errors(&out.diagnostics) {
                process::exit(1);
            }
            println!("parsed: {path} ({} top-level items)", out.file.items.len());
        }
        "run" => {
            let path = require_path(&args, 1);
            let (db, file) = load_file(&path);
            let (compiled, mut stages) = compile_stages(&db, file);
            print_diagnostics(&db, &compiled.diagnostics);
            let Some(program) = compiled.program else {
                process::exit(1);
            };
            // What comes after the file is for the program.
            let mut io = StdIo { args: args.split_off(2) };
            let (result, more) = run_stages(&setup, program, &mut io, Vec::new());
            if times {
                stages.extend(more);
                print_times(&stages);
            }
            match result {
                Ok(out) => exit_with(Ok(out.value)),
                Err(RunFailure::Compile(_)) => process::exit(1),
                Err(RunFailure::Runtime(e)) => exit_with(Err(e)),
            }
        }
        "build" => {
            let mut out: Option<PathBuf> = None;
            let mut dump_clif: Option<PathBuf> = None;
            let mut rewrites: Option<Arc<ClifRewrites>> = None;
            let mut cpu_native = false;
            let mut path: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                let arg = args[i].clone();
                if arg == "-o" {
                    let value = option_value(&args, &mut i, "-o", "the name of the file to make");
                    out = Some(PathBuf::from(value));
                } else if let Some(value) = arg.strip_prefix("-o=") {
                    if value.is_empty() {
                        eprintln!("error: `-o` needs the name of the file to make");
                        process::exit(2);
                    }
                    out = Some(PathBuf::from(value));
                } else if arg == "--dump-clif" {
                    let value = option_value(&args, &mut i, "--dump-clif", "the path to a JSONL file");
                    dump_clif = Some(PathBuf::from(value));
                } else if let Some(value) = arg.strip_prefix("--dump-clif=") {
                    if value.is_empty() {
                        eprintln!("error: `--dump-clif` needs the path to a JSONL file");
                        process::exit(2);
                    }
                    dump_clif = Some(PathBuf::from(value));
                } else if arg == "--clif-rewrites" {
                    let value = option_value(&args, &mut i, "--clif-rewrites", "the path to a JSONL file");
                    rewrites = Some(load_rewrites(&value));
                } else if let Some(value) = arg.strip_prefix("--clif-rewrites=") {
                    if value.is_empty() {
                        eprintln!("error: `--clif-rewrites` needs the path to a JSONL file");
                        process::exit(2);
                    }
                    rewrites = Some(load_rewrites(value));
                } else if arg == "--cpu" {
                    let value = option_value(&args, &mut i, "--cpu", "a value: `native` or `portable`");
                    cpu_native = parse_cpu(&value);
                } else if let Some(value) = arg.strip_prefix("--cpu=") {
                    cpu_native = parse_cpu(value);
                } else if arg == "--pass-plan" {
                    let value = option_value(&args, &mut i, "--pass-plan", "the path to a JSON plan file");
                    let plan = PassPlan::from_file(std::path::Path::new(&value)).unwrap_or_else(|e| {
                        eprintln!("error: `--pass-plan`: {e}");
                        process::exit(2);
                    });
                    setup.passes.set_plan(plan);
                } else if let Some(value) = arg.strip_prefix("--pass-plan=") {
                    let plan = PassPlan::from_file(std::path::Path::new(value)).unwrap_or_else(|e| {
                        eprintln!("error: `--pass-plan`: {e}");
                        process::exit(2);
                    });
                    setup.passes.set_plan(plan);
                } else if arg == "--without" {
                    let value = option_value(&args, &mut i, "--without", "one or more pass names");
                    setup.passes.disable(&value).unwrap_or_else(|e| {
                        eprintln!("error: `--without`: {e}");
                        process::exit(2);
                    });
                } else if let Some(value) = arg.strip_prefix("--without=") {
                    setup.passes.disable(value).unwrap_or_else(|e| {
                        eprintln!("error: `--without`: {e}");
                        process::exit(2);
                    });
                } else if arg.starts_with('-') {
                    eprintln!("error: unknown option `{arg}` for `milo build`");
                    process::exit(2);
                } else if path.is_none() {
                    path = Some(arg);
                } else {
                    eprintln!("error: `milo build` takes one file path, got `{arg}`");
                    process::exit(2);
                }
                i += 1;
            }
            let Some(path) = path else {
                print_usage();
                process::exit(2);
            };
            setup.native.dump_clif = dump_clif;
            setup.native.clif_rewrites = rewrites;
            setup.native.cpu_native = cpu_native;
            let out = out.unwrap_or_else(|| executable::name_for(&path));
            let (db, file) = load_file(&path);
            let compiled = compile_file(&db, file);
            print_diagnostics(&db, &compiled.diagnostics);
            let Some(program) = compiled.program else {
                process::exit(1);
            };
            if let Err(e) = executable::write(&out, &build_program_with(program, &setup.passes, &setup.native)) {
                eprintln!("error: could not write `{}`: {e}", out.display());
                process::exit(1);
            }
            println!("built: {}", out.display());
        }
        "test" => {
            if args.len() < 2 {
                eprintln!("error: `milo test` requires at least one file path");
                process::exit(2);
            }
            let mut failed = 0usize;
            let mut passed = 0usize;
            for path in &args[1..] {
                let (db, file) = load_file(path);
                let report = test_file_with(&setup, &db, file);
                print_diagnostics(&db, &report.diagnostics);
                if has_errors(&report.diagnostics) {
                    failed += 1;
                    continue;
                }
                for r in &report.results {
                    if r.passed {
                        passed += 1;
                        println!("PASS {path} :: {}", r.name);
                    } else {
                        failed += 1;
                        println!(
                            "FAIL {path} :: {}: {}",
                            r.name,
                            r.detail.as_deref().unwrap_or("")
                        );
                    }
                }
            }
            println!("\n{passed} passed, {failed} failed");
            if failed > 0 {
                process::exit(1);
            }
        }
        "type-at" => {
            let place = require_path(&args, 1);
            let Some((path, line, col)) = split_place(&place) else {
                eprintln!("error: `milo type-at` needs a file, a line and a column, as in `main.milo:3:7`");
                process::exit(2);
            };
            let (db, file) = load_file(path);
            let src = db.source(file);
            let found = offset_of(src, line, col).and_then(|offset| type_at(&db, file, offset));
            match found {
                Some(t) => println!("{}", show_type_at(src, &t)),
                None => {
                    // The reason may be an error elsewhere in the file.
                    print_diagnostics(&db, &compile_file(&db, file).diagnostics);
                    eprintln!("error: no typed expression at {place}");
                    process::exit(1);
                }
            }
        }
        "dump" => {
            if args.len() < 3 {
                eprintln!("usage: milo dump <tokens|ast|ir|optimized-ir|passes|pure-ir|costs|types|all-types> <file>");
                process::exit(2);
            }
            let mode = args[1].as_str();
            let path = &args[2];
            let (db, file) = load_file(path);
            match mode {
                "tokens" => {
                    let res = lex_file(&db, file);
                    for tok in &res.tokens {
                        println!(
                            "{}:{} {:?} (nl={}, sp={})",
                            tok.line, tok.col, tok.kind, tok.preceded_by_newline, tok.preceded_by_space
                        );
                    }
                    print_diagnostics(&db, &res.diagnostics);
                    if has_errors(&res.diagnostics) {
                        process::exit(1);
                    }
                }
                "ast" => {
                    let res = parse_file(&db, file);
                    println!("{:#?}", res.file);
                    print_diagnostics(&db, &res.diagnostics);
                    if has_errors(&res.diagnostics) {
                        process::exit(1);
                    }
                }
                "ir" | "optimized-ir" | "passes" | "pure-ir" | "costs" => {
                    let res = if mode == "optimized-ir" { optimized_file_with(&db, file, &setup.passes) } else { compile_file(&db, file) };
                    match res.program {
                        Some(prog) if mode == "pure-ir" || mode == "costs" => print!("{}", pure_as_json(prog, &setup.passes, mode == "costs")),
                        Some(prog) if mode == "passes" => print!("{}", passes_as_json(prog, &setup.passes)),
                        Some(prog) => {
                            let effects = EffectsOf::new(&prog);
                            print!("{}", prog.dump_with(&|id| format!(" {}", effects.function(id))));
                        }
                        None => {}
                    }
                    print_diagnostics(&db, &res.diagnostics);
                    if has_errors(&res.diagnostics) {
                        process::exit(1);
                    }
                }
                "types" => match infer_types(&db, file) {
                    Ok(bindings) => {
                        for b in bindings {
                            println!("{} : {}", b.name, b.ty);
                        }
                    }
                    Err(diags) => {
                        print_diagnostics(&db, &diags);
                        process::exit(1);
                    }
                },
                "all-types" => match all_types(&db, file) {
                    Ok(types) => {
                        let src = db.source(file);
                        let index = LineIndex::new(src);
                        for t in types {
                            println!("{} {}", index.line_col(t.span.start), show_type_at(src, &t));
                        }
                    }
                    Err(diags) => {
                        print_diagnostics(&db, &diags);
                        process::exit(1);
                    }
                },
                other => {
                    eprintln!("unknown dump mode `{other}` (expected tokens, ast, ir, optimized-ir, passes, pure-ir, costs, types, or all-types)");
                    process::exit(2);
                }
            }
        }
        _ => {
            print_usage();
            process::exit(2);
        }
    }
}

/// `main.milo:3:7` as a path, a line and a column.
fn split_place(place: &str) -> Option<(&str, u32, u32)> {
    let (rest, col) = place.rsplit_once(':')?;
    let (path, line) = rest.rsplit_once(':')?;
    Some((path, line.parse().ok()?, col.parse().ok()?))
}

/// The byte at a line and column, both from 1. Columns count characters, as editors show them.
fn offset_of(src: &str, line: u32, col: u32) -> Option<u32> {
    let text = src.split('\n').nth(line.checked_sub(1)? as usize)?;
    let start = text.as_ptr() as usize - src.as_ptr() as usize;
    let (at, _) = text.char_indices().nth(col.checked_sub(1)? as usize)?;
    Some((start + at) as u32)
}

/// `area s : Float`, with the source on one line and cut short.
fn show_type_at(src: &str, t: &TypeAt) -> String {
    let Span { start, end, .. } = t.span;
    let text = src[start as usize..end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = text.chars().take(40).collect();
    let dots = if short.len() < text.len() { "…" } else { "" };
    format!("{short}{dots} : {}", t.ty)
}

/// Renders diagnostics (errors and warnings) to stderr, with a trailing blank line.
fn print_diagnostics(db: &InMemoryDb, diagnostics: &[milo_syntax::Diagnostic]) {
    if !diagnostics.is_empty() {
        eprintln!("{}", render_diagnostics_with(db, diagnostics, render_cfg()));
    }
}

fn require_path(args: &[String], idx: usize) -> String {
    match args.get(idx) {
        Some(p) => p.clone(),
        None => {
            print_usage();
            process::exit(2);
        }
    }
}

/// Reads a file, and the ones that it leads to.
fn load_file(path: &str) -> (InMemoryDb, FileId) {
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: could not read `{path}`: {err}");
            process::exit(1);
        }
    };
    let mut db = InMemoryDb::new();
    let id = db.add_file(path, src);
    let mut waiting = vec![id];
    while let Some(file) = waiting.pop() {
        for name in imported_files(&db, file) {
            // One that isn't there is reported where it is imported. It may lack its ending.
            for name in [name.clone(), format!("{name}.milo")] {
                if db.find(&name).is_none() {
                    if let Ok(src) = fs::read_to_string(&name) {
                        waiting.push(db.add_file(name, src));
                    }
                }
            }
        }
    }
    (db, id)
}

fn option_value(args: &[String], i: &mut usize, flag: &str, what: &str) -> String {
    *i += 1;
    match args.get(*i) {
        Some(value) if !value.is_empty() => value.clone(),
        _ => {
            eprintln!("error: `{flag}` needs {what}");
            process::exit(2);
        }
    }
}

fn load_rewrites(path: &str) -> Arc<ClifRewrites> {
    let rewrites = ClifRewrites::from_file(std::path::Path::new(path)).unwrap_or_else(|e| {
        eprintln!("error: `--clif-rewrites`: {e}");
        process::exit(2);
    });
    Arc::new(rewrites)
}

fn parse_cpu(value: &str) -> bool {
    match value {
        "native" => true,
        "portable" => false,
        other => {
            eprintln!("error: `--cpu` must be `native` or `portable`, not `{other}`");
            process::exit(2);
        }
    }
}

fn print_usage() {
    eprintln!("Milo compiler & VM (Core v0, M4)");
    eprintln!("Usage:");
    eprintln!("  milo parse <file>                  Parse a file with full Core v0 grammar");
    eprintln!("  milo check <file>                  Report errors and warnings");
    eprintln!("  milo run <file> [args...]          Execute `main ()` on the Milo VM");
    eprintln!("  milo test <file...>                Run `@expect`, `@expect_type`, `@test` and `@expect_error` bindings");
    eprintln!("  milo build <file> [-o <out>] [--pass-plan <plan.json>] [--cpu native|portable]");
    eprintln!("       [--dump-clif <out.jsonl>] [--clif-rewrites <rewrites.jsonl>]   Compile to an executable that runs `main ()`");
    eprintln!("  milo run --native, milo test --native   The same, in machine code");
    eprintln!("  milo run --native --clif-rewrites <rewrites.jsonl> <file>   Apply CLIF rewrites while compiling");
    eprintln!("  milo run --time                    Also print how long each stage took");
    eprintln!("  milo run --without <pass,...>      Leave out passes of the optimizer, or `all`; also for test, build and dump");
    eprintln!("  milo run --pass-plan <plan.json>   Use per-function pass hints; also for test, build and dump");
    eprintln!("  milo type-at <file>:<line>:<col>   Show the type of what is at a position");
    eprintln!("  milo dump <tokens|ast|ir|optimized-ir|passes|pure-ir|costs|types|all-types> <file>   Inspect compiler representations");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_a_path_a_line_and_a_column() {
        assert_eq!(split_place("a/main.milo:3:7"), Some(("a/main.milo", 3, 7)));
        // Only the last two parts are numbers: a path may contain `:`.
        assert_eq!(split_place("c:/x.milo:1:2"), Some(("c:/x.milo", 1, 2)));
        for bad in ["main.milo", "main.milo:3", "main.milo:3:", "main.milo:x:1", "main.milo:3:-1"] {
            assert_eq!(split_place(bad), None, "{bad}");
        }
    }

    #[test]
    fn columns_count_characters() {
        let src = "s := \"é\" <> x\ny := 1\n";
        assert_eq!(offset_of(src, 1, 1), Some(0));
        assert_eq!(offset_of(src, 1, 13), Some(13), "`é` is one column and two bytes");
        assert_eq!(offset_of(src, 2, 1), Some(15));
        for (line, col) in [(0, 1), (1, 0), (1, 99), (9, 1)] {
            assert_eq!(offset_of(src, line, col), None, "{line}:{col}");
        }
    }

    #[test]
    fn shown_source_is_one_short_line() {
        let src = "f x := case x of\n    | 1 => \"one\"\n    | _ => \"something longer\"\n";
        let mut db = InMemoryDb::new();
        let file = db.add_file("t.milo", src);
        let body = type_at(&db, file, src.find("case").unwrap() as u32).unwrap();
        assert_eq!(show_type_at(src, &body), "case x of | 1 => \"one\" | _ => \"something… : String");
    }
}
