//! The passes of `milo-opt`: what they do, and what they have to leave alone. `milo_opt::check`
//! runs after each of them in every other test too.

use milo_driver::{compile_file, optimized_file, run_file, InMemoryDb, RunFailure};
use milo_ir::{IrExprKind, IrProgram};
use milo_vm::BufferedIo;

/// The body of `f` as `milo dump optimized-ir` shows it.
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
        ("f x := \"a$(1 + 1)b$(show x)\"", "(concat_all [\"a2b\", (call builtin:show [local#0])])"),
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
