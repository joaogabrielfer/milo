use milo_driver::{
    compile_file, lex_file, parse_file, render_diagnostics_with, run_file, test_file, InMemoryDb,
    RunFailure,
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
            if !out.diagnostics.is_empty() {
                eprint!("{}", render_diagnostics_with(&db, &out.diagnostics, render_cfg()));
                process::exit(1);
            }
            println!("ok: {path}");
        }
        "parse" => {
            let path = require_path(&args, 1);
            let (db, file) = load_file(&path);
            let out = parse_file(&db, file);
            if !out.diagnostics.is_empty() {
                eprint!("{}", render_diagnostics_with(&db, &out.diagnostics, render_cfg()));
                process::exit(1);
            }
            println!("parsed: {path} ({} top-level items)", out.file.items.len());
        }
        "run" => {
            let path = require_path(&args, 1);
            let (db, file) = load_file(&path);
            let mut io = milo_vm::StdIo;
            match run_file(&db, file, &mut io) {
                Ok(out) => match out.value {
                    milo_vm::Value::Bool(false) => process::exit(1),
                    _ => {}
                },
                Err(RunFailure::Compile(diags)) => {
                    eprint!("{}", render_diagnostics_with(&db, &diags, render_cfg()));
                    process::exit(1);
                }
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
                if !report.diagnostics.is_empty() {
                    eprint!("{}", render_diagnostics_with(&db, &report.diagnostics, render_cfg()));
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
                eprintln!("usage: milo dump <tokens|ast|ir> <file>");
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
                    if !res.diagnostics.is_empty() {
                        eprint!("{}", render_diagnostics_with(&db, &res.diagnostics, render_cfg()));
                        process::exit(1);
                    }
                }
                "ast" => {
                    let res = parse_file(&db, file);
                    println!("{:#?}", res.file);
                    if !res.diagnostics.is_empty() {
                        eprint!("{}", render_diagnostics_with(&db, &res.diagnostics, render_cfg()));
                        process::exit(1);
                    }
                }
                "ir" => {
                    let res = compile_file(&db, file);
                    if let Some(prog) = res.program {
                        print!("{}", prog.dump());
                    }
                    if !res.diagnostics.is_empty() {
                        eprint!("{}", render_diagnostics_with(&db, &res.diagnostics, render_cfg()));
                        process::exit(1);
                    }
                }
                other => {
                    eprintln!("unknown dump mode `{other}` (expected tokens, ast, or ir)");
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
    eprintln!("  milo test <file...>                Run `@expect` and `@test` bindings");
    eprintln!("  milo dump <tokens|ast|ir> <file>   Inspect compiler representations");
}
