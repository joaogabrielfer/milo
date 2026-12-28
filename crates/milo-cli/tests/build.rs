//! `milo build`, with real processes: what it makes does what `milo run` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::io::Write;
use std::process::{Command, Output, Stdio};

const MILO: &str = env!("CARGO_BIN_EXE_milo");
// Ensures Cargo builds the thin runtime stub alongside `milo` for these tests.
const RUNTIME: &str = env!("CARGO_BIN_EXE_milo-runtime");

fn directory(name: &str) -> PathBuf {
    // Each executable is a copy of a large one, which takes seconds on a busy disk.
    let dir = std::env::temp_dir().join(format!("milo-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn milo(dir: &Path, args: &[&str]) -> Output {
    Command::new(MILO).current_dir(dir).args(args).output().unwrap()
}

/// The exit code, and what went to each output.
fn all(out: &Output) -> (Option<i32>, String, String) {
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

#[test]
fn a_built_program_does_what_run_does() {
    let dir = directory("build_and_run");
    // Each takes the place of the one before.
    let programs = [
        ("main () := println \"hello\"\n", Some(0)),
        ("f x := 1 / x\nmain () := (println \"a\"; println (show (f 0)))\n", Some(1)),
        ("main () := (println \"b\"; Err $broken)\n", Some(1)),
    ];
    for (src, code) in programs {
        fs::write(dir.join("app.milo"), src).unwrap();
        let ran = all(&milo(&dir, &["run", "app.milo"]));
        assert_eq!(ran.0, code, "{src}");
        assert_eq!(all(&milo(&dir, &["build", "app.milo"])), (Some(0), "built: app\n".into(), String::new()));
        // Built executables embed the thin runtime stub rather than the full `milo` compiler.
        let built_size = fs::metadata(dir.join("app")).unwrap().len();
        let stub_size = fs::metadata(RUNTIME).unwrap().len();
        let milo_size = fs::metadata(MILO).unwrap().len();
        assert!(built_size > stub_size && built_size < milo_size, "built={built_size}, stub={stub_size}, milo={milo_size}");
        // It needs neither the source nor its directory, and isn't `milo` any more.
        fs::remove_file(dir.join("app.milo")).unwrap();
        let out = Command::new(dir.join("app")).current_dir("/").args(["check", "nothing.milo"]).output().unwrap();
        assert_eq!(all(&out), ran, "{src}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_cannot_be_built() {
    let dir = directory("cannot_build");
    fs::write(dir.join("wrong.milo"), "main () := println nothing\n").unwrap();
    let out = all(&milo(&dir, &["build", "wrong.milo"]));
    assert!(out.0 == Some(1) && out.2.contains("$unboundName"), "{out:?}");

    fs::write(dir.join("app.milo"), "main () := ()\n").unwrap();
    fs::create_dir(dir.join("app")).unwrap();
    let out = all(&milo(&dir, &["build", "app.milo"]));
    assert_eq!(out, (Some(1), String::new(), "error: could not write `app`: it is a directory; choose another name with `-o`\n".into()));

    let out = all(&milo(&dir, &["build", "app.milo", "-o"]));
    assert_eq!(out, (Some(2), String::new(), "error: `-o` needs the name of the file to make\n".into()));

    // Nothing is left behind.
    let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["app", "app.milo", "wrong.milo"]);
}

/// The times go to standard error, so the output of the program is the same.
#[test]
fn times() {
    let dir = directory("times");
    fs::write(dir.join("a.milo"), "main () := println \"hello\"\n").unwrap();
    for (args, code) in [(&["run", "--time", "a.milo"][..], "bytecode"), (&["run", "--time", "--native", "a.milo"], "machine code")] {
        let (status, out, err) = all(&milo(&dir, args));
        assert_eq!((status, out.as_str()), (Some(0), "hello\n"));
        let names: Vec<&str> = err.lines().map(|l| l.split("  ").next().unwrap()).collect();
        assert_eq!(names, ["parse", "load", "link", "names", "types", "lower", "optimize", code, "= compile", "= run"], "{err}");
    }
}

/// What the root gives comes from the process: its arguments, its input, and outputs that can fail.
#[test]
fn the_root_is_the_process() {
    let dir = directory("root");
    let src = "main () := (println (args ()); print \"name? \"; println (read_line () ?); println (read_line () ?))\n";
    fs::write(dir.join("ask.milo"), src).unwrap();
    assert_eq!(all(&milo(&dir, &["build", "ask.milo"])).0, Some(0));
    let ask = dir.join("ask");
    let ways: [(&Path, &[&str]); 3] = [
        (Path::new(MILO), &["run", "ask.milo", "a", "--time", ""]),
        (Path::new(MILO), &["run", "--native", "ask.milo", "a", "--time", ""]),
        (&ask, &["a", "--time", ""]),
    ];
    for (program, args) in ways {
        let command = || {
            let mut c = Command::new(program);
            c.current_dir(&dir).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            c
        };
        let mut child = command().spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"ana\r\n").unwrap();
        let out = all(&child.wait_with_output().unwrap());
        let expected = "[\"a\", \"--time\", \"\"]\nname? Some \"ana\"\nNone\n";
        assert_eq!(out, (Some(0), expected.into(), String::new()), "{args:?}");

        // Bytes that aren't text are an error, which `?` gives to `main`.
        let mut child = command().spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"\xff\n").unwrap();
        let (code, _, err) = all(&child.wait_with_output().unwrap());
        assert_eq!(code, Some(1));
        assert_eq!(err, "error: stream did not contain valid UTF-8\n");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// A program whose reader leaves gets an error, and stops with it if nothing takes it.
#[test]
fn writing_to_nobody() {
    let dir = directory("nobody");
    fs::write(dir.join("loop.milo"), "main () := for n in 1..=1_000_000 => println n\n").unwrap();
    fs::write(dir.join("part.milo"), "main () := print \"no new line\"\n").unwrap();
    for native in [false, true] {
        let run = |file: &str| {
            let flags: &[&str] = if native { &["run", "--native"] } else { &["run"] };
            let mut child = Command::new(MILO).current_dir(&dir).args(flags).arg(file).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            drop(child.stdout.take());
            let (code, _, err) = all(&child.wait_with_output().unwrap());
            (code, err)
        };
        assert_eq!(run("loop.milo"), (Some(1), "error: broken pipe\n".into()));
        let (code, err) = run("part.milo");
        assert_eq!(code, Some(1));
        assert!(err.starts_with("error: the output could not be written: "), "{err}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// `--pass-plan` works for `milo build` (before or after the file) and `milo dump`.
#[test]
fn pass_plan_flag() {
    let dir = directory("pass_plan");
    let src = "double x := x * 2\nf y := double y + 1\nmain () := println (show (f 20))\n";
    let plan = r#"{"by_name": {"double": {"inline_limit": 0}}}"#;
    fs::write(dir.join("app.milo"), src).unwrap();
    fs::write(dir.join("plan.json"), plan).unwrap();

    // `milo dump --pass-plan` reflects the denied inlining (`double` is kept as a call).
    let plain = all(&milo(&dir, &["dump", "optimized-ir", "app.milo"]));
    let dumped = all(&milo(&dir, &["dump", "--pass-plan", "plan.json", "optimized-ir", "app.milo"]));
    assert_eq!(plain.0, Some(0), "{plain:?}");
    assert_eq!(dumped.0, Some(0), "{dumped:?}");
    assert!(!plain.1.contains("(call global#1 [20])"), "expected `double` to inline by default:\n{}", plain.1);
    assert!(dumped.1.contains("(call global#1 [20])"), "expected `double` call to remain:\n{}", dumped.1);

    // `milo build` accepts `--pass-plan` both before and after `<file>`.
    for (args, bin) in [
        (&["build", "--pass-plan", "plan.json", "app.milo", "-o", "bin1"][..], "bin1"),
        (&["build", "app.milo", "--pass-plan", "plan.json", "-o", "bin2"][..], "bin2"),
    ] {
        let built = all(&milo(&dir, args));
        assert_eq!(built.0, Some(0), "{built:?}");
        let ran = all(&Command::new(dir.join(bin)).output().unwrap());
        assert_eq!(ran, (Some(0), "41\n".into(), String::new()));
    }

    // Invalid plan exits cleanly with status 2.
    fs::write(dir.join("bad.json"), "{").unwrap();
    let bad = all(&milo(&dir, &["build", "app.milo", "--pass-plan", "bad.json"]));
    assert_eq!(bad.0, Some(2), "{bad:?}");
    assert!(bad.2.contains("`--pass-plan`"), "{bad:?}");

    fs::remove_dir_all(dir).unwrap();
}

/// Decodes the JSON string value of `key` in a dump line.
fn json_field_string(line: &str, key: &str) -> String {
    let marker = format!("\"{key}\": \"");
    let rest = line.split_once(&marker).unwrap_or_else(|| panic!("no `{key}` in {line}")).1;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return out,
            '\\' => match chars.next().expect("escape") {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).unwrap();
                    out.push(char::from_u32(code).unwrap());
                }
                other => panic!("unexpected escape `\\{other}`"),
            },
            c => out.push(c),
        }
    }
    panic!("unterminated JSON string in {line}");
}

fn json_field_usize(line: &str, key: &str) -> usize {
    let marker = format!("\"{key}\": ");
    let rest = line.split_once(&marker).unwrap_or_else(|| panic!("no `{key}` in {line}")).1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap()
}

/// Turns the dump line for `name` into a rewrite that changes `from` to `to`.
fn rewrite_for(lines: &[&str], name: &str, from: &str, to: &str) -> String {
    let line = lines
        .iter()
        .find(|line| json_field_string(line, "name") == name)
        .unwrap_or_else(|| panic!("no function `{name}` in the dump"));
    assert!(line.contains(from), "`{from}` is not in the CLIF of `{name}`:\n{line}");
    line.replacen(from, to, 1)
}

#[test]
fn dump_clif_writes_sorted_jsonl() {
    let dir = directory("dump_clif");
    let src = "fib n := if n < 2 then n else fib (n - 1) + fib (n - 2)\n\
twice f x := f (f x)\n\
main () := (\n\
  for i in 1..=4 => println (show (fib i));\n\
  add := \\x => x + 10;\n\
  println (show (twice add 3))\n\
)\n";
    fs::write(dir.join("app.milo"), src).unwrap();

    let built = all(&milo(&dir, &["build", "--dump-clif", "dump.jsonl", "app.milo", "-o", "bin1"]));
    assert_eq!(built, (Some(0), "built: bin1\n".into(), String::new()));

    let dump = fs::read_to_string(dir.join("dump.jsonl")).unwrap();
    let lines: Vec<&str> = dump.lines().collect();
    assert!(!lines.is_empty(), "the dump is empty");
    let mut ids = Vec::new();
    for line in &lines {
        for key in ["fn_id", "name", "clif_hash", "clif_ir", "num_insts", "code_bytes"] {
            assert!(line.contains(&format!("\"{key}\":")), "missing `{key}` in {line}");
        }
        let id = json_field_usize(line, "fn_id");
        ids.push(id);
        let name = json_field_string(line, "name");
        let hash = json_field_string(line, "clif_hash");
        let clif = json_field_string(line, "clif_ir");
        assert_eq!(hash.len(), 16, "{line}");
        assert!(hash.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)), "{hash}");
        assert!(clif.starts_with("function "), "{}: {clif}", name);
        assert!(clif.contains('\n'), "{} has escaped newlines", name);
        assert!(json_field_usize(line, "num_insts") > 0, "{name}");
        assert!(json_field_usize(line, "code_bytes") > 0, "{name}");
        // A JSONL line must not contain a raw newline inside its string.
        assert_eq!(line.matches('\n').count(), 0);
        assert!(line.contains("\\n"), "the IR is escaped as JSON: {line}");
    }
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "fn_ids are sorted: {ids:?}");

    let ran = all(&Command::new(dir.join("bin1")).output().unwrap());
    assert_eq!(ran, (Some(0), "1\n1\n2\n3\n23\n".into(), String::new()));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clif_rewrites_round_trip_the_dump() {
    let dir = directory("round_trip");
    let src = "fib n := if n < 2 then n else fib (n - 1) + fib (n - 2)\n\
twice f x := f (f x)\n\
main () := (\n\
  for i in 1..=4 => println (show (fib i));\n\
  add := \\x => x + 10;\n\
  println (show (twice add 3))\n\
)\n";
    fs::write(dir.join("app.milo"), src).unwrap();

    let first = all(&milo(&dir, &["build", "--dump-clif", "dump.jsonl", "app.milo", "-o", "bin1"]));
    assert_eq!(first.0, Some(0), "{first:?}");
    // `--clif-rewrites` works after the file too.
    let second = all(&milo(&dir, &["build", "app.milo", "--clif-rewrites", "dump.jsonl", "-o", "bin2"]));
    assert_eq!(second, (Some(0), "built: bin2\n".into(), String::new()));

    let one = all(&Command::new(dir.join("bin1")).output().unwrap());
    let two = all(&Command::new(dir.join("bin2")).output().unwrap());
    assert_eq!(one, two, "the round-tripped CLIF runs the same");
    assert_eq!(one, (Some(0), "1\n1\n2\n3\n23\n".into(), String::new()));
    assert_eq!(fs::read(dir.join("bin1")).unwrap(), fs::read(dir.join("bin2")).unwrap(), "the round trip makes the same code");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clif_rewrite_changes_the_executed_code() {
    let dir = directory("rewrite_constant");
    let src = "f x := x + 10\nmain () := println (show (f 5))\n";
    fs::write(dir.join("app.milo"), src).unwrap();

    let built = all(&milo(&dir, &["build", "--without", "inline", "--dump-clif", "dump.jsonl", "app.milo", "-o", "bin1"]));
    assert_eq!(built.0, Some(0), "{built:?}");
    let dump = fs::read_to_string(dir.join("dump.jsonl")).unwrap();
    let lines: Vec<&str> = dump.lines().collect();
    let rewrite = rewrite_for(&lines, "f", "iconst.i64 10", "iconst.i64 42");
    fs::write(dir.join("rewrite.jsonl"), format!("{rewrite}\n")).unwrap();

    let built = all(&milo(&dir, &["build", "--without", "inline", "--clif-rewrites", "rewrite.jsonl", "app.milo", "-o", "bin2"]));
    assert_eq!(built.0, Some(0), "{built:?}");
    let ran = all(&Command::new(dir.join("bin2")).output().unwrap());
    assert_eq!(ran, (Some(0), "47\n".into(), String::new()));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invalid_clif_rewrite_falls_back_with_a_message() {
    let dir = directory("bad_rewrite");
    let src = "f x := x + 10\nmain () := println (show (f 5))\n";
    fs::write(dir.join("app.milo"), src).unwrap();

    let built = all(&milo(&dir, &["build", "--without", "inline", "--dump-clif", "dump.jsonl", "app.milo", "-o", "bin1"]));
    assert_eq!(built.0, Some(0), "{built:?}");
    let dump = fs::read_to_string(dir.join("dump.jsonl")).unwrap();
    let lines: Vec<&str> = dump.lines().collect();
    let line = lines.iter().find(|line| json_field_string(line, "name") == "f").unwrap();
    let name = json_field_string(line, "name");
    let hash = json_field_string(line, "clif_hash");
    let bad = format!("{{\"clif_hash\": \"{hash}\", \"name\": \"{name}\", \"clif_ir\": \"function broken {{\"}}\n");
    fs::write(dir.join("bad.jsonl"), bad).unwrap();

    let built = all(&milo(&dir, &["build", "--without", "inline", "--clif-rewrites", "bad.jsonl", "app.milo", "-o", "bin2"]));
    assert_eq!(built.0, Some(0), "{built:?}");
    assert_eq!(built.1, "built: bin2\n");
    assert!(built.2.contains(&name), "names the function: {}", built.2);
    assert!(built.2.contains(&hash), "names the hash: {}", built.2);
    assert!(built.2.contains("CLIF"), "says what failed: {}", built.2);
    let ran = all(&Command::new(dir.join("bin2")).output().unwrap());
    assert_eq!(ran, (Some(0), "15\n".into(), String::new()), "it used the original CLIF");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn build_cpu_choices() {
    let dir = directory("cpu");
    fs::write(dir.join("app.milo"), "main () := println \"ok\"\n").unwrap();

    for (args, bin) in [
        (&["build", "--cpu", "native", "app.milo", "-o", "native-bin"][..], "native-bin"),
        (&["build", "app.milo", "--cpu=portable", "-o", "portable-bin"][..], "portable-bin"),
    ] {
        let built = all(&milo(&dir, args));
        assert_eq!(built, (Some(0), format!("built: {bin}\n"), String::new()), "{args:?}");
        let ran = all(&Command::new(dir.join(bin)).output().unwrap());
        assert_eq!(ran, (Some(0), "ok\n".into(), String::new()), "{args:?}");
    }
    for args in [&["build", "--cpu", "fast", "app.milo"][..], &["build", "app.milo", "--cpu=bogus"][..]] {
        let bad = all(&milo(&dir, args));
        assert_eq!(bad.0, Some(2), "{args:?}: {bad:?}");
        assert!(bad.2.contains("`--cpu`"), "{bad:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn run_native_applies_clif_rewrites() {
    let dir = directory("run_rewrite");
    let src = "f x := x + 10\nmain () := println (show (f 5))\n";
    fs::write(dir.join("app.milo"), src).unwrap();

    let built = all(&milo(&dir, &["build", "--without", "inline", "--dump-clif", "dump.jsonl", "app.milo", "-o", "bin1"]));
    assert_eq!(built.0, Some(0), "{built:?}");
    let dump = fs::read_to_string(dir.join("dump.jsonl")).unwrap();
    let lines: Vec<&str> = dump.lines().collect();
    let rewrite = rewrite_for(&lines, "f", "iconst.i64 10", "iconst.i64 42");
    fs::write(dir.join("rewrite.jsonl"), format!("{rewrite}\n")).unwrap();

    let ran = all(&milo(&dir, &["run", "--native", "--without", "inline", "--clif-rewrites", "rewrite.jsonl", "app.milo"]));
    assert_eq!(ran, (Some(0), "47\n".into(), String::new()), "{ran:?}");
    fs::remove_dir_all(dir).unwrap();
}
