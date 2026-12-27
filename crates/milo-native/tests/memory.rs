//! What machine code allocates is freed, however long a program runs. This is a file of its own
//! because it counts what the whole process allocates.

use milo_driver::{compile_file, InMemoryDb};
use milo_native::Native;
use milo_vm::BufferedIo;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counted;

thread_local! {
    /// How many allocations of this thread are still there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

// SAFETY: does what `System` does.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.with(|n| n.set(n.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.with(|n| n.set(n.get() - 1));
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// How many allocations are left once `main ()` has run.
fn left(src: &str) -> i64 {
    let mut db = InMemoryDb::new();
    let file = db.add_file("test.milo", src);
    let compiled = compile_file(&db, file);
    let mut program = compiled.program.unwrap_or_else(|| panic!("{src}\ndoesn't compile: {:?}", compiled.diagnostics));
    milo_opt::optimize(&mut program, &milo_opt::Passes::default());
    let mut native = Native::compile(&program);
    let mut io = BufferedIo::default();
    let before = LIVE.with(Cell::get);
    native.run_main(&mut io).unwrap_or_else(|e| panic!("{src}\n{e}"));
    drop(io);
    LIVE.with(Cell::get) - before
}

#[test]
fn everything_is_freed() {
    // Each does something `N` times.
    let programs = [
        // Lists, with and without another owner.
        "build n acc := if n == 0 then acc else build (n - 1) [n, ..acc]\nsum xs acc := case xs of\n  | [] => acc\n  | [x, ..rest] => sum rest (acc + x)\nmain () := (xs := build N []; println (show (sum xs 0 + sum xs 0)))\n",
        // Trees that change in place, and ones that are shared.
        "Tree ::= Leaf | Node Tree Int Tree\nput t k := case t of\n  | Leaf => Node Leaf k Leaf\n  | Node l x r => if k < x then Node (put l k) x r else Node l x (put r k)\ngo n t old := if n == 0 then t else go (n - 1) (put t (n * 7919 % 1009)) t\nmain () := (t := go N Leaf Leaf; case t of\n  | Leaf => println \"empty\"\n  | Node _ x _ => println (show x))\n",
        // Closures, with captures that are used after them.
        "twice f x := f (f x)\ngo n xs acc := if n == 0 then acc else (add := \\y => case xs of\n  | [] => y\n  | [x, .._] => x + y; go (n - 1) xs (twice add acc))\nmain () := println (show (go N [1, 2] 0))\n",
        // Local functions that have the captures of the ones around them.
        "main () := (k := [1]; m := { a n := if n == 0 then k else b (n - 1); b n := if n == 0 then k else (c := a; c (n - 1)) }; println (show (m.a N)))\n",
        // Tuples and strings.
        "go n p := case p of\n  | (a, s, xs) => if n == 0 then (a, s, xs) else go (n - 1) (a + 1, (if a % 10 == 0 then \"\" else s <> \"x\"), [s, ..(if a % 5 == 0 then [] else xs)])\nmain () := println (show (go N (0, \"\", [])))\n",
        // Modules.
        "go n m := if n == 0 then m.x else go (n - 1) { x := [n, ..(if n % 9 == 0 then [] else m.x)]; y := m }.y\nmain () := println (show (go N { x := [0] }))\n",
        // `for`, which has a value that a program can't see.
        "go n acc := if n == 0 then acc else (for i in 0..<3 => (x := [i]; if x == [7] then println \"no\" else ()); go (n - 1) (acc + 1))\nmain () := println (show (go N 0))\n",
        // Five parts, which are in memory of another kind.
        "Five ::= Five Int (List Int) Int Int (List Int) deriving Showable\ngo n v := if n == 0 then v else (case v of\n  | Five a xs b c ys => go (n - 1) (Five (a + 1) ys b c (if a % 3 == 0 then [a] else xs)))\nmain () := println (show (go N (Five 0 [] 1 2 [])))\n",
        // The same with other owners: walks through a tree that stays, and changes to a shared one.
        "Tree ::= Leaf | Four Tree Tree (List Int) Int\nmake n := if n == 0 then Leaf else Four (make (n - 1)) (make (n - 1)) [n] n\nwalk t k := case t of\n  | Leaf => [k]\n  | Four l r xs n => if k % 2 == 0 then walk l (k / 2) else (if k % 7 == 0 then xs else walk r (k / 2))\nput t k := case t of\n  | Leaf => Leaf\n  | Four l r xs n => if k % 2 == 0 then Four (put l (k / 2)) r [k] n else Four l (put r (k / 2)) xs k\ngo n t old acc := if n == 0 then acc else go (n - 1) (put t n) t (case (walk t n, walk old n) of\n  | ([x, .._], [y, .._]) => acc + x - y\n  | _ => acc)\nmain () := (t := make 6; println (show (go N t t 0)))\n",
        // Tuples of five, with one part or all of them used, while something else has them.
        "third t := case t of (_, _, c, _, _) => c\nturn t := case t of (a, b, c, d, e) => (e, a, b, c, d)\ngo n t acc := if n == 0 then acc else (u := turn t; go (n - 1) u (case (third t, third u) of\n  | ([x, .._], _) => acc + x\n  | (_, [y, .._]) => acc + y\n  | _ => acc))\nmain () := println (show (go N ([1], [], [2, 3], [], [4]) 0))\n",
        // Four and six parts that nothing else has, which become each other, and lose lists.
        "Shape ::= Four Int (List Int) (List Int) Int | Six Int (List Int) (List Int) (List Int) Int Int deriving Showable\ngo n v := if n == 0 then v else go (n - 1) (case v of\n  | Four a xs _ d => if a % 3 == 0 then Six (a + 1) [d] xs [a] d 1 else Four (a + 1) [a] xs (-d)\n  | Six a xs _ zs d _ => if a % 4 == 0 then Four (a + 1) zs xs d else Six (a + 1) zs [a, d] xs d 2)\nmain () := println (show (go N (Four 0 [] [] 1)))\n",
        // Ten parts, which are too many for machine code.
        "Ten ::= Ten Int (List Int) (List Int) Int Int Int Int Int Int (List Int) deriving Showable\ngo n v := if n == 0 then v else go (n - 1) (case v of\n  | Ten a xs ys b c d e f g _ => Ten (a + 1) ys [b, ..(if a % 5 == 0 then [] else xs)] c d e f g b [a])\nmain () := println (show (go N (Ten 0 [] [] 1 2 3 4 5 6 [])))\n",
        // Parts of large tuples, which stay.
        "last t := ((_, _, _, _, xs, k) := t; (xs, k))\ngo n t acc := if n == 0 then (t, acc) else ((xs, k) := last t; (a, b) := (xs, n); go (n - 1) (k, a, [n], b, [n, k], n) (acc + k))\nmain () := println (show (go N (1, [], [], 2, [3], 4) 0))\n",
        // Leaves a function early, with values in many places.
        "find xs k := case xs of\n  | [] => Err [k]\n  | [x, ..rest] => if x == k then [x] else find rest k\ngo n acc := if n == 0 then acc else (case find [1, 2, 3] (n % 5) of\n  | Err ks => go (n - 1) (acc + 1)\n  | found => go (n - 1) acc)\nmain () := println (show (go N 0))\n",
        // Borrowed parameter aliased with an owned parameter at the caller's last use, plus acyclic tail-call into a borrowing traversal.
        "Pair ::= Pair Int Int\nread_p (Pair a b) := a + b\nbump_p (Pair a b) := Pair (a + 1) (b + 2)\nmix b o := (u := bump_p o; read_p b + read_p u)\nwrap x := read_p x\ngo n acc := if n == 0 then acc else (p := Pair n (n + 1); f := \\_ => wrap (Pair n 0); go (n - 1) (acc + mix p p + f ()))\nmain () := println (show (go N 0))\n",
        // Unboxed 2- and 3-tuple returns: fused TupleGet, discarded element, and boxed fallback.
        "make2 n := if n % 2 == 0 then ([n], [n + 1]) else ([n + 2], [])\nmake3 n := ([n], n * 2, [n + 3])\ngo n acc := if n == 0 then acc else ((a, _) := make2 n; (_, m, c) := make3 n; boxed := make2 n; (x, _) := boxed; go (n - 1) (acc + m + (case (a, c, x) of\n  | ([p, .._], [q, .._], [r, .._]) => p + q + r\n  | _ => 0)))\nmain () := println (show (go N 0))\n",
        // Pipelines in one loop, with lists that go on, are left out, or belong to something else.
        "use std { list }\npair x := ([x], [x + 1])\ngo xs ys n acc := if n == 0 then acc else go xs ys (n - 1) (acc + (xs |> list.map pair |> list.filter (\\(a, _) => a != ys) |> list.filter_map (\\(a, b) => if b != ys then Some [a, ys] else Some [b]) |> list.count (\\zs => zs != [ys])))\nkeep xs n acc := if n == 0 then acc else keep xs (n - 1) (xs |> list.map (\\x => [x, n]) |> list.map (\\x => [x, x]))\nmain () := println (show (go [1, 2, 3, 4] [2] N 0, keep [1, 2] N []))\n",
    ];
    for src in programs {
        let [few, many] = ["40", "4_000"].map(|n| {
            let src = src.replace('N', "\0").replace("\0ode", "Node").replace('\0', n);
            // Names are kept from the first time on.
            left(&src);
            left(&src)
        });
        assert_eq!(few, many, "{src}");
        // What is at the top stays as long as the program, like the module that shows a `Five`.
        assert!(many <= 10, "{many} allocations are left by\n{src}");
    }
}
