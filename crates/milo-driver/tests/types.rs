//! The M3 type checker (`milo-types`), slices 3.1 to 3.4.

use milo_driver::{compile_file, infer_types, render_diagnostics, test_file, InMemoryDb};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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

fn types_of(src: &str) -> Vec<(String, String)> {
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    match infer_types(&db, id) {
        Ok(bs) => bs.into_iter().map(|b| (b.name, b.ty)).collect(),
        Err(d) => panic!("unexpected errors:\n{}", render_diagnostics(&db, &d)),
    }
}

fn type_of(src: &str, name: &str) -> String {
    types_of(src)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, t)| t)
        .unwrap_or_else(|| panic!("no binding `{name}`"))
}

fn error_codes(src: &str) -> Vec<String> {
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    compile_file(&db, id).diagnostics.into_iter().map(|d| d.code).collect()
}

fn dump(rel: &str) -> String {
    let src = fs::read_to_string(repo_root().join(rel)).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file(rel, src);
    let bindings = infer_types(&db, id).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    bindings.iter().map(|b| format!("{} : {}\n", b.name, b.ty)).collect()
}

#[test]
fn golden_types_of_examples() {
    assert_golden("types_m1_showcase.golden", &dump("examples/m1_showcase.milo"));
    assert_golden("types_m2_patterns.golden", &dump("examples/m2_patterns.milo"));
}

#[test]
fn infers_without_annotations() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

area s := case s of
    | Circle r => 3.14 * r * r
    | Rect w h => w * h

is_even n := if n == 0 then True else is_odd (n - 1)
is_odd n := if n == 0 then False else is_even (n - 1)

map xs f := case xs of
    | [] => []
    | [x, ..rest] => Cons (f x) (map rest f)

swap (a, b) := (b, a)
lengths := map ["a", "bb"] (\s => s <> "!")
"#;
    assert_eq!(type_of(src, "area"), "Shape -> Float");
    // Only `n - 1` and `n == 0` constrain `n`: any number type works.
    assert_eq!(type_of(src, "is_even"), "('A & Number) -> Bool");
    assert_eq!(type_of(src, "is_odd"), "('A & Number) -> Bool");
    assert_eq!(type_of(src, "map"), "(List 'A, 'A -> 'B) -> List 'B");
    assert_eq!(type_of(src, "swap"), "('A * 'B) -> 'B * 'A");
    assert_eq!(type_of(src, "lengths"), "List String");
}

#[test]
fn let_polymorphism_at_top_level_and_in_blocks() {
    let src = r#"id x := x
a := id 1
b := id "s"
c := (
    pair x := (x, x);
    (pair 1, pair "s")
)
"#;
    assert_eq!(type_of(src, "id"), "'A -> 'A");
    assert_eq!(type_of(src, "a"), "Int");
    assert_eq!(type_of(src, "b"), "String");
    assert_eq!(type_of(src, "c"), "(Int * Int) * (String * String)");
}

#[test]
fn annotations_and_declarations() {
    let src = r#"sub: (Int, Int) -> Int
sub x y = x - y

twice (f: Int -> Int) (x: Int) -> Int = f (f x)
port: Int = 8080
"#;
    assert_eq!(type_of(src, "sub"), "(Int, Int) -> Int");
    assert_eq!(type_of(src, "twice"), "(Int -> Int, Int) -> Int");
    assert_eq!(type_of(src, "port"), "Int");
}

#[test]
fn reports_each_kind_of_type_error() {
    let cases: &[(&str, &str)] = &[
        ("$typeMismatch", "f (x: Int) := x\ny := f \"a\""),
        ("$arityMismatch", "add x y := x + y\ny := add 1"),
        ("$typeMismatch", "y := if 1 then 2 else 3"),
        ("$typeMismatch", "y := \"a\" + 1"),
        ("$mixedOperands", "add x y := x + y\ny := add 1 2.5"),
        ("$mixedOperands", "y := 1 + 2.5"),
        ("$notAFunction", "y := 5 3"),
        ("$nonExhaustiveMatch", "f (o: Option Int) := case o of\n    | Some n => n"),
        ("$typeMismatch", "Shape ::= Circle Float\ny := Circle \"big\""),
        ("$typeMismatch", "y: Int = \"no\""),
        ("$typeMismatch", "id: 'A -> 'A\nid x = x + 1"),
        ("$typeMismatch", "y := (1, 2) <> (3, 4)"),
        ("$typeMismatch", "y := not 3"),
        ("$typeMismatch", "y := -\"a\""),
        ("$typeMismatch", "neg x := -x\ny := neg \"a\""),
    ];
    for (code, src) in cases {
        let codes = error_codes(src);
        assert_eq!(codes, [code.to_string()], "for:\n{src}");
    }
}

#[test]
fn valid_programs_have_no_type_errors() {
    for src in [
        // Untagged unions: a list may hold several types.
        "xs := [1, \"two\"]",
        // `if` without `else` is `()` on the false side.
        "f b := if b then println \"yes\"",
        // A generic function used at two types.
        "first (a, _) := a\nx := first (1, \"a\")\ny := first (\"a\", 1)",
        // Comparison on strings.
        "lt := \"a\" < \"b\"",
        // Holes, pipes and composition.
        "add x y := x + y\ninc := add 1 _\nz := 3 |> inc\nw := (inc >> inc) 1",
    ] {
        assert_eq!(error_codes(src), Vec::<String>::new(), "for:\n{src}");
    }
}

#[test]
fn golden_type_diagnostics() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

area s := case s of
    | Circle r => 3.14 * r * r
    | Rect w h => w * h

add x y := x + y

bad_arg := area 5
bad_arity := add 1
mixed := add 1 2.5
not_bool := if 1 then "a" else "b"
str_plus := "a" + 1
missing_branch (o: Option Int) := case o of
    | Some n => n

id_check: 'A -> 'A
id_check x = x + 1
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("types.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_types.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn expect_error_sees_type_errors() {
    let src = r#"@expect_error = $typeMismatch
bad := 1 + "a"

@expect_error = $arityMismatch
short := (\x y => x) 1

@expect = 3
fine := 1 + 2
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let report = test_file(&db, id);
    for r in &report.results {
        assert!(r.passed, "{}: {:?}", r.name, r.detail);
    }
    assert_eq!(report.results.len(), 3);
}

/// Check the types of the named bindings.
fn assert_types(src: &str, expected: &[(&str, &str)]) {
    let types = types_of(src);
    for (name, ty) in expected {
        let found = types.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no binding `{name}`"));
        assert_eq!(&found.1, ty, "type of `{name}`");
    }
}

#[test]
fn with_and_is_narrow() {
    let src = r#"Shape ::= Circle Float | Rect Float Float

zero x := x with None => 0
rec r := r with
    | Err $notFound => 0
    | Err $denied => -1
part (r: Fallible Int ($notFound | $denied)) := r with Err $notFound => 0
clean (r: Fallible Int ($notFound | $denied)) := r with
    | Err $notFound => 0
    | Err $denied => -1

label (x: Nullable Int) := if x is Int then "$(x + 1)" else x
notnull (x: Nullable Int) := if not (x is Int) then x else x + 1
gen x := if x is Int then x + 1 else x
swp (x: Shape | Int) := if x is Shape then 1.0 else x

rest (o: Option Int | String) := case o of
    | Some n => "n"
    | other => other
"#;
    assert_types(
        src,
        &[
            ("zero", "'A -> ('A \\ None) | Int"),
            ("rec", "'A -> ('A \\ (Err $notFound | Err $denied)) | Int"),
            ("part", "(Int | Err ($notFound | $denied)) -> Int | Err $denied"),
            ("clean", "(Int | Err ($notFound | $denied)) -> Int"),
            ("label", "(Int | None) -> String | None"),
            ("notnull", "(Int | None) -> Int | None"),
            ("gen", "'A -> ('A \\ Int) | Int"),
            ("swp", "(Shape | Int) -> Float | Int"),
            ("rest", "(Option Int | String) -> String | None"),
        ],
    );
}

#[test]
fn error_operators_have_types() {
    let src = r#"map_err (x: 'T | Err 'E) (f: 'E -> 'F) -> 'T | Err 'F =
    x with Err e => Err (f e)
me (r: Fallible Int String) := map_err r (\s => s <> "!")

safe_div a b := if b == 0 then Err $divByZero else a / b
handled := ((safe_div 1 2) with Err $divByZero => 0) + 1

forced (o: Option Int) := (o !!) + 1
default (o: Option Int) := o ?? "none"
returned (o: Result Int String) := o ?
from_generic a b := safe_div a b ?
in_operator a b := (safe_div a b ?) / 2
declared (x: Fallible Int $bad) -> Fallible Int $bad = (x ?) + 1
"#;
    assert_types(
        src,
        &[
            ("map_err", "('A | Err 'B, 'B -> 'C) -> 'A | Err 'C"),
            ("me", "(Int | Err String) -> Int | Err String"),
            ("safe_div", "('A & Number, 'A & Number) -> 'A | Err $divByZero"),
            ("handled", "Int"),
            ("forced", "Option Int -> Int"),
            ("default", "Option Int -> Int | String"),
            ("returned", "(Ok Int | Err String) -> Int | Err String"),
            // The failure isn't a number, so `'A & Number` must not hide it.
            ("from_generic", "('A & Number, 'A & Number) -> 'A | Err $divByZero"),
            ("in_operator", "('A & Number, 'A & Number) -> 'A | Int | Err $divByZero"),
            ("declared", "(Int | Err $bad) -> Int | Err $bad"),
        ],
    );
}

#[test]
fn differences_in_annotations() {
    let src = r#"diff (x: Any \ Int) := x
inter (x: 'T & Number) -> 'T & Number = x
three := inter 3
"#;
    assert_types(
        src,
        &[("diff", "(Any \\ Int) -> Any \\ Int"), ("inter", "('A & Number) -> 'A & Number"), ("three", "Int")],
    );
}

#[test]
fn values_of_unbounded_types_terminate() {
    let src = r#"grow x := Some (grow x)
nat n := if n == 0 then None else Some (nat (n - 1))
"#;
    assert_types(src, &[("grow", "Any -> Some (Some …)"), ("nat", "('A & Number) -> Option (Option …)")]);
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

/// Programs that need narrowing to type-check, run to be sure the types tell the truth.
#[test]
fn narrowed_programs_check_and_run() {
    assert_program_passes("tests/programs/narrowing.milo", 16);
}

/// Matches that are complete, and type tests whose answer depends on payloads.
#[test]
fn covered_programs_check_and_run() {
    assert_program_passes("tests/programs/coverage.milo", 20);
}

/// What fails depends on the static type, and `Err` leaves a block at a loose statement.
#[test]
fn failing_programs_check_and_run() {
    assert_program_passes("tests/programs/failures.milo", 16);
}

#[test]
fn golden_narrowing_diagnostics() {
    let src = r#"unhandled (x: Nullable Int) := x + 1
wrong_side (x: Nullable Int) := if x is Int then "a" else x + 1
undeclared (x: Fallible Int String) -> Int = (x ?) + 1
wrong_with (x: Fallible Int String) -> Int = x with Err _ => "none"
wrong_default (x: Option Int) := (x ?? "a") + 1
loop_over_int := for x in 5 => println x
element := for x in ["a"] => println "$(x + 1)"
not_int (x: Any \ Int) := x
is_int := not_int 3
payload (o: Option String) := case o of
    | Some n => n + 1
    | None => 0
one_left (x: Fallible Int ($a | $b)) := (x with Err $a => 0) + 1
rest (x: Int | String | Float) := case x of
    | (n: Int) => n
    | other => other <> "!"
nested (o: Option (Option Int)) := case o of
    | None => 0
    | Some (Some n) => n
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("narrowing.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_narrowing.golden", &render_diagnostics(&db, &out.diagnostics));
}

/// What each match is told, with one definition per case.
#[test]
fn golden_coverage_diagnostics() {
    let src = r#"Shape ::= Circle Float | Rect Float Float | Tri Float
Color ::= Red | Green | Blue
two (s: Shape) := case s of
    | Circle _ => 1
literals n := case n of
    | 0 => "a"
    | 1..=9 => "b"
strings s := case s of
    | "a" => 1
any_value (x: Any) := case x of
    | Int => 1
nested (o: Option Int) := case o of
    | Some 1 => 1
    | None => 2
pair a b := case (a, b) of
    | (Red, _) => 1
    | (_, Red) => 2
    | (Green, Green) => 3
xor True True := False
xor False False := False
lists xs := case xs of
    | [] => 0
    | [x] => 1
guarded n := case n of
    | x if x > 0 => 1
    | 0 => 2
head_of (Some x) := x
taken n := case n of
    | 0..=9 => "digit"
    | 3 => "three"
    | _ => "big"
all_taken (o: Option Int) := case o of
    | Some _ => 2
    | None => 3
    | _ => 4
typo (x: Fallible Int ($timeout | $offline)) := x with
    | Err $timout => 0
    | Err $offline => 1
always (x: Int) := x is Int
never (x: Int) := x is String
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("coverage.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_coverage.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn golden_type_test_diagnostics() {
    let src = r#"Tree T ::= Leaf | Node (Tree T) T (Tree T)
Wrap T ::= Wrap (List T)
Handler T ::= Handler (T -> Int)
elements (x: Any) := x is List Int
mixed (x: List (Int | String)) := x is List Int
in_case (x: Any) := case x of
    | (t: Tree Int) => 1
    | _ => 0
through (x: Any) := x is Wrap Int
excluded (x: Any) := x is Any \ List Int
function (x: Any) := x is (Int -> Int)
hidden (x: Any) := x is Handler Int
variable (x: Any) := x is 'T
"#
    .replace("\\\\", "\\");
    let mut db = InMemoryDb::new();
    let id = db.add_file("type_tests.milo", src);
    let out = compile_file(&db, id);
    assert_golden("diag_type_tests.golden", &render_diagnostics(&db, &out.diagnostics));
}

#[test]
fn matches_that_cover_everything_are_accepted() {
    let ok = [
        "f o := case o of\n    | None => 0\n    | Some n => n\n",
        "f (x: List Int | String) := if x is List Int then 1 else 2\n",
        "f (x: Any) := if x is Option Int then 1 else 2\n",
        "f (x: Bool) := case x of\n    | True => 1\n    | False => 0\n",
        "f (x: $on | $off) := case x of\n    | $on => 1\n    | $off => 0\n",
        "f (x: Int | String) := case x of\n    | Int => 1\n    | s => 0\n",
        "a := (\\(Some x) => x) (Some 1)\n",
        "f (g: Int -> Int) 0 := 0\nf (g: Int -> Int) n := g n\n",
    ];
    for src in ok {
        assert_eq!(error_codes(src), Vec::<String>::new(), "in:\n{src}");
    }
}

/// Splitting a tuple by its columns must not multiply the pieces.
#[test]
fn wide_matches_stay_small() {
    let n = 12;
    let names: Vec<String> = (0..n).map(|i| format!("b{i}")).collect();
    let mut src = format!("f {} := case ({}) of\n", names.join(" "), names.join(", "));
    for i in 0..n {
        let row: Vec<&str> = (0..n).map(|j| if i == j { "True" } else { "_" }).collect();
        src += &format!("    | ({}) => {i}\n", row.join(", "));
    }
    assert_eq!(error_codes(&src), ["$nonExhaustiveMatch"]);
    src += &format!("    | ({}) => {n}\n", vec!["False"; n].join(", "));
    assert_eq!(error_codes(&src), Vec::<String>::new());
}

#[test]
fn golden_failure_diagnostics() {
    let src = r#"write (n: Int) -> Status $full = if n > 2 then Err $full else ()
dropped () := (
    1 + 1;
    None;
    write 3;
    _ := 5;
    ()
)
dropped_in_loop () := for x in [1] => x + 1
no_failure (x: Int) := x ?
no_default (x: Option Int) := (x ?? 0) ?? 1
@lints.unused_value = $deny
denied () := (
    1;
    2
)
@lints.useless_try = $allow
allowed (x: Int) := x !!
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("lints.milo", src);
    let warnings = compile_file(&db, id);
    let src = r#"write (n: Int) -> Status $full = if n > 2 then Err $full else ()
undeclared (n: Int) -> Int = (
    write n;
    n
)
late n := if n == 0 then Some 1 else late (n - 1) ?
any_success (x: Fallible Any $e) := x
nested (x: Fallible (Fallible Int $a) $b) := x
Parsed T :: Fallible T $badInput
through_alias (x: Parsed Any) := x
wrap: 'A -> Fallible 'A 'E
wrap x = x
wrapped := wrap (Err 1)
"#;
    let id = db.add_file("failures.milo", src);
    let errors = compile_file(&db, id);
    let text = render_diagnostics(&db, &warnings.diagnostics) + "\n" + &render_diagnostics(&db, &errors.diagnostics);
    assert_golden("diag_failures.golden", &text);
}

#[test]
fn failures_have_types() {
    let src = r#"write (n: Int) -> Status $full = if n > 2 then Err $full else ()
save n := (write n; "saved")
fill ns := for n in ns => write n
find k := if k then 1 else None
after k := (n := find k ?; n + 1)
stop n := (Err $stop; n)
call f := (f (); 1)
result (x: Result Int $e) := x ?? 0
option (x: Fallible (Option Int) $e) := x ?
"#;
    assert_types(
        src,
        &[
            ("save", "Int -> String | Err $full"),
            ("fill", "Any -> () | Err $full"),
            ("after", "Bool -> Int | None"),
            ("stop", "Any -> Err $stop"),
            ("call", "(() -> Any) -> Int"),
            ("result", "(Ok Int | Err $e) -> Int"),
            ("option", "(Option Int | Err $e) -> Option Int | Err $e"),
        ],
    );
}

#[test]
fn main_result_sets_the_exit_status() {
    let status = |body: &str| {
        let mut db = InMemoryDb::new();
        let id = db.add_file("t.milo", format!("NotFound ::= NotFound String\nmain () := {body}\n"));
        let mut io = milo_vm::BufferedIo::default();
        milo_driver::exit_status(&milo_driver::run_file(&db, id, &mut io).expect("runs").value)
    };
    assert_eq!(status("()"), (0, None));
    assert_eq!(status("True"), (0, None));
    assert_eq!(status("False"), (1, None));
    assert_eq!(status("Err ()"), (1, Some("error".into())));
    assert_eq!(status("Err $timeout"), (1, Some("error: $timeout".into())));
    assert_eq!(status("Err (NotFound \"a\")"), (1, Some("error: NotFound a".into())));
    assert_eq!(status("(Err $stop; println \"never\")"), (1, Some("error: $stop".into())));
}
