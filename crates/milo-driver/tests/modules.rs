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
    assert_program_passes("tests/programs/recursive_types.milo", 11);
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
    let src = r#"Inner :: { name: String } deriving Showable
implicit Showable {} = derive
implicit Showable { x: Int; inner: Inner; list: List { y: None } } = derive
implicit Showable { y: None } = derive
implicit Showable { x: Int; y: Int } = derive
main () := (
    println {};
    println { x := 1; inner := { name := "a" }; list := [{ y := None }] };
    println { ..{ x := 1; y := 2 }; x := 3 }
)
"#;
    assert_eq!(output(src), "{}\n{ x = 1; inner = { name = \"a\" }; list = [{ y = None }] }\n{ x = 3; y = 2 }\n");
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
    // `main`: the call that makes the module is small enough to be a part of it.
    assert_eq!(out.max_frame_depth, 1);
}

#[test]
fn members_are_evaluated_in_the_order_they_need_each_other() {
    let src = r#"m := { total := double base; double n := n * factor; base := 4; factor := 2 }
main () := println m.total
"#;
    assert_eq!(output(src), "8\n");
}

#[test]
fn module_pattern_programs_check_and_run() {
    assert_program_passes("tests/programs/module_patterns.milo", 50);
}

#[test]
fn golden_ir_module_patterns() {
    let src = r#"connect (host: String) { port: Int = 80; user?: String; tag } := (host, port, user, tag)
retry f { times := 3 } := f times
short () := retry (\n => n)
kind v := case v of | { w: Int; h := w } => h | _ => 0
{ title; width := 80 } := { title := "t" }
{ only } := { only := 1 }
m () := { (a, b) := (1, 2); { c } := { c := b } }
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("patterns.milo", src);
    assert_golden("ir_module_patterns.golden", &compile_file(&db, id).program.unwrap().dump());
}

/// A default runs only if its field is absent and everything else in the pattern matches, and
/// it runs once.
#[test]
fn defaults_run_only_when_needed() {
    let src = r#"say x := (_ := println "default $(x)"; x)
pick { a := say 1; b := say (a + 1) } (Some n) := a + b + n
pick { a := say 10 } None := a
main () := (
    (p, q) := (say 5, say 6);
    { r := say (p + q) } := {};
    _ := println (pick {} (Some 0));
    _ := println (pick { a = 7 } (Some 0));
    _ := println (pick {} None);
    _ := println (r + r)
)
"#;
    assert_eq!(output(src), "default 5\ndefault 6\ndefault 11\ndefault 1\ndefault 2\n3\ndefault 8\n15\ndefault 10\n10\n22\n");
}

#[test]
fn a_function_with_options_loops_in_constant_stack() {
    let src = r#"count n { acc := 0 } := if n == 0 then acc else count (n - 1) { acc = acc + 1 }
main () := count 100_000
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("tail.milo", src);
    let out = run_file(&db, id, &mut BufferedIo::default()).unwrap();
    assert_eq!(out.value.show_text(), "100000");
    assert!(out.max_frame_depth <= 2, "{}", out.max_frame_depth);
}

/// Names and duplicates: what is reported before types are known.
#[test]
fn golden_module_pattern_name_diagnostics() {
    let src = r#"both { port?: Int = 80 } := port
twice { a; a: Int } := a
@expect = 3
(q, w) := (1, 2)
q := 3
{ z } := z
(k, l) := (l, 1)
is_test p := p is { x }
n: Int
(n, _) := (1, 2)
unbound { a := b; b := 1 } := a
m := { (x, y) := (1, 2); y := 3 }
cycle := { (x, y) := (1, z); z := y }
"#;
    assert_golden("diag_module_pattern_names.golden", &diagnostics("names.milo", src));
}

#[test]
fn golden_module_pattern_syntax_diagnostics() {
    assert_golden("diag_module_pattern_syntax.golden", &diagnostics("syntax.milo", "f { a, b } := a\ng { (a, b) } := a\n"));
}

#[test]
fn golden_default_diagnostics() {
    let src = r#"f1 { port: Int := 80 } := port
f2 { port = 80 } := port
f3 { port: Int = "x" } := port
f4 { x: 'T = 0 } := x
f5 (y: 'T) { x: 'T = y } := x
f6 { x: Option 'T = Some 1 } := x
f7 { verbose := False } := verbose
loud := f7 { verbose = True }
f8 { mode := $fast } := mode
slow := f8 { mode = $slow }
f9 { at: { x: Int } = { x := 1 } } := at.x
"#;
    assert_golden("diag_defaults.golden", &diagnostics("defaults.milo", src));
}

#[test]
fn golden_omitted_option_diagnostics() {
    let src = r#"connect (host: String) { port: Int = 80 } := host
apply f := f "x"
passed := apply connect
wrapped := apply (connect _)
unknown f := f "x"
required a { from := 0; to } := to
missing := required 1
alone { x := 1 } := x
unit := alone ()
two a b { x := 1 } := a
few := two 1
"#;
    assert_golden("diag_omitted_options.golden", &diagnostics("options.milo", src));
}

#[test]
fn golden_module_pattern_diagnostics() {
    let src = r#"page := { title := "a" }
opts: { port?: Int }
opts = {}
config: { name: String }
config = { name = "a"; port := "x" }
{ titel } := page
t1 () := ({ title := "b" } := page; title)
t2 () := ({ title: String = "b" } := page; title)
t3 () := ({ title?: String } := page; title)
t4 (o: { port: Int }) := case o of | { port := 1 } => port
t5 () := ({ port } := opts; port)
t6 () := ({ port: Int } := opts; port)
t7 () := case opts of | { port } => port
t8 () := ({ title: Int } := page; title)
t9 () := ({ name; port: Int = 1 } := config; port)
t10 () := ({ w := 80 } := { w := "a" }; w)
t11 (v: { w: String } | Int) := case v of | { w := 80 } => w | _ => 2
t12 () := ({ x } := 5; x)
t13 () := ((a, { b }) := (1, { c := 2 }); b)
t14 () := case page of | { title } => title | { x } => x
t15: { a: Int } -> Int
t15 { b } = b
t16: { a?: Int } -> Int
t16 { a } = a
t17 (f: { xs: List Int | List String }) := case f of | { xs: List Int } => 1 | _ => 2
"#;
    assert_golden("diag_module_patterns.golden", &diagnostics("patterns.milo", src));
}

/// `{ x } | { y }` doesn't test what `x` is, so a module for the second clause must not take
/// the first one with a wrong `x`.
#[test]
fn golden_untested_field_diagnostics() {
    let src = r#"first { x } := x + 1
first { y } := y
taken_by_the_first := first { y = 1; x = "s" }
pick { a := 1; b := 2 } (Some n) := b + n
pick { a := 1 } None := a
wrong_default := pick { b = "x" } (Some 1)
hides (v: { y: Int }) := case v of | { x := 5 } => x
reads_any (v: { y: Int }) := case v of | { x } => x + 1 | { y } => y
"#;
    assert_golden("diag_untested_fields.golden", &diagnostics("untested.milo", src));
}

#[test]
fn union_field_programs_check_and_run() {
    assert_program_passes("tests/programs/union_fields.milo", 27);
}

/// Reading a field of a value that can be one of several modules.
#[test]
fn golden_union_field_diagnostics() {
    let src = r#"Q :: { sz: Int } | { size: Int; name: String }
some (q: Q) := q.size
some_or_none (q: Q | None) := q.sz
one_of_three (q: { a: Int } | { b: Int } | { c: Int }) := q.a
one_of_four (q: { a: Int } | { b: Int } | { c: Int } | { d: Int }) := q.a
two_types (q: { a: Int } | { a: String } | { b: Int }) := q.a
of_an_if b := (if b then { a := 1 } else { b := 1 }).a
inside (q: { at: { a: Int } | { b: Int } }) := q.at.a
in_a_pattern (q: { a: Int } | { b: Int }) := ({ a } := q; a)
as_a_type (q: { a: Int } | { b: Int }) := (z: { a: Int } = q; z)
get m := m.size
through_a_function (q: Q) := get q
no_test (q: { f: Int -> Int } | { b: Int }) := q.f 1
misspelled (q: { size: Int } | { size: Int; b: Int }) := q.sise
misspelled_one (q: { size: Int } | { b: Int }) := q.sise
optional (q: { x?: Int } | { x: Int }) := q.x
not_a_module (q: { a: Int } | Int) := q.a
neither (q: { a: Int } | Int) := q.b
two_functions (q: { x: Int -> Int } | { x: String -> Int }) := q.x 1
two_arities (q: { x: Int -> Int } | { x: (Int, Int) -> Int }) := q.x 1
"#;
    assert_golden("diag_union_fields.golden", &diagnostics("fields.milo", src));
}

/// Clauses over a union: the declaration says what the fields are, and `kind` tells the
/// modules apart.
#[test]
fn golden_union_clause_diagnostics() {
    let src = r#"Shape :: { kind: $circle; radius: Int } | { kind: $square; side: String } | None
no_square: Shape -> Int
no_square { kind: $circle; radius } = radius
no_square None = 0
side: Shape -> Int
side { kind: $circle; radius } = radius
side { kind: $square; side } = side
side None = 0
Sized :: { small: Int } | { size: Int }
hidden: Sized -> Int
hidden { size } = size
hidden { small } = small
none_takes_nothing: Shape -> Int
none_takes_nothing (Some 1) = 1
none_takes_nothing _ = 2
operator (v: Sized) := case v of | { size } => size + 1 | { small } => small
"#;
    assert_golden("diag_union_clauses.golden", &diagnostics("clauses.milo", src));
}

/// A field that fits one of the modules says which one was meant, so the message is about
/// that one.
#[test]
fn golden_union_module_diagnostics() {
    let src = r#"Shape :: { kind: $circle; radius: Int } | { kind: $square; side: Int }
missing: Shape = { kind = $square; radius = 1 }
wrong: Shape = { kind = $square; side = "x" }
wrong_and_more: Shape = { kind = $square; radius = 1; side = "x" }
unknown_kind: Shape = { kind = $squre; side = 1 }
no_kind: Shape = { radius = 1 }
area { kind: $circle; radius } := radius * 3
area { kind: $square; side } := side * side
inferred := area { kind = $square; radius = 1 }
"#;
    assert_golden("diag_union_modules.golden", &diagnostics("shapes.milo", src));
}

/// The parts of the memory proposal that need no linear types.
#[test]
fn memory_experiment_types_run_today() {
    assert_program_passes("experiments/memory/examples/typed_heap.milo", 5);
    assert_program_passes("experiments/memory/examples/arena_types.milo", 6);
    assert_program_passes("experiments/memory/examples/pool.milo", 3);
    assert_program_passes("experiments/memory/examples/dungeon.milo", 2);
    assert_program_passes("experiments/memory/examples/threading.milo", 3);
    assert_program_passes("experiments/memory/examples/syntax_tree.milo", 2);
}

/// The derivation proposal runs with its evidence passed by hand, so it has to keep checking.
#[test]
fn derivation_experiment_runs_by_hand() {
    assert_program_passes("experiments/derivation/examples/by_hand.milo", 7);
}

/// Checks an example of an experiment, with the files that it imports.
fn assert_experiment_passes(root: &str, library: &[&str], example: &str, expected: usize) {
    let mut db = InMemoryDb::new();
    let mut add = |file: &str| {
        let path = format!("experiments/{root}/{file}");
        let src = fs::read_to_string(repo_root().join(&path)).unwrap();
        db.add_file(&path, src)
    };
    for file in library {
        add(file);
    }
    let id = add(example);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), expected);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

/// The library part of the proposal for saved data. Only `deriving Storable` is written by hand.
#[test]
fn persistence_experiment_runs_today() {
    let library = ["std/storable.milo", "std/store.milo"];
    assert_experiment_passes("persistence", &library, "examples/notes.milo", 11);
    assert_experiment_passes("persistence", &library, "examples/surprises.milo", 3);
}

/// What an agent may do with a codebase is decided by the effects that it is given.
#[test]
fn codebase_experiment_runs_today() {
    assert_experiment_passes("codebase", &["std/code.milo"], "examples/agent.milo", 3);
}

/// Both sides are fine on their own, and what a line-based merge makes of them isn't.
#[test]
fn a_clean_merge_can_change_what_code_means() {
    assert_experiment_passes("codebase", &[], "examples/merge/theirs.milo", 1);

    let read = |name: &str| {
        fs::read_to_string(repo_root().join("experiments/codebase/examples/merge").join(name)).unwrap()
    };
    let (base, ours, theirs) = (read("base.milo"), read("ours.milo"), read("theirs.milo"));
    // `theirs` only adds lines at the end, so this is the merge that Git makes.
    let added = theirs.strip_prefix(&base).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("merged.milo", ours + added);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert!(!report.results[0].passed);
}
