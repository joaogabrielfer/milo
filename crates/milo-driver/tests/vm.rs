//! The bytecode compiler and the VM: values that move, long and deep values, and errors.

use milo_driver::{run_file, test_file, InMemoryDb, RunFailure};
use milo_vm::BufferedIo;

/// What a program prints, or the error that stops it, and how deep its calls went.
fn run(src: &str) -> (Result<String, String>, usize) {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let mut io = BufferedIo::default();
    match run_file(&db, file, &mut io) {
        Ok(out) => (Ok(io.out), out.max_frame_depth),
        Err(RunFailure::Runtime(e)) => (Err(format!("{}{}", io.out, e.message)), 0),
        Err(RunFailure::Compile(ds)) => panic!("{src}\ndoesn't compile: {ds:?}"),
    }
}

fn prints(src: &str, expected: &str) {
    assert_eq!(run(src).0.as_deref(), Ok(expected), "{src}");
}

fn stops(src: &str, expected: &str) {
    assert_eq!(run(src).0, Err(expected.to_string()), "{src}");
}

#[test]
fn values_that_move() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/programs/values.milo");
    let mut db = InMemoryDb::new();
    let file = db.add_file("values.milo", std::fs::read_to_string(path).unwrap());
    let report = test_file(&db, file);
    let failed: Vec<_> = report.results.iter().filter(|r| !r.passed).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(report.results.len(), 10);
}

/// Making, comparing, showing and freeing a value must not take a stack frame for each level.
#[test]
fn long_and_deep_values() {
    prints(
        "build n acc := if n == 0 then acc else build (n - 1) [n, ..acc]
main () := (a := build 300_000 []; b := build 300_000 []; println (show (a == b)); println (show ([0, ..a] == b)))
",
        "True\nFalse\n",
    );
    prints(
        "Deep ::= End | More Deep
build (n: Int) (acc: Deep) -> Deep = if n == 0 then acc else build (n - 1) (More acc)
main () := (a := build 300_000 End; b := build 300_000 End; println (show (a == b)))
",
        "True\n",
    );
    prints("main () := (f x := More_ x; println (show [[1], [], [2, 3]]))\nW ::= More_ Int\n", "[[1], [], [2, 3]]\n");
    let items: Vec<String> = (0..2_000).map(|i| i.to_string()).collect();
    let list = items.join(", ");
    prints(&format!("xs := [{list}]\nmain () := println (show xs)\n"), &format!("[{list}]\n"));
    prints(&format!("list n := [n, {list}]\nmain () := println (show (list 7))\n"), &format!("[7, {list}]\n"));
}

#[test]
fn tail_calls_take_no_frames() {
    let loops = [
        // A function that calls itself, others that call each other, and a value in a local.
        "go n := if n == 0 then \"done\" else go (n - 1)\nmain () := println (go 100_000)\n",
        "even n := if n == 0 then \"done\" else odd (n - 1)\nodd n := if n == 0 then \"odd\" else even (n - 1)\nmain () := println (even 100_000)\n",
        "main () := (k := 1; go n := if n == 0 then \"done\" else go (n - k); println (go 100_000))\n",
        "step f n := if n == 0 then \"done\" else f f (n - 1)\nmain () := println (go 100_000)\ngo n := if n == 0 then \"done\" else (g := \\m => go m; g (n - 1))\n",
    ];
    for src in loops {
        let (out, depth) = run(src);
        assert_eq!(out.as_deref(), Ok("done\n"), "{src}");
        assert!(depth <= 2, "{src}\ntook {depth} frames");
    }
}

#[test]
fn errors_keep_what_was_printed_before() {
    stops("main () := (println \"a\"; println (show (1 / 0)))\n", "a\ninteger division by zero");
    stops("main () := (println \"a\"; println (show (1 % 0)))\n", "a\ninteger remainder by zero");
    stops("f x := x * x\nmain () := println (show (f 4_000_000_000))\n", "integer overflow in `4000000000 * 4000000000`");
    stops("f x := x - 1\nmain () := println (show (f (-9223372036854775807 - 1)))\n", "integer overflow in `-9223372036854775808 - 1`");
    stops("f x := -x\nmain () := println (show (f (-9223372036854775807 - 1)))\n", "integer overflow in unary negation");
    stops("main () := (println \"a\"; panic \"b\")\n", "a\npanic: b");
    stops("main () := (println \"a\"; todo \"b\")\n", "a\ntodo: b");
}

/// Operands are evaluated from left to right, also when the first one is a local that is read
/// later, and what isn't needed isn't evaluated.
#[test]
fn order_of_evaluation() {
    prints(
        "say x := (_ := println (show x); x)
main () := (
    println (show (say 1 - say 2 * say 3));
    println (show (say 1, say 2, say 3));
    println (show (say 1 > 2 and say 3 > 2 or say 4 > 2));
    k := 5;
    println (show (k + say k));
    println (show (case (say 1, say 2) of | (2, _) => \"no\" | (1, n) if say n == 2 => \"yes\" | _ => \"no\"))
)
",
        "1\n2\n3\n-5\n1\n2\n3\n(1, 2, 3)\n1\n4\nTrue\n5\n10\n1\n2\n2\nyes\n",
    );
}

/// A `for` reads the locals from outside again in each round.
#[test]
fn loops_keep_what_the_next_round_needs() {
    prints(
        "main () := (
    xs := [1, 2];
    text := \"t\";
    for x in xs => for (a, b) in [(x, xs), (3, [x])] => println \"$(text) $(show a) $(show b)\";
    for c in \"añ\" => println (c <> text)
)
",
        "t 1 [1, 2]\nt 3 [1]\nt 2 [1, 2]\nt 3 [2]\nat\nñt\n",
    );
}

/// A recursion that never ends stops with an error, and not when the memory runs out.
#[test]
fn recursion_has_a_limit() {
    let many = "stack overflow: 1000000 calls are waiting for another one to return";
    stops("f x := 1 + f (x + 1)\nmain () := (println \"a\"; println (show (f 0)))\n", &format!("a\n{many}"));
    stops("main () := (k := 1; f x := k + f (x + 1); println (show (f 0)))\n", many);
    prints("count n := if n == 0 then 0 else 1 + count (n - 1)\nmain () := println (show (count 900_000))\n", "900000\n");

    // Calls with a lot of locals stop earlier.
    let params: Vec<String> = (0..200).map(|i| format!("(x{i}: Int)")).collect();
    let args: Vec<String> = (0..200).map(|i| format!("x{i}")).collect();
    let zeros = "0 ".repeat(200);
    let src = format!("f {} -> Int = 1 + f {}\nmain () := println (show (f {zeros}))\n", params.join(" "), args.join(" "));
    let error = run(&src).0.unwrap_err();
    assert!(error.starts_with("stack overflow: ") && error != many, "{error}");
}
