use milo_driver::{
    compile_file, lex_file, render_diagnostics, run_file, test_file, InMemoryDb, RunFailure,
};
use milo_vm::{BufferedIo, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn assert_golden(rel_path: &str, actual: &str) {
    let path = repo_root().join("tests/golden").join(rel_path);
    if env::var("UPDATE_GOLDEN").is_ok() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing golden file `{}`; run with UPDATE_GOLDEN=1 to create it",
            path.display()
        )
    });
    assert_eq!(
        actual,
        expected,
        "golden mismatch in `{}` (run with UPDATE_GOLDEN=1 to update)",
        path.display()
    );
}

#[test]
fn m1_showcase_tests_and_run() {
    let path = repo_root().join("examples/m1_showcase.milo");
    let src = fs::read_to_string(&path).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("examples/m1_showcase.milo", src);

    let report = test_file(&db, id);
    assert!(
        report.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        render_diagnostics(&db, &report.diagnostics)
    );
    assert_eq!(report.results.len(), 12);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }

    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).expect("m1_showcase should run cleanly");
    assert_eq!(out.value, Value::Unit);
    assert_eq!(
        io.out,
        "sum(1..=100) = 5050, 10! = 3628800\nsum(1..=1_000_000) = 500000500000\npiped=21, hole_piped=7\n"
    );
    // `sum_to 10_000_000 0` must run in O(1) call frames via TailCall!
    assert!(
        out.max_frame_depth <= 4,
        "tail calls grew the stack! max_frame_depth = {}",
        out.max_frame_depth
    );
}

#[test]
fn tail_call_is_constant_stack() {
    let src = r#"
sum_to n acc := if n == 0 then acc else sum_to (n - 1) (acc + n)
main () := sum_to 1_000_000 0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("tail.milo", src);
    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).unwrap();
    assert_eq!(out.value, Value::Int(500_000_500_000));
    assert_eq!(
        out.max_frame_depth, 1,
        "expected constant stack depth of 1 frame, got {}",
        out.max_frame_depth
    );
}

#[test]
fn nested_closures_and_interpolation() {
    let src = r#"
make_greeter prefix := (
    inner sep := \name => "$(prefix)$(sep)$("$(name)!")";
    inner
)

main () := ((make_greeter "hello") ", ") "milo"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("closures.milo", src);
    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).unwrap();
    assert_eq!(out.value.show_text(), "hello, milo!");
}

#[test]
fn checked_i64_overflow_and_div_by_zero_panic() {
    let overflow_src = "main () := 9223372036854775807 + 1\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("overflow.milo", overflow_src);
    let mut io = BufferedIo::default();
    match run_file(&db, id, &mut io) {
        Err(RunFailure::Runtime(e)) => assert!(e.message.contains("overflow"), "got: {e}"),
        other => panic!("expected overflow error, got {other:?}"),
    }

    let div_src = "main () := 10 / 0\n";
    let id2 = db.add_file("div0.milo", div_src);
    match run_file(&db, id2, &mut io) {
        Err(RunFailure::Runtime(e)) => assert!(e.message.contains("division by zero"), "got: {e}"),
        other => panic!("expected div0 error, got {other:?}"),
    }
}

#[test]
fn todo_panics_with_message() {
    let src = r#"main () := todo "implement parser""#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("todo.milo", src);
    let mut io = BufferedIo::default();
    match run_file(&db, id, &mut io) {
        Err(RunFailure::Runtime(e)) => {
            assert!(e.message.contains("implement parser"), "got: {e}");
        }
        other => panic!("expected todo runtime error, got {other:?}"),
    }
}

#[test]
fn self_referential_top_level_value_is_rejected() {
    let src = "x := x + 1\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("self_ref.milo", src);
    let out = compile_file(&db, id);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "$selfReferentialValue");
}

#[test]
fn top_level_values_are_evaluated_in_dependency_order() {
    let src = r#"@expect = 9
total := double base + offset
double n := n * factor
offset := 3
factor := base + 1
base := 2

@expect = 4
via_stored := size + 0
handlers := [step]
step x := x + size
size := 4
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("order.milo", src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 2);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

#[test]
fn golden_diag_nothing_to_exit() {
    let src = r#"load n := if n == 0 then Err $zero else n

top := load 1 ?
grouped := (load 1 ?) + 1
inside := (
    x := load 1 ?!;
    x + 1
)

in_block := (
    x := load 1 ?;
    x + 1
)
in_lambda := (\n => load n ?!) 1
in_function n := load n ?
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("exit.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_nothing_to_exit.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn golden_diag_cyclic_values() {
    let src = r#"a := b + 1
b := c
c := a

start := next 1
next x := helper x
helper x := x + start

uses_a_cycle := a
fine := [\x => fine_too]
fine_too := 1
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("cycle.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_cyclic_value.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn value_read_too_early_through_a_stored_function_stops_the_program() {
    let src = "k := run (\\x => late + x)\nrun f := f 1\nlate := 5 + run (\\_ => k)\nmain () := ()\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("early.milo", src);
    let mut io = BufferedIo::default();
    match run_file(&db, id, &mut io) {
        Err(RunFailure::Runtime(e)) => {
            assert_eq!(e.message, "`late` is used before it has a value");
        }
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

#[test]
fn golden_lexer_tokens() {
    let src = r#"/// Adds two numbers.
add (x: Int) (y: Int) -> Int = x + y
r := 0..=10
msg := "sum=$(add 1 2)!"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("lex.milo", src);
    let res = lex_file(&db, id);
    assert!(res.diagnostics.is_empty());
    let mut dump = String::new();
    for tok in &res.tokens {
        dump.push_str(&format!("{}:{} {:?}\n", tok.line, tok.col, tok.kind));
    }
    assert_golden("lexer_basic.golden", &dump);
}

#[test]
fn golden_ir_dump() {
    let src = r#"sum_to n acc := if n == 0 then acc else sum_to (n - 1) (acc + n)
main () := sum_to 10 0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("tail.milo", src);
    let out = compile_file(&db, id);
    assert!(out.diagnostics.is_empty());
    assert_golden("ir_tail_call.golden", &out.program.unwrap().dump());
}

#[test]
fn golden_diagnostic_render() {
    let src = "use foo.bar except { f }\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("bad_use.milo", src);
    let out = compile_file(&db, id);
    assert!(!out.diagnostics.is_empty());
    let rendered = render_diagnostics(&db, &out.diagnostics);
    assert_golden("diag_except_shorthand.golden", &rendered);
}

#[test]
fn fizzbuzz_runs_1_to_100_exact() {
    let path = repo_root().join("examples/fizzbuzz.milo");
    let src = fs::read_to_string(&path).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("examples/fizzbuzz.milo", src);

    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).expect("fizzbuzz should run cleanly");
    assert_eq!(out.value, Value::Unit);

    let mut expected = String::new();
    for i in 1..=100 {
        match (i % 3 == 0, i % 5 == 0) {
            (true, true) => expected.push_str("FizzBuzz\n"),
            (true, false) => expected.push_str("Fizz\n"),
            (false, true) => expected.push_str("Buzz\n"),
            (false, false) => expected.push_str(&format!("{i}\n")),
        }
    }
    assert_eq!(io.out, expected);
}

#[test]
fn vm_test_stack_machine_runs_and_passes() {
    let path = repo_root().join("examples/vm_test.milo");
    let src = fs::read_to_string(&path).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("examples/vm_test.milo", src);

    let report = test_file(&db, id);
    assert!(
        report.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        render_diagnostics(&db, &report.diagnostics)
    );
    assert_eq!(report.results.len(), 1);
    assert!(report.results[0].passed, "{:?}", report.results[0]);

    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).expect("vm_test should run cleanly");
    assert_eq!(out.value, Value::Unit);
    assert_eq!(io.out, "3\n");
}

#[test]
fn m2_patterns_showcase_tests_and_run() {
    let path = repo_root().join("examples/m2_patterns.milo");
    let src = fs::read_to_string(&path).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("examples/m2_patterns.milo", src);

    let report = test_file(&db, id);
    assert!(
        report.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        render_diagnostics(&db, &report.diagnostics)
    );
    assert_eq!(report.results.len(), 26);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }

    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).expect("m2_patterns should run cleanly");
    assert_eq!(out.value, Value::Unit);
    assert_eq!(
        io.out,
        "ast = 14, areas = [2.0, 6.0, 10.0]\nclassified = [\"zero\", \"digit\", \"two-digit\", \"negative(-3)\", \"big(100)\"]\ntick 1\ntick 2\ntick 3\n"
    );
}

#[test]
fn multi_clause_tail_call_is_constant_stack() {
    let src = r#"
count_down 0 acc := acc
count_down n acc := count_down (n - 1) (acc + 1)

main () := count_down 200_000 0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("mc_tail.milo", src);
    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).unwrap();
    assert_eq!(out.value, Value::Int(200_000));
    assert_eq!(
        out.max_frame_depth, 1,
        "expected constant stack depth of 1 frame, got {}",
        out.max_frame_depth
    );
}

#[test]
fn m2_diagnostics_cover_ctors_or_patterns_and_is_binders() {
    // 1. Duplicate constructor
    let mut db = InMemoryDb::new();
    let id1 = db.add_file("dup_ctor.milo", "A ::= Foo Int\nB ::= Foo String String\n");
    let out1 = compile_file(&db, id1);
    assert!(
        out1.diagnostics.iter().any(|d| d.code == "$duplicateConstructor"),
        "expected $duplicateConstructor, got {:?}",
        out1.diagnostics
    );

    // 2. Or-pattern binding mismatch
    let id2 = db.add_file(
        "or_pat.milo",
        "f x := case x of | Some a | None => a\n",
    );
    let out2 = compile_file(&db, id2);
    assert!(
        out2.diagnostics.iter().any(|d| d.code == "$orPatternBindings"),
        "expected $orPatternBindings, got {:?}",
        out2.diagnostics
    );

    // 3. Binder in `is` outside `if`
    let id3 = db.add_file("is_binder.milo", "bad x := x is Some v\n");
    let out3 = compile_file(&db, id3);
    assert!(
        out3.diagnostics.iter().any(|d| d.code == "$isBinderOutsideIf"),
        "expected $isBinderOutsideIf, got {:?}",
        out3.diagnostics
    );

    // 4. Constructor arity mismatch
    let id4 = db.add_file("arity.milo", "Pair Int Int\nbad := Pair 1\n");
    let out4 = compile_file(&db, id4);
    assert!(
        out4.diagnostics.iter().any(|d| d.code == "$arityMismatch"),
        "expected $arityMismatch, got {:?}",
        out4.diagnostics
    );
}

#[test]
fn golden_ir_m2_patterns() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

area s := case s of
    | Circle r => 3.14 * r * r
    | Rect w h => w * h

recover x := x with Err _ => 0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("m2_ir.milo", src);
    let out = compile_file(&db, id);
    assert!(out.diagnostics.is_empty());
    assert_golden("ir_m2_patterns.golden", &out.program.unwrap().dump());
}

#[test]
fn golden_diag_unbound_ctor_typo() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

area s := case s of
    | Circel r => 3.14 * r * r
    | Rect w h => w * h
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("shapes.milo", src);
    let out = compile_file(&db, id);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "$unboundConstructor");
    let rendered = render_diagnostics(&db, &out.diagnostics);
    assert_golden("diag_unbound_ctor_typo.golden", &rendered);
}

#[test]
fn golden_diag_ctor_arity_and_leading_dot() {
    let src = r#"Pair Int Int

bad := Pair 1
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("pair.milo", src);
    let out = compile_file(&db, id);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "$arityMismatch");
    let rendered = render_diagnostics(&db, &out.diagnostics);
    assert_golden("diag_ctor_arity.golden", &rendered);

    let dot_src = r#"Shape ::= Circle Float

area s := case s of
    | .Circle r => r
"#;
    let id2 = db.add_file("dot.milo", dot_src);
    let out2 = compile_file(&db, id2);
    assert_eq!(out2.diagnostics.len(), 1);
    assert_eq!(out2.diagnostics[0].code, "$syntaxError");
    let rendered2 = render_diagnostics(&db, &out2.diagnostics);
    assert_golden("diag_leading_dot.golden", &rendered2);
}

#[test]
fn plain_type_patterns_match_like_typed_wildcards() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

describe x := case x of
    | Int => "int"
    | (f: Float) => "float $(f)"
    | Shape => "shape"
    | Some String => "some string"
    | Some _ => "some other"
    | _ => "other"

main () := (
    println (describe 1);
    println (describe 2.5);
    println (describe (Rect 1.0 2.0));
    println (describe (Some "a"));
    println (describe (Some 1));
    println (describe "s")
)
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("types.milo", src);
    let mut io = BufferedIo::default();
    run_file(&db, id, &mut io).expect("plain type patterns should run");
    assert_eq!(
        io.out,
        "int\nfloat 2.5\nshape\nsome string\nsome other\nother\n"
    );
}

#[test]
fn golden_diag_bare_constructor_pattern_suggests_payload() {
    let src = r#"label x := case x of
    | Some => "some"
    | _ => "none"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("label.milo", src);
    let out = compile_file(&db, id);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "$arityMismatch");
    let rendered = render_diagnostics(&db, &out.diagnostics);
    assert_golden("diag_bare_ctor_pattern.golden", &rendered);
}

fn results_by_name(report: &milo_driver::TestReport) -> Vec<(String, bool)> {
    report
        .results
        .iter()
        .map(|r| (r.name.clone(), r.passed))
        .collect()
}

#[test]
fn warnings_do_not_block_run_or_test() {
    let src = r#"Shape ::= Circle Float | Square Float deriving Showable

describe x := case x of
    | Shape as s => "shape $(s)"
    | _ => "other"

@expect = "shape Circle 1.0"
d := describe (Circle 1.0)

main () := println (describe (Square 2.0))
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("warn.milo", src);

    let compiled = compile_file(&db, id);
    assert!(compiled.program.is_some(), "a warning must not block compilation");
    assert_eq!(compiled.diagnostics.len(), 1);
    assert_eq!(compiled.diagnostics[0].code, "$asTypeTest");
    assert_eq!(compiled.diagnostics[0].severity, milo_syntax::Severity::Warning);

    let report = test_file(&db, id);
    assert!(report.all_passed(), "{:?}", report.results);
    assert_eq!(report.diagnostics.len(), 1);

    let mut io = BufferedIo::default();
    let out = run_file(&db, id, &mut io).expect("warnings must not block `run`");
    assert_eq!(out.warnings.len(), 1);
    assert_eq!(io.out, "shape Square 2.0\n");
}

#[test]
fn golden_diag_as_type_test_lint() {
    let src = r#"Shape ::= Circle Float | Square Float

area x := case x of
    | Shape as s => 1.0
    | List Any as xs => 2.0
    | Some y as whole => 3.0
    | _ => 0.0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("as_type.milo", src);
    let out = compile_file(&db, id);
    // `Some y as whole` names a destructured value: that is what `as` is for.
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["$asTypeTest", "$asTypeTest"]);
    assert_eq!(out.diagnostics[0].suggestions[0].replacement, "(s: Shape)");
    assert_eq!(out.diagnostics[1].suggestions[0].replacement, "(xs: List Any)");
    assert_golden(
        "diag_as_type_test.golden",
        &render_diagnostics(&db, &out.diagnostics),
    );
}

#[test]
fn lint_levels_on_declarations_and_modules() {
    let src = r#"@module.lints.as_type_test = $deny
Shape ::= Circle Float | Square Float

@lints.as_type_test = $allow
quiet x := case x of
    | Shape as s => s
    | _ => Circle 0.0

loud x := case x of
    | Shape as s => s
    | _ => Circle 0.0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("levels.milo", src);
    let out = compile_file(&db, id);
    // `quiet` allows it; `loud` inherits the module's `$deny`, which makes it an error.
    assert_eq!(out.diagnostics.len(), 1, "{}", render_diagnostics(&db, &out.diagnostics));
    assert_eq!(out.diagnostics[0].code, "$asTypeTest");
    assert_eq!(out.diagnostics[0].severity, milo_syntax::Severity::Error);
    assert!(out.program.is_none());
}

#[test]
fn golden_diag_unknown_lint_and_level() {
    let src = r#"@lints.as_type_tset = $allow
@lints.shadowing = $nope
f x := x
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("lints.milo", src);
    let out = compile_file(&db, id);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["$unknownLint", "$invalidLintLevel"]);
    assert_golden(
        "diag_unknown_lint.golden",
        &render_diagnostics(&db, &out.diagnostics),
    );
}

#[test]
fn expect_error_checks_the_code_in_isolation() {
    let src = r#"Shape ::= Circle Float | Square Float

@expect_error = $unboundName
uses_missing := missing_value + 1

@expect_error = $arityMismatch
wrong_arity := Circle 1.0 2.0

@expect_error = $arityMismatch
compiles_fine := 1 + 2

@expect_error = $unboundConstructor
wrong_code := missing_value

/// Every clause of a multi-clause function belongs to the binding.
@expect_error = $unboundName
clauses 0 := 1
clauses n := n + nope

@expect_error = $asTypeTest
@lints.as_type_test = $deny
strict x := case x of
    | Shape as s => s
    | _ => Circle 0.0

@expect_error
no_code := 1

@expect = 3
fine := 1 + 2
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("expect_error.milo", src);

    // The broken bindings are excluded from the program, so it compiles and runs.
    let compiled = compile_file(&db, id);
    assert!(
        compiled.diagnostics.is_empty(),
        "{}",
        render_diagnostics(&db, &compiled.diagnostics)
    );

    let report = test_file(&db, id);
    assert_eq!(
        results_by_name(&report),
        [
            ("@expect_error uses_missing".to_string(), true),
            ("@expect_error wrong_arity".to_string(), true),
            ("@expect_error compiles_fine".to_string(), false),
            ("@expect_error wrong_code".to_string(), false),
            ("@expect_error clauses".to_string(), true),
            ("@expect_error strict".to_string(), true),
            ("@expect_error no_code".to_string(), false),
            ("@expect fine".to_string(), true),
        ]
    );
    let detail = |name: &str| {
        report
            .results
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.detail.clone())
            .unwrap()
    };
    assert_eq!(
        detail("@expect_error compiles_fine"),
        "expected the error `$arityMismatch`, but the binding compiled without errors"
    );
    assert!(detail("@expect_error wrong_code").starts_with("expected the error `$unboundConstructor`, got `$unboundName`"));
}

#[test]
fn expect_error_bindings_are_not_in_the_program() {
    let src = r#"@expect_error = $unboundName
helper := missing + 1

main () := println "$(helper)"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("excluded.milo", src);
    let out = compile_file(&db, id);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["$unboundName"], "`helper` is excluded, so `main` can't see it");
}

/// A local function can call itself from a lambda inside it.
#[test]
fn local_recursion_through_a_lambda() {
    let src = r#"apply f x := f x

nested () := (
    step := 1;
    count n := if n == 0 then 0 else apply (\k => count k) (n - 1) + step;
    deep n := if n == 0 then 0 else apply (\a => apply (\b => deep b) a) (n - 1) + step;
    (count 3, deep 4)
)

@expect = (3, 4)
both := nested ()
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert!(report.results.iter().all(|r| r.passed), "{:?}", report.results.iter().map(|r| &r.detail).collect::<Vec<_>>());
}

/// What a parameter pattern takes out of one argument must not land on the next one.
/// `(p : T)` starts like the typed definition `p: T = …`, so the parser has to look for the `=`.
#[test]
fn ascriptions_of_bracketed_literals() {
    let src = r#"
@expect = [1, 2]
list := ([1, 2] : List Int)
@expect = (1, "a")
tuple := ((1, "a") : Int * String)
@expect = 1
module_literal := ({ x := 1 } : { x: Int }).x
@expect = 3
argument := (f := \x => x + 1; f (2 : Int))
@expect = 3
definitions := (
    (a, b): Int * Int = (1, 2);
    a + b)
@expect = 4
in_a_block := (
    { c; d } := ({ c := 1; d := 3 } : { c: Int; d: Int });
    c + d)
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("ascriptions.milo", src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 6);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

#[test]
fn tuple_parameters_come_with_others() {
    let src = r#"
first (a, b) x := (a, b, x)
last x (a, (b, _)) y := (a, b, x, y)
typed ((a, b): Int * Int) (c, d) := a + b * c + d

@expect = (1, 2, 3)
one := first (1, 2) 3
@expect = (1, 2, 0, 9)
two := last 0 (1, (2, 5)) 9
@expect = 14
three := typed (4, 2) (3, 4)
@expect = [(1, 10), (2, 20)]
lambda := (each := \(a, b) k => (a, b * k); [each (1, 1) 10, each (2, 2) 10])
@test
local () := (sub (a, b) c := a - b - c; sub (9, 2) 3 == 4)
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("tuples.milo", src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 5);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

/// One more than the largest `Int` is a literal only after a unary `-`.
#[test]
fn golden_diag_smallest_int() {
    let src = r#"a := 9223372036854775808
b := 1 - 9223372036854775808
c := -(9223372036854775808)
d := 0x8000000000000000
e := -9223372036854775809
f n := case n of
    | 9_223_372_036_854_775_808 => 1
    | 0..=9223372036854775808 => 2
    | _ => 3
G :: 9223372036854775808
h := "$(9223372036854775808)"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("smallest.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_smallest_int.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn the_ends_of_int() {
    let path = repo_root().join("tests/programs/integers.milo");
    let mut db = InMemoryDb::new();
    let id = db.add_file("integers.milo", fs::read_to_string(path).unwrap());
    let report = test_file(&db, id);
    assert!(report.all_passed(), "{report:#?}");
    assert_eq!(report.results.len(), 6);

    // There is no `Int` for these.
    for expr in ["-low", "- -9223372036854775808", "low - 1", "low / -1"] {
        let mut db = InMemoryDb::new();
        let id = db.add_file("negated.milo", format!("low := -9223372036854775808\nmain () := println (show ({expr}))\n"));
        let Err(RunFailure::Runtime(e)) = run_file(&db, id, &mut BufferedIo::default()) else { panic!("`{expr}` has a value") };
        assert!(e.message.starts_with("integer overflow"), "{expr}: {e}");
    }
}
