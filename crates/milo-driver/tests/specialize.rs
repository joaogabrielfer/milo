//! Copies of functions for what they are always given: the same output, and nothing left to ask
//! when it runs.

use milo_driver::{optimized_file, run_file, InMemoryDb};
use milo_vm::BufferedIo;

fn ir(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let out = optimized_file(&db, file);
    out.program.unwrap_or_else(|| panic!("{src}\n{:?}", out.diagnostics)).to_string()
}

fn output(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let mut io = BufferedIo::default();
    run_file(&db, file, &mut io).unwrap_or_else(|_| panic!("{src}\ndoesn't run"));
    io.out
}

/// A program without types does what the one with types does, instruction by instruction.
#[test]
fn types_that_are_left_out_cost_nothing() {
    let programs = [
        ("larger a b := if a > b then a else b\nfold xs best := case xs of | [] => best | [x, ..rest] => fold rest (larger best x)\nmain () := println (fold [3, 9, 2] 0)\n", "9\n"),
        ("has xs x := case xs of | [] => False | [y, ..rest] => x == y or has rest x\nmain () := println (has [\"a\", \"b\"] \"b\")\n", "True\n"),
        ("count limit := (go i n := if i >= limit then n else go (i + 1) (n + i); go 0 0)\nmain () := println (count 10)\n", "45\n"),
        ("has xs x := case xs of | [] => False | [y, ..rest] => x == y or has rest x\nmain () := println (has [[1], [2]] [2], has [Some 1] None)\n", "(True, False)\n"),
    ];
    for (src, expected) in programs {
        assert_eq!(output(src), expected, "{src}");
        let ir = ir(src);
        assert!(!ir.contains(".compare") && !ir.contains(".eq") && !ir.contains("ctor(Less)"), "{src}\n{ir}");
    }
}

/// A function that prints or stops for whoever calls it does it like `main` would.
#[test]
fn effects_of_the_root_are_instructions() {
    let src = "say x := println \"<$(x)>\"\nwarn x := eprintln x\nforce o := o !!\nmain () := (say 1; warn 2; println (force (Ok 3)))\n";
    assert_eq!(output(src), "<1>\nOk 3\n");
    let ir = ir(src);
    assert!(ir.contains("builtin:println") && ir.contains("builtin:eprintln") && ir.contains("builtin:panic"), "{ir}");
    assert!(!ir.contains(".write") && !ir.contains(".panic") && !ir.contains("\\n"), "{ir}");
}

/// A function that is an argument is called directly, and then put in place.
#[test]
fn functions_as_arguments_are_known() {
    let src = "map xs f := case xs of | [] => [] | [x, ..rest] => [f x, ..map rest f]\nmain () := println (map [1, 2] (\\x => x * 2), map [1] Some, map [7] show)\n";
    assert_eq!(output(src), "([2, 4], [Some 1], [\"7\"])\n");
    let ir = ir(src);
    assert!(ir.contains("Mul 2"), "{ir}");
    assert!(!ir.contains("closure("), "{ir}");
}

/// An instance made of others is made once, also when it needs itself.
#[test]
fn instances_become_values() {
    let src = "Tree T ::= Leaf | Node (Tree T) T (Tree T) deriving Eq, Showable\n\
               same a b := a == b\n\
               main () := (t := Node Leaf [1] Leaf; println (same t t, same t Leaf); println [Some t])\n";
    assert_eq!(output(src), "(True, False)\n[Some (Node Leaf [1] Leaf)]\n");
}

/// One that asks for bigger and bigger instances isn't copied forever.
#[test]
fn growing_instances_stop() {
    let src = "text .{S: Showable 'T} (n: Int) (x: 'T) -> String = if n == 0 then show x else text (n - 1) [x]\n\
               main () := println (text 3 1)\n";
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    // Whether such a function has a type is up to the checker. It must only answer.
    let out = optimized_file(&db, file);
    assert!(out.program.is_some() || !out.diagnostics.is_empty());
}

/// Order, effects and errors stay: a copy evaluates the arguments that are left, once.
#[test]
fn effects_keep_their_order() {
    let src = "say x := (_ := println x; x)\nless a b := a < b\nmain () := (println (less (say 1) (say 2)); println (less (say \"b\") (say \"a\")))\n";
    assert_eq!(output(src), "1\n2\nTrue\nb\na\nFalse\n");
    // What a handler prints is still printed when it is used, not when it is made.
    let src = "Logs :: { log: String -> () }\nwork .{L: Logs} (n: Int) -> Int = if n == 0 then 0 else (L.log \"at $(n)\"; work (n - 1))\n\
               loud .{W: Writes $out} -> Logs = { log s = (_ := println s; ()) }\nmain () := println (work.{loud} 2)\n";
    assert_eq!(output(src), "at 2\nat 1\n0\n");
}
