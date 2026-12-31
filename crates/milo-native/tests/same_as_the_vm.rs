//! Machine code has to do what the VM does. Both run the same programs here, and everything that a
//! program can show is compared: what it prints, its result, and the error that stops it.

use milo_driver::{build_program, compile_file, run_built, run_program_with, test_file_with, Backend, InMemoryDb, Passes, RunFailure};
use milo_ir::{BitOp, IrBinOp, IrExpr, IrExprKind, IrProgram};
use milo_syntax::FileId;
use milo_vm::BufferedIo;
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// As `milo` does, on a large stack.
fn on_a_large_stack(f: fn()) {
    std::thread::Builder::new().stack_size(1 << 28).spawn(f).unwrap().join().unwrap();
}

fn compiled(db: &InMemoryDb, file: FileId) -> IrProgram {
    let compiled = compile_file(db, file);
    compiled.program.unwrap_or_else(|| panic!("doesn't compile: {:?}", compiled.diagnostics))
}

/// What a program prints and its result, or what it prints and the error.
fn run(backend: Backend, program: &IrProgram) -> (String, Result<String, String>) {
    let mut io = BufferedIo::default();
    let result = match run_program_with(backend, program.clone(), &mut io, Vec::new()) {
        Ok(out) => Ok(out.value.to_string()),
        Err(RunFailure::Runtime(e)) => Err(e.message),
        Err(RunFailure::Compile(_)) => unreachable!("it is compiled"),
    };
    (io.out, result)
}

/// The same for what `milo build` saves, which another process loads.
fn run_saved(program: &IrProgram) -> (String, Result<String, String>) {
    let saved = build_program(program.clone(), &Passes::default());
    let run = move || {
        let mut io = BufferedIo::default();
        let result = run_built(&saved, &mut io);
        (io.out, result.map(|v| v.to_string()).map_err(|e| e.message))
    };
    // Constructors and names have new numbers in a new thread, as in a new process.
    std::thread::Builder::new().stack_size(1 << 28).spawn(run).unwrap().join().unwrap()
}

/// Runs `main ()` and the tests of a file in both ways. Returns how many tests there were.
fn same(name: &str, db: &InMemoryDb, file: FileId) -> usize {
    let program = compiled(db, file);
    let vm = run(Backend::Vm, &program);
    assert_eq!(run(Backend::Native, &program), vm, "{name}");
    assert_eq!(run_saved(&program), vm, "{name}, saved");
    let [native, vm] = [Backend::Native, Backend::Vm].map(|b| {
        let report = test_file_with(&b.into(), db, file);
        report.results.into_iter().map(|r| (r.name, r.passed, r.detail)).collect::<Vec<_>>()
    });
    assert_eq!(native, vm, "the tests of {name}");
    vm.len()
}

fn source(src: &str) -> IrProgram {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    compiled(&db, file)
}

fn milo_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            milo_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "milo") {
            out.push(path);
        }
    }
    out.sort();
}

#[test]
fn programs() {
    on_a_large_stack(|| {
        let mut tests = 0;
        let mut files = Vec::new();
        milo_files(&root().join("tests/programs"), &mut files);
        for path in files {
                let mut db = InMemoryDb::new();
                // Imports are relative to the file.
                let mut near = Vec::new();
                milo_files(path.parent().unwrap(), &mut near);
                let mut main = None;
                for p in near {
                    let id = db.add_file(p.to_str().unwrap(), fs::read_to_string(&p).unwrap());
                    if p == path {
                        main = Some(id);
                    }
                }
                let name = path.display().to_string();
                if compile_file(&db, main.unwrap()).program.is_some() {
                    tests += same(&name, &db, main.unwrap());
                }
        }
        assert!(tests > 300, "only {tests} tests");
    });
}

/// The examples of the reference.
#[test]
fn reference() {
    on_a_large_stack(|| {
        let mut blocks = 0;
        for entry in fs::read_dir(root().join("reference")).unwrap() {
            let path = entry.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            let mut files: Vec<(String, String)> = Vec::new();
            for block in text.split("```milo\n").skip(1) {
                let code = block.split("```").next().unwrap();
                // A block may be a file for the ones after it.
                let first = code.lines().next().unwrap_or_default();
                if let Some(name) = first.strip_prefix("// ").filter(|n| n.ends_with(".milo") && !n.contains(' ')) {
                    files.push((format!("reference/{name}"), code.into()));
                    continue;
                }
                let mut db = InMemoryDb::new();
                for (name, code) in &files {
                    db.add_file(name, code);
                }
                let id = db.add_file("reference/block.milo", code);
                same(&format!("{}:\n{code}", path.display()), &db, id);
                blocks += 1;
            }
        }
        assert!(blocks > 100, "only {blocks} blocks");
    });
}

/// Programs that stop, in every way that machine code has to look for.
#[test]
fn errors() {
    let programs = [
        ("main () := (println \"a\"; println (show (1 / 0)))", "integer division by zero"),
        ("f x y := x % y\nmain () := (println \"a\"; println (show (f 1 0)))", "integer remainder by zero"),
        ("f x y := x + y\nmain () := println (show (f 9223372036854775807 1))", "integer overflow in `9223372036854775807 + 1`"),
        ("f x y := x - y\nmain () := println (show (f (0 - 9223372036854775807) 2))", "integer overflow in `-9223372036854775807 - 2`"),
        ("f x y := x * y\nmain () := println (show (f 4_000_000_000 4_000_000_000))", "integer overflow in `4000000000 * 4000000000`"),
        // The only division that doesn't fit.
        ("f x y := x / y\nmain () := println (show (f (0 - 9223372036854775807 - 1) (0 - 1)))", "integer overflow in `-9223372036854775808 / -1`"),
        ("f x := -x\nmain () := println (show (f (0 - 9223372036854775807 - 1)))", "integer overflow in unary negation"),
        ("main () := (println \"a\"; todo)", "todo: not yet implemented"),
        ("main () := (println \"a\"; todo \"later\")", "todo: later"),
        ("k := run (\\x => late + x)\nrun f := f 1\nlate := 5 + run (\\_ => k)\nmain () := ()", "`late` is used before it has a value"),
        // One loop for both steps, of which the first would stop later than the second.
        (
            "use std { list }\nf xs := xs |> list.map (\\x => 10 / (x - 3)) |> list.map (\\x => x % (x + 10)) |> list.sum 0\nmain () := (println \"a\"; println (show (f [2, 3])))",
            "integer division by zero",
        ),
        // Fused loops that stop partway, with borrowed heap values the slow path uses again.
        (
            "use std { list }\nf s xs t g := xs |> list.map (\\x => (s <> show x, t, g x, [x], 10 / (x - 3))) |> list.filter (\\(a, b, c, d, y) => a != s and b != t and c > 0 and d != [] and y > 0) |> list.length\nmain () := (s := \"a\"; xs := [1, 2, 3, 4]; t := (\"b\", [5]); g := \\x => x + 1; println (show (f s xs t g)))",
            "integer division by zero",
        ),
        (
            "use std { list }\nf a b xs := xs |> list.map (\\x => (a <> b <> show x, 10 / (x - 3))) |> list.filter (\\(s, y) => s != \"\" and y > 0) |> list.length\nmain () := (s := \"k\"; println (show (f s s [1, 2, 3, 4])))",
            "integer division by zero",
        ),
        (
            "use std { list }\ninner ys := ys |> list.map (\\y => y + 1) |> list.sum 0\nf xs := xs |> list.map (\\x => inner [x, 2, 3] + 100 / (x - 4)) |> list.sum 0\nmain () := println (show (f [1, 2, 3, 4]))",
            "integer division by zero",
        ),
        (
            "use std { list, range }\ninner ys := ys |> list.map (\\y => y + 1) |> list.sum 0\nf xs := xs |> list.map (\\x => inner [x, 2, 3] + 100 / (x - 4_000)) |> list.sum 0\nmain () := println (show (f (range.to_list (1..=4_000))))",
            "integer division by zero",
        ),
        (
            "use std { list }\nf xs := xs |> list.map (\\x => 100 / (x - 3)) |> list.fold (0, []) (\\(a, ys) x => (a + x, [x, ..ys]))\nmain () := println (show (f [1, 2, 3, 4]))",
            "integer division by zero",
        ),
        ("f n := if n == 0 then 0 else 1 + f (n - 1)\nmain () := println (show (f 2_000_000))", ""),
    ];
    for (src, expected) in programs {
        let src = &format!("{src}\n");
        let program = source(src);
        let [native, vm] = [Backend::Native, Backend::Vm].map(|b| run(b, &program));
        assert_eq!(native.0, vm.0, "{src}");
        let saved = run_saved(&program);
        assert_eq!(saved.0, vm.0, "{src}");
        let [native, vm, saved] = [native, vm, saved].map(|r| r.1.expect_err(src));
        if expected.is_empty() {
            // How many calls there is room for is not the same.
            for e in [native, vm, saved] {
                assert!(e.contains("calls"), "{src}{e}");
            }
        } else {
            assert_eq!(native, expected, "{src}");
            assert_eq!(vm, expected, "{src}");
            assert_eq!(saved, expected, "{src}");
        }
    }
}

/// Fused pipelines (`Attempt`/`TryFn`) that succeed, with heap values used again and again.
#[test]
fn attempts() {
    let programs = [
        (
            "use std { list }\nmk s xs := (add := \\n => n + 1; xs |> list.map (\\x => (s <> show x, [x], add x)) |> list.filter (\\(p, _, n) => p != s and n > 0) |> list.length)\ngo n acc := if n == 0 then acc else (keep := [n]; go (n - 1) (acc + mk \"k\" keep))\nmain () := println (show (go 3 0))\n",
            "3\n",
        ),
        (
            "use std { list }\nf a b xs := xs |> list.map (\\x => a <> b <> show x) |> list.filter (_ != \"\") |> list.length\nmain () := (s := \"k\"; println (show (f s s [1, 2, 3])); println (f s s [1]))\n",
            "3\n1\n",
        ),
        (
            "use std { list }\ninner ys := ys |> list.map (\\y => y + 1) |> list.sum 0\nf xs := xs |> list.map (\\x => inner [x, 2, 3]) |> list.sum 0\ngo n acc := if n == 0 then acc else (xs := [n % 7, n % 5]; go (n - 1) (acc + f xs))\nmain () := println (show (go 3 0))\n",
            "60\n",
        ),
        (
            "use std { list }\nf xs := xs |> list.map (\\x => x + 1) |> list.fold (0, []) (\\(a, ys) x => (a + x, [x, ..ys]))\nmain () := println (show (f [1, 2, 3]))\n",
            "(9, [4, 3, 2])\n",
        ),
    ];
    for (src, expected) in programs {
        let program = source(src);
        let vm = run(Backend::Vm, &program);
        assert_eq!(vm.0, expected, "{src}");
        assert!(vm.1.is_ok(), "{src}");
        assert_eq!(run(Backend::Native, &program), vm, "{src}");
        assert_eq!(run_saved(&program), vm, "{src}, saved");
    }
}

/// Machine code uses the stack of its thread, which is small here.
#[test]
fn tail_calls_take_no_stack() {
    let loops = [
        "go n := if n == 0 then \"done\" else go (n - 1)\nmain () := println (go 3_000_000)\n",
        "even n := if n == 0 then \"done\" else odd (n - 1) 0 0 0 0\nodd n a b c d := if n == 0 then \"odd\" else even (n - 1)\nmain () := println (even 3_000_000)\n",
        "main () := (k := 1; go n := if n == 0 then \"done\" else go (n - k); println (go 3_000_000))\n",
        "step f n := if n == 0 then \"done\" else f f (n - 1)\nmain () := println (step step 3_000_000)\n",
        "main () := (k := 1; m := { a n := if n == 0 then \"done\" else b (n - k) 7; b n m := if n == m then a n else a n }; println (m.a 3_000_000))\n",
    ];
    for src in loops {
        let program = source(src);
        assert_eq!(run(Backend::Native, &program).0, "done\n", "{src}");
    }
}

/// Every number of values that machine code treats in its own way, with and without other owners.
#[test]
fn cells() {
    let mut src = String::from("main () := (\n");
    let mut functions = String::new();
    for n in 1..=5 {
        let names = |p: &str| (0..n).map(|i| format!("{p}{i}")).collect::<Vec<_>>();
        let head = format!("K{n} {}", names("a").join(" "));
        functions += &format!("T{n} ::= K{n}{} deriving Showable\n", " (List Int)".repeat(n));
        // Changes one part and keeps the others: in place if nobody else has the value.
        let more: Vec<String> = names("a").iter().enumerate().map(|(i, a)| if i == 0 { format!("[1, ..{a}]") } else { a.clone() }).collect();
        functions += &format!(
            "more{n} v := case v of\n  | {head} => K{n} {}\n",
            more.iter().map(|m| format!("({m})")).collect::<Vec<_>>().join(" ")
        );
        functions += &format!("go{n} v n := if n == 0 then v else go{n} (more{n} v) (n - 1)\n");
        functions += &format!("last{n} v := case v of\n  | {head} => a{}\n", n - 1);
        let first = format!("K{n}{}", " [7]".repeat(n));
        src += &format!("  v{n} := {first};\n  println (show (go{n} v{n} 3));\n  println (show v{n});\n  println (show (go{n} ({first}) 3));\n  println (show (last{n} (go{n} v{n} 2)));\n");
    }
    src += "  println \"end\"\n)\n";
    let src = functions + &src;
    let program = source(&src);
    let native = run(Backend::Native, &program);
    assert_eq!(native, run(Backend::Vm, &program), "{src}");
    assert_eq!(native, run_saved(&program), "{src}");
    assert!(native.0.contains("K3 [1, 1, 1, 7] [7] [7]\nK3 [7] [7] [7]\n"), "{}", native.0);
}

/// Every kind of constant and of test for a type, which `build` has to save.
#[test]
fn saved_constants() {
    let src = r#"Shape ::= Dot | Circle Float | Rect Int Int | Six Int Int Int Int Int Int deriving Showable
implicit Showable { z: $here } = derive
implicit Showable { x: Int; y: { z: $here } } = derive
values := [(1, "a\n", 2.5), (-9223372036854775808, "", -0.0)]
deep := [[Some [Dot]], [None], []]
many := (Dot, Circle 1.5, Rect 1 2, Six 1 2 3 4 5 6, True, $here, (), [1, 2, 3])
functions := (Circle, \x => x + 1)
made f x := f x
kind v := case v of
    | (n: Int) => "int $(n)"
    | $here => "atom"
    | 2.5 => "two and a half"
    | "text" => "text"
    | True => "yes"
    | (_: Float | Bool) => "float or bool"
    | (_: { x: Int }) => "x"
    | (_: String) => "string"
    | Some (_: Int) => "some int"
    | (_, _) => "pair"
    | _ => "other"
main () := (
    println (show values);
    println (show deep);
    println (show many);
    (c, f) := functions;
    println (show (made c 2.5, made f 2));
    println (show [kind 1, kind $here, kind 2.5, kind "text", kind True, kind False, kind { x := 1 }, kind "", kind (Some 1), kind (1, 2), kind Dot, kind ()]);
    println (show { x := 1; y := { z := $here } })
)
"#;
    let program = source(src);
    let vm = run(Backend::Vm, &program);
    assert!(vm.0.contains(r#"["int 1", "atom", "two and a half", "text", "yes", "float or bool", "x", "string", "some int", "pair", "other", "other"]"#), "{}", vm.0);
    assert_eq!(run_saved(&program), vm);
}

/// No program can write these, so they take the place of `*`.
#[test]
fn bits() {
    fn put(e: &mut IrExpr, bits: BitOp) {
        if let IrExprKind::Binary { op: op @ IrBinOp::Mul, .. } = &mut e.kind {
            *op = IrBinOp::Bits(bits);
        }
        e.for_each_child_mut(&mut |c| put(c, bits));
    }
    const EDGES: [i64; 9] = [0, 1, -1, 5, -77, 63, 64, i64::MAX, i64::MIN + 1];
    let list = EDGES.map(|n| n.to_string()).join(", ");
    // Once where it knows that they are numbers, and once where it doesn't.
    let known = format!("main () := (for a in [{list}] => for b in [{list}] => println (show ((a + 0) * (b + 0))))");
    let unknown = format!("f a b := a * b\nmain () := (for a in [{list}] => for b in [{list}] => println (show (f a b)))");
    for op in [BitOp::And, BitOp::Or, BitOp::Xor, BitOp::Shl, BitOp::Shr, BitOp::Min, BitOp::Max] {
        let expected: String = EDGES.iter().flat_map(|a| EDGES.map(|b| format!("{}\n", op.of(*a, b)))).collect();
        for src in [&known, &unknown] {
            let mut program = source(src);
            program.functions.iter_mut().for_each(|f| put(&mut f.body, op));
            for (out, result) in [run(Backend::Vm, &program), run(Backend::Native, &program), run_saved(&program)] {
                assert_eq!((out, result.is_ok()), (expected.clone(), true), "{op:?}\n{src}");
            }
        }
        // A pass that is wrong about the type gets an error, not a wrong number.
        let mut program = source("f a b := a * b\nmain () := println (show (f 1.5 2.0))\n");
        program.functions.iter_mut().for_each(|f| put(&mut f.body, op));
        let vm = run(Backend::Vm, &program);
        assert!(vm.1.is_err(), "{op:?}");
        assert_eq!(run(Backend::Native, &program), vm);
    }
}
