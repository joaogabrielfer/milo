//! Modules, signatures and recursive types (M4).

use milo_driver::{compile_file, render_diagnostics, run_file, test_file, InMemoryDb};
use milo_vm::BufferedIo;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn assert_golden(rel_path: &str, actual: &str) {
    let path = repo_root().join("tests/golden").join(rel_path);
    if env::var("UPDATE_GOLDEN").is_ok() {
        fs::write(&path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing golden `{}`; run with UPDATE_GOLDEN=1", path.display()));
    assert_eq!(actual, expected, "golden mismatch in `{}` (UPDATE_GOLDEN=1 to update)", path.display());
}

fn diagnostics(name: &str, src: &str) -> String {
    let mut db = InMemoryDb::new();
    let id = db.add_file(name, src);
    render_diagnostics(&db, &compile_file(&db, id).diagnostics)
}

fn assert_program_passes(rel: &str, expected: usize) {
    let src = fs::read_to_string(repo_root().join(rel)).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file(rel, src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), expected);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

fn output(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let mut io = BufferedIo::default();
    if let Err(e) = run_file(&db, id, &mut io) {
        panic!("{e:?}\n{}", render_diagnostics(&db, &compile_file(&db, id).diagnostics));
    }
    io.out
}

#[test]
fn module_programs_check_and_run() {
    assert_program_passes("tests/programs/modules.milo", 45);
}

#[test]
fn signature_programs_check_and_run() {
    assert_program_passes("tests/programs/signatures.milo", 17);
}

#[test]
fn recursive_types_check_and_run() {
    assert_program_passes("tests/programs/recursive_types.milo", 9);
}

#[test]
fn golden_ir_modules() {
    let src = r#"point := { x := 1; y := x + 1 }
shift (p: { x: Int; y: Int }) := { ..p; x := p.x + 1 }
options (o: { port?: Int }) := { ..o; host := "h" }
parity (base: Int) := {
    even n := if n == 0 then base else odd (n - 1)
    odd n := if n == 0 then base + 1 else even (n - 1)
}
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("modules.milo", src);
    assert_golden("ir_modules.golden", &compile_file(&db, id).program.unwrap().dump());
}

#[test]
fn golden_field_diagnostics() {
    let src = r#"Point :: { x: Int; y: Int }
Opts :: { port?: Int; timeout?: Int }
connect (host: String) (o: Opts) -> String = host
origin: Point = { x = 0; y = 0 }

typo := { width := 1 }.widht
unknown_field := origin.z
of_text := "s".x
of_failure (r: Err Int | Point) := r.x
optional (o: Opts) := o.port
nested (p: { at: Point }) := p.at.z

missing: Point = { x = 1 }
missing_all: Point = {}
wrong_value: Point = { x = "s"; y = 1 }
wrong_member: { f: Int -> Int } = { f s = s <> "!" }
wrong_argument := connect "h" { port = "http" }
inner: { at: Point } = { at = { x := 1 } }
not_rigid: { same: 'A -> 'A } = { same x = x + 1 }

secret: { name: String } = { name = "a"; port := "x" }
hidden := connect "h" secret
passed_on (f: Opts -> Int) (p: Point) := f p

not_a_module := { ..5 }
two_sources := { ..{ x := 1 }; ..{ x := 2 } }
no_type m := { ..m; x := 1 }
called := origin 1
"#;
    assert_golden("diag_fields.golden", &diagnostics("fields.milo", src));
}

#[test]
fn golden_definition_operator_diagnostics() {
    let src = r#"Point :: { x: Int; y: Int }
move (p: Point) (by: { dx?: Int }) -> Point = p

inferred_top = 1
checked_top: Int := 1
declared: Int
declared := 1
local := (a = 1; a)

plain := { x = 1 }
ascribed: Point = { x := 1; y = 2 }
extra: Point = { x = 1; y = 2; name = "p" }
typo: Point = { x = 1; yy = 2 }
argument := move { x := 1; y = 2 } { dx = 1 }
option_typo := move ascribed { dz = 1 }
dx := 1
z := 1
pun := move ascribed { =dx }
extra_pun: Point = { x = 1; y = 2; =z }
result (n: Int) -> Point = { x := n; y = n }
nested: { at: Point } = { at = { x = 1; y = 2 } }
in_list: List Point = [{ x = 1; y = 2 }]
"#;
    assert_golden("diag_definition_operators.golden", &diagnostics("operators.milo", src));
}

#[test]
fn golden_member_diagnostics() {
    let src = r#"cycle := { a := b + 1; b := a }
through_functions := { start := next 1; next n := add n; add n := n + start }
twice := { a := 1; a := 2 }
split := { f 0 := 1; g := 2; f n := n }
arity := { f 0 := 1; f a b := 2 }
pun_twice := { cycle := 1; =cycle }

undefined: Int
in_block := (local: Int; 1)
in_module := { width: Int; height := 1 }
late := 1
late: Int
"#;
    assert_golden("diag_module_members.golden", &diagnostics("members.milo", src));
}

#[test]
fn golden_signature_diagnostics() {
    let src = r#"Clash :: { x: Int; y: Int } & { x: String }
clash: Clash = todo
Twice :: { x: Int; x: String }
twice: Twice = todo
not_both: Int & { x: Int } = todo

private_member: { size: Int } = {
    @private
    size = 1
}
"#;
    assert_golden("diag_signatures.golden", &diagnostics("signatures.milo", src));
}

#[test]
fn golden_recursive_type_diagnostics() {
    let src = r#"Itself :: Itself
Either :: Int | Other
Other :: Either & Number
Id T :: T
Through :: Id Through
Growing T :: { value: T; next: Growing (List T) | None }

Tree :: { value: Int; kids: List Tree }
Loose :: { value: Number; kids: List Loose }
Stream :: { head: Int; tail: () -> Stream }

narrower (t: Loose) -> Tree = t
wrong_inside: Tree = { value = 1; kids = [{ value := "s"; kids := [] }] }
missing_inside: Tree = { value = 1; kids = [{ value := 1 }] }
typo (t: Tree) := t.kid
deep (x: Any) := x is Tree
untestable (x: Any) := x is Stream
uncovered (t: Tree) := case t.kids of
    | [] => 0
called (t: Tree) := t 1
"#;
    assert_golden("diag_recursive_types.golden", &diagnostics("recursive.milo", src));
}

/// A recursive type is compared with another by assuming what is being shown, so neither the
/// number of recursive fields nor of types makes it slow.
#[test]
fn comparing_recursive_types_stays_fast() {
    let mut src = String::new();
    for name in ["A", "B"] {
        for i in 0..6 {
            let fields: Vec<String> = (0..6).map(|j| format!("f{j}: List {name}{j}")).collect();
            src += &format!("{name}{i} :: {{ n: Int; {} }}\n", fields.join("; "));
        }
    }
    src += "same (a: A0) -> B0 = a\n";
    assert_eq!(diagnostics("fast.milo", &src), "");
}

#[test]
fn modules_print_like_literals() {
    let src = r#"main () := (
    println {};
    println { x := 1; inner := { name := "a" }; list := [{ y := None }] };
    println { ..{ x := 1; y := 2 }; x := 3 }
)
"#;
    assert_eq!(output(src), "{}\n{ x = 1; inner = { name = a }; list = [{ y = None }] }\n{ x = 3; y = 2 }\n");
}

/// The recursion happens inside a module's functions, so it has to be a real tail call.
#[test]
fn members_call_each_other_in_constant_stack() {
    let src = r#"parity (offset: Int) := {
    even n := if n == offset then True else odd (n - 1)
    odd n := if n == offset then False else even (n - 1)
}
main () := (parity 0).even 1_000_001
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("tail.milo", src);
    let out = run_file(&db, id, &mut BufferedIo::default()).unwrap();
    assert_eq!(out.value.show_text(), "False");
    // `main` and the call that makes the module.
    assert_eq!(out.max_frame_depth, 2);
}

#[test]
fn members_are_evaluated_in_the_order_they_need_each_other() {
    let src = r#"m := { total := double base; double n := n * factor; base := 4; factor := 2 }
main () := println m.total
"#;
    assert_eq!(output(src), "8\n");
}
