//! The M3 type checker (`milo-types`), slices 3.1 and 3.2.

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
            ("notnull", "(Int | None) -> None | Int"),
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
            ("returned", "(Ok Int | Err String) -> Err String | Int"),
            // The failure isn't a number, so `'A & Number` must not hide it.
            ("from_generic", "('A & Number, 'A & Number) -> 'A | Err $divByZero"),
            ("in_operator", "('A & Number, 'A & Number) -> 'A | Err $divByZero | Int"),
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

/// Programs that need narrowing to type-check, run to be sure the types tell the truth.
#[test]
fn narrowed_programs_check_and_run() {
    let src = fs::read_to_string(repo_root().join("tests/programs/narrowing.milo")).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file("tests/programs/narrowing.milo", src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 16);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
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
