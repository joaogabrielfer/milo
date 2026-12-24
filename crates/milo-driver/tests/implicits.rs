//! Implicits: declaring, finding, giving and forwarding them (M5, slices 5.1 and 5.2).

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
fn programs_with_implicits_check_and_run() {
    assert_program_passes("tests/programs/implicits.milo", 16);
    assert_program_passes("tests/programs/effects.milo", 28);
    assert_program_passes("tests/programs/instances.milo", 14);
}

const SHOWABLE: &str = "Showable T :: { show: T -> String }
Logs :: { log: String -> String }
@implicit
show_int: Showable Int = { show x = \"$(x)\" }
@implicit
show_list .{S: Showable 'T} -> Showable (List 'T) = { show xs = case xs of | [] => \"\" | [x, .._] => S.show x }
disp .{S: Showable 'T} (x: 'T) := S.show x
log .{L: Logs} (s: String) := L.log s
";

/// A file with a type member keeps the types in a body apart from its parameters', which
/// must not join two requirements.
#[test]
fn requirements_stay_apart_in_files_with_type_members() {
    let both = "pair x y := disp x <> disp y\n@expect_type = .{S: Showable 'A; S2: Showable 'B} -> ('A, 'B) -> String\npair2 x y := pair x y\n";
    for more in ["", "Packed :: { T: Type; it: T }\n"] {
        let mut db = InMemoryDb::new();
        let id = db.add_file("run.milo", format!("{SHOWABLE}{more}{both}"));
        let report = test_file(&db, id);
        assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
        assert!(report.results.iter().all(|r| r.passed), "{:?}", report.results.iter().map(|r| &r.detail).collect::<Vec<_>>());
    }
}

/// A handler runs where its operation is called, and an instance is found again at each use.
#[test]
fn handlers_run_in_order() {
    let src = "Logs :: { log: String -> () }
log .{L: Logs} (s: String) := L.log s
loud: Logs = { log s = println s !! }
tagged .{L: Logs} (tag: String) -> Logs = (
    println \"making $(tag)\" !!;
    { log s := L.log \"$(tag): $(s)\" }
)
work () := (log \"one\"; log \"two\")
main () := (
    implicit loud;
    work ();
    (
        implicit tagged \"a\";
        work ()
    );
    log \"end\"
)
";
    assert_eq!(output(src), "one\ntwo\nmaking a\na: one\na: two\nend\n");
}

/// What is wrong in a program that uses an implicit is found where it runs, as in any other.
#[test]
fn runtime_errors_pass_through_evidence() {
    let src = "Adds T :: { more: T -> T }
@implicit
adds_int: Adds Int = { more x = x + 1 }
more .{A: Adds 'T} (x: 'T) := A.more x
main () := println (more 9223372036854775807)
";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let mut io = BufferedIo::default();
    assert!(run_file(&db, id, &mut io).is_err());
    assert_eq!(io.out, "");
}

/// Forwarding doesn't cost a loop its constant stack.
#[test]
fn a_loop_that_forwards_is_a_tail_call() {
    let src = "Steps :: { step: Int -> Int }
down n := if n == 0 then 0 else down (next n)
next .{S: Steps} (n: Int) := S.step n
one: Steps = { step n = n - 1 }
main () := (implicit one; down 200_000)
";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let out = run_file(&db, id, &mut BufferedIo::default()).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(out.max_frame_depth <= 6, "{}", out.max_frame_depth);
}

#[test]
fn golden_types_with_implicits() {
    let src = format!(
        "{SHOWABLE}{}",
        "once x := disp x
shared x := (y := disp x; z := disp x; y <> z)
two_types x y := disp x <> disp y
of_a_list xs := disp [xs]
known () := disp 1
logs x := log (disp x)
ends x := (implicit { log s := s }; logs x)
as_value := disp
from_map xs f := case xs of | [] => [] | [x, ..r] => [f x, ..from_map r f]
lambda_forwards names := from_map names (\\n => log n)
within .{L: Logs} (body: .{L: Logs} -> () -> String) := body ()
lambda_receives () := within (\\() => log \"a\")
even n := if n == 0 then log \"even\" else odd (n - 1)
odd n := if n == 0 then disp n else even (n - 1)
"
    );
    let mut db = InMemoryDb::new();
    let id = db.add_file("implicits.milo", src);
    let types = milo_driver::infer_types(&db, id).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let shown: String = types.iter().map(|b| format!("{} : {}\n", b.name, b.ty)).collect();
    assert_golden("types_implicits.golden", &shown);
}

#[test]
fn golden_ir_implicits() {
    let src = format!(
        "{SHOWABLE}{}",
        "given := disp.{show_int} 1
found := disp [1]
forwards x := log (disp x)
value: .{S: Showable 'T} -> 'T -> String = disp
within .{L: Logs} (body: .{L: Logs} -> () -> String) := body ()
receives () := within (\\() => log \"a\")
"
    );
    let mut db = InMemoryDb::new();
    let id = db.add_file("implicits.milo", src);
    let compiled = compile_file(&db, id);
    assert!(compiled.diagnostics.is_empty(), "{}", render_diagnostics(&db, &compiled.diagnostics));
    assert_golden("ir_implicits.golden", &compiled.program.unwrap().dump());
}

#[test]
fn golden_unresolved_implicit_diagnostics() {
    let src = format!(
        "{SHOWABLE}{}",
        "Foo ::= Foo Int
inner x := disp x
middle () := inner (Foo 1)
checked () -> String = middle ()
main () := println (middle ())
annotated: String = disp (Foo 1)
in_a_list := disp [Foo 1]
generic (x: 'A) -> String = disp x
generic_list (x: List 'A) -> String = disp x
no_parameters := log \"a\"
"
    );
    assert_golden("diag_unresolved_implicits.golden", &diagnostics("implicits.milo", &src));
}

#[test]
fn golden_implicit_argument_diagnostics() {
    let src = format!(
        "{SHOWABLE}{}",
        "other: Showable Int = { show _ = \"o\" }
unknown_name := disp.{T = show_int} 1
too_many := disp.{show_int, show_int} 1
takes_none := println.{show_int} 1
not_a_module := disp.{\"a\"} 1
wrong_type := disp.{S = show_int} \"a\"
twice := disp.{S = show_int; S = other} 1
ambiguous := (
    @implicit
    a: Showable Int = { show _ = \"a\" };
    implicit other;
    disp 1
)
Loop T :: { loop: T -> String }
implicit .{L: Loop (List 'T)} -> Loop 'T = { loop x = L.loop [x] }
run .{L: Loop 'T} (x: 'T) := L.loop x
endless := run 1
clauses .{A: Showable 'T} 1 := \"a\"
clauses .{A: Showable 'T; B: Showable Int} x := \"b\"
"
    );
    assert_golden("diag_implicit_arguments.golden", &diagnostics("implicits.milo", &src));
}

/// A signature that the prelude will have, and doesn't yet, only matters to code that uses it.
#[test]
fn golden_planned_signatures() {
    let src = "unused .{W: Writes $out} x := x + 1
used .{W: Writes $out} x := W.write x
@test
fine := unused 1 == 2
";
    assert_golden("diag_planned_signatures.golden", &diagnostics("implicits.milo", src));
}
