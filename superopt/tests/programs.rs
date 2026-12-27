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
fn what_to_train_on() {
    let out = std::env::temp_dir().join(format!("pure-{}.json", std::process::id()));
    superopt(&["--dump-pure-ir", out.to_str().expect("a plain path"), FILE]);
    let all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&out).expect("it was written")).expect("it is JSON");
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(out.with_extension("pairs.json"));
    let all = all.as_array().expect("a list");
    assert!(!all.is_empty());
    for f in all {
        // `data-gen --milo-kernels` skips what has no tokens, without a word.
        assert!(f["core_tokens"].as_array().is_some_and(|t| !t.is_empty()), "{f}");
        assert_eq!(f["milo_fn"]["is_pure"], true);
        // The arguments, and then the answer.
        let n = f["milo_fn"]["params"].as_array().map_or(0, Vec::len) + 1;
        assert!(f["samples"].as_array().is_some_and(|s| s.iter().all(|s| s.as_array().map(Vec::len) == Some(n))), "{f}");
    }
    assert!(all.iter().any(|f| f["runs"].as_u64() > Some(0)), "something ran");
}

#[test]
fn wider_parts_with_proven_ranges() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/wide.milo");
    assert_eq!(superopt(&["run", file]), "285 6 -5\n");
    let at = |name: &str| std::env::temp_dir().join(format!("{name}-{}.json", std::process::id()));
    let (out, costs) = (at("wide"), at("costs"));
    let (o, c) = (out.to_str().expect("a plain path"), costs.to_str().expect("a plain path"));
    superopt(&["--dump-v4", o, file]);
    superopt(&["--clif", o, c]);
    let read = |p| -> Vec<serde_json::Value> { serde_json::from_str(&std::fs::read_to_string(p).expect("it was written")).expect("it is JSON") };
    let (all, costs_of) = (read(&out), read(&costs));
    let _ = (std::fs::remove_file(&out), std::fs::remove_file(&costs));
    assert_eq!(all.len(), costs_of.len());
    assert!(costs_of.iter().all(|c| c["clif_ops"].as_u64() > Some(0) && c["native_bytes"].as_u64() > Some(0)), "{costs_of:?}");
    // What was seen is inside of what is proven.
    for f in &all {
        for (seen, proven) in f["ranges"].as_array().into_iter().flatten().zip(f["proven_ranges"].as_array().into_iter().flatten()) {
            if let (Some(s), Some(p)) = (seen.as_array(), proven.as_array()) {
                assert!(p[0].as_i64() <= s[0].as_i64() && s[1].as_i64() <= p[1].as_i64(), "{f}");
            }
        }
    }
    let has = |range: serde_json::Value| all.iter().any(|f| f["proven_ranges"].as_array().is_some_and(|r| r.contains(&range)));
    assert!(has(serde_json::json!([-5, 3])), "`grow` counts down from 3 and stops under -4: {all:#?}");
    assert!(all.iter().any(|f| f["milo_fn"].to_string().contains("\"Case\"")), "`area` is a part");
}

#[test]
fn clif_rem_and_div_by_minus_one_only_trap_on_i64_min() {
    let dir = std::env::temp_dir().join(format!("milo-superopt-clif-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let rem_const = serde_json::json!({
        "params": [{"slot": 0, "ty": "Int"}],
        "ret_ty": "Int",
        "body": {"Binary": {"op": "Rem", "lhs": {"Local": 0}, "rhs": {"Int": -1}}}
    });
    let div_const = serde_json::json!({
        "params": [{"slot": 0, "ty": "Int"}],
        "ret_ty": "Int",
        "body": {"Binary": {"op": "Div", "lhs": {"Local": 0}, "rhs": {"Int": -1}}}
    });
    let rem_dyn = serde_json::json!({
        "params": [{"slot": 0, "ty": "Int"}, {"slot": 1, "ty": "Int"}],
        "ret_ty": "Int",
        "body": {"Binary": {"op": "Rem", "lhs": {"Local": 0}, "rhs": {"Local": 1}}}
    });
    let input = dir.join("in.json");
    let out = dir.join("out.json");
    let obj = dir.join("code.o");
    std::fs::write(&input, serde_json::to_string(&[rem_const, div_const, rem_dyn]).unwrap()).unwrap();
    superopt(&["--clif", input.to_str().unwrap(), out.to_str().unwrap(), "--object", obj.to_str().unwrap()]);

    let harness = dir.join("main.c");
    let exe = dir.join("run");
    std::fs::write(
        &harness,
        r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
void *cell(uint64_t n) { return malloc(n); }
int64_t ctors[8];
int64_t f0(int64_t);
int64_t f1(int64_t);
int64_t f2(int64_t, int64_t);
int main(int argc, char **argv) {
    if (argc > 1) return (int)f0(INT64_MIN);
    printf("%lld %lld %lld\n", (long long)f0(5), (long long)f1(7), (long long)f2(5, -1));
    return 0;
}
"#,
    )
    .unwrap();
    let cc = Command::new("cc").args(["-O1", "-o", exe.to_str().unwrap(), harness.to_str().unwrap(), obj.to_str().unwrap()]).status().unwrap();
    assert!(cc.success());

    let ok = Command::new(&exe).output().unwrap();
    assert!(ok.status.success(), "expected `x % -1` and `x / -1` to succeed for non-MIN x: {ok:?}");
    assert_eq!(String::from_utf8_lossy(&ok.stdout), "0 -7 0\n");

    let trapped = Command::new(&exe).arg("min").output().unwrap();
    assert!(!trapped.status.success(), "expected `INT64_MIN % -1` to trap");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dump_v4_and_native_accept_pass_plan() {
    let dir = std::env::temp_dir().join(format!("milo-superopt-plan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let src = dir.join("prog.milo");
    std::fs::write(
        &src,
        "mix x := (a := x + 1; b := a * 3; c := b - 2; d := c + a; d * 2 + b)\n\
         f y := mix y + 1\n\
         main () := println (show (f 7))\n",
    )
    .unwrap();
    let plan = dir.join("plan.json");
    std::fs::write(&plan, r#"{"inline_calls": {"f": {"mix": true}}}"#).unwrap();
    let rewrites = dir.join("rewrites.json");
    std::fs::write(&rewrites, "[]").unwrap();

    // `--dump-v4 --pass-plan` sees the larger post-inline body of `f`.
    let v4_plain = dir.join("v4_plain.json");
    let v4_plan = dir.join("v4_plan.json");
    superopt(&["--dump-v4", v4_plain.to_str().unwrap(), src.to_str().unwrap()]);
    superopt(&["--dump-v4", v4_plan.to_str().unwrap(), "--pass-plan", plan.to_str().unwrap(), src.to_str().unwrap()]);
    let plain_txt = std::fs::read_to_string(&v4_plain).unwrap();
    let plan_txt = std::fs::read_to_string(&v4_plan).unwrap();
    assert_ne!(plain_txt, plan_txt, "expected `--pass-plan` to change dumped v4 regions");

    // `native --pass-plan --rewrites` compares `as it is`, `pass-plan`, and rewrite variants.
    let out = superopt(&[
        "native",
        src.to_str().unwrap(),
        "--pass-plan",
        plan.to_str().unwrap(),
        "--rewrites",
        rewrites.to_str().unwrap(),
        "--rounds",
        "2",
        "--sets",
        "egg",
    ]);
    assert!(out.contains("as it is") && out.contains("pass-plan") && out.contains("egg"), "{out}");

    let _ = std::fs::remove_dir_all(&dir);
}
