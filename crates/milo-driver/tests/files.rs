//! Programs of several files (M4, slice 4.4).

use milo_driver::{
    compile_file, imported_files, infer_types, render_diagnostics, run_file, test_file, type_at, InMemoryDb, SourceDb,
};
use milo_syntax::FileId;
use milo_vm::{BufferedIo, RuntimeIo};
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

/// `main.milo`, then other files that each start with a line like `--- lib/a.milo`.
fn files(src: &str) -> (InMemoryDb, FileId) {
    let mut db = InMemoryDb::new();
    let mut parts = src.split("--- ");
    let main = db.add_file("main.milo", parts.next().unwrap());
    for part in parts {
        let (name, src) = part.split_once('\n').unwrap();
        db.add_file(name, src);
    }
    (db, main)
}

fn diagnostics(src: &str) -> String {
    let (db, main) = files(src);
    render_diagnostics(&db, &compile_file(&db, main).diagnostics)
}

/// Each program's name and its diagnostics.
fn all_diagnostics(programs: &[(&str, &str)]) -> String {
    let shown = programs.iter().map(|(name, src)| {
        let found = diagnostics(src);
        assert!(!found.is_empty(), "no diagnostics for {name}");
        format!("==== {name} ====\n{found}")
    });
    shown.collect::<Vec<_>>().join("\n")
}

fn codes(src: &str) -> Vec<String> {
    let (db, main) = files(src);
    compile_file(&db, main).diagnostics.into_iter().map(|d| d.code).collect()
}

fn output(src: &str) -> String {
    let (db, main) = files(src);
    let mut io = BufferedIo::default();
    if run_file(&db, main, &mut io).is_err() {
        panic!("{}", diagnostics(src));
    }
    io.out
}

fn assert_tests_pass(src: &str, expected: usize) {
    let (db, main) = files(src);
    let report = test_file(&db, main);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), expected);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

/// The program in `tests/programs/files`, loaded as the CLI does.
fn sample() -> (InMemoryDb, FileId) {
    program("tests/programs/files/main.milo")
}

fn program(name: &str) -> (InMemoryDb, FileId) {
    let read = |name: &str| fs::read_to_string(repo_root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut db = InMemoryDb::new();
    let main = db.add_file(name, read(name));
    let mut waiting = vec![main];
    while let Some(file) = waiting.pop() {
        for name in imported_files(&db, file) {
            if db.find(&name).is_none() {
                waiting.push(db.add_file(name.clone(), read(&name)));
            }
        }
    }
    (db, main)
}

#[test]
fn a_program_of_several_files_checks_and_runs() {
    let (db, main) = sample();
    let report = test_file(&db, main);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 35);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
    let mut io = BufferedIo::default();
    assert!(run_file(&db, main, &mut io).is_ok());
    assert_eq!(io.out, "<12.0> [1, 2]\n");
}

#[test]
fn use_activates_implicits() {
    let (db, main) = program("tests/programs/implicit_files/main.milo");
    let report = test_file(&db, main);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 14);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
    let types = infer_types(&db, main).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    assert!(types.iter().all(|b| !b.ty.contains('~')));
}

#[test]
fn derived_instances_go_across_files() {
    let (db, main) = program("tests/programs/deriving_files/main.milo");
    let report = test_file(&db, main);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), 4);
    assert!(report.results.iter().all(|r| r.passed), "{:?}", report.results.iter().map(|r| &r.detail).collect::<Vec<_>>());
}

#[test]
fn golden_diagnostics_of_used_implicits() {
    let show = "--- show.milo
Shown T :: { shown: T -> String }
display .{S: Shown 'T} (x: 'T) := S.shown x
@implicit
show_int: Shown Int = { shown x = \"$(x)\" }
@private
@implicit
show_string: Shown String = { shown s = s }
loud := { @implicit loud_int: Shown Int = { shown x = \"$(x)!\" } }
";
    let programs = [
        ("only imported", "show := import \"./show.milo\"\nx := show.display 1\n"),
        ("except implicit", "use \"./show.milo\" except implicit\nx := show.display 1\n"),
        ("private", "use \"./show.milo\"\nx := show.display \"a\"\n"),
        ("two in one scope", "use \"./show.milo\" { display, loud }\nuse loud\nx := display 1\n"),
        ("not known", "f x := x\nm := f 1\nuse implicit m\n"),
    ]
    .map(|(name, main)| (name, format!("{main}{show}")));
    let programs: Vec<(&str, &str)> = programs.iter().map(|(n, p)| (*n, p.as_str())).collect();
    assert_golden("diag_used_implicits.golden", &all_diagnostics(&programs));
}

#[test]
fn golden_types_of_files() {
    let (db, main) = sample();
    let types = infer_types(&db, main).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let text: String = types.iter().map(|b| format!("{} : {}\n", b.name, b.ty)).collect();
    assert!(!text.contains(['~', '^']), "{text}");
    assert_golden("types_files.golden", &text);
}

#[test]
fn golden_ir_of_files() {
    let src = "use \"./geo.milo\" { area, Circle }
use \"./queue.milo\" as queue
one := area (Circle 1.0)
two := queue.push queue.empty one
whole := import \"./geo.milo\"
main () := println \"$(show one)\"
--- geo.milo
Shape ::= Circle Float | Dot
pi := 3.0
area s := case s of | Circle r => pi * r * r | Dot => 0.0
--- queue.milo
module :> { Q: Type -> Type; empty: Q 'T; push: (Q 'T, 'T) -> Q 'T } = {
    Q T :: List T
    empty = []
    push q x = [x, ..q]
}
";
    let (db, main) = files(src);
    let out = compile_file(&db, main);
    let program = out.program.unwrap_or_else(|| panic!("{}", render_diagnostics(&db, &out.diagnostics)));
    assert_golden("ir_files.golden", &program.dump());
}

#[test]
fn constants_go_across_files() {
    let src = "use \"./config.milo\"
use \"./config.milo\" { LOCAL as NEAR }
MINE :: config.PORT
@expect = (80, 80, 80, 9, \"low\")
all := (config.PORT, NEAR, MINE, config.inner.DEEP, case 3 of | 0..<config.PORT => \"low\" | _ => \"high\")
--- config.milo
PORT :: 80
LOCAL :: PORT
inner := { DEEP :: 9 }
";
    assert_tests_pass(src, 1);
}

/// `std.log` through the root, with the clock of a test: what each logger lets through, and how.
#[test]
fn logs_go_to_the_error_output() {
    let src = "use std.log { debug, info, warn, error, log, at_least, within, silent }
work n := (info \"start $(n)\"; warn.{within \"item $(n)\"} \"odd\"; n)
quiet () := (implicit at_least $warn; (implicit within \"a\"; (implicit within \"b\"; work 2)))
none () := (implicit silent; work 3)
main () := (
    for n in [work 1, quiet (), none ()] => println n;
    debug \"d\"; error \"e\"; log $info \"i\"
)
";
    let (db, main) = files(src);
    let mut io = BufferedIo::default();
    assert!(run_file(&db, main, &mut io).is_ok());
    assert_eq!(io.out, "1\n2\n3\n");
    let logged = "T info start 1\nT warn item 1 › odd\nT warn a › b › item 2 › odd\nT debug d\nT error e\nT info i\n";
    assert_eq!(io.err, logged.replace("T ", "1970-01-01T00:00:00Z "));
}

/// A module of the file for `Terminal` or `Clock` changes where the messages go and their time.
#[test]
fn a_logger_is_built_on_other_effects() {
    let src = "use std.log { info }
noon: Clock = { now () = 1_798_314_175_766 }
loud: Writes $err = { Channel :: $err; write text = Err (Other text) }
main () := (implicit noon; info \"a\"; (implicit loud; info \"lost\"); println \"done\")
";
    let (db, main) = files(src);
    let mut io = BufferedIo::default();
    assert!(run_file(&db, main, &mut io).is_ok());
    assert_eq!((io.out.as_str(), io.err.as_str()), ("done\n", "2026-12-26T19:42:55Z info a\n"));
}

#[test]
fn times_are_written_as_dates() {
    // Each with its time in seconds: leap days, ends of years and of centuries, and before 1970.
    let times = [
        (0i64, "1970-01-01T00:00:00Z"),
        (951_782_399, "2000-02-28T23:59:59Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (951_868_800, "2000-03-01T00:00:00Z"),
        (1_709_210_096, "2024-02-29T12:34:56Z"),
        (1_735_689_599, "2024-12-31T23:59:59Z"),
        (4_107_542_400, "2100-03-01T00:00:00Z"),
        (-1, "1969-12-31T23:59:59Z"),
        (-2_203_891_200, "1900-03-01T00:00:00Z"),
    ];
    for (seconds, date) in times {
        let src = format!("at: Clock = {{ now () = {seconds} * 1000 }}\nmain () := (implicit at; std.log.info \"a\")\n");
        let (db, main) = files(&src);
        let mut io = BufferedIo::default();
        assert!(run_file(&db, main, &mut io).is_ok());
        assert_eq!(io.err, format!("{date} info a\n"));
    }
}

#[test]
fn golden_diag_logs() {
    let programs = [
        ("a value can't log", "x := std.log.info \"a\"\n"),
        ("not a level", "use std.log { log, at_least }\nmain () := (implicit at_least $warning; log $fatal \"a\")\n"),
        ("not in the list of effects", "f (n: Int) -> Int = (std.log.info \"a\"; n)\n"),
        ("not a text", "main () := std.log.info 5\n"),
        ("two loggers in one block", "use std.log { info, within, at_least }\nmain () := (implicit at_least $warn; implicit within \"a\"; info \"b\")\n"),
    ];
    assert_golden("diag_logs.golden", &all_diagnostics(&programs));
}

#[test]
fn std_io_writers_compose_and_keep_channels_apart() {
    let src = "use std.io { discard, tee, err_to_out, args_from }
prefixed .{W: Writes $out} (tag: String) -> Writes $out = {
    Channel :: $out
    write text = W.write \"$(tag)$(text)\"
}
main () := (
    (implicit args_from [\"one\", \"two\"]; println (args ()));
    println \"a\";
    (implicit discard; println \"hidden\");
    eprintln \"e1\";
    (implicit err_to_out; eprintln \"e2\");
    (implicit tee (prefixed \"1:\") (prefixed \"2:\"); println \"x\");
    println \"end\"
)
";
    let (db, main) = files(src);
    let mut io = BufferedIo::default();
    assert!(run_file(&db, main, &mut io).is_ok());
    assert_eq!(io.out, "[\"one\", \"two\"]\na\ne2\n1:x\n2:x\nend\n");
    assert_eq!(io.err, "e1\n");
}

#[test]
fn std_io_tee_does_not_try_the_second_writer() {
    let src = "use std.io { tee }
prefixed .{W: Writes $out} (tag: String) -> Writes $out = {
    Channel :: $out
    write text = W.write \"$(tag)$(text)\"
}
refuse: Writes $out = { Channel :: $out; write text = Err (Other \"first:$(text)\") }
main () := (implicit tee refuse (prefixed \"second:\"); println \"x\")
";
    let (db, main) = files(src);
    let mut io = BufferedIo::default();
    let out = run_file(&db, main, &mut io).unwrap();
    assert_eq!(io.out, "");
    assert!(format!("{:?}", out.value).contains("first:x"), "{:?}", out.value);
}

struct ScriptedIo {
    out: String,
    err: String,
    values: Vec<i64>,
    next: usize,
}

impl RuntimeIo for ScriptedIo {
    fn write_out(&mut self, text: &str) -> std::io::Result<()> {
        self.out.push_str(text);
        Ok(())
    }

    fn write_err(&mut self, text: &str) -> std::io::Result<()> {
        self.err.push_str(text);
        Ok(())
    }

    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        Ok(None)
    }

    fn args(&self) -> Vec<String> {
        Vec::new()
    }

    fn now(&self) -> i64 {
        0
    }

    fn entropy(&mut self) -> i64 {
        let value = self.values.get(self.next).copied().unwrap_or(0);
        self.next += 1;
        value
    }
}

/// A fake `Entropy` gives 0, 1 and the greatest `Int`: ranges use them without overflow, and an
/// empty range stops with a message.
#[test]
fn std_random_uses_entropy_and_stops_on_empty_range() {
    let src = "use std.random { int_in }
main () := (
    println (int_in (1..=6));
    println (int_in (1..=6));
    println (int_in (1..=6));
    println (int_in (std.int.MIN..=std.int.MAX));
    println (int_in (0..=std.int.MAX))
)
";
    let (db, main) = files(src);
    let mut io = ScriptedIo {
        out: String::new(),
        err: String::new(),
        values: vec![0, 1, 9223372036854775807, 0, 1, 9223372036854775807],
        next: 0,
    };
    assert!(run_file(&db, main, &mut io).is_ok());
    assert_eq!(io.out, "1\n2\n2\n-9223372036854775808\n9223372036854775807\n");
    assert_eq!(io.next, 6);

    for range in ["1..=0", "0..<0", "5..<5"] {
        let src = format!("use std.random {{ int_in }}\nmain () := println (int_in ({range}))\n");
        let (db, main) = files(&src);
        let error = format!("{:?}", run_file(&db, main, &mut BufferedIo::default()).unwrap_err());
        assert!(error.contains(&format!("there is no number in the range {range}")), "{error}");
    }
}

#[test]
fn golden_diag_constants() {
    let programs = [
        ("types with more than one value", "SIZE :: 2 * 512\nPorts :: 80 | 443\nPair T :: T * T\na := SIZE + 1\nb := Ports\nc := Pair\n"),
        ("bounds that aren't constants", "NAME :: \"x\"\nf (n: Int) (k: Int) := case n of\n    | 0..<k => 1\n    | 5..=NAME => 2\n    | _ => 3\n"),
        ("not in the file", "x := std.int.MAXI\ny := std.int.Max\n"),
        ("a private one", "use \"./a.milo\"\nx := a.MAX\n--- a.milo\n@private\nMAX :: 1\n"),
        ("other names for each other", "A :: B\nB :: A\nx := A\n"),
        ("a number that doesn't fit", "BIG :: 9223372036854775808\nx := BIG\n"),
    ];
    assert_golden("diag_constants.golden", &all_diagnostics(&programs));
}

#[test]
fn golden_diag_imports() {
    let programs = [
        ("a file that isn't there", "use \"./nope.milo\"\nx := (import \"../lib/nope.milo\").x\n"),
        ("no ending", "use \"./geo\"\n--- geo.milo\nx := 1\n"),
        ("not relative", "a := import \"geo.milo\"\nb := import \"/geo.milo\"\nc := import \"\"\n--- geo.milo\nx := 1\n"),
        ("a circle", "a := import \"./a.milo\"\n--- a.milo\nuse \"./b.milo\"\nx := b.y\n--- b.milo\nuse \"./a.milo\"\ny := 1\n"),
        ("itself", "use \"./main.milo\"\n"),
        ("syntax errors", "use \"./a.milo\"\nx := a.y\n--- a.milo\ny := )\n"),
        ("not a name", "use \"./my-file.milo\"\nuse \"./2d.milo\" { self }\nuse \"./case.milo\"\n--- my-file.milo\nx := 1\n--- 2d.milo\n--- case.milo\n"),
        ("std as a value", "x := std\nuse std as s\ny := s\n"),
        ("a module that std doesn't have", "x := std.lisst.map\nuse std.lsit\n"),
        ("a module that is planned", "use std.fs { read }\nx := std.trace.probe\n"),
        ("a name that a module of std doesn't have", "use std.list { mapp, turned }\nx := std.list.Mapp\n"),
        ("types of std in messages", "use std.queue\nx: queue.Queue Int = 5\ny := std.list.map 5 show\nz := std.queue.push queue.empty 1 |> std.sequence.to_list |> std.list.sort |> std.list.first |> std.string.trim\n"),
        ("builtin outside of std", "@builtin\nf: Int -> Int\n"),
        ("module as a value", "module := { a := 1 }\nx := module\n"),
    ];
    assert_golden("diag_imports.golden", &all_diagnostics(&programs));
}

/// Each file of `std` has no errors and no warnings in all of what it defines.
#[test]
fn all_of_std_is_checked() {
    for module in milo_syntax::std_modules() {
        let (db, main) = files(&format!("m := std.{module}\n"));
        let out = compile_file(&db, main);
        assert!(out.diagnostics.is_empty(), "{module}: {}", render_diagnostics(&db, &out.diagnostics));
    }
}

/// A program only has what it uses of `std`.
#[test]
fn the_rest_of_std_is_left_out() {
    let (db, main) = files("use std.list\nmain () := println (list.reverse [1])\n");
    let program = compile_file(&db, main).program.unwrap().dump();
    assert!(program.contains("list.turned") && !program.contains("list.sort"), "{program}");
}

#[test]
fn golden_diag_use() {
    let geo = "--- geo.milo
Shape ::= Circle Float | Dot
area x := x
pi := 3.0
@private
helper x := x
@private
Hidden ::= Hidden
inner := { x := 1 }
";
    let with_geo = |src: &str| format!("{src}{geo}");
    let names = with_geo(
        "use \"./geo.milo\"
a := geo.aera 1
b (x: geo.Shap) := x
c := geo.Crcle
d := geo.helper
e (x: geo.Hidden) := x
f x := case x of | geo.Dt => 1
g := geo.pi.x.y
h := geo.nothing.like.it
",
    );
    let picks = with_geo(
        "use \"./geo.milo\" { aera, Crcle, helper, pi as Pi, Dot as dot }
use \"./geo.milo\".* except { pie, Shap }
",
    );
    let unbound = with_geo("use \"./geo.milo\"\na := aera 1\nb := Circle 1.0\nc (s: Shape) := s\nd := helper 1\n");
    let twice = with_geo("use \"./geo.milo\" { area, Shape }\nuse geo { area }\nuse \"./geo.milo\" { self, area, Shape }\n");
    let own = with_geo("use \"./geo.milo\"\nuse \"./geo.milo\" { area, Shape }\ngeo := 1\narea := 2\nShape :: Int\nm := { use geo { pi }; pi := 1 }\n");
    let programs = [
        ("names that a file lacks", names.as_str()),
        ("names to pick", &picks),
        ("names that need the module", &unbound),
        ("brought in twice", &twice),
        ("defined here too", &own),
        (
            "two with `.*`",
            "use \"./a.milo\".*\nuse \"./b.milo\".*\nx := unit\ny (l: Length) := l\nz := (use \"./a.milo\".*; use \"./b.milo\".*; unit)\n--- a.milo\nLength :: Int\nunit := 1\n--- b.milo\nLength :: Float\nunit := 2\n",
        ),
        ("nobody knows its names", "f m := (use m.*; x)\nv := f { x := 1 }\nw := { ..v; y := 1 }\nuse w.*\n"),
        ("nothing to use", "use shape.round\nshapes := { round := { x := 1 } }\n"),
        ("a typo in a parameter's signature", "f (m: { name: String }) := (use m { nam }; nam)\n"),
        ("not a module", "n := 1\nuse n { x, T }\ny := x\nf (t: T) := t\n"),
    ];
    assert_golden("diag_use.golden", &all_diagnostics(&programs));
}

#[test]
fn golden_diag_module_definitions() {
    let programs = [
        ("a clash", "module := { x := 1; T :: Int; y := 2 }\nx := 2\nT :: Int\n@private\ny := 3\n"),
        ("two of them", "module := { x := 1 }\nmodule := { y := 1 }\n"),
        ("nobody knows its names", "f x := x\nmodule := f { y := 1 }\n"),
        ("not a signature", "S :: Int\nmodule: S = 1\n"),
        ("missing members", "module :> { x: Int; y: Int } = import \"./a.milo\"\n--- a.milo\nx := 1\n"),
        ("a name that nobody else sees", "use \"./a.milo\"\nx := a.hidden\ny := a.shown \"\"\n--- a.milo\nmodule :> { shown: Int -> Int } = { shown x = x; hidden := 1 }\n"),
    ];
    assert_golden("diag_module_definitions.golden", &all_diagnostics(&programs));
}

/// `@expect_type` accepts what `milo dump types` prints, names from other files too.
#[test]
fn printed_types_of_files_are_the_types() {
    let (db, main) = sample();
    // `geometry` has private names, and `main` can fail in a way that isn't known yet.
    let types = infer_types(&db, main).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let types: Vec<_> = types.into_iter().filter(|b| b.name != "geometry" && b.name != "main").collect();
    let mut src = String::new();
    let mut seen = Vec::new();
    for line in db.source(main).split_inclusive('\n') {
        let name = line.split([' ', ':']).next().unwrap();
        if let Some(b) = types.iter().find(|b| b.name == name && !seen.contains(&name)) {
            src += &format!("@expect_type = {}\n", b.ty);
            seen.push(&b.name);
        }
        if !line.starts_with("@expect_type") {
            src += line;
        }
    }
    assert!(seen.len() >= 35, "only {} types", seen.len());
    let (mut db, _) = sample();
    let main = db.add_file("tests/programs/files/main.milo", src);
    let report = test_file(&db, main);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

/// Each file sees the names that it wrote.
#[test]
fn golden_diag_across_files() {
    let geo = "--- lib/geo.milo
Shape ::= Circle Float | Square Float
Pt :: { x: Int }
Cube ::= Cube Float
area (s: Shape) := s
pt (p: Pt) := p
";
    let with_geo = |src: &str| format!("{src}{geo}");
    let outside = with_geo(
        "use \"./lib/geo.milo\" as g
use \"./lib/geo.milo\" { Pt, Cube as Box }
a := g.area 1
b := g.pt { x = \"\" }
c (p: Pt) := g.area p
d := g.area (Box 1.0)
e (s: g.Shape) := case s of
    | g.Circle _ => 1
",
    );
    let programs = [
        ("types from outside", outside.as_str()),
        ("inside the other file", "use \"./a.milo\"\nx := a.f 1\n--- a.milo\nShape ::= Circle Float\nf (x: Shape) := x\ny := f 2\nz (s: Shap) := s\n"),
        ("names of the file that is run", "use \"./a.milo\"\nhelper := 1\nMain ::= Root\nx := a.f 1\n--- a.milo\nf x := x + helper\ng () := Root\nh (x: Main) := x\n"),
        ("two files with one name", "use \"./a/len.milo\" as a\nuse \"./b/len.milo\" as b\nf (l: a.Len) := l\nx := f (b.Feet 1)\n--- a/len.milo\nLen ::= Meters Int\n--- b/len.milo\nLen ::= Feet Int\n"),
        ("a file nobody named", "use \"./a.milo\" { deep }\nx: Int = deep\n--- a.milo\nuse \"./b.milo\"\ndeep := b.B\n--- b.milo\nT ::= B\n"),
        ("a sealed file", "use \"./q.milo\" as q\nx: q.Queue Int = [1]\ny := q.size 1\nz (a: q.Quue Int) := a\n--- q.milo\nmodule :> { Queue: Type -> Type; size: Queue 'T -> Int } = {\n    Queue T :: List T\n    size q = 0\n}\n"),
        ("a sealed file, types only", "use \"./q.milo\" as q\nx: q.Queue Int = [1]\ny := q.size 1\n--- q.milo\nmodule :> { Queue: Type -> Type; size: Queue 'T -> Int } = {\n    Queue T :: List T\n    size q = 0\n}\n"),
        ("the names of the prelude", "use \"./a.milo\"\nOption ::= Some | Other\nx := a.f Some\n--- a.milo\nf (x: Option Int) := x\n"),
        ("values that need each other", "use \"./a.milo\"\nx := a.x\n--- a.milo\nx := y + 1\ny := x + 1\n"),
    ];
    let text = all_diagnostics(&programs);
    assert!(!text.contains(['~', '^'].map(|c| format!("`{c}")).join("").as_str()), "{text}");
    assert_golden("diag_across_files.golden", &text);
}

#[test]
fn files_run_once_and_in_the_order_of_their_imports() {
    // A value outside of functions can't print, but it can stop the program. The first one that
    // does says what came first.
    let order = ["c", "a 3", "b", "main"];
    for first in 0..=order.len() {
        let run = |i: usize| if i >= first { "panic" } else { "id" };
        let src = format!(
            "use \"./a.milo\"
use \"./b.milo\"
id (s: String) := s
v := (_ := {} \"main\"; 1)
main () := println (show (v + a.v + b.v))
--- a.milo
id (s: String) := s
one := 1
two := one + 1
three := two + 1
v := (_ := {} \"a $(three)\"; import \"./c.milo\").v
--- b.milo
use \"./c.milo\"
id (s: String) := s
v := (_ := {} \"b\"; c.v)
--- c.milo
id (s: String) := s
v := (_ := {} \"c\"; 1)
",
            run(3),
            run(1),
            run(2),
            run(0)
        );
        match order.get(first) {
            Some(name) => {
                let (db, id) = files(&src);
                let error = run_file(&db, id, &mut BufferedIo::default()).unwrap_err();
                assert!(format!("{error:?}").contains(&format!("panic: {name}")), "{error:?}");
            }
            None => assert_eq!(output(&src), "3\n"),
        }
    }
}

#[test]
fn a_file_is_one_module_for_everyone() {
    // Through another file, through another path, and as a value.
    let src = "use \"./lib/a.milo\"
use \"./lib/../shared.milo\" as again
f (t: a.shared.T) := t
@expect = again.A
x := f again.A
@expect = 2
y := (import \"./shared.milo\").n + a.n
--- lib/a.milo
shared := import \"../shared.milo\"
n := shared.n
--- shared.milo
T ::= A | B
n := 1
";
    assert_tests_pass(src, 2);
}

/// `use m.*` goes by the signature, wherever the value and the signature come from.
#[test]
fn signatures_say_what_a_wildcard_brings_in() {
    let src = "use \"./lib.milo\"
use lib { Named as N }
Named :: { name: String; T: Type; v: T; f: T -> Int; nick?: String; more: { k: Int } }
@expect = \"Ana 3\"
of_a_parameter := (g (m: Named) := (use m.*; h (t: T) := f t; \"$(name) $(h v)\"); g ana)
@expect = 3
of_a_local := (m :> Named = ana; use m.*; f v)
ana := { name := \"Ana\"; T :: Int; v := 1; f x := 3; more := { k := 5 } }
inside := { m :> Named = ana; use m.*; k (x: T) := f x; r := k v }
@expect = 3
of_a_member := inside.r
of_a_field (m: Named) := (use m.more.*; k)
@expect = 5
field := of_a_field ana
sealed :> lib.Named = { T :: String; v = \"abc\"; f s = 9 }
use sealed.*
again (t: T) := f t
@expect = 9
of_a_signature_elsewhere := again v
two :> N = { T :: Int; v = 1; f s = s }
use two { f as f2, v as v2 }
@expect = 1
of_a_signature_from_use := f2 v2
both (m: { x: Int } & { y: Int }) := (use m.*; x + y)
@expect = 3
of_an_intersection := both { x = 1; y = 2 }
@expect_error = $unboundName
without_optional_fields (m: Named) := (use m.*; nick)
--- lib.milo
Named :: { T: Type; v: T; f: T -> Int }
";
    assert_tests_pass(src, 8);
}

/// What a file defines works the same in a file that is imported.
#[test]
fn an_imported_file_can_do_what_any_file_can() {
    let src = "use \"./lib.milo\"
@expect = (3, 5, 1, 7, 3.0)
all := lib.all
@expect = \"k=1 k=2\"
shown := lib.shown
@expect = (3.0, 1)
puns := (lib.puns.pi, lib.puns.k)
@expect = 3
default := lib.option {}
@expect = 4
given := lib.option { n = 4 }
@expect = 8
from_private_names := lib.sum 1
--- lib.milo
Sig :: { T: Type; v: Int; new: T; f: T -> Int }
k := 1
three := 3
geo := import \"./geo.milo\"
sealed :> Sig = { T :: Int; v = 5; new = 0; f x = x + 7 }
use sealed { f as apply, T, new }
use_it (c: Sig) := (use c { T, f }; go (x: T) := f x; go c.new)
typed (t: T) := apply t
all := (three, sealed.v, k, use_it sealed, geo.pi)
shown := \"k=$(k) $(inner k)\"
inner k := (k := k + 1; \"k=$(k)\")
puns := { =geo.pi; =k }
option { n: Int = three } := n
@private
(p1, p2) := (typed new, 1)
sum x := p1 + p2 * x
--- geo.milo
pi := 3.0
";
    assert_tests_pass(src, 6);
}

#[test]
fn names_of_files_do_not_mix_with_others() {
    // A local, a parameter and a module of the file that is run have the names of files.
    let src = "use \"./geometry.milo\" as geo
geometry := { T ::= A; x := 1 }
module_of (geo: { x: Int }) := geo.x
f (t: geometry.T) := t
@expect = 1
a := geometry.x
@expect = 5
b := module_of { x = 5 }
@expect = 7
c := (geometry := geo; geometry.x)
@expect_error = $typeMismatch
d := f geo.A
--- geometry.milo
T ::= A
x := 7
";
    assert_tests_pass(src, 4);
}

#[test]
fn lint_levels_are_those_of_the_file() {
    let file = "T ::= A\nf x := case x of | T as s => 1\n";
    let allow = "@module.lints.as_type_test = $allow\n";
    let lines = |main: &str, other: &str| {
        let (db, main) = files(&format!("{main}use \"./a.milo\"\n{file}--- a.milo\n{other}{file}"));
        compile_file(&db, main).diagnostics.iter().map(|d| db.file_name(d.span.file).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(lines("", ""), ["a.milo", "main.milo"]);
    assert_eq!(lines(allow, ""), ["a.milo"]);
    assert_eq!(lines("", allow), ["main.milo"]);
}

/// Only the bindings of the file that is tested count, and what fails there is reported there.
#[test]
fn attributes_of_other_files_do_nothing() {
    let src = "use \"./a.milo\"
@expect = 2
x := a.v
--- a.milo
@expect = 1
v := 2
@test
t () := False
@expect_type = String
u := 1
@expect_error = $fileNotFound
r := import \"./nope.milo\"
";
    assert_tests_pass(src, 1);
}

#[test]
fn a_binding_can_expect_an_error_about_files() {
    let src = "@expect_error = $fileNotFound
a := import \"./nope.milo\"
@expect_error = $missingField
b := (import \"./a.milo\").w
@expect_error = $missingField
c := (use \"./a.milo\" { w }; w)
@expect_error = $missingField
use \"./a.milo\" { w }
@expect_error = $typeMismatch
d := (use \"./a.milo\"; a.f \"\")
--- a.milo
f x := x + 1
";
    assert_tests_pass(src, 5);
}

#[test]
fn what_is_missing_is_reported_once() {
    // Nothing is said about the names that the missing file would have.
    assert_eq!(codes("use \"./nope.milo\" { a, T }\nx: T = a\n"), ["$fileNotFound"]);
    assert_eq!(codes("use \"./a.milo\" { b }\nx := b + b\n--- a.milo\n"), ["$missingField"]);
    assert_eq!(codes("use std.lists { map }\nx := map [1] show\ny := map\n"), ["$missingField"]);
    // But other mistakes are.
    assert_eq!(codes("use \"./a.milo\"\nx := a.b\ny := nope\n--- a.milo\n"), ["$missingField", "$unboundName"]);
}

#[test]
fn hovering_shows_the_names_of_the_file() {
    let src = "use \"./geo.milo\" { Shape }\nuse \"./geo.milo\" as g\nx := g.dot\ny := g.pt\n--- geo.milo\nShape ::= Dot\nPt ::= Pt Shape\ndot: Shape = Dot\npt := Pt dot\n";
    let (db, main) = files(src);
    let at = |needle: &str| type_at(&db, main, src.find(needle).unwrap() as u32).map(|t| t.ty);
    assert_eq!(at("x :=").as_deref(), Some("Shape"));
    assert_eq!(at("y :=").as_deref(), Some("g.Pt Shape"));
    let geo = db.find("./geo.milo").unwrap();
    assert_eq!(type_at(&db, geo, db.source(geo).find("pt :=").unwrap() as u32).unwrap().ty, "Pt Shape");
}

#[test]
fn imports_are_found_without_resolving_them() {
    let src = "use \"./a.milo\"\nuse implicit \"../b.milo\"\nx := \"$((import \"./lib/c.milo\").v) d.milo\"\ny := import \"std\"\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("src/main.milo", src);
    assert_eq!(imported_files(&db, id), ["src/a.milo", "b.milo", "src/lib/c.milo"]);
}
