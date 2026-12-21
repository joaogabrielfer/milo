use milo_driver::{
    compile_file, exit_status, has_errors, infer_types, lex_file, parse_file, render_diagnostics_with, run_program, test_file,
    InMemoryDb, RunFailure,
};
use milo_syntax::{FileId, RenderConfig};
use std::env;
use std::fs;
use std::io::IsTerminal;
use std::process;

fn render_cfg() -> RenderConfig {
    let color = env::var_os("NO_COLOR").is_none()
        && env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
        && std::io::stderr().is_terminal();
    RenderConfig { color }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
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
            let compiled = compile_file(&db, file);
            print_diagnostics(&db, &compiled.diagnostics);
            let Some(program) = compiled.program else {
                process::exit(1);
            };
            let mut io = milo_vm::StdIo;
            match run_program(&program, &mut io, Vec::new()) {
                Ok(out) => {
                    let (code, message) = exit_status(&out.value);
                    if let Some(message) = message {
                        eprintln!("{message}");
                    }
                    if code != 0 {
                        process::exit(code);
                    }
                }
                Err(RunFailure::Compile(_)) => process::exit(1),
                Err(RunFailure::Runtime(err)) => {
                    eprintln!("{err}");
                    process::exit(1);
                }
            }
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
                let report = test_file(&db, file);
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
        "dump" => {
            if args.len() < 3 {
                eprintln!("usage: milo dump <tokens|ast|ir|types> <file>");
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
                "ir" => {
                    let res = compile_file(&db, file);
                    if let Some(prog) = res.program {
                        print!("{}", prog.dump());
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
                other => {
                    eprintln!("unknown dump mode `{other}` (expected tokens, ast, ir, or types)");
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
    (db, id)
}

fn print_usage() {
    eprintln!("Milo compiler & VM (Core v0 M2)");
    eprintln!("Usage:");
    eprintln!("  milo parse <file>                  Parse a file with full Core v0 grammar");
    eprintln!("  milo check <file>                  Parse and lower a file to Core IR");
    eprintln!("  milo run <file>                    Execute `main ()` on the Milo VM");
    eprintln!("  milo test <file...>                Run `@expect`, `@test` and `@expect_error` bindings");
    eprintln!("  milo dump <tokens|ast|ir|types> <file>   Inspect compiler representations");
}
