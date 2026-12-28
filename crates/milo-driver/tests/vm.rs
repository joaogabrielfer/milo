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

#[test]
fn values_with_many_parts() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/programs/large_values.milo");
    let mut db = InMemoryDb::new();
    let file = db.add_file("large_values.milo", std::fs::read_to_string(path).unwrap());
    let report = test_file(&db, file);
    let failed: Vec<_> = report.results.iter().filter(|r| !r.passed).map(|r| (&r.name, &r.detail)).collect();
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(report.results.len(), 7, "{:?}", report.diagnostics);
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
        "Deep ::= End | More Deep deriving Eq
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
    stops("use std.math\nmain () := println (show (math.pow_int 2 63))\n", "integer overflow in `2147483648 * 4294967296`");
    stops("use std.math\nmain () := println (show (math.pow_int 2 (-1)))\n", "panic: this was reached: pow_int takes a non-negative exponent");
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

// ---- Reuse in place ------------------------------------------------------------------------------

/// The same as `prints`, for a program that builds `reused` values in the memory of old ones.
fn reuses(src: &str, expected: &str, reused: usize) {
    // Only debug builds count them.
    #[cfg(debug_assertions)]
    let before = milo_vm::reused_cells();
    prints(src, expected);
    #[cfg(debug_assertions)]
    assert_eq!(milo_vm::reused_cells() - before, reused, "{src}");
    let _ = reused;
}

const TREE: &str = "Tree ::= Leaf | Node Tree Int Tree deriving Showable
grow (n: Int) -> Tree = if n == 0 then Leaf else Node (grow (n - 1)) n (grow (n - 1))
insert (t: Tree) (x: Int) -> Tree = case t of
    | Leaf => Node Leaf x Leaf
    | Node l v r =>
        if x < v then Node (insert l x) v r
        else if x > v then Node l v (insert r x)
        else t
";

#[test]
fn a_value_that_nobody_else_has_is_updated_in_place() {
    let bump = "build n acc := if n == 0 then acc else build (n - 1) [n, ..acc]
bump [] := []
bump [x, ..xs] := [x + 1, ..bump xs]
";
    reuses(&format!("{bump}main () := println (show (bump (bump (build 5 []))))\n"), "[3, 4, 5, 6, 7]\n", 10);
    // The first list is still needed, so only the copy of it can change.
    reuses(
        &format!("{bump}main () := (a := build 5 []; b := bump (bump a); println (show a); println (show b))\n"),
        "[1, 2, 3, 4, 5]\n[3, 4, 5, 6, 7]\n",
        5,
    );
    // The part that both lists share stays, and so does everything after it.
    reuses(
        &format!("{bump}main () := (a := build 2 []; b := [9, ..a]; println (show (bump b)); println (show a))\n"),
        "[10, 2, 3]\n[1, 2]\n",
        1,
    );
}

/// Writing types changes nothing: the ones of a parameter need no test, and a test only looks. The
/// first value of each is a constant, which stays.
#[test]
fn values_with_written_types_are_updated_in_place_too() {
    let go = "go k b := if k == 0 then b else go (k - 1) (step b)\n";
    let boxed = "Box ::= Box Int (List Int) deriving Showable\n";
    for step in ["step (Box n xs) := Box (n + 1) xs", "step (Box n xs: Box) -> Box = Box (n + 1) xs", "step ((Box n xs: Box): Box) := Box (n + 1) xs"] {
        reuses(&format!("{boxed}{go}{step}\nmain () := println (go 5 (Box 1 [2]))\n"), "Box 6 [2]\n", 4);
    }
    // Here the types are tested, because the value can be something else.
    let either = "step (p: (Int * String) | (String * Int)) := case p of
    | ((n: Int), (s: String)) => (s <> \"!\", n + 1)
    | ((s: String), (n: Int)) => (n + 1, s <> \"?\")
";
    reuses(&format!("{either}{go}main () := println (go 3 (1, \"a\"))\n"), "(\"a!?!\", 4)\n", 2);
    // Something else still has the first one.
    reuses(&format!("{either}{go}main () := (p := (1, \"a\"); println (go 3 p); println p)\n"), "(\"a!?!\", 4)\n(1, \"a\")\n", 2);
}

#[test]
fn a_branch_frees_what_only_the_others_need() {
    reuses(
        &format!("{TREE}main () := println (show (insert (insert (grow 2) 5) 0))\n"),
        "Node (Node (Node Leaf 0 Leaf) 1 Leaf) 2 (Node Leaf 1 (Node Leaf 5 Leaf))\n",
        4,
    );
    // `t` itself is the result of the last branch.
    reuses(&format!("{TREE}main () := println (show (insert (grow 1) 1))\n"), "Node Leaf 1 Leaf\n", 0);
    reuses(
        &format!("{TREE}main () := (a := grow 1; b := insert a 7; c := insert a 0; println (show [a, b, c]))\n"),
        "[Node Leaf 1 Leaf, Node Leaf 1 (Node Leaf 7 Leaf), Node (Node Leaf 0 Leaf) 1 Leaf]\n",
        0,
    );
}

#[test]
fn nested_patterns_give_all_their_cells() {
    let rotate = format!(
        "{TREE}rotate (t: Tree) -> Tree = case t of
    | Node (Node a x b) y c => Node a (x + 10) (Node b (y + 10) c)
    | other => other
"
    );
    reuses(
        &format!("{rotate}main () := println (show (rotate (grow 2)))\n"),
        "Node Leaf 11 (Node Leaf 12 (Node Leaf 1 Leaf))\n",
        2,
    );
    // Something else has the inner one, but not the outer one.
    reuses(
        &format!("{rotate}main () := (a := grow 1; println (show (rotate (Node a 5 Leaf))); println (show a))\n"),
        "Node Leaf 11 (Node Leaf 15 Leaf)\nNode Leaf 1 Leaf\n",
        1,
    );
}

/// One value must not give its cell twice, however many patterns or names it has.
#[test]
fn a_cell_is_used_once() {
    // Matched twice.
    let twice = "P ::= P Int Int | Q Int Int deriving Showable
f (t: P) -> P * P = case t of
    | P a b => (case t of | P c d => (P (a + 1) d, P (b + 1) c) | Q c d => (Q c d, Q d c))
    | Q a b => (P a b, P b a)
main () := (n := 3; println (show (f (P n (n + 1)))))
";
    prints(twice, "(P 4 4, P 5 3)\n");
    // In two places of the same tuple.
    let both = "P ::= P Int Int | Q Int Int deriving Showable
f (t: P) -> P * P = case (t, t) of
    | (P a b, P c d) => (P (a + 1) d, P (b + 1) c)
    | _ => (t, t)
main () := (n := 3; println (show (f (P n (n + 1)))))
";
    prints(both, "(P 4 4, P 5 3)\n");
    // One value waits in the cell while a branch frees more of them.
    let waits = "P ::= P Int Int | Q Int Int deriving Showable
f (s: P) (t: P) (z: Bool) -> P * P = case (s, t) of
    | (P a b, P c d) => (P (a + c) 0, if z then P (b + d) 1 else t)
    | _ => (s, t)
main () := (n := 3; println (show (f (P n 4) (P n 5) True)); println (show (f (P n 4) (P n 5) False)))
";
    prints(waits, "(P 6 0, P 9 1)\n(P 6 0, P 3 5)\n");
}

#[test]
fn patterns_that_fail_leave_the_value_whole() {
    prints(
        "P ::= P Int Int deriving Showable
f (t: P) -> P = case t of
    | P 1 b => P b 1
    | P a b if a > b => P (a * 10) b
    | P a 2 => P 2 a
    | whole => whole
main () := (n := 1; for p in [P n 5, P (n + 6) 3, P (n - 1) 2, P (n + 1) 9] => println (show (f p)))
",
        "P 5 1\nP 70 3\nP 2 0\nP 2 9\n",
    );
}

#[test]
fn an_update_of_a_module_can_be_in_place() {
    let step = "Point :: { x: Int; y: Int; name: String } deriving Showable
step (p: Point) -> Point = { ..p; x = p.x + 1; y = p.x + p.y }
";
    reuses(
        &format!("{step}walk n (p: Point) -> Point = if n == 0 then p else (next := step p; walk (n - 1) next)
main () := println (show (walk 4 {{ x = 0; y = 0; name = \"a\" }}))\n"),
        "{ x = 4; y = 6; name = \"a\" }\n",
        4,
    );
    prints(
        &format!("{step}main () := (n := 2; a: Point = {{ x = n; y = n; name = \"a\" }}; b := step a; println (show a); println (show b))\n"),
        "{ x = 2; y = 2; name = \"a\" }\n{ x = 3; y = 4; name = \"a\" }\n",
    );
}

/// An error in the middle of an update can't show half of it.
#[test]
fn errors_while_a_cell_is_empty() {
    let most = i64::MAX;
    stops(
        &format!(
            "bump [] := []
bump [x, ..xs] := (_ := println (show x); [x + 1, ..bump xs])
main () := (n := 1; println (show (bump [n, {most}, 3])))
"
        ),
        &format!("1\n{most}\ninteger overflow in `{most} + 1`"),
    );
}

#[test]
fn loops_and_closures_keep_what_they_have() {
    prints(
        "P ::= P Int Int deriving Showable
main () := (
    n := 1;
    p := P n 2;
    swap (q: P) -> P = (case q of | P a b => P b a);
    again () := swap p;
    for i in 1..=2 => (case p of | P a b => println (show (P (b + i) a)));
    println (show (again ()));
    println (show (again ()))
)
",
        "P 3 1\nP 4 1\nP 2 1\nP 2 1\n",
    );
}
