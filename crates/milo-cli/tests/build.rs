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
