//! Implicits: declaring, finding, giving and forwarding them (M5, slices 5.1 to 5.3).

use milo_driver::{compile_file, exit_status, render_diagnostics, run_file, test_file, InMemoryDb};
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
    assert_program_passes("tests/programs/associated_types.milo", 20);
    assert_program_passes("tests/programs/arithmetic.milo", 31);
    assert_program_passes("tests/programs/effects.milo", 28);
    assert_program_passes("tests/programs/pure.milo", 36);
    assert_program_passes("tests/programs/loops.milo", 20);
    assert_program_passes("tests/programs/sequences.milo", 14);
    assert_program_passes("tests/programs/try.milo", 24);
    assert_program_passes("tests/programs/families.milo", 31);
    assert_program_passes("tests/programs/std.milo", 57);
    assert_program_passes("tests/programs/holes.milo", 16);
    assert_program_passes("tests/programs/constants.milo", 12);
    assert_program_passes("tests/programs/html.milo", 13);
    assert_program_passes("tests/programs/operators.milo", 31);
    assert_program_passes("tests/programs/instances.milo", 14);
    assert_program_passes("tests/programs/prelude.milo", 22);
    assert_program_passes("tests/programs/deriving.milo", 12);
    assert_program_passes("tests/programs/writes.milo", 25);
    assert_program_passes("tests/programs/interacts.milo", 16);
}

/// The definitions in the IR, by the names that a file writes.
fn globals(files: &[(&str, &str)]) -> Vec<String> {
    let mut db = InMemoryDb::new();
    let ids: Vec<_> = files.iter().map(|(name, src)| db.add_file(*name, *src)).collect();
    let out = compile_file(&db, ids[0]);
    assert!(out.diagnostics.is_empty(), "{}", render_diagnostics(&db, &out.diagnostics));
    let ir = out.program.unwrap().to_string();
    let names = ir.lines().filter_map(|l| l.strip_prefix("global #")?.split_whitespace().nth(1));
    names.map(str::to_string).collect()
}

#[test]
fn all_of_the_prelude_is_correct() {
    let src = "all := (map_err, unreachable)\nf .{E: Eq 'T; H: Hash 'T} (x: 'T) -> 'T = x\ntuple := (1, 2, 3, 4, 5)\n\
               D :: { x: Int } deriving Eq, Ord, Hash, Showable\n";
    assert_eq!(diagnostics("main.milo", src), "");
}

#[test]
fn a_program_gets_what_it_uses_of_the_prelude() {
    assert_eq!(globals(&[("a.milo", "x := show 1\nmain () := println x\n")]), ["io_error", "x", "main"]);
    assert_eq!(globals(&[("a.milo", "x := map_err (Err 1) (_ + 1)\n")]), ["map_err", "x"]);
    assert_eq!(globals(&[("a.milo", "map_err x := x\ny := map_err 1\n")]), ["map_err", "y"]);
    // Of the instances, only the ones that a use needs, and what those use.
    let f = "f .{E: Eq 'T} (x: 'T) := E.eq x x\n";
    assert_eq!(globals(&[("a.milo", f)]), ["f"]);
    let all = globals(&[("a.milo", &format!("{f}x := f [1]\n"))]);
    assert_eq!(all, ["eq_int", "eq_list", "f", "x"]);
    // What is known to be built in is shown and compared without any.
    assert_eq!(globals(&[("a.milo", "f (x: List Int) := (show x, x == [1], println (Some 1))\n")]), ["f"]);
}

#[test]
fn imported_files_see_the_prelude() {
    let main = "lib := import \"./lib.milo\"\nmap_err := 1\n";
    let lib = "display .{S: Showable 'T} (x: 'T) := S.show x\nx := display [1]\ny := map_err (Err 1) (_ + 1)\n";
    let names = globals(&[("main.milo", main), ("lib.milo", lib)]);
    assert_eq!(names.iter().filter(|n| *n == "map_err").count(), 2, "{names:?}");
    assert!(names.contains(&"showable_list".to_string()));
}

#[test]
fn golden_prelude_diagnostics() {
    let of = |src| diagnostics("main.milo", src);
    let shown = [
        // A mistake in what it is given, and names that are nearly right.
        of("x := map_err (Err 1) 2\n"),
        of("x := map_er\ny: Showabel Int = 1\n"),
        of("implicit Showable Int = { shows x = \"a\" }\n"),
        // A list of something without an instance.
        of("f .{S: Showable 'T} (x: 'T) := S.show x\nx := f [\\x => x]\n"),
    ];
    assert_golden("diag_prelude.golden", &shown.join("\n"));
}

/// `Cons` with something else than a list after the first item.
#[test]
fn golden_sequence_diagnostics() {
    let of = |src: &str| {
        let bag = "Bag T ::= Bag (List T)\nnext: Bag 'T -> Nil | Cons 'T (Bag 'T)\nnext b = case b of\n    | Bag [] => Nil\n    | Bag [x, ..rest] => Cons x (Bag rest)\n";
        diagnostics("main.milo", &format!("{bag}{src}"))
    };
    let shown = [
        of("xs: List Int = Cons 1 5\n"),
        of("xs: List Int = next (Bag [1])\n"),
        of("x := case next (Bag [1]) of\n    | Cons x _ => x\n"),
        of("x := case next (Bag [1]) of\n    | [x, _] => x\n    | _ => 0\n"),
        of("f b := case next b of\n    | Nil => 0\n    | Cons _ rest => rest + 1\n"),
    ];
    assert_golden("diag_sequences.golden", &shown.join("\n"));
}

/// `for` over something that has no `Sequence`.
#[test]
fn golden_loop_diagnostics() {
    let of = |src: &str| diagnostics("main.milo", &format!("P ::= P Int\n{src}"));
    let shown = [
        of("f () := for x in P 1 => println x\n"),
        of("f (x: List Int | None) := for y in x => println y\n"),
        of("f (x: List Int | P) := for y in x => ()\n"),
        of("f (g: Int -> Int) := for y in g => ()\n"),
        of("f (x: 'T) -> () = for y in x => ()\n"),
        of("each xs f := for x in xs => f x\ny := each 5 println\n"),
        // With an instance around, for something else.
        of("implicit Sequence P = { Item :: Int; uncons p = Nil }\ny := for x in $a => ()\nz: () = for x in P 1 => x\n"),
        // The items are what the instance says.
        of("implicit Sequence P = { Item :: Int; uncons p = Nil }\ny := for x in P 1 => (_ := x <> \"a\"; ())\n"),
        of("implicit Sequence P = { Item :: Int; uncons (P n) = Cons \"a\" (P n) }\n"),
        // Two for one type.
        of("implicit Sequence P = { Item :: Int; uncons p = Nil }\nimplicit Sequence P = { Item :: Int; uncons p = Cons 1 p }\ny := for x in P 1 => ()\n"),
    ];
    assert_golden("diag_loops.golden", &shown.join("\n"));
}

/// How `main` ends: its exit code, and its message.
fn ends(src: &str) -> (i32, Option<String>) {
    let mut db = InMemoryDb::new();
    let id = db.add_file("main.milo", src);
    match run_file(&db, id, &mut BufferedIo::default()) {
        Ok(ran) => exit_status(&ran.value),
        Err(e) => (1, Some(format!("{e:?}"))),
    }
}

#[test]
fn errors_have_messages() {
    let of = |src: &str| {
        ends(&format!(
            "Bad ::= Bad Int | Worse\nimplicit Error Bad = {{ error e = case e of | Bad n => \"bad: $(n)\" | Worse => \"worse\" }}\n\
             f (n: Int) := if n > 0 then n else if n == 0 then Err (Bad n) else Err $odd\nyes: Bool = True\n{src}"
        ))
    };
    let failed = |why: &str| (1, Some(format!("error: {why}")));
    assert_eq!(of("main () := Err (Bad 1)\n"), failed("bad: 1"));
    // What isn't an error stays, and so does the one that says nothing.
    assert_eq!(of("main () := if yes then () else Err Worse\n"), (0, None));
    assert_eq!(of("main () := if yes then False else Err Worse\n"), (1, None));
    assert_eq!(of("main () := if yes then Err () else Err Worse\n"), (1, Some("error".into())));
    // Each case of a union has its own, and the ones without are shown as they are.
    assert_eq!(of("main () := (_ := f 0 ?; ())\n"), failed("bad: 0"));
    assert_eq!(of("main () := (_ := f (-1) ?; ())\n"), failed("$odd"));
    assert_eq!(of("main () := (println 1; Err (NotFound \"a\"))\n"), failed("not found: a"));
    // Without any, or where the type is anyone's.
    assert_eq!(of("main () := Err (1, \"a\")\n"), failed("(1, \"a\")"));
    assert_eq!(of("Named T ::= Named T\nmain () := Err (Named 1)\n"), failed("Named 1"));
    // The closest one, and one that is made from another.
    assert_eq!(of("implicit Error Int = { error n = \"code $(n)\" }\nmain () := Err 3\n"), failed("code 3"));
    let listed = "@implicit\nall .{E: Error 'E} -> Error (List 'E) = { error es = case es of | [] => \"\" | [e, ..r] => E.error e <> \";\" <> error r }\n";
    assert_eq!(of(&format!("{listed}main () := Err [Bad 1, Worse]\n")), failed("bad: 1;worse;"));
    assert_eq!(of(&format!("{listed}main () := Err [1]\n")), failed("[1]"));
    // `main` itself gives what it always did.
    let mut db = InMemoryDb::new();
    let src = "Bad ::= Worse\nimplicit Error Bad = { error _ = \"worse\" }\nmain () := Err Worse\n@expect = Worse\nkept := case main () of | Err e => e\n";
    let id = db.add_file("main.milo", src);
    assert!(test_file(&db, id).all_passed());

    let stopped = |src: &str| of(src).1.expect("it stops");
    assert!(stopped("main () := (_ := (f 0) !!; ())\n").contains("unwrap `!!` failed: bad: 0"));
    assert!(stopped("main () := (_ := (f (-1)) !!; ())\n").contains("unwrap `!!` failed: $odd"));
    assert!(stopped("main () := (_ := None !!; ())\n").contains("unwrap `!!` failed on None"));
    assert!(stopped("main () := (_ := (Err 5) !!; ())\n").contains("unwrap `!!` failed on Err 5"));
    // Generic code doesn't ask its callers.
    assert!(stopped("get x := x !!\nmain () := (_ := get (f 0); ())\n").contains("unwrap `!!` failed on Err (Bad 0)"));

    // Two for one type are still a mistake.
    let two = "Bad ::= Bad\nimplicit Error Bad = { error _ = \"a\" }\nimplicit Error Bad = { error _ = \"b\" }\n";
    let shown = [diagnostics("main.milo", &format!("{two}main () := Err Bad\n")), diagnostics("main.milo", &format!("{two}f () := (Err Bad) !!\n"))];
    assert_golden("diag_errors.golden", &shown.join("\n"));
}

#[test]
fn golden_try_diagnostics() {
    let of = |src: &str| {
        let module = "{ Value :: 'T; Failure :: B 'E; split v = case v of | A x => Continue x | B e => Break (B e) }";
        diagnostics("main.milo", &format!("V T E ::= A T | B E\nimplicit Try (V 'T 'E) = {module}\n{}", src.replace("AGAIN", module)))
    };
    let shown = [
        // What still can't fail.
        of("f (n: Int) := (n ?) + 1\n"),
        diagnostics("main.milo", "V T E ::= A T | B E\nf (v: V Int Int) := (x := v ?; x)\n"),
        // The failure doesn't fit what is written, and the success isn't what is used.
        of("f (v: V Int String) -> V Int Int = (x := v ?; A x)\n"),
        of("f (v: V Int Int) := (x := v ?; x <> \"a\")\n"),
        // Loose statements don't use it.
        of("f (v: V Int Int) := (v; 1)\n"),
        // One of two types has one, and one type has two.
        of("W ::= C Int | D\nf (v: V Int Int | W) := v ?? 1\n"),
        of("implicit Try (V 'T 'E) = AGAIN\nf (v: V Int Int) := v ?? 1\n"),
        // Instances with mistakes.
        diagnostics("main.milo", "P ::= P Int | Q\nimplicit Try P = { Value :: String; Failure :: Q; split p = case p of | P n => Continue n | Q => Break Q }\n"),
        diagnostics("main.milo", "P ::= P Int | Q\nimplicit Try P = { split p = case p of | P n => Continue n | Q => Break Q }\n"),
        // Known only once the function is checked against its declaration.
        diagnostics("main.milo", "f: (Option Int * String) -> String\nf (a, b) = a ?? b\ng: (Option Int * String) -> String\ng (a, b) = (x := a ?; b)\nh: List (Int | Err String) -> Int\nh xs = case xs of | [] => 0 | [x, ..rest] => x ?\n"),
        // A top-level value has nothing to leave.
        of("x := A 1 ?\n"),
    ];
    assert_golden("diag_try.golden", &shown.join("\n"));
}

#[test]
fn golden_family_diagnostics() {
    let of = |src: &str| diagnostics("main.milo", src);
    let shown = [
        // No module for it, and nothing says which.
        of("Reader T ::= Reader (T -> Int)\nx := map (Reader (\\x => x + 1)) (\\x => x)\n"),
        of("x := pure 5\n"),
        of("f (x: 'F Int) -> 'F Int = map x (\\n => n)\n"),
        // What isn't given anything, and unions, which have no name.
        of("x := map 5 (\\x => x)\n"),
        of("f (n: Nullable Int) := map n (\\x => x)\ng (r: Result Int String) := map r (\\x => x)\n"),
        // Two types that take types, or two that they are given.
        of("x := [1] |> lift2 (+) (Some 2)\n"),
        of("x := map.{M = option_ops} [1] (\\x => x)\n"),
        of("f .{M: Functor 'F} (x: 'F Int) -> 'F String = M.map x (\\n => n + 1)\ng (x: 'F Int) -> 'F Number = x\n"),
        // A type variable takes one number of types.
        of("f .{M: Functor 'F} (x: 'F Int) (y: 'F) := 1\ng .{M: Functor 'F} (x: 'F Int Int) := 1\n"),
        // Modules with mistakes.
        of("Reader T ::= Reader (T -> Int)\nbad: Functor Reader = { map (Reader g) f = Reader (\\x => g (f x)) }\n"),
        of("bad: Functor Int = { map x f = x }\nworse: Functor (List Int) = { map x f = x }\n"),
        of("bad: Applicative Option = { map x f = x with Some y => Some (f y); pure x = [x]; apply x f = None }\n"),
    ];
    assert_golden("diag_families.golden", &shown.join("\n"));
}

#[test]
fn golden_purity_diagnostics() {
    let of = |src: &str| {
        let sure = "sure: Pure 'T -> 'T\nsure x = x\nneed: Pure ('A -> 'B) -> ()\nneed f = ()\n";
        diagnostics("main.milo", &format!("{sure}{src}"))
    };
    let shown = [
        // A parameter, one of its fields, and what is in a list.
        of("f (log: () -> ()) := need (\\x => (log (); x + 1))\n"),
        of("f (job: { run: () -> () }) := need (\\x => (job.run (); x + 1))\n"),
        of("f (jobs: List (() -> ())) := need (\\() => jobs)\ng (jobs: List (() -> ())) := sure jobs\n"),
        // Through other functions, and through a sealed module.
        of("f (log: () -> ()) := (\n    one () := log ();\n    two () := one ();\n    need two\n)\n"),
        of("C :: { go: () -> () }\nf (log: () -> ()) := (\n    c :> C = { go () = log () };\n    need (\\() => c.go ())\n)\n"),
        // A function that another one made.
        of("compose f g := \\x => g (f x)\nf (g: Int -> Int) := sure (compose g g)\n"),
        // Effects, directly and through a function that forwards them.
        of("f () := need (\\x => println \"$(x + 1)\")\n"),
        of("Logs :: { log: String -> () }\ninfo .{L: Logs} (s: String) := L.log s\nf () := need info\ng () := need (\\() => info \"a\")\n"),
        // What was promised.
        of("f (g: Int -> Int) := (\n    h: Pure (Int -> Int);\n    h x = g x;\n    h 1\n)\n"),
        of("f (g: Int -> Int) -> Pure { a: Int -> Int } = { a = g }\n"),
        // Types that say nothing.
        of("f (x: Any) := sure x\nM :: { T: Type; t: T }\ng (m: M) := sure m.t\n"),
        of("f (x: Any) := x is Pure (Int -> Int)\ng: Pure Int Int\ng = 1\n"),
    ];
    assert_golden("diag_purity.golden", &shown.join("\n"));
}

#[test]
fn golden_arithmetic_diagnostics() {
    let of = |src: &str| diagnostics("main.milo", &format!("Named :: Add Int Int\n{src}"));
    let shown = [
        // Numbers of two types, directly and through a function.
        of("x := 1 + 2.0\nplus a := a + 1\ny := plus 2.0\n"),
        // What nothing combines, with what may be meant instead.
        of("x := \"a\" + \"b\"\ny := (\\n => n) + 1\nfound (n: Int | None) := n + 1\n"),
        // A module is there, for other types.
        of("implicit Add (List Int) Int = { R :: List Int; add xs n = [n, ..xs] }\nx := [1] + 2\ny := [\"a\"] + 2\n"),
        // Its result is no `Int`.
        of("implicit Add String Int = { R :: String; add s n = \"$(s)$(n)\" }\nx: Int = \"a\" + 2\n"),
        // A written type has no place for the module.
        of("implicit Add String Int = { R :: String; add s n = s }\nf (s: String) x -> String = s + x\n"),
        of("(|>) a b := a\n(+) (a: String) (b: String) := a <> b\nx := 1 + 2\n"),
    ];
    assert_golden("diag_arithmetic.golden", &shown.join("\n"));
}

#[test]
fn golden_deriving_diagnostics() {
    // Mistakes in the declarations are found before types are checked.
    let declared = r#"// Not these signatures.
MyError ::= MyError String deriving Error
Shows T :: { shows: T -> String }
Point :: { x: Int } deriving Shows

// No parts.
Number2 :: Int deriving Eq
Either :: Int | String deriving Ord
Run :: Int -> Int deriving Eq
HasType :: { T: Type; x: T } deriving Eq
implicit Eq Int = derive

// Nothing says what to build.
nothing := derive
y := [derive]
"#;
    let checked = r#"same .{E: Eq 'T} (a: 'T) (b: 'T) -> Bool = E.eq a b

// A part without an instance.
Button :: { label: String; on_click: () -> () } deriving Eq
Address ::= Address String
Person :: { name: String; home: Address } deriving Eq, Showable
Both ::= Both Address Address deriving Eq
Shape ::= Dot | Named Address deriving Ord
Box T ::= Box (List Address) deriving Showable
Typo ::= Typo deriving Eqq

// `Hash` without a derived `Eq`.
Name ::= Name String deriving Hash
Other ::= Other String deriving Hash
implicit Eq Other = { eq a b = True }

// Other fields.
Flat :: { x: Int; y: Int } deriving Eq
Solid :: { x: Int; y: Int; z: Int }
solid: Solid = { x = 1; y = 2; z = 3 }
a := same solid solid
b := same (Some solid) None
Line :: { from: Solid } deriving Eq
c := same (Address "a") (Address "b")
d := same (\x => x + 1) (\x => x + 1)

// Orders of `Option`.
Opt :: { a?: Int } deriving Ord

// A union with a case that has none.
display .{S: Showable 'T} (x: 'T) -> String = S.show x
e := display [1, \x => x]
f (x: Address | Int) -> String = display x
"#;
    let syntax = "A ::= A deriving\nB ::= B deriving Eq,\nderiving := 1\n";
    let mut db = InMemoryDb::new();
    let main = db.add_file("main.milo", "shapes := import \"./shapes.milo\"\nsame .{E: Eq 'T} (a: 'T) (b: 'T) -> Bool = E.eq a b\nx := same shapes.Dot shapes.Dot\n");
    db.add_file("shapes.milo", "Shape ::= Circle Float | Dot deriving Eq\n");
    let not_used = render_diagnostics(&db, &compile_file(&db, main).diagnostics);
    let of = |src| diagnostics("main.milo", src);
    assert_golden("diag_deriving.golden", &[of(declared), of(checked), of(syntax), not_used].join("\n"));
}

/// The text that instances are made of is nobody's code, so a message never shows it.
#[test]
fn derived_code_is_never_shown() {
    // `x + 1` stops at a part's hand-written instance, called from a derived one.
    let src = "Big ::= Big Int\nimplicit Eq Big = { eq (Big a) (Big b) = a + 1 == b }\nBox :: { it: Big } deriving Eq\n\
               same .{E: Eq 'T} (a: 'T) (b: 'T) -> Bool = E.eq a b\nbox: Box = { it = Big 9223372036854775807 }\nmain () := println (same box box)\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    assert!(run_file(&db, id, &mut BufferedIo::default()).is_err());
    let types = milo_driver::infer_types(&db, id).unwrap();
    assert!(types.iter().all(|b| !b.name.contains('~') && !b.ty.contains('~')));
}

/// Checking what is derived for a long enum was cubic once.
#[test]
fn a_long_enum_is_derived_quickly() {
    let variants: Vec<String> = (0..200).map(|i| format!("C{i} Int")).collect();
    let src = format!("Long ::= {} deriving Eq, Ord, Hash, Showable\n", variants.join(" | "));
    let start = std::time::Instant::now();
    assert_eq!(diagnostics("main.milo", &src), "");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn unreachable_says_why() {
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", "main () := unreachable \"no more cases\"\n");
    let error = run_file(&db, id, &mut BufferedIo::default()).unwrap_err();
    assert!(format!("{error:?}").contains("this was reached: no more cases"), "{error:?}");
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
loud .{W: Writes $out; P: Panics} -> Logs = { log s = println s !! }
tagged .{L: Logs; W: Writes $out; P: Panics} (tag: String) -> Logs = (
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
fn golden_operator_diagnostics() {
    let src = "Plain ::= Plain Int
Pt :: { x: Int; y: Int }
p: Pt = { x = 1; y = 2 }
compared := Plain 1 == Plain 2
shown := \"$(Plain 1)\"
in_a_list := show [p]
unnamed := show { x := 1 }
functions := show == show
function := show (\\(x: Int) => x)
numbers_and_texts := 1 == \"a\"
atoms := $a != $b
constructors := Some 1 == Some \"a\"
order := 1 < \"a\"
order_of_options := Some 1 < Some 2
unlisted a b -> Bool = a == b
no_type x -> Bool = x < 3
generic (x: 'T) -> String = show x
inside (a: 'T) (b: 'T) -> Bool = (go (_: Int) -> Bool = a == b; go 1)
inside_declared: ('T, 'T) -> Bool
inside_declared a b = (go (_: Int) -> Bool = a == b; go 1)
inside_with_int (count: 'T) -> Bool = (go (i: Int) -> Bool = i == count; go 1)
geo := { Shape ::= Dot | Line Int deriving Showable; dot := Dot }
not_activated := show (geo.Line 1)
Ids :: { Id: Type; first: Id }
ids :> Ids = { Id :: Int; first = 1 }
abstract := ids.first == ids.first
";
    assert_golden("diag_operators.golden", &diagnostics("main.milo", src));
}

#[test]
fn golden_effect_diagnostics() {
    let src = "printed := println 1
declared (n: Int) -> Status IoError = println n
forced (o: Option Int) -> Int = o !!
stopped (n: Int) -> Int = if n < 0 then panic \"negative\" else n
without_the_error .{W: Writes $out} (n: Int) -> Int = (println n; n)
greet name := println name
greeted := greet \"ana\"
loud: Writes $out = { Channel :: $out; write text = println text }
no_channel: Writes $out = { write _ = () }
wrong_channel () := (implicit to_err; println 1)
to_err: Writes $err = { Channel :: $err; write _ = () }
only_err .{W: Writes $err} (n: Int) -> Status IoError = println n
goes_on: Panics = { panic _ = () }
@expect = Err 1
in_the_test := println 1
members: { run: () -> Status IoError } = { run () = println 1 }
read_once := read_line ()
started .{C: Clock} := C.now ()
unlisted (n: Int) -> List String = args ()
";
    assert_golden("diag_effects.golden", &diagnostics("main.milo", src));
}

/// The defaults end at the root, and a handler in between gets everything.
#[test]
fn effects_reach_the_root() {
    let src = "noisy .{W: Writes $out} -> Writes $out = { Channel :: $out; write text = W.write \"> $(text)\" }
to_err: Terminal = { print _ text = eprintln_raw text }
eprintln_raw text := ()
both n := (println n; eprintln \"e$(n)\")
main () := (
    both 1;
    (implicit noisy; both 2);
    (implicit to_err; both 3);
    say := println;
    say 4;
    if [Some 5] == [None] then panic \"never\" else ()
)
";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let mut io = BufferedIo::default();
    run_file(&db, id, &mut io).unwrap();
    assert_eq!((io.out.as_str(), io.err.as_str()), ("1\n> 2\n4\n", "e1\ne2\n"));
}

/// What is fixed next to a hole is evaluated once, in order, when the lambda is made.
#[test]
fn fixed_arguments_of_holes_run_once() {
    let src = "made (x: Int) := (println \"made $(x)\" !!; x)
add3 a b c := a + b + c
main () := (
    f := add3 (made 1) _ (made 2);
    g := (_ + made 3 > 0 and made 4 > 0);
    println \"calls\" ?;
    println (f 10) ?;
    println (f 20) ?;
    println (g (-9)) ?;
    println (g 1)
)
";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let mut io = BufferedIo::default();
    run_file(&db, id, &mut io).unwrap();
    assert_eq!(io.out, "made 1\nmade 2\nmade 3\ncalls\n13\n23\nFalse\nmade 4\nTrue\n");
}

#[test]
fn a_panic_goes_through_its_handlers() {
    let src = "tagged .{P: Panics} -> Panics = { panic why = P.panic \"[$(why)]\" }
get x := x !!
main () := (
    implicit tagged;
    get (Err \"no\")
)
";
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let error = format!("{:?}", run_file(&db, id, &mut BufferedIo::default()).unwrap_err());
    assert!(error.contains("panic: [unwrap `!!` failed on Err \\\"no\\\"]"), "{error}");
}

#[test]
fn golden_implicit_argument_diagnostics() {
    let src = format!(
        "{SHOWABLE}{}",
        "other: Showable Int = { show _ = \"o\" }
unknown_name := disp.{T = show_int} 1
too_many := disp.{show_int, show_int} 1
takes_none := plain.{show_int} 1
plain (x: Int) := x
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
    let src = "unused .{F: Files} x := x + 1
used .{F: Files} x := F.read x
@test
fine := unused 1 == 2
";
    assert_golden("diag_planned_signatures.golden", &diagnostics("implicits.milo", src));
}

/// A program can use the names of `IoError` and of the functions that read for something else.
#[test]
fn names_of_the_effects_can_be_hidden() {
    let src = "Door ::= Closed | Ajar Int deriving Showable
Other ::= Other Int Int deriving Showable
print x := \"mine $(x)\"
args := [1]
main () := (println (Closed, Ajar 1, Other 1 2); println (print args))
";
    assert_eq!(output(src), "(Closed, Ajar 1, Other 1 2)\nmine [1]\n");
}
