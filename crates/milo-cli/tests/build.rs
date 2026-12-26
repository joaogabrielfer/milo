//! `milo build`, with real processes: what it makes does what `milo run` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MILO: &str = env!("CARGO_BIN_EXE_milo");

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
