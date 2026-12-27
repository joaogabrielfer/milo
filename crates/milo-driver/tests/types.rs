//! The M3 type checker (`milo-types`), slices 3.1 to 3.5.

use milo_driver::{all_types, compile_file, infer_types, render_diagnostics, test_file, type_at, InMemoryDb};
use milo_syntax::ast::{Def, DefLhs, ItemKind};
use milo_syntax::LineIndex;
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
    assert_eq!(type_of(src, "is_even"), "Number -> Bool");
    assert_eq!(type_of(src, "is_odd"), "Number -> Bool");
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
            ("safe_div", ".{E: Eq ('A | Int)} -> ('B & Number, 'A & 'B & Number) -> 'B | Err $divByZero"),
            ("handled", "Int"),
            ("forced", ".{P: Panics} -> Option Int -> Int"),
            ("default", "Option Int -> Int | String"),
            ("returned", "(Ok Int | Err String) -> Int | Err String"),
            // The failure isn't a number, so `'A & Number` must not hide it.
            ("from_generic", ".{E: Eq ('A | Int)} -> ('B & Number, 'A & 'B & Number) -> 'B | Err $divByZero"),
            ("in_operator", ".{E: Eq ('A | Int)} -> ('B & Number, 'A & 'B & Number) -> 'B | Int | Err $divByZero"),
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
    assert_types(src, &[("grow", "Any -> Some (Some …)"), ("nat", "Number -> Option (Option …)")]);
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
    assert_program_passes("tests/programs/coverage.milo", 34);
}

/// What fails depends on the static type, and `Err` leaves a block at a loose statement.
#[test]
fn failing_programs_check_and_run() {
    assert_program_passes("tests/programs/failures.milo", 26);
}

#[test]
fn golden_narrowing_diagnostics() {
    let src = r#"unhandled (x: Nullable Int) := x + 1
wrong_side (x: Nullable Int) := if x is Int then "a" else x + 1
undeclared (x: Fallible Int String) -> Int = (x ?) + 1
wrong_with (x: Fallible Int String) -> Int = x with Err _ => "none"
wrong_default (x: Option Int) := (x ?? "a") + 1
loop_over_int () := for x in 5 => println x
element () := for x in ["a"] => println "$(x + 1)"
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
late_loose n := (
    if n == 0 then () else late_loose (n - 1);
    if n == 1 then Err $odd else ()
)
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
            ("fill", ".{Q: Sequence 'A} -> 'A -> () | Err $full"),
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
    assert_eq!(status("Err (NotFound \"a\")"), (1, Some("error: NotFound \"a\"".into())));
    assert_eq!(status("(Err $stop; println \"never\")"), (1, Some("error: $stop".into())));
}

/// Adds `@expect_type` with the inferred type to every top-level binding of `src`.
fn with_expected_types(src: &str) -> (String, usize) {
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let types = infer_types(&db, id).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let mut out = src.to_string();
    let mut added = 0;
    let mut seen: Vec<String> = Vec::new();
    let mut lines: Vec<(usize, String)> = Vec::new();
    for item in &milo_driver::parse_file(&db, id).file.items {
        let name = match &item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } => &id.name,
            _ => continue,
        };
        if seen.contains(name) || item.attrs.iter().any(|a| a.is("expect_error") || a.is("expect_type")) {
            continue;
        }
        seen.push(name.clone());
        let Some(b) = types.iter().find(|b| b.name == *name) else { continue };
        // A private type has no name outside its module.
        if !b.ty.replace("?:", ":").contains(['?', '…']) && !b.ty.contains("Secret") {
            lines.push((item.span.start as usize, format!("@expect_type = {}\n", b.ty)));
            added += 1;
        }
    }
    for (at, line) in lines.into_iter().rev() {
        out.insert_str(at, &line);
    }
    (out, added)
}

/// A type copied from `milo dump types` or an editor is always accepted by `@expect_type`.
#[test]
fn printed_types_are_the_types() {
    let mut sources: Vec<(String, String)> = Vec::new();
    for dir in ["examples", "tests/programs"] {
        for name in ["m1_showcase", "m2_patterns", "fizzbuzz", "vm_test", "coverage", "failures", "narrowing", "generics", "modules", "signatures", "recursive_types", "module_patterns", "module_types", "sealing"] {
            let path = repo_root().join(dir).join(format!("{name}.milo"));
            if let Ok(src) = fs::read_to_string(&path) {
                sources.push((path.display().to_string(), src));
            }
        }
    }
    let mut checked = 0;
    let mut failures = Vec::new();
    for (path, src) in sources {
        let (src, added) = with_expected_types(&src);
        let mut db = InMemoryDb::new();
        let id = db.add_file(&path, src);
        let report = test_file(&db, id);
        assert!(!milo_driver::has_errors(&report.diagnostics), "{}", render_diagnostics(&db, &report.diagnostics));
        let results: Vec<_> = report.results.iter().filter(|r| r.name.starts_with("@expect_type ")).collect();
        assert!(results.len() >= added, "{path}");
        checked += added;
        failures.extend(results.iter().filter(|r| !r.passed).map(|r| format!("{path} {}: {}", r.name, r.detail.clone().unwrap_or_default())));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(checked >= 220, "only {checked} types compared");
}

/// The type at the first `needle` of `src`, as an editor would ask for it.
fn hover(src: &str, needle: &str) -> Option<String> {
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let offset = src.find(needle).unwrap_or_else(|| panic!("no `{needle}` in:\n{src}"));
    type_at(&db, id, offset as u32).map(|t| t.ty)
}

fn test_results(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let report = test_file(&db, id);
    let mut out = render_diagnostics(&db, &report.diagnostics);
    for r in report.results {
        let detail = r.detail.map(|d| format!(": {d}")).unwrap_or_default();
        out += &format!("{} {}{detail}\n", if r.passed { "PASS" } else { "FAIL" }, r.name);
    }
    out
}

#[test]
fn golden_type_table() {
    let src = r#"swap (a, b) := (b, a)
map xs f := case xs of
    | [] => []
    | [x, ..rest] => Cons (f x) (map rest f)
zero x := x with None => 0
gen x := if x is Int then x + 1 else x
add x y := x + y
half (n: Int) -> Nullable Int = if n % 2 == 0 then n / 2 else None
quarter n := half (half n ?) ?? 0
max a b := if a > b then a else b
piped := [1, 2] |> map show |> map (\s => s <> "!")
bigger := map [1, 2] (_ * 2)
Tree T ::= Leaf | Node (Tree T) T (Tree T)
sum t := case t of
    | Leaf => 0
    | Node l v r => sum l + v + sum r
outer xs := (
    first a b := (
        keep c := (c, a, xs);
        keep b
    );
    twice g v := g (g v);
    same: 'T -> 'T;
    same x = x;
    (first 1 "x", twice (_ + 1) 3, same 1)
)
loop ns := for n in ns => println "$(n)"
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("table.milo", src);
    let types = all_types(&db, id).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let index = LineIndex::new(src);
    let mut out = String::new();
    for t in types {
        let text = src[t.span.start as usize..t.span.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
        out += &format!("{} {text} : {}\n", index.line_col(t.span.start), t.ty);
    }
    assert_golden("types_table.golden", &out);
}

#[test]
fn golden_expect_type_results() {
    let src = r#"@expect_type = Int -> Int
same (x: Int) := x + 1

@expect_type = 'Item -> Err $b | 'Item | Err $a
order_and_names x := (
    if True then Err $a else ();
    if True then Err $b else ();
    x
)

@expect_type = String
different := 1

@expect_type = Int -> Int
says_more x := x

@expect_type = Any
says_much_more := 1

@expect_type = Int
says_less: Int | String = 1

@expect_type = () -> Int
unknown_part (x: Files) := x

@expect_type
no_type := 1

@expect_type = Int
Foo ::= A | B

@expect_type = Int
Alias :: Int

@expect_error = $typeMismatch
@expect_type = Int
must_fail := 1 + "a"

outer () := (
    @expect_type = Int
    local := 3;
    local
)

// Both attributes are checked, each with its own result.
@expect = 2
@expect_type = String
value_and_type := 2
"#;
    assert_golden("expect_type_results.golden", &test_results(src));
}

#[test]
fn golden_unknown_types() {
    let src = r#"Shape ::= Circle Float

typo (n: Strng) := n
in_result (n: Int) -> Fallible Int Shpe = n
far_from_all (n: Zzzzzz) := n
three_letters (n: Foo) := n

missing_argument (x: Option) := x
missing_two: Fallible -> Int
missing_two x = 1
extra_argument (x: Int String) := x
constructor_too (x: Some) := x

InAlias T :: T | Nowhere
InSum ::= Holds Nowhere
unused_alias := 1
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("unknown.milo", src);
    let mut text = render_diagnostics(&db, &compile_file(&db, id).diagnostics);
    for src in ["@expect_type = Int -> Strng\nx := show\n", "@expect_type =\nx := 1\n", "@expect_type = := 2\nx := 1\n"] {
        let id = db.add_file("attribute.milo", src);
        text += &format!("\n{}", render_diagnostics(&db, &test_file(&db, id).diagnostics));
    }
    assert_golden("diag_unknown_types.golden", &text);
}

#[test]
fn type_names_that_are_not_ready_stay_unknown() {
    // From the prelude signature, but not implemented yet.
    assert_eq!(error_codes("f (x: IoError) := x\n"), Vec::<String>::new());
    // `std` has no such module, so nothing is said about what it would have.
    assert_eq!(error_codes("use std.http { Request }\nf (x: Request) := x\n"), ["$missingField"]);
}

#[test]
fn hovering_shows_types_in_context() {
    let src = "area r := 3.14 * r * r\nx := area 2.5\nadd a b := a + b\nlist := [1] |> show\n";
    assert_eq!(hover(src, "area").as_deref(), Some("('A & Number) -> 'A | Float"));
    assert_eq!(hover(src, "* r").as_deref(), Some("'A | Float"));
    assert_eq!(hover(src, " 2.5").as_deref(), Some("Float"));
    assert_eq!(hover(src, "2.5").as_deref(), Some("Float"));
    assert_eq!(hover(src, "a b").as_deref(), Some("'A & Number"));
    // A pipe is an expression of its own, not the call it stands for.
    assert_eq!(hover(src, "|>").as_deref(), Some("String"));
}

#[test]
fn hovering_works_next_to_type_errors() {
    let src = "bad := 1 + \"a\"\ngood := [1, 2]\n@expect_error = $typeMismatch\nexpected (n: Int) := n + \"b\"\n";
    assert_eq!(hover(src, "good").as_deref(), Some("List Int"));
    assert_eq!(hover(src, "n: Int").as_deref(), Some("Int"));
    assert_eq!(hover(src, "\"b\"").as_deref(), Some("String"));
}

#[test]
fn hovering_finds_nothing_outside_expressions() {
    assert_eq!(hover("// note\nx := 1\n", "note"), None);
    assert_eq!(hover("x := missing\ny := 1\n", "y"), None, "names must resolve first");
    assert_eq!(hover("x := (1\ny := 1\n", "y"), None, "the file must parse");
}

#[test]
fn all_types_needs_a_program_without_errors() {
    for src in ["x := (1\n", "x := missing\n", "x := 1 + \"a\"\n"] {
        let mut db = InMemoryDb::new();
        let id = db.add_file("t.milo", src);
        assert!(all_types(&db, id).is_err(), "{src}");
    }
}

#[test]
fn locals_can_be_declared_in_a_block() {
    let block = |body: &str| format!("f () := (\n    id: 'T -> 'T;\n    id x = {body};\n    (id 1, id \"a\")\n)\n");
    assert_eq!(type_of(&block("x"), "f"), "() -> Int * String");
    assert_eq!(error_codes(&block("x + 1")), ["$typeMismatch"]);
}

/// What `reference/04-types.md` calls surprising, one line each.
#[test]
fn surprising_types_are_deliberate() {
    let src = r#"or_zero x := x ?? 0
declared (x: Nullable Int) := x ?? 0
nothing := or_zero None
nested (x: Fallible (Option Int) $e) := x ?? None
greet () := println "hi"
each ns := for n in ns => println "$(n)"
state := $idle
"#;
    assert_types(
        src,
        &[
            ("or_zero", "('A | Err Any) -> 'A | Int"),
            ("declared", "(Int | None) -> Int"),
            ("nothing", "Int | None"),
            ("nested", "(Option Int | Err $e) -> Option Int"),
            ("greet", ".{W: Writes $out} -> () -> () | Err IoError"),
            ("state", "$idle"),
        ],
    );
}

#[test]
fn generic_programs_have_the_expected_types() {
    assert_program_passes("tests/programs/generics.milo", 27);
}

/// A machine whose state goes through `branches` helpers and back into the loop, without a single
/// annotation. Every helper adds paths between the same few type variables.
fn machine(branches: usize, more: &str) -> String {
    let calls = ["two state (\\a b => a + b)", "dup state", "swap state", "drop state", "push state 1", "store state"];
    let rows: String = (0..branches).map(|i| format!("    | {i} => {}\n", calls[i % calls.len()])).collect();
    format!(
        r#"State ::= State Int (List Int)

two (State a [y, x, ..s]) f := State a [f x y, ..s]
two state _ := state
dup (State a [x, ..s]) := State a [x, x, ..s]
dup state := state
swap (State a [x, y, ..s]) := State a [y, x, ..s]
swap state := state
drop (State a [_, ..s]) := State a s
drop state := state
push (State a s) n := State a [n, ..s]
store (State a [x, ..s]) := State x s
store state := state

step op state := case op of
{rows}    | _ => state

run n state := if n == 0 then state else run (n - 1) (step n state)
{more}"#
    )
}

/// Checking used to follow every path between the variables, which took all the memory there is
/// with a dozen branches. With ten, it took minutes in a debug build.
#[test]
fn a_loop_through_many_helpers_is_checked_quickly() {
    let start = std::time::Instant::now();
    let types = types_of(&machine(10, ""));
    assert_eq!(types.last().map(|(n, _)| n.as_str()), Some("run"));
    let src = machine(40, "@expect = State 1 [1, 1]\nran := run 1 (State 1 [1])\n");
    let mut db = InMemoryDb::new();
    let id = db.add_file("machine.milo", src);
    let report = test_file(&db, id);
    assert!(report.all_passed(), "{:?}\n{}", report.results, render_diagnostics(&db, &report.diagnostics));
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}

/// The checker gave up on a match whose type took too many steps to find, and said nothing.
#[test]
fn a_missing_branch_is_found_in_such_a_loop() {
    let src = machine(13, "top n := case run n (State 0 []) of\n    | State _ [x, .._] => x\n");
    assert_eq!(error_codes(&src), ["$nonExhaustiveMatch"]);
}

// ---- Compact types ----------------------------------------------------------------------------

/// A chain of functions that each use the one before twice. `{i}` is the number of a function and
/// `{p}` the one before it.
fn chain(first: &str, next: &str, n: usize) -> String {
    let line = |i: usize| next.replace("{i}", &i.to_string()).replace("{p}", &(i - 1).to_string());
    std::iter::once(first.to_string()).chain((1..=n).map(line)).collect::<Vec<_>>().join("\n") + "\n"
}

/// Each use of a function used to copy the types of everything below it: 14 of these took 14 s in
/// a release build, and each one more took five times as long.
#[test]
fn types_stay_small_along_a_chain_of_calls() {
    let start = std::time::Instant::now();
    let shapes = [
        ("f0 n := n * 2", "f{i} n := f{p} n + f{p} (n - 1)", "('A & Number) -> 'A | Int"),
        ("f0 g x := g x", "f{i} g x := f{p} (\\y => f{p} g y) x", "('A -> 'B, 'A) -> 'B"),
        ("f0 xs := xs", "f{i} xs := case f{p} xs of\n    | [] => []\n    | [x, ..r] => [x, ..f{p} r]", ""),
        ("f0 a b := a <> b", "f{i} a b := f{p} (f{p} a b) (f{p} b a)", "('A & (String | List Any), 'A & (String | List Any)) -> 'A"),
        ("f0 x := if x == 0 then Err $zero else x", "f{i} x := (\n    y := f{p} x ?;\n    f{p} y ?\n)", ""),
        ("f0 x := x", "f{i} x := (\n    go n := if n == 0 then f{p} x else go (n - 1);\n    go 3\n)", "'A -> 'A"),
    ];
    for (first, next, expected) in shapes {
        let src = chain(first, next, 40);
        assert_eq!(error_codes(&src), Vec::<String>::new(), "{src}");
        if !expected.is_empty() {
            let types = types_of(&src);
            assert_eq!(types.last().map(|(_, t)| t.as_str()), Some(expected), "{next}");
        }
    }
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}

/// The type of `f{i}` has twice the parts of the one before, but both halves are the same type.
/// Walking through both took 12 s with 28 of these, and then twice as long for each one more.
#[test]
fn a_type_that_repeats_itself_is_checked_quickly() {
    let start = std::time::Instant::now();
    let src = chain("f0 x := x + 1", "f{i} p := (\n    (a, b) := p;\n    f{p} a + f{p} b\n)", 60);
    assert_eq!(error_codes(&src), Vec::<String>::new());
    // What is shown of it ends somewhere.
    let types = types_of(&src);
    let (_, last) = types.last().unwrap();
    assert!(last.len() < 10_000 && last.contains('…'), "{last}");
    assert_eq!(types[2].1, "((('A & Number) * ('A & Number)) * (('A & Number) * ('A & Number))) -> 'A | Int");
    assert_eq!(error_codes(&format!("{src}y := f60 3\n")), ["$typeMismatch"]);
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
}

/// Here every part is a different type, so there is no small way to say it.
#[test]
fn a_type_that_is_too_large_is_an_error() {
    // Types this deep need more than the 2 MB of a test's thread in a debug build. `milo` has more.
    std::thread::Builder::new().stack_size(1 << 28).spawn(type_too_large).unwrap().join().unwrap();
}

fn type_too_large() {
    let start = std::time::Instant::now();
    let next = "f{i} x := (f{p} x) with Some y => f{p} y";
    // Only the first one that is too large is reported, and not every use of it.
    let src = chain("f0 x := x with None => 0", next, 40);
    let mut db = InMemoryDb::new();
    let id = db.add_file("large.milo", src.clone());
    let out = compile_file(&db, id);
    assert_golden("diag_type_too_large.golden", &render_diagnostics(&db, &out.diagnostics));
    // With a type for one of them, the others start again from it.
    let written = src.replace("f8 x := ", "f8: Option (Option Int) -> Option (Option Int)\nf8 x = Some (Some 1) with None => ");
    assert!(!error_codes(&written).contains(&"$typeTooLarge".to_string()), "{:?}", error_codes(&written));
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}

/// The limit is for types that blow up, not for long files.
#[test]
fn a_long_file_is_not_too_large() {
    let lib: String = (0..2_100).map(|i| format!("f{i} (x: Int) -> Int = x + 0\ng{i} x := x + 0\n")).collect();
    let mut db = InMemoryDb::new();
    let id = db.add_file("main.milo", "lib := import \"./lib.milo\"\nx := lib.f1 2 + lib.g2099 3\n");
    db.add_file("lib.milo", lib);
    let out = compile_file(&db, id);
    assert!(out.diagnostics.is_empty(), "{}", render_diagnostics(&db, &out.diagnostics));
    // A module that doubles is still stopped.
    let doubles = chain("m0 := { f x := x }", "m{i} := { a := m{p}; b := m{p} }", 40);
    assert_eq!(error_codes(&doubles), ["$typeTooLarge"]);
}

/// Each element is a place with a type, and all of them are parts of one definition.
#[test]
fn the_types_of_a_long_list_take_linear_time() {
    // A list is as deep as it is long, and a test's thread has a stack of 2 MB. `milo` has more.
    std::thread::Builder::new().stack_size(1 << 28).spawn(types_of_a_long_list).unwrap().join().unwrap();
}

fn types_of_a_long_list() {
    let items: Vec<String> = (0..4_000).map(|i| format!("({i}, \"a{i}\")")).collect();
    let mut db = InMemoryDb::new();
    let id = db.add_file("list.milo", format!("xs := [{}]\n", items.join(", ")));
    let start = std::time::Instant::now();
    assert!(all_types(&db, id).unwrap().len() > 12_000);
    // It took a minute in a debug build.
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
}

/// Members of a union with the same sum are told apart by what is inside.
#[test]
fn a_union_can_have_the_same_sum_twice() {
    let f = "f (m: List Int | List String) := m\n";
    let good = [
        "a := (f [1, 2], f [\"a\"], f [])",
        "xs := [\"a\"]\na := f xs",
        "g x := f [x, \"b\"]\na := g \"c\"",
        "h (m: Option Int | List String | Option String) := m\na := (h (Some \"a\"), h None, h (Some 1), h [\"a\"])",
        "h (g: (Int -> Int) | (String -> String)) := g\na := h (\\(s: String) => s <> \"x\")",
    ];
    for src in good {
        assert_eq!(error_codes(&format!("{f}{src}")), Vec::<String>::new(), "{src}");
    }
    // Every element has to be of the same member.
    for src in ["a := f [1.5]", "a := f [1, \"a\"]"] {
        assert_eq!(error_codes(&format!("{f}{src}")), ["$typeMismatch"], "{src}");
    }
}

/// An operator in a local definition still sees what the function around it gets.
#[test]
fn operators_in_local_definitions_see_outer_operands() {
    let bad = [
        "f n := (g := 2.0 * n; show g)\ny := f 3",
        "f n := (g := n * 2.0; k := g + 1.0; show k)\ny := f 3",
        "f n := (g x := x * n; g 2.0)\ny := f 3",
        "f n := (g x := (h y := y * n * x; h 2.0); g 1.0)\ny := f 3",
        "f n := (g := \"a\" <> n; g)\ny := f [1]",
        "f n := (g x := x * n; k m := g m; k 2.0)\nh n := f n\ny := h 3",
    ];
    for src in bad {
        assert_eq!(error_codes(src), ["$mixedOperands"], "{src}");
    }
    // An order is an implicit, and nothing gives one for both types.
    assert_eq!(error_codes("f n := (g := 2.0 < n; show g)\ny := f 3"), ["$unresolvedImplicit"]);
    let good = [
        "f n := (g := 2.0 * n; show g)\ny := f 3.0",
        "f n m := (g x := x * n; h x := x + m; (g n, h m, g 1))\ny := f 2 3.0",
        "f n := (g x y := x + y; (g n n, g 1 2, g 1.0 2.0))\ny := (f 1, f 1.5)",
    ];
    for src in good {
        assert_eq!(error_codes(src), Vec::<String>::new(), "{src}");
    }
}

/// What a caller can get wrong is still known at the far end of a chain.
#[test]
fn mistakes_are_found_through_a_chain_of_calls() {
    let errors = |first: &str, next: &str, last: &str| error_codes(&(chain(first, next, 5) + last));
    let sum = ("f0 a b := a + b", "f{i} a b := f{p} a b + f{p} b a");
    assert_eq!(errors(sum.0, sum.1, "y := f5 1 2"), Vec::<String>::new());
    assert_eq!(errors(sum.0, sum.1, "y := f5 1 2.5"), ["$mixedOperands"]);
    assert_eq!(errors(sum.0, sum.1, "y := f5 1 \"a\""), ["$typeMismatch"]);
    // One operand is known already.
    let half = ("f0 a := a * 0.5", "f{i} a := f{p} (f{p} a)");
    assert_eq!(errors(half.0, half.1, "y := f5 1.0"), Vec::<String>::new());
    assert_eq!(errors(half.0, half.1, "y := f5 1"), ["$mixedOperands"]);
    // The operator only sees a part of the argument.
    let or = ("f0 a := (a ?? 1) + 1", "f{i} a := f{p} a");
    assert_eq!(errors(or.0, or.1, "y := f5 (Err $none)"), Vec::<String>::new());
    assert_eq!(errors(or.0, or.1, "y := f5 2.5"), ["$mixedOperands"]);
    let fields = ("f0 r := r.x + r.y", "f{i} r := f{p} { x := r.x; y := r.y }");
    assert_eq!(errors(fields.0, fields.1, "y := f5 { x := 1; y := 2.5 }"), ["$mixedOperands"]);
    assert_eq!(errors(fields.0, fields.1, "y := f5 { x := 1 }"), ["$missingField"]);
}

/// The value in the module is a `Float`, and only the function next to it says so.
#[test]
fn an_operator_in_a_module_remembers_its_other_operand() {
    let src = "circle := {\n    radius := 2.0\n    scaled n := { radius := radius * n }\n}\n";
    assert_eq!(error_codes(&format!("{src}y := (circle.scaled 3.0).radius")), Vec::<String>::new());
    assert_eq!(error_codes(&format!("{src}y := (circle.scaled 3).radius")), ["$mixedOperands"]);
}

/// An argument that doesn't fit is one mistake, not one for each place that its result reaches.
#[test]
fn a_wrong_argument_is_reported_once() {
    assert_eq!(error_codes("double x := x * 2\ny := double (1, 2) + 1"), ["$typeMismatch"]);
    assert_eq!(error_codes("inc x := x + 1\nmul a b := a * b\ny := inc (mul None 7)"), ["$typeMismatch"]);
}

#[test]
fn a_constructor_defined_twice_is_no_reason_to_panic() {
    let src = "Shape ::= Circle Float | Rect w Float\narea s := case s of\n    | r => 1\n    | Rect w h => 2\ny := [1.0] |> (Rect 2.0 _)\n";
    assert!(!error_codes(src).is_empty());
}

/// Each function uses the two before it, so walking what they capture as a tree would take forever.
#[test]
fn what_functions_capture_stays_small() {
    let mut src = "Box :: { T: Type; new: Int -> T; get: T -> Int }
box :> Box = { T :: Int; new n = n; get t = t }
f0 .{P: Panics} (b: box.T) -> Int = if box.get b < 0 then P.panic \"no\" else 1
f1 .{P: Panics} (b: box.T) -> Int = f0 b
"
    .to_string();
    for i in 2..60 {
        src += &format!("f{i} .{{P: Panics}} (b: box.T) -> Int = f{} b + f{} b\n", i - 1, i - 2);
    }
    let mut db = InMemoryDb::new();
    let file = db.add_file("chain.milo", src.as_str());
    let types = infer_types(&db, file).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    assert!(types.iter().any(|b| b.name == "f59"));
}
