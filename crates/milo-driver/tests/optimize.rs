//! The passes of `milo-opt`: what they do, and what they have to leave alone. `milo_opt::check`
//! runs after each of them in every other test too.

use milo_driver::{
    compile_file, optimized_file, optimized_file_with, passes_as_json, run_file, test_file_with, Effects, EffectsOf, InMemoryDb, PassPlan, Passes, RunFailure, Setup,
};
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
        let runs = ["constants", "specialize", "inline", "fold", "all"].map(|without| s.spawn(move || run_all(without)));
        for r in runs {
            assert!(r.join().unwrap() > 200);
        }
    });
    let wrong = Passes::without("fold,folds").unwrap_err();
    assert_eq!(wrong, "there is no pass `folds`; they are `constants`, `specialize`, `inline`, `fold` and `all`");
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
    let starts = ["lowering", "constants", "specialize", "inline", "fold"].map(|p| format!("{{\"after\":\"{p}\","));
    assert!(lines.len() == 5 && lines.iter().zip(&starts).all(|(l, s)| l.starts_with(s)), "{json}");
    for (line, part) in [
        (0, r#""body":["Binary","Add",["Call",["Global",1],[["Local",0]],false],["Global",0]]"#),
        (0, r#"["List",[["Call",["Global",2],[["Int",1]],false],["Int",2]],["MakeCtor",0,[]]]"#),
        (0, r#"["String","\"\n"]"#),
        (1, r#""functions":[{"id":1,"name":"f","arity":1,"locals":1,"effects":["may stop"],"#),
        (3, r#"["Binary","Add",["Binary","Mul",["Local",0],["Int",2]],["Int",120]]"#),
    ] {
        assert!(lines[line].contains(part), "{part}\n{}", lines[line]);
    }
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
