//! The optimized programs print the same, with what is in `proven.jsonl`.

use std::process::Command;

fn superopt(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_milo-superopt")).args(args).output().expect("it starts");
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("it prints text")
}

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shapes.milo");

#[test]
fn the_same_output() {
    let plain = superopt(&["run", FILE]);
    assert_eq!(plain, "60 1 9\n");
    assert_eq!(superopt(&["run", FILE, "--superopt=egg"]), plain);
    assert_eq!(superopt(&["run", FILE, "--superopt"]), plain);
}

#[test]
fn calls_are_never_inside() {
    let report = superopt(&["report", FILE]);
    assert!(report.contains("Mul 2"), "{report}");
    assert!(!report.contains("checked"), "{report}");
}

#[test]
fn floats_keep_a_function_out() {
    let report = superopt(&["report", FILE]);
    assert!(!report.contains("both_ways"), "{report}");
}

#[test]
fn pure_ir_is_json() {
    let out = std::env::temp_dir().join(format!("pure-{}.json", std::process::id()));
    superopt(&["--dump-pure-ir", out.to_str().expect("a plain path"), FILE]);
    let all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&out).expect("it was written")).expect("it is JSON");
    let _ = std::fs::remove_file(&out);
    assert!(all.as_array().is_some_and(|fs| !fs.is_empty() && fs.iter().all(|f| f["is_pure"] == true)));
}
