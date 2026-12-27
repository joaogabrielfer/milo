//! The passes of `milo-opt`: what they do, and what they have to leave alone. `milo_opt::check`
//! runs after each of them in every other test too.

use milo_driver::{compile_file, optimized_file, optimized_file_with, passes_as_json, run_file, run_stages, test_file_with, Effects, EffectsOf, InMemoryDb, PassPlan, Passes, RunFailure, Setup};
use milo_ir::{IrExprKind, IrProgram};
use milo_vm::BufferedIo;

/// The body of `f` as `milo dump optimized-ir` shows it.
fn whole(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    optimized_file(&db, file).program.unwrap_or_else(|| panic!("{src}")).dump()
}

fn optimized(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let dump = optimized_file(&db, file).program.unwrap_or_else(|| panic!("{src}")).dump();
    let mut lines = dump.lines().skip_while(|l| !l.contains(" f (arity"));
    lines.nth(1).unwrap_or_else(|| panic!("no `f` in {dump}")).trim().to_string()
}

fn run(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let mut io = BufferedIo::default();
    match run_file(&db, file, &mut io) {
        Ok(_) => io.out,
        Err(RunFailure::Runtime(e)) => format!("{}{}", io.out, e.message),
        Err(RunFailure::Compile(ds)) => panic!("{src}\ndoesn't compile: {ds:?}"),
    }
}

#[test]
fn constants_are_evaluated() {
    let cases = [
        ("f () := 2 * 3 + 4", "10"),
        ("f () := 1.5 * 2.0", "3.0"),
        ("f () := \"a\" <> \"b\"", "\"ab\""),
        ("f () := not (1 < 2 and \"a\" == \"b\")", "true"),
        ("f x := if 1 > 2 then x else 7", "7"),
        ("f x := \"a$(1 + 1)b$(show x)\"", "(concat_all [\"a2b\", (call local#0.show [local#1])])"),
        // Values from the top level, and what follows from them.
        ("limit := 60 * 60\nhalf := limit / 2\nf x := x + half", "(local#0 Add 1800)"),
        // These stop the program, but only when they run.
        ("f () := 1 / 0", "(1 Div 0)"),
        ("f () := 9_223_372_036_854_775_807 + 1", "(9223372036854775807 Add 1)"),
    ];
    for (src, expected) in cases {
        let got = optimized(src);
        assert!(got == expected || got == expected.replace("true", "True"), "{src}\n{got}");
    }
}

#[test]
fn small_functions_go_where_they_are_called() {
    assert_eq!(optimized("double x := x * 2\nf y := double y + double 3"), "((local#0 Mul 2) Add 6)");
    // What a small function calls is in the copies too, in whatever order they are written.
    let chain = optimized("f y := b y\nb x := a (x + 1)\na x := x * 2");
    assert!(chain.contains("Mul 2") && !chain.contains("call"), "{chain}");
    // A function that calls itself stays, and so does one that is long.
    assert!(optimized("down n := if n == 0 then 0 else down (n - 1)\nf y := down y").contains("tail_call global#0"));
}

/// A loop that asks for a `Sequence` is the built-in one where the prelude gives it.
#[test]
fn loops_over_built_in_types_take_nothing_apart() {
    let each = "stop x := if x == 3 then Err x else ()\neach xs := for x in xs => stop x\n";
    for source in ["1..=9", "[1, 2]"] {
        let got = whole(&format!("{each}f () := each ({source})\n"));
        // `each` itself is still there, for a caller that nobody knows.
        assert!(got.contains("(for ") && got.matches("(loop ").count() == 1, "{source}: {got}");
    }
    let own = "Up ::= Up Int\nimplicit Sequence Up = { Item :: Int; uncons (Up n) = Cons n (Up (n + 1)) }\n";
    let got = whole(&format!("{own}{each}f () := each (Up 1)\n"));
    assert!(!got.contains("(for ") && got.matches("(loop ").count() == 2, "{got}");
}

#[test]
fn inlined_calls_do_the_same() {
    let cases = [
        // The arguments are evaluated once, in order, also if the body doesn't use them.
        (
            "say x := (_ := println (show x); x)\nsecond a b := b\nswap a b := (b, a)
main () := (println (show (second (say 1) (say 2))); println (show (swap (say 3) (say 4))))",
            "1\n2\n2\n3\n4\n(4, 3)\n",
        ),
        // The same function twice, and in its own argument.
        (
            "pair x := (y := x + 1; (x, y))\nfst (a, _) := a\nmain () := println (show (pair (fst (pair 1)), pair 2))",
            "((1, 2), (2, 3))\n",
        ),
        // A closure in the body captures an argument that is a constant.
        ("adder n := \\x => x + n\nmain () := println (show ((adder 2) 3, (adder 4) 5))", "(5, 9)\n"),
        // `?` leaves the body, and not the caller.
        (
            "half n := if n % 2 == 0 then n / 2 else Err $odd\nnext n := (h := half n ?; h + 1)
main () := println (show (next 4, next 3, (next 6) ?? 0))",
            "(3, Err $odd, 4)\n",
        ),
        // `?!` returns from the function, so it stays one.
        (
            "half n := if n % 2 == 0 then n / 2 else Err $odd\nnext n := (h := half n ?!; h + 1)
main () := println (show (next 4, next 3))",
            "(3, Err $odd)\n",
        ),
        // A call that isn't last any more, and the other way round.
        ("g x := x * 2\nh x := g x\nk x := h x + 1\nmain () := println (show (k 5))", "11\n"),
        ("big n := if n == 0 then \"done\" else step n\nstep n := big (n - 1)\nmain () := println (big 100_000)", "done\n"),
        // Patterns, alternatives and loops bring their own locals.
        (
            "one m := case m of | (1, x) | (x, 1) => x | _ => 0
each xs := for x in xs => println (show x)
main () := (println (show (one (1, 5), one (6, 1), one (2, 3))); each [one (1, 7), 8])",
            "(5, 6, 0)\n7\n8\n",
        ),
        ("f x := x / 0\nmain () := (println \"a\"; println (show (f 1)))", "a\ninteger division by zero"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(src), expected, "{src}");
    }
}

fn body_json(src: &str, name: &str, without: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let passes = Passes::without(without).unwrap();
    let program = optimized_file_with(&db, file, &passes).program.unwrap_or_else(|| panic!("{src}"));
    let id = program
        .globals
        .iter()
        .find(|g| g.name == name && g.fn_id.is_some())
        .and_then(|g| g.fn_id)
        .or_else(|| program.functions.iter().find(|f| f.name == name).map(|f| f.id))
        .unwrap_or_else(|| panic!("no `{name}` in {src}"));
    milo_ir::json::expr(&program.functions[id.0 as usize].body)
}

#[test]
fn aggregates_in_locals_are_scalar_replaced() {
    // A module, tuple and constructor stored in locals that are only read through their fields.
    let module = "f () := (m := { x := say 1; y := say 2 }; m.x + m.y)
say n := (_ := println (show n); n)
main () := println (show (f ()))
";
    let body = body_json(module, "f", "constants,specialize,inline,fold");
    assert!(!body.contains("MakeModule") && !body.contains("GetField"), "{body}");
    assert_eq!(run(module), "1\n2\n3\n");

    let tuple = "say n := (_ := println (show n); n)\nf () := ((a, b) := (say 3, say 4); a + b)
main () := println (show (f ()))
";
    let body = body_json(tuple, "f", "constants,specialize,inline,fold");
    assert!(!body.contains("Tuple"), "{body}");
    assert_eq!(run(tuple), "3\n4\n7\n");

    // An unused constructor still evaluates its arguments, in order.
    let ctor = "say n := (_ := println (show n); n)\nf () := (x := Pair (say 5) (say 6); 0)
Pair ::= Pair Int Int
main () := println (show (f ()))
";
    let body = body_json(ctor, "f", "constants,specialize,inline,fold");
    assert!(!body.contains("MakeCtor"), "{body}");
    assert_eq!(run(ctor), "5\n6\n0\n");
}

#[test]
fn sroa_keeps_evaluation_order_and_errors() {
    let src = "say n := (_ := println (show n); n)
main () := ((a, b) := (say 1, 10 / 0); a + b)
";
    assert_eq!(run(src), "1\ninteger division by zero");

    // A field expression that stops the program stops before the fields after it.
    let src = "say n := (_ := println (show n); n)
main () := (
    m := { x := say 7; y := 1 / 0; z := say 8 };
    println (show (m.x + m.z))
)
";
    assert_eq!(run(src), "7\ninteger division by zero");
}

#[test]
fn sroa_leaves_escaping_aggregates_alone() {
    // Passed as a whole, captured, or matched as a `case` scrutinee.
    let passed = "swap (a, b) := (b, a)
main () := (
    t := (1, 2);
    (x, y) := swap t;
    println \"$(x) $(y)\"
)
";
    let body = body_json(passed, "main", "constants,specialize,inline,fold");
    assert!(body.contains("Tuple"), "{body}");
    assert_eq!(run(passed), "2 1\n");

    let captured = "main () := (
    t := (1, 2);
    get := \\() => (t, t);
    println (show (get ()))
)
";
    let body = body_json(captured, "main", "constants,specialize,inline,fold");
    assert!(body.contains("Tuple") && body.contains("MakeClosure"), "{body}");
    assert_eq!(run(captured), "((1, 2), (1, 2))\n");

    let matched = "main () := (
    t := (1, 2);
    x := case t of | (a, b) => a + b;
    println (show x)
)
";
    let body = body_json(matched, "main", "constants,specialize,inline,fold");
    assert!(body.contains("Tuple") && body.contains("Case"), "{body}");
    assert_eq!(run(matched), "3\n");
}

#[test]
fn records_and_tuples_in_tail_calls_are_unboxed() {
    let record = "State :: { a: Int; b: Int }
step n (s: State) -> State = if n == 0 then s else step (n - 1) { a = s.a + 1; b = s.b - 1 }
main () := (end := step 5 { a = 0; b = 10 }; println \"$(end.a) $(end.b)\")
";
    let dump = whole(record);
    assert!(dump.contains("step$unboxed"), "{dump}");
    let worker = body_json(record, "step$unboxed", "fold");
    assert!(!worker.contains("GetField"), "{worker}");
    assert_eq!(run(record), "5 5\n");

    let tuple = "walk n (a, b) := if n == 0 then (a, b) else walk (n - 1) (a + 1, b - 1)
main () := println (show (walk 5 (0, 10)))
";
    let dump = whole(tuple);
    assert!(dump.contains("walk$unboxed"), "{dump}");
    assert_eq!(run(tuple), "(5, 5)\n");
}

/// What a caller gives can have other fields than the records that the function makes.
#[test]
fn unboxing_keeps_what_the_caller_gave() {
    let without = "g n p := if n == 0 then p.x else g (n - 1) { x := p.x + 1; c := 1 }
main () := println \"$(g 0 { x := 1 }) $(g 3 { x := 1 })\"
";
    assert!(whole(without).contains("g$unboxed"));
    assert_eq!(run(without), "1 4\n");

    let more = "f n p := if n == 0 then p else f (n - 1) { x := p.x + 1; y := p.y }
z_of p := case p of | { z: Int } => z | _ => 0
main () := println \"$(z_of (f 0 { x := 1; y := 2; z := 3 })) $(z_of (f 1 { x := 1; y := 2; z := 3 }))\"
";
    assert!(whole(more).contains("f$unboxed"));
    assert_eq!(run(more), "3 0\n");
}

#[test]
fn unboxing_works_with_captures_and_reconstructs_returns() {
    let src = "State :: { a: Int; b: Int }
make base := (
    walk n (s: State) := if n == 0 then s else walk (n - 1) { a = s.a + base; b = s.b - 1 };
    walk
)
main () := (
    w := make 2;
    end := w 5 { a = 0; b = 10 };
    println \"$(end.a) $(end.b)\"
)
";
    let dump = whole(src);
    assert!(dump.contains("walk$unboxed"), "{dump}");
    assert_eq!(run(src), "10 5\n");
}

#[test]
fn unboxing_keeps_evaluation_order_and_errors() {
    // The argument before the record is evaluated before the record's fields.
    let order = "State :: { a: Int; b: Int }
say n := (_ := println (show n); n)
step .{W: Writes $out} (s: State) n -> State =
    if n == 0 then s else step { a = say (s.a + 1); b = say (s.b + 10) } (say (n - 1))
main () := (end := step { a = 0; b = 0 } 2; println (show (end.a + end.b)))
";
    assert!(whole(order).contains("step$unboxed"));
    assert_eq!(run(order), "1\n10\n1\n2\n20\n0\n22\n");

    // A failing field stops after the earlier argument and fields, and before the later ones.
    let error = "State :: { a: Int; b: Int }
say n := (_ := println (show n); n)
step .{W: Writes $out} n (s: State) -> State =
    if n == 0 then s else step (say (n - 1)) { a = say 100; b = 10 / (n - 1) }
main () := (end := step 1 { a = 0; b = 0 }; println \"$(end.a) $(end.b)\")
";
    assert!(whole(error).contains("step$unboxed"));
    assert_eq!(run(error), "0\n100\ninteger division by zero");
}

#[test]
fn unboxing_leaves_unsupported_parameters_alone() {
    // Too many fields.
    let fields: Vec<String> = (0..9).map(|i| format!("f{i}: Int")).collect();
    let init: Vec<String> = (0..9).map(|i| format!("f{i} = {i}")).collect();
    let update: Vec<String> = (0..9).map(|i| format!("f{i} = s.f{i} + 1")).collect();
    let src = format!(
        "Big :: {{ {} }}
step n (s: Big) -> Big = if n == 0 then s else step (n - 1) {{ {} }}
main () := (end := step 2 {{ {} }}; println (show end.f0))
",
        fields.join("; "),
        update.join("; "),
        init.join("; ")
    );
    assert!(!whole(&src).contains("step$unboxed"), "{}", whole(&src));
    assert_eq!(run(&src), "2\n");

    // An early return from the whole function.
    let early = "State :: { a: Int; b: Int }
step n (s: State) -> State =
    if n == 0 then s
    else (
        v := (Some s) ?!;
        step (n - 1) { a = v.a + 1; b = v.b - 1 }
    )
main () := (end := step 2 { a = 0; b = 2 }; println \"$(end.a) $(end.b)\")
";
    assert!(!whole(early).contains("step$unboxed"), "{}", whole(early));
    assert_eq!(run(early), "2 0\n");
}

/// Reading a value too early stops the program, also if the value is a constant.
#[test]
fn constants_are_not_known_before_their_turn() {
    let src = "late := 1\nmain () := println (show late)\n";
    assert_eq!(run(src), "1\n");
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", "f x := x\na := f 1\nlate := 5\ng () := late + 1\n");
    let program = optimized_file(&db, file).program.unwrap();
    let g = program.functions.iter().find(|f| f.name == "g").unwrap();
    // `a` calls a function first, which might have read `late`.
    let reads_it = matches!(&g.body.kind, IrExprKind::Binary { lhs, .. } if matches!(lhs.kind, IrExprKind::Global(_)));
    assert!(reads_it, "{:?}", g.body);
}

#[test]
fn check_finds_broken_programs() {
    let program = |src: &str| {
        let mut db = InMemoryDb::new();
        let file = db.add_file("test.milo", src);
        compile_file(&db, file).program.unwrap()
    };
    let error = |mut p: IrProgram, change: &dyn Fn(&mut IrProgram)| {
        assert_eq!(milo_opt::check(&p), Ok(()));
        change(&mut p);
        milo_opt::check(&p).unwrap_err()
    };
    let one = "f x := (y := x; y)\nmain () := ()";
    assert_eq!(error(program(one), &|p| p.functions[0].body.kind = IrExprKind::Local(1)), "in `f`, local#1 is read where it isn't defined");
    assert_eq!(error(program(one), &|p| p.functions[0].num_locals = 1), "in `f`, local#1 is not one of the locals");
    assert_eq!(error(program(one), &|p| p.functions[0].body.kind = IrExprKind::Global(9)), "in `f`, global#9 doesn't exist");
    let twice = |p: &mut IrProgram| {
        let IrExprKind::Block { stmts, .. } = &mut p.functions[0].body.kind else { panic!() };
        stmts.push(stmts[0].clone());
    };
    assert_eq!(error(program(one), &twice), "in `f`, local#1 is defined twice");
    let not_last = |p: &mut IrProgram| {
        let body = p.functions[0].body.clone();
        p.functions[0].body.kind = IrExprKind::Tuple(vec![body.clone(), body]);
    };
    assert_eq!(error(program("f x := f x\nmain () := ()"), &not_last), "in `f`, a tail call isn't the last thing");
}

/// What `f` can do, as `milo dump optimized-ir` says it.
fn effects(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let program = optimized_file(&db, file).program.unwrap_or_else(|| panic!("{src}"));
    let f = program.globals.iter().rfind(|g| g.name == "f").and_then(|g| g.fn_id).expect("an `f`");
    EffectsOf::new(&program).function(f).to_string()
}

#[test]
fn functions_have_effects() {
    let cases = [
        ("f (x: Float) := 2.0 * x * x", "pure"),
        ("f (x: Float) (y: Float) := x * y + 1.0", "pure"),
        ("f (a, b) := (b, [a])", "pure"),
        ("f (x: Int) := x == 1 and not (x < 0)", "pure"),
        ("f x := x + 1", "pure, may stop"),
        // Nothing says that they are floats.
        ("f (x: Float) (y: Float) := x * y", "pure, may stop"),
        // Its `Panics` decides what happens.
        ("f (o: Option Int) := o !!", "calls, may stop"),
        ("f (x: Int) := if x == 0 then todo \"later\" else 1", "pure, may stop"),
        ("f x := case x of\n    | Some y => y\n    | _ => 0", "pure"),
        // A loop with its call at the end doesn't pile up calls.
        ("f x := f x", "pure, may not end"),
        ("f (x: Int) := if x == 0 then True else g x\ng x := f x", "pure, may not end"),
        ("f (n: Int) -> List Int = [n, ..f n]", "pure, may stop, may not end"),
        ("spin x := spin x\nf x := (spin x, 1)", "pure, may not end"),
        ("f g x := g x", "calls"),
        ("f x := println x", "calls"),
        ("f (x: Int) := println x", "calls"),
        ("f () := (\\x => x) 1", "pure"),
        ("use_it g := g 1\nf x := use_it (\\n => n)", "pure"),
        ("m := { half := \\(x: Int) => x == 2 }\nf x := m.half x", "pure"),
        ("main () := f 1\nf .{W: Writes $out} (x: Int) := println x", "writes"),
        // Making a function that does something isn't doing it.
        ("f x := \\y => (x + y)", "pure"),
        ("f .{C: Clock} () := C.now ()", "calls"),
    ];
    let wrong: Vec<_> = cases.iter().map(|(src, expected)| (src, expected, effects(src))).filter(|(_, e, found)| *e != found).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    // The copies for the root are known to write and read.
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", "say x := println x\nmain () := (say 1; say (args ()))\n");
    let program = optimized_file(&db, file).program.expect("a program");
    // `main_fn` also makes the message of an error.
    let main = program.globals.iter().find(|g| g.name == "main").and_then(|g| g.fn_id);
    let main = EffectsOf::new(&program).function(main.expect("a main"));
    assert_eq!(main.to_string(), "writes, reads");
    assert!(!main.is_pure() && main.has(Effects::WRITES) && !main.has(Effects::STOPS));
}

/// A pass can't change what a program does, so neither can leaving it out.
#[test]
fn every_pass_can_be_left_out() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/programs");
    let programs: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "milo"))
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    let run_all = &|without: &str| {
        let setup = Setup { passes: Passes::without(without).unwrap(), ..Setup::default() };
        let mut count = 0;
        for src in &programs {
            let mut db = InMemoryDb::new();
            let file = db.add_file("test.milo", src.as_str());
            for r in test_file_with(&setup, &db, file).results {
                assert!(r.passed, "without {without}: {} {:?}", r.name, r.detail);
                count += 1;
            }
        }
        count
    };
    std::thread::scope(|s| {
        let runs = ["constants", "specialize", "fuse", "inline", "unbox", "fold", "all"].map(|without| s.spawn(move || run_all(without)));
        for r in runs {
            assert!(r.join().unwrap() > 200);
        }
    });
    let wrong = Passes::without("fold,folds").unwrap_err();
    assert_eq!(wrong, "there is no pass `folds`; they are `constants`, `specialize`, `fuse`, `inline`, `unbox`, `fold` and `all`");
}

/// `milo dump passes`: the whole program, and then what each pass changed.
#[test]
fn passes_as_lines_of_json() {
    let src = "Shape ::= Dot | Circle Float
limit := 60 * 2
double x := x * 2
f x := double x + limit
g s := case s of
    | Circle r if r > -0.0 => (r, \"\\\"$(r)\\\"\\n\")
    | _ => (0.5, \"\")
main () := [f 1, 2]
";
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let program = compile_file(&db, file).program.expect("a program");
    let json = passes_as_json(program, &Passes::default());
    let lines: Vec<&str> = json.lines().collect();
    let starts = ["lowering", "constants", "specialize", "fuse", "inline", "unbox", "fold"].map(|p| format!("{{\"after\":\"{p}\","));
    assert!(lines.len() == 7 && lines.iter().zip(&starts).all(|(l, s)| l.starts_with(s)), "{json}");
    for (line, part) in [
        (0, r#""body":["Binary","Add",["Call",["Global",1],[["Local",0]],false],["Global",0]]"#),
        (0, r#"["List",[["Call",["Global",2],[["Int",1]],false],["Int",2]],["MakeCtor",0,[]]]"#),
        (0, r#"["String","\"\n"]"#),
        (1, r#""functions":[{"id":1,"name":"f","arity":1,"locals":1,"effects":["may stop"],"#),
        (4, r#"["Binary","Add",["Binary","Mul",["Local",0],["Int",2]],["Int",120]]"#),
    ] {
        assert!(lines[line].contains(part), "{part}\n{}", lines[line]);
    }
}

/// What a program prints and how it stops, without some passes.
fn run_without(src: &str, without: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let setup = Setup { passes: Passes::without(without).unwrap(), ..Setup::default() };
    let mut io = BufferedIo::default();
    let program = compile_file(&db, file).program.unwrap_or_else(|| panic!("{src}"));
    match run_stages(&setup, program, &mut io, vec![]).0 {
        Ok(_) => io.out,
        Err(RunFailure::Runtime(e)) => format!("{}{}", io.out, e.message),
        Err(RunFailure::Compile(ds)) => panic!("{src}\n{ds:?}"),
    }
}

#[test]
fn pipelines_are_one_loop() {
    let fused = |src: &str| whole(src).contains(" loop (arity");
    let program = |pipeline: &str| format!("use std {{ list, range }}\nf xs k := {pipeline}\nmain () := println (show (f [1, 2, 3, 4] 2))\n");
    for (pipeline, printed) in [
        ("xs |> list.map (_ * k) |> list.sum 0", "20\n"),
        ("xs |> list.filter (_ > k) |> list.map (_ + 1)", "[4, 5]\n"),
        ("xs |> list.filter (_ > k) |> list.length", "2\n"),
        ("1..=k |> range.to_list |> list.map (_ * k) |> list.sum 0", "6\n"),
        ("xs |> map (_ + k) |> list.fold 1 (\\a b => a * b)", "360\n"),
    ] {
        let src = program(pipeline);
        assert!(fused(&src), "{src}");
        assert_eq!(run(&src), printed, "{src}");
    }
}

#[test]
fn pipelines_keep_the_order_of_what_can_be_seen() {
    // All of the first step prints before the second one starts.
    let prints = "use std { list }
say x := (_ := println \"a$(x)\"; x)
also x := (_ := println \"b$(x)\"; x)
main () := println (show ([1, 2] |> list.map say |> list.map also |> list.sum 0))
";
    assert_eq!(run(prints), "a1\na2\nb1\nb2\n3\n");

    // The first step fails for a later item than the second one, but it runs first.
    for (first, second, message) in [
        ("10 / (x - 3)", "x % (x - 10)", "integer division by zero"),
        ("x * 2", "x % (x - 4)", "integer remainder by zero"),
        ("x + 9_223_372_036_854_775_805", "x - 1", "integer overflow in `3 + 9223372036854775805`"),
    ] {
        let src = format!(
            "use std {{ list }}\nf xs := xs |> list.map (\\x => {first}) |> list.map (\\x => {second}) |> list.sum 0\nmain () := (println \"start\"; println (show (f [1, 2, 3])))\n"
        );
        assert!(whole(&src).contains(" loop (arity"), "{src}");
        assert_eq!(run(&src), format!("start\n{message}"), "{src}");
        assert_eq!(run_without(&src, "fuse"), run(&src), "{src}");
    }
}

#[test]
fn an_error_deep_in_pipelines_is_found_once() {
    // Each level would run what is below it twice, which is 2^60 times in all.
    let src = "use std { list }
deep (n: Int) -> Int = if n == 0 then 1 / n else [n] |> list.map (\\k => deep (k - 1)) |> list.sum 0
main () := println (show (deep 60))
";
    assert_eq!(run(src), "integer division by zero");
}

/// `--pass-plan` controls `inline`'s per-function limit and `specialize`'s cloning gate without
/// changing program behaviour.
#[test]
fn pass_plan_controls_inlining_and_specialization() {
    let opt = |src: &str, plan_json: &str| {
        let mut db = InMemoryDb::new();
        let file = db.add_file("test.milo", src);
        let plan = PassPlan::from_json(plan_json).unwrap();
        let passes = Passes::default().with_plan(plan);
        optimized_file_with(&db, file, &passes).program.unwrap().dump()
    };

    // 1. Deny inlining a tiny helper (`inline_limit: 0`).
    let tiny = "double x := x * 2\nf y := double y + 1\n";
    assert!(!opt(tiny, "{}").contains("call global#"));
    let denied = opt(tiny, r#"{"by_name": {"double": {"inline_limit": 0}}}"#);
    assert!(denied.contains("call global#0"), "expected `double` call to stay out-of-line:\n{denied}");

    // 2. Lift `inline_limit` so a medium helper (> 12 exprs) gets inlined by `by_hash`.
    let medium = "mix x := (a := x + 1; b := a * 3; c := b - 2; d := c + a; d * 2 + b)\nf y := mix y\n";
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", medium);
    let lowered = compile_file(&db, file).program.unwrap();
    let mix_fn = lowered.functions.iter().find(|f| f.name == "mix").unwrap();
    let mix_hash = milo_opt::body_hash(&mix_fn.body);

    let default_dump = opt(medium, "{}");
    assert!(default_dump.contains("tail_call global#0"), "medium helper should not inline at default SMALL=12:\n{default_dump}");
    let boosted = opt(medium, &format!(r#"{{"by_hash": {{"{mix_hash}": {{"inline_limit": 36}}}}}}"#));
    assert!(!boosted.contains("tail_call global#0"), "medium helper should inline with limit 36:\n{boosted}");

    // 3. Deny specialization for a higher-order function (`allow_specialize: false`).
    let poly = "apply g x := g (g x)\ninc x := x + 1\nmain () := println (show (apply inc 5))\n";
    let spec_on = opt(poly, r#"{"by_name": {"apply": {"allow_specialize": true}}}"#);
    let spec_off = opt(poly, r#"{"by_name": {"apply": {"allow_specialize": false}, "apply_unused": {"allow_specialize": true}}}"#);
    let count_apply = |d: &str| d.lines().filter(|l| l.contains(" apply (arity")).count();
    assert!(count_apply(&spec_on) >= 2, "expected specialized copy of `apply`:\n{spec_on}");
    assert_eq!(count_apply(&spec_off), 1, "expected no specialized copy of `apply`:\n{spec_off}");

    // 4. `allow_specialize: false` must still run with the exact same result (and must not break
    // mandatory closure capture specialization).
    let with_closure = "apply g x := (h := \\y => g y; h x)\ninc x := x + 1\nmain () := println (show (apply inc 5))\n";
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", with_closure);
    let plan = PassPlan::from_json(r#"{"defaults": {"allow_specialize": false, "inline_small_limit": 0}}"#).unwrap();
    let setup = Setup { passes: Passes::default().with_plan(plan), ..Setup::default() };
    let program = compile_file(&db, file).program.unwrap();
    let mut io = BufferedIo::default();
    let (res, _) = milo_driver::run_stages(&setup, program, &mut io, Vec::new());
    assert!(res.is_ok());
    assert_eq!(io.out, "6\n");
}

/// `inline_calls` allows force-inlining a helper at a hot callsite while keeping cold callsites
/// out-of-line, and forbidding inlining of a tiny helper at a specific callsite.
#[test]
fn pass_plan_inline_calls_are_per_callsite() {
    let opt = |src: &str, plan_json: &str| {
        let mut db = InMemoryDb::new();
        let file = db.add_file("test.milo", src);
        let plan = PassPlan::from_json(plan_json).unwrap();
        let passes = Passes::default().with_plan(plan);
        optimized_file_with(&db, file, &passes).program.unwrap().dump()
    };
    let fn_body = |dump: &str, name: &str| -> String {
        let header = format!(" {name} (arity");
        let mut lines = dump.lines().skip_while(|l| !l.contains(&header));
        lines.nth(1).unwrap_or_else(|| panic!("no `{name}` in {dump}")).trim().to_string()
    };

    // Medium callee (> 12 exprs) with `inline_limit: 0`, force-inlined ONLY in `hot`.
    let src = "\
mix x := (a := x + 1; b := a * 3; c := b - 2; d := c + a; d * 2 + b)
tiny x := x * 2
hot y := mix y + tiny y
cold y := mix y + tiny y
main () := println (show (hot 5 + cold 5))
";
    let plan = r#"{
        "by_name": {"mix": {"inline_limit": 0}},
        "inline_calls": {
            "hot": {"mix": true},
            "cold": {"tiny": false}
        }
    }"#;
    let dump = opt(src, plan);
    let hot = fn_body(&dump, "hot");
    let cold = fn_body(&dump, "cold");
    // `hot` inlined BOTH `mix` (forced) and `tiny` (default small) -> no calls left.
    assert!(!hot.contains("call global#"), "expected `hot` to inline `mix` and `tiny`: {hot}\nfull:\n{dump}");
    // `cold` kept BOTH `mix` (`inline_limit: 0`, not forced) and `tiny` (force-noinline) as calls.
    assert_eq!(cold.matches("call global#").count(), 2, "expected `cold` to keep both calls: {cold}\nfull:\n{dump}");

    // Behaviour matches default execution.
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let setup = Setup { passes: Passes::default().with_plan(PassPlan::from_json(plan).unwrap()), ..Setup::default() };
    let program = compile_file(&db, file).program.unwrap();
    let mut io = BufferedIo::default();
    let (res, _) = milo_driver::run_stages(&setup, program, &mut io, Vec::new());
    assert!(res.is_ok());
    assert_eq!(io.out, run(src));
}

/// `allow_fuse` and `allow_unbox` gate `fuse` and `unbox` per function (or via defaults)
/// without changing program behaviour.
#[test]
fn pass_plan_controls_fusion_and_unboxing() {
    let opt = |src: &str, plan_json: &str| {
        let mut db = InMemoryDb::new();
        let file = db.add_file("test.milo", src);
        let plan = PassPlan::from_json(plan_json).unwrap();
        let passes = Passes::default().with_plan(plan);
        optimized_file_with(&db, file, &passes).program.unwrap().dump()
    };
    let run_with_plan = |src: &str, plan_json: &str| {
        let mut db = InMemoryDb::new();
        let file = db.add_file("test.milo", src);
        let plan = PassPlan::from_json(plan_json).unwrap();
        let setup = Setup { passes: Passes::default().with_plan(plan), ..Setup::default() };
        let program = compile_file(&db, file).program.unwrap();
        let mut io = BufferedIo::default();
        let (res, _) = milo_driver::run_stages(&setup, program, &mut io, Vec::new());
        assert!(res.is_ok());
        io.out
    };

    // 1. `allow_fuse`: disable fusion for `f` by name and via defaults, and re-enable by hash.
    let pipe = "use std { list }\nf xs k := xs |> list.map (_ * k) |> list.sum 0\nmain () := println (show (f [1, 2, 3, 4] 2))\n";
    assert!(opt(pipe, "{}").contains(" loop (arity"));
    let no_fuse_name = opt(pipe, r#"{"by_name": {"f": {"allow_fuse": false}}}"#);
    assert!(!no_fuse_name.contains(" loop (arity"), "expected `f` not to fuse:\n{no_fuse_name}");
    assert_eq!(run_with_plan(pipe, r#"{"by_name": {"f": {"allow_fuse": false}}}"#), "20\n");

    let no_fuse_default = opt(pipe, r#"{"defaults": {"allow_fuse": false}}"#);
    assert!(!no_fuse_default.contains(" loop (arity"), "expected default `allow_fuse: false` to block fusion:\n{no_fuse_default}");

    // Grab the specialized `f`'s body hash right before `fuse` (after `constants` + `specialize`).
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", pipe);
    let pre_fuse = optimized_file_with(&db, file, &Passes::without("fuse,inline,unbox,fold").unwrap()).program.unwrap();
    let f_hash = milo_opt::body_hash(&pre_fuse.functions.iter().rfind(|f| f.name == "f").unwrap().body);
    let fused_by_hash = opt(
        pipe,
        &format!(r#"{{"defaults": {{"allow_fuse": false}}, "by_name": {{"f": {{"allow_fuse": false}}}}, "by_hash": {{"{f_hash}": {{"allow_fuse": true}}}}}}"#),
    );
    assert!(fused_by_hash.contains(" loop (arity"), "expected `by_hash` to re-enable fusion:\n{fused_by_hash}");

    // 2. `allow_unbox`: disables both loop-carried unboxing (`step$unboxed`) and local SROA.
    let loop_rec = "State :: { a: Int; b: Int }
step n (s: State) -> State = if n == 0 then s else step (n - 1) { a = s.a + 1; b = s.b - 1 }
main () := (end := step 5 { a = 0; b = 10 }; println \"$(end.a) $(end.b)\")
";
    assert!(opt(loop_rec, "{}").contains("step$unboxed"));
    let no_unbox_name = opt(loop_rec, r#"{"by_name": {"step": {"allow_unbox": false}}}"#);
    assert!(!no_unbox_name.contains("step$unboxed"), "expected `step` not to unbox:\n{no_unbox_name}");
    assert_eq!(run_with_plan(loop_rec, r#"{"by_name": {"step": {"allow_unbox": false}}}"#), "5 5\n");

    let no_unbox_default = opt(loop_rec, r#"{"defaults": {"allow_unbox": false}}"#);
    assert!(!no_unbox_default.contains("step$unboxed"), "expected default `allow_unbox: false` to block unboxing:\n{no_unbox_default}");

    // Local SROA respects `allow_unbox: false` (by name and by hash before `unbox`).
    let sroa = "say n := (_ := println (show n); n)\nf () := (m := { x := say 1; y := say 2 }; m.x + m.y)\nmain () := println (show (f ()))\n";
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", sroa);
    let pre_unbox = optimized_file_with(&db, file, &Passes::without("constants,specialize,inline,unbox,fold").unwrap()).program.unwrap();
    let sroa_hash = milo_opt::body_hash(&pre_unbox.functions.iter().find(|f| f.name == "f").unwrap().body);
    let mut passes_no_unbox = Passes::without("constants,specialize,inline,fold").unwrap();
    passes_no_unbox.set_plan(PassPlan::from_json(&format!(r#"{{"by_hash": {{"{sroa_hash}": {{"allow_unbox": false}}}}}}"#)).unwrap());
    let kept_mod = optimized_file_with(&db, file, &passes_no_unbox).program.unwrap();
    let f_body = milo_ir::json::expr(&kept_mod.functions.iter().find(|f| f.name == "f").unwrap().body);
    assert!(f_body.contains("MakeModule") && f_body.contains("GetField"), "expected SROA to be skipped: {f_body}");
    assert_eq!(run_with_plan(sroa, r#"{"by_name": {"f": {"allow_unbox": false}}}"#), "1\n2\n3\n");
}
