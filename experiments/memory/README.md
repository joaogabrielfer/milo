# Memory You Manage

**Status:** partly accepted (2026-12-24).

- **In `docs/`:** the four rules for linear types (§5), `Panics` as an effect (§3), and the order of the work: reuse in place, then `Collects` and `Allocates` with their defaults, then `std.memory` (§5, Phase 2).
- **Accepted for this experiment:** panicking when memory runs out (with `try_` versions), and a separate pool for freeing single cells.
- **Stays here for now:** `&x`, `c.&heap` and `&c.heap`. They only pay off together with linear values, so they aren't on the roadmap by themselves.
- **Proposed, waiting for review:** [Arenas that travel](#arenas-that-travel-proposed), which came from asking what [milOS](../milo-os/memory.md) needs.

It builds on Phase 2's `LinearType` and `Drop` ([`docs/05`](../../docs/05-roadmap.md#2-two-usage-kinds-type-lineartype-and-drop-promotion), details in [`experiments/affine`](../affine/README.md)) and on M5, so none of it can be built before those. What runs today is in [Files](#files). Syntax is Core v0's, except for [`&x`](#x).

## Summary

- **One rule:** a pointer says **where**, and a linear value says **you may**. Pointers are plain data. Every read, write and free also takes the permission, and there is only one.
- **From that rule alone,** use after free, double free, leaks and data races are type errors. There are no lifetimes and no borrow checker.
- **Three library types,** no new syntax: `Box` (one owner), an arena with `Ptr` (many pointers, freed together), and `Array` (values in a row, changed in place).
- **`Drop` makes it RAII:** what is left at the end of a scope is freed there, by the rule that is already on the roadmap.
- **Ordinary Milo doesn't change.** Values are still managed for you. This is for the parts of a program that need to know when memory is freed.
- **It stays functional.** Functions still take values and return values. Changing memory in place is something the types allow, not something you can observe.

## How different is everyday code?

**Not at all, unless you ask.** Lists, strings, closures and modules stay managed. There are no annotations, and types don't mention memory.

| | Everyday file | Code that uses `std.memory` | File without the defaults ([see below](#allocating-as-an-effect)) |
|---|---|---|---|
| Values | Managed | Managed, next to boxes, arrays and arenas | Only what fits in place, or in memory you asked for |
| Who frees | The runtime | `Drop` at the end of the scope, or you | The same |
| Allocating shows in types | No | Only if you write `.{A: Allocates}` | Always |
| What you see | Nothing new | The names of linear values, passed along with `&` | The same |

The same job, twice:

```milo
total (xs: List Int) -> Int = fold xs 0 (+)            // everyday

double_all .{A: Allocates} (xs: A.Array Int) (i: Int) -> A.Array Int = (
    x := A.at &xs i;
    case x of
        | None => xs
        | Some x => (A.put &xs i (x * 2); double_all xs (i + 1))
)
```

(`&xs` is short for passing `xs` and getting it back: [see below](#x).) The second one is still a recursive function from a value to a value. It runs as a loop that writes into the array.

**The one thing everyone will notice** comes from linear types, not from memory: a file that nobody closes is closed at the end of its scope, and using it after closing is a compile error.

## Keeping it functional

**Can Milo be a functional language and still write a kernel?** Yes, and there is evidence for each half:

- [Cogent](https://trustworthy.systems/publications/nicta_full_text/8956.pdf) is a purely functional language with linear types and no garbage collector. Two Linux file systems were written in it and compiled to C. Its programs have two readings: functions on values, for people and proofs, and updates in place, for the machine.
- [House](https://bibtex.github.io/ICFP-2005-HallgrenJLT.html) is an operating system in Haskell, with drivers and a window system. It kept GHC's runtime and its garbage collector below everything. That is the half to avoid.

Linear values give the two readings. After `heap := A.write heap p x`, nobody holds the old heap, so nobody can tell whether it was changed or copied. So these stay true:

- **Equal calls give equal results.** `@expect` can test code that uses an arena.
- **State is passed, never hidden.** `&heap` is short for passing it, so it needs no monad.
- **Loops are tail calls, and data is matched with patterns.** There is no second, imperative language inside.

### The next step: in place without pointers

Most code that wants speed doesn't want pointers. It wants this to reuse its memory:

```milo
@in_place
reverse_onto (xs: List 'T) (acc: List 'T) -> List 'T = case xs of
    | [] => acc
    | [x, ..rest] => reverse_onto rest [x, ..acc]
```

Each step takes one list cell apart and builds one of the same size. If nobody else holds `xs`, the old cell can become the new one. [Koka](https://www.microsoft.com/en-us/research/publication/fp2-fully-in-place-functional-programming/) does this, and its `fip` keyword makes the compiler check that a function never allocates.

- **It fits the VM:** values are already counted (`Rc`), so "nobody else holds it" is a comparison.
- **Everyday code gets faster without changing.** `@in_place` is only for being told when that stops being true.
- **Recommendation:** do this before arenas. It is the more functional tool, and arenas are then for shapes that need pointers.

## The pointer that started this

A small definition by [@TheEduardoRFS](https://x.com/TheEduardoRFS), for a language with dependent types:

```text
Ptr(heap : Heap, A : Data) : Data =
  | head : ∀(A, hd, tl) → Ptr((A, hd, tl), A)
  | tail : ∀(A, B, hd, tl) → Ptr(tl, B) → Ptr((A, hd, tl), B);
```

- **The type of a pointer names the heap it points into.** A heap is a list of cells, and `(A, hd, tl)` is a first cell of type `A` holding `hd`, followed by the rest, `tl`.
- **There are two ways to make a pointer.** `head` points to the first cell. `tail p` takes a pointer into the rest, and points to the same cell in the longer heap.
- **So a pointer is a number:** `head` is 0, `tail head` is 1. That is "just the naturals". The "additional equality" is what the type adds: the cell at that number holds an `A`.
- **Nothing can go wrong when reading.** There is no way to write a null pointer, a pointer past the end, or one of the wrong type. A pointer into an empty heap has no constructor at all.
- **A freed cell isn't in the heap's type any more,** so the old pointer doesn't fit the new heap.

**Milo can already express this**, except for `hd`, the value inside the type. A pointer becomes a pair of functions, and the heap a nested tuple ([`typed_heap.milo`](./examples/typed_heap.milo), 5 checks):

```milo
Ptr H A :: { index: Int; read: H -> A; write: (H, A) -> H }

head () -> Ptr ('A * 'H) 'A = …
tail (p: Ptr 'H 'B) -> Ptr ('A * 'H) 'B = …
```

### Why not use it as it is

It is the right model and the wrong interface:

- **Every allocation changes the type of the heap,** so every older pointer has to go through `tail`.
- **A loop allocates a number of cells that isn't known,** so the heap would have no type to write.
- **Every function that touches memory** would carry the list of everything in it.
- **The full version needs dependent types,** since `hd` is a value. That is a different language.

### What to keep

**Give the list a name, and hide it.** Counted from the *old* end of the heap, a pointer is the same number before and after an allocation. So if a heap only grows, `tail` does nothing at run time, and nobody needs to see the list. What is left is `Ptr`, tied to one heap by name.

Milo has that kind of name already: every `:>` makes new types. So a pointer from one arena doesn't fit another, today, with no check at run time ([`arena_types.milo`](./examples/arena_types.milo)):

```text
error[$typeMismatch]: mismatched types in argument 2 of `read`
     b.read h p
              ^ expected `b.Ptr`, found `a.Ptr`
```

**The price is freeing one cell at a time.** With the list hidden, the types can't say which cells are gone. So an arena is freed all at once.

## The three types

All of it is in [`std/memory.milo`](./std/memory.milo).

| You need | Use | Checked |
|---|---|---|
| One owner | `Box` | When compiling |
| Pointers in any shape (cycles, graphs, parents), freed together | an arena and its `Ptr` | When compiling |
| Values in a row, changed in place | `Array` | Ownership when compiling, bounds when running |
| Many holders, freed one at a time | a [pool](./std/pool.milo) with numbered handles, as a library over `Array` | When running: `get` gives an `Option` |
| State that many parts of a program see change | [`Cell`](#cell) | Nothing to free: it is managed |
| To share something that never changes | an ordinary value | Nothing to check |

### Box

```milo
Allocates :: {
    Box: LinearType -> LinearType
    try_box: 'T -> Fallible (Box 'T) 'T              // hands the value back if there is no memory
    unbox: Box 'T -> 'T                              // moves the value out and frees the box
    swap: (Box 'T, 'T) -> Box 'T * 'T
    update: (Box 'T, 'T -> 'T * 'R) -> Box 'T * 'R   // in place
    …                                                // the same for `Array`
}

box .{A: Allocates} (x: 'T) -> A.Box 'T              // panics if there is no memory
```

- **The allocator is a module and `Box` is one of its types,** like `F.File`. So giving a box back to the wrong allocator is a type error, and a box doesn't have to remember where it came from.
- **There is no `read`.** Reading copies, which is wrong for a linear value. `peek b := update b (\x => (x, x))` uses `x` twice, so its type variable is inferred to be copyable. That way signatures need no way to write the kind of a type variable.
- **`try_` means "give me an error instead of a panic".** `box x` is right for almost every program: if there is no memory left, there is little to do. A kernel has to go on, so it writes `case A.try_box task of | Err task => … | b => …` and still has its `task`. Only the `try_` version is in the signature. `box` is written once, on top of it.

### Arenas

```milo
Arena :: {
    Heap: LinearType                                 // the permission: there is one
    Ptr: Type -> Type                                // where: copy it, store it, compare it
    Frozen: Type
    alloc: (Heap, 'T) -> Heap * Ptr 'T
    try_alloc: (Heap, 'T) -> Heap * Fallible (Ptr 'T) 'T
    alloc_self: (Heap, Ptr 'T -> 'T) -> Heap * Ptr 'T
    read: (Heap, Ptr 'T) -> Heap * 'T
    write: (Heap, Ptr 'T, 'T) -> Heap
    free: Heap -> ()
    freeze: Heap -> Frozen
    get: (Frozen, Ptr 'T) -> 'T
}

with_arena: .{M: Allocates} -> Once (.{A: Arena} -> A.Heap -> 'R) -> 'R
```

- **Cycles are easy.** [`ring.milo`](./examples/ring.milo) is a ring of players that point at each other, where nobody owns anybody. That is the case that is painful with ownership alone.
- **A pointer that outlives its arena is harmless.** It is a number, and nothing will take it without the heap. `with_arena` also makes a new `A` per call, so a result can't mention it.
- **`freeze`** is for data that is built once and then read by many. It gives up the permission to write, for good.
- **`alloc_self` is safe,** though its pointer exists before the cell is filled: the function has no permission to look.
- **A structure can own its arena and point into it.** `Queue` in [`arena_types.milo`](./examples/arena_types.milo) keeps its memory with a pointer to the front and one to the back. Sealed with `:>`, it is one value to pass around, and the pointers of one queue don't fit another. In Rust this is the "self-referential struct" problem.
- **An arena holds `Type` values only,** by the kind of `Ptr`. Two pointers to one linear value would be two owners.

### RAII

`Drop` works as accepted for the roadmap: `implicit .{A: Arena} -> Drop A.Heap = { drop heap = A.free heap }`. A box also drops what is inside. Tuples, modules and constructors that hold linear values would get their `Drop` from [derivation](../derivation/README.md): drop each part.

### Cell

`Cell` (already on the roadmap, Phase 2 §1) is the opposite of everything above, and both are needed:

| | `Cell T` | `Box`, `Array`, arenas |
|---|---|---|
| Holders | Any number | One |
| A change is seen by | Every holder | Nobody else, since nobody else holds it |
| Is it pure? | Never: the result depends on who wrote last | Yes |
| Freed | By the runtime, when nobody holds it | At a known point |
| For | State that outlives a call and has several readers: a counter behind a handler, the state of a page, a live program that is reloaded | Speed, and control over memory |

- **Rule of thumb:** if you can pass it along, pass it along. Use a `Cell` when the people who need the state don't call each other.
- **`Slot`** is the bridge: a shared place that can hold a linear value, such as an open file inside a handler. You take the value out and put it back.
- **A kernel can't use `Cell`,** because the runtime frees it. Its shared state is a linear value behind a lock: locking hands you the permission, and unlocking takes it back.

## Where real memory comes from

**There is one primitive, and it is a module that you can replace.** [`std/memory.milo`](./std/memory.milo) has three layers:

| Layer | What | Who provides it |
|---|---|---|
| `Blocks` | `allocate` and `release` raw bytes | The operating system, a kernel's free pages, a test |
| `Allocates` | `Box` and `Array`, typed | `typed blocks`: the one trusted step from bytes to values |
| Arenas, pools, buffers | Ordinary Milo, or a small builtin | `std`, or you |

On a native target, the operations become what a C programmer would write:

| Milo | Machine |
|---|---|
| `Ptr T` | An address |
| `A.read &heap p`, `A.write &heap p x` | One load, one store. The heap argument is gone, since it only proves something. |
| `A.alloc &heap x` | Move the end of the arena, and store. Now and then, `allocate` another large piece. |
| End of `with_arena` | `release` a few large pieces |
| `box x` | `allocate` the size of `x`, and store |
| `A.at &xs i` | Compare with the length, and load |

The examples that run today use a list as their memory. That checks the types and the algorithms. It says nothing about speed.

### Allocating as an effect

`Allocates` is a third-person signature, like `Writes` and `Logs`, and it works the same way: the function asks, and the caller provides.

```milo
parse_config .{A: Allocates} (text: String) -> Fallible Config ParseError = …

parse_config.{A = typed (limited system_blocks 4096)} text    // fails after 4 kB
parse_config.{A = typed (counted system_blocks)} text         // for a test that counts
parse_config.{A = typed no_blocks} text                       // shows that it needs none
```

`limited` and `counted` are ordinary functions from `Blocks` to `Blocks`.

**It differs in one way: there is a default.** Allocating is the effect that nearly every function has. If it showed up like `Writes` does, every type would mention it and nobody would read it. So `system_memory` is an ordinary implicit in the prelude, and an everyday file finds it there.

**Managed memory is a second effect, `Collects`,** which lists, closures that are kept, and strings built at run time ask for:

| | `Allocates` | `Collects` |
|---|---|---|
| Gives you | A box or an array, with one owner | A value that anyone may copy and keep |
| Who frees it | The owner, or `Drop` | The runtime, when nobody holds it |
| Can you provide your own? | Yes | No. A list may be kept anywhere, so memory that you free yourself would be gone under it. |

So the runtime's `Allocates` isn't the garbage collector: a box is freed at a known point whoever provides the memory.

**Changing the default needs nothing new.** A file's implicits already shadow the prelude's:

```milo
implicit typed (limited system_blocks 65536);     // all of this file allocates from 64 kB
```

**Leaving it out is the one addition,** for a kernel, a driver or an audio loop. It works like `import Prelude hiding (…)` in Haskell:

```milo
use std.prelude except implicit { Allocates, Collects };
```

- **What a function needs is in its type again.** Without `.{A: Allocates}`, it doesn't allocate. `[x, ..xs]` is an error, because nothing provides `Collects`.
- **Functions from other files count too.** `sort` finds the default in *its* file, so its type doesn't say that it allocates. The compiler remembers which defaults a function used, and a file that left one out can't call it. The error shows the path that leads there.
- **The function doing the calling is checked, not the one passed in.** In `each &xs f`, the memory that `f` uses belongs to whoever wrote `f`. In a kernel, no file has the defaults, so there is no such function.

## Managed and manual together

**A program can start with everything managed, and move the few parts that matter.** Both kinds of value live in one program, under these rules:

| | Allowed | Why |
|---|---|---|
| A managed value inside a box, array or arena | Yes | Freeing the arena gives up its references. With plain data inside there is nothing to visit, and it is freed at once. |
| A `Ptr` or a `Handle` inside a managed value | Yes | It is a number, useless without the permission |
| A box, array or arena inside a managed value | No, except in a `Slot` | A managed value can be copied, and then there would be two owners |
| Building by hand, then sharing | Yes: `freeze` | Give up the permission, and get an ordinary value that can't change |

**The last row is the pattern for `std`:** manual inside, ordinary outside. Haskell's `ST` does the same.

```milo
sort .{O: Ord 'T} (xs: List 'T) -> List 'T = (
    cells := to_array xs;
    sort_range &cells 0 (size xs);
    to_list cells
)

/// For callers that have an array already.
sort_range .{A: Allocates; O: Ord 'T} (xs: A.Array 'T) (from: Int) (to: Int) -> A.Array 'T = …
```

- **People who don't care see `sort: List 'T -> List 'T`.** It doesn't ask for anything, because `std` found the default allocator itself.
- **People who do care get the second one,** where they choose the memory. `std` should offer both wherever the inside is manual.
- **Should all of `std` be manual inside?** No. It pays off for sorting, building strings, parsing, hashing and buffers: work with a clear end. Lists and maps should stay managed, because sharing their parts is the reason they exist. For those, reuse in place is the better tool. Either way, measure first.

### An example

[`dungeon.milo`](./examples/dungeon.milo) is one turn of a small game, and runs today:

| Part | Memory | Why |
|---|---|---|
| The level's text, the monsters, what they do (closures), the messages | Managed | Small, changes shape, written once by a person |
| How far every tile is from the player, every turn | Two arrays, inside `steps_to` | Touches everything, many times, and is thrown away |

`steps_to` takes a level and returns a list. The rest of the game can't tell what happens inside.

**A whole game** would use every tool here: a pool for things that appear and die, an arena for each frame, arrays for tiles and pixels, a `Cell` for state that survives a reload, and everyday Milo for menus, saved games, dialogue and scripts. A database, a text editor and a web server split the same way: a small part that touches all the data, and a large part that decides what to do.

## Is it worth it?

[`bench/`](./bench/) compares ways to hold the same data. It is Rust that does what compiled Milo would do, since there is no native backend yet. The best of five runs, on a busy 12-thread machine:

| | New managed values | Managed, reused in place | By hand |
|---|---|---|---|
| Move 100,000 particles 50 times | 250 ms | 22 ms (11x) | 6 ms, array (40x) |
| Change 1,000,000 random numbers out of 1,048,576 | 580 ms | 16 ms (36x) | 3 ms, array (about 180x) |
| Build a tree of 2 million nodes, walk it, free it | 95 ms | — | 21 ms, arena (4.5x) |

- **Yes, for code that goes over much data.** Values next to each other are what processors are fast at, and that is what a high-level language otherwise can't give you.
- **Reuse in place gets most of it,** and needs no change to the program. That is the strongest reason to do it first.
- **Not on today's VM.** Moving a particle takes it about 1 µs, 20 times more than the slowest row above. There, the time goes into running bytecode. The gains arrive with a native backend.
- **Not for most code.** Where a program waits for files, the network or a person, none of this shows.
- **Speed isn't the only gain:** no pauses, a known limit on memory, and programs that can run where there is no runtime at all.

## Is it sound?

The claim, for code that uses only these types:

| Mistake | What stops it |
|---|---|
| Use after free | `free` consumes the permission, and `read` needs it |
| Double free | The same |
| Leak | A linear value must be consumed, or have a `Drop` |
| Wrong type, null, a made-up address | `Ptr` is abstract: only `alloc` makes one, with the type it stored |
| A pointer into another arena | `A.Ptr` and `B.Ptr` are different types |
| A cell that changes type under another pointer | `write` takes the type of the pointer, and the arguments of an abstract type are invariant |
| Reading memory that isn't filled | `alloc` takes the value |
| Data race | One permission, so one thread. After `freeze`, nobody writes |

- **Checked with GHC:** [`model/Memory.hs`](./model/Memory.hs) has the typed heap as total functions, and the arena and the box with linear types. Its programs run, and 8 bad ones must be rejected (`model/check.sh`). This tests the design. It isn't a proof.
- **The idea isn't new, which is good.** [L3](https://www.cs.cornell.edu/people/fluet/research/lin-loc/) (Ahmed, Fluet, Morrisett) has unrestricted pointers and linear capabilities, with a proof. [GhostCell](https://plv.mpi-sws.org/rustbelt/ghostcell/) separates permission from data with a name in the type, proved safe for Rust. [ATS](https://www.cs.bu.edu/~hwxi/atslangweb/MYDATA/SPPSV-padl05.pdf) pairs a pointer with a proof about its address.
- **What has to be trusted:** the `@builtin`s of `std.memory`, the compiler, and foreign code.
- **Changing memory that you own is pure.** A function that takes a heap and hands it back is `Pure`: nobody else can see the change. So `@expect` can run it.

### Rules that linear types still need (accepted)

Working this out turned up holes in the design of `LinearType` on the roadmap. They matter for files too:

1. **Nothing may forget a linear value.** Width subtyping lets `{ x: Int; f: File }` pass as `{ x: Int }`, and then nobody closes `f`. The same goes for `:>` hiding a member, `{ ..m }` leaving one behind, and `Any`. So: a linear field can't be hidden, and a linear value isn't an `Any`.
2. **An inserted drop comes after the last call, so that call isn't a tail call.** In `(b := box 1; loop (n - 1))`, `b` is freed after `loop` returns, and the stack grows. Dropping earlier would break other things: a lock would be released before the work it protects. So the order stays, with a warning when a drop comes after a recursive call in tail position (`drop_after_tail_call`). The fix is to free it by hand first.
3. **A function that captured a linear value can be called only once,** and its type should say so. It is `Once (A -> B)`, in the style of `Pure (A -> B)`, with `A -> B <: Once (A -> B)`. `with_arena` takes one.
4. **`panic` runs no drops.** The memory is lost with the program, and never used wrongly. `!!` does the same, though the roadmap lists it among the exits that drop.

## `&x`

Threading is the cost of having no borrowing. `&x` is short for passing a value and getting it back under the same name:

| Written | Means |
|---|---|
| `player := A.read &heap p;` | `(heap, player) := A.read heap p;` |
| `A.write &heap p player;` | `heap := A.write heap p player;` |
| `line := F.read_line &file ?;` | `(file, line) := F.read_line file ?;` |

- **It is only shadowing,** decided by the syntax alone: `&` marks the name right after it, and that name is bound again, in front of the pattern on the left. There is no reference, nothing to outlive, and nothing new in the type checker.
- **It isn't only for memory.** Files, parsers and random numbers thread their state the same way: `n := next_int &rng`.
- **Limits:** only in the outermost call of a statement, and never in a block's last expression, where nothing is left to rebind. In a branch, it rebinds inside that branch.
- **Why it isn't on the roadmap alone:** ordinary values are rarely passed along by hand, and for them a forgotten `&` is silent. With linear values it is an error, and the same few names are passed on in every line.
- **The risk:** it looks like mutation, and in a branch it isn't. For a linear value that is a compile error. For others, a lint would have to say that the new value is lost.

`&File` as *borrowing* stays excluded, as `docs/05` says.

### When the heap is inside a module

`&` binds the name right after it, so its place says which name that is:

| Written | Means | Use it when |
|---|---|---|
| `n := c.read c.&heap c.count;` | `(heap, n) := c.read c.heap c.count;` | You take the heap out, and `heap` is a new name in this block |
| `n := c.read &c.heap c.count;` | `(h, n) := c.read c.heap c.count; c := { ..c; heap := h };` | You keep working with `c` |

Here `c` is a module with a heap, and a pointer `count` to a number in it:

```milo
bump (c: Counter) -> Counter = (
    n := c.read c.&heap c.count;
    c.write &heap c.count (n + 1);
    { ..c; =heap }
)

bump (c: Counter) -> Counter = (
    n := c.read &c.heap c.count;
    c.write &c.heap c.count (n + 1);
    c
)
```

- **`.&` is one token,** like `.{` and `.@`.
- **Both expansions run today,** with the types of a sealed module ([`threading.milo`](./examples/threading.milo)).
- **`c.&heap` leaves a hole in `c`:** its heap is gone. With linear types, all you may do with `c` as a whole is `{ ..c; =heap }`, which fills the hole. Its other fields stay readable. `&c.heap` never leaves a hole, so I expect it to be the common one.

## Panics as an effect (accepted)

```milo
Panics :: Pure { panic: String -> Void }

first (xs: List 'T) -> Option 'T = …
first_or_stop .{P: Panics} (xs: List 'T) -> 'T = first xs !!
```

An earlier version of this file said that `panic` can't be an effect, because nobody can handle it differently. That was wrong in two ways:

- **Telling the caller is worth it by itself.** The type of a function should say that it may stop the program.
- **Panics that people write are rare.** In this repository, about 13 lines in 1,170 definitions have a `panic` or `!!`. So unlike `Allocates`, it needs no default: it can show up in types like `Writes` does.

How it would work:

- **`panic` and `!!` ask for it.** Inferred functions pass it on, and checked ones list it.
- **It is a `Pure` effect,** like the operators. A function that may panic can still be cached or run in parallel.
- **The root provides it,** also for top-level values, so `config := load path !!` stays fine.
- **A provider chooses how to stop,** not whether to: print and exit, restart the service, or fail the test. `panic` returns `Void`, so there is no way back into the code.
- **`Showable`, `Eq`, `Ord` and the operators can't panic,** since their signatures don't list it. Printing or comparing a value then never stops a program.

**Three things stop a program and aren't in the type:**

| | Why not | What strict code does |
|---|---|---|
| `x + 1` too large, `x / 0` | Every function with a `+` would list it, and the word would mean nothing | Shadows the operators, for example with ones that wrap around |
| No memory left, stack full | The same | `try_`, a limited allocator |
| `unreachable "a pointer fits its heap"` | The author says that it can't happen, and why | Reviews the list that the compiler prints |

- **So the type means "this code doesn't decide to stop",** not "this never stops". That has to be said clearly in the docs.
- **`unreachable` still stops the program if it was wrong.** Going on would break every promise in [Is it sound?](#is-it-sound), to save one comparison.

## Arenas that travel (proposed)

[`experiments/milo-os/memory.md`](../milo-os/memory.md) asks what milOS would need from this design. Its own rule is the right filter: **a feature belongs here only if ordinary programs want it.** Four of its wishes pass, and they come down to one sentence: *an arena should be a value that can leave the function that made it, with everything it needs inside.* A parser wants that as much as an operating system does.

[`syntax_tree.milo`](./examples/syntax_tree.milo) is a page of HTML in one arena, returned from the function that built it. It runs today, with lists as the memory.

### 1. Text and lists inside: `Span`

**This is the biggest gap in the design above.** A cell has a fixed size, so text doesn't fit, and `Array` is linear, so an arena can't hold one. That leaves out most trees worth building.

```milo
Span A T                                             // where a row of values starts, and how many
alloc_list: (Heap, List 'T) -> Heap * Span Name 'T   // copies them in
at: (Heap, Span Name 'T, Int) -> Heap * Option 'T
text: (Heap, String) -> Heap * Span Name U8
```

- **It is as safe as `Ptr`:** plain data, made only by the arena, useless without the heap. Two spans may overlap, since writing needs the heap too.
- **It can't grow.** The length is known when it is made. `Array` is still the tool for something that grows.

### 2. An arena you can return

```milo
new_arena .{M: Allocates} () :> Arena
```

- **`:>` already makes a new arena per call,** so nothing has to run inside `with_arena`. `Queue` works like this today.
- **`with_arena` becomes a small helper** over it, for memory that shouldn't leave.
- **`Drop` is for the whole module:** `drop a = a.free a.heap`. So a page left at the end of a scope is freed, and a page that is returned isn't.

### 3. One name for the arena

Today a type with pointers inside takes them as parameters, one for each kind: `Node Ptr Text Many`. With the arena's *name* in the pointer, one ordinary parameter is enough:

```milo
Html A ::= Words (Span A U8) | Element (Span A U8) (Span A (Ptr A (Html A)))

page.read: (Heap, Ptr Name (Html Name)) -> Heap * Html Name
```

- **`Ptr` and `Span` belong to `std.memory`,** and an arena only provides `Name`. Pointers of two arenas still don't mix.
- **It needs less from the compiler.** `Html (Ptr: Type -> Type) ::= …` is `$unsupportedKind` today. `Html A` is an ordinary type.
- **If accepted,** `A.Ptr T` becomes `Ptr A.Name T` in `std/` and the examples.

### 4. Only plain data

`Plain T` says that a type holds no managed values, functions or `Cell`s. [Derivation](../derivation/README.md) can provide it, so nobody writes it by hand.

**I'd let arenas hold only plain data.** The table in [Managed and manual together](#managed-and-manual-together) allows managed values in them. Giving that up buys three things:

- **Freeing an arena never visits its cells.**
- **Any arena can go to another thread, a web worker or a file.** Managed values can't: their counts aren't made for two threads.
- **`alloc` says it, once:** a forgotten `String` is an error there, and the fix is `text`.

`Box` and `Array` would still hold anything.

### 5. Offsets, not addresses

What a `Ptr` is made of is hidden, so it can be the distance from the start of the arena. milOS suggests real addresses instead, with every region at the same address in every program, because an offset "costs an addition" on every access. [`bench/`](./bench/) measures that, on a tree of 2 million nodes:

| | Addresses | Offsets of 4 bytes |
|---|---|---|
| A node | 24 bytes | 16 bytes |
| Walk it 10 times, nodes in the order they were made | 44 ms | 41 ms |
| Walk it once, nodes in random order | 17 ms | 17 ms |

**The addition doesn't show, and the nodes are a third smaller.** The offsets aren't checked here, as the types allow. And an arena made of offsets means the same thing anywhere: in another process, a file, a web worker, WebAssembly, or a saved program that starts again. No rule about addresses is needed.

What it costs:

- **The heap argument stays at run time,** as the address of the start. The table in [Where real memory comes from](#where-real-memory-comes-from) says that it is gone.
- **An arena has to be one piece.** On 64-bit systems it can reserve a large range and use it bit by bit. Elsewhere it grows by copying, which offsets survive.
- **4 bytes reach 32 GB** if they count in steps of 8 bytes. Larger arenas would need 8.

### What stays out

- **For milOS:** regions, parcels and special memory are `Blocks` and signatures in `std.os`. They need nothing from the language.
- **On Linux today:** an arena can live in memory shared between processes ([`memfd`](https://man7.org/linux/man-pages/man2/F_ADD_SEALS.2const.html)), and `freeze` can seal it against writing. So most of what milOS wants from its kernel works on an ordinary one, and helps any Milo program made of several processes.
- **Trust doesn't travel.** Types say nothing about bytes from a program that Milo didn't compile, or after a file was changed. Such an arena has to be checked once, by walking it, before it gets its type.

## What it doesn't do

- **Pointers into the middle of a value.** A `Ptr` points to a whole cell. For a field, `read` and `write` the cell.
- **Reading from several threads while one of them will write again.** `freeze` is one-way. A temporary version would have to stop the frozen view from being kept, which is what lifetimes do.
- **Exact layout.** Systems code also needs `U8` to `U64`, packed fields and known sizes. That is a proposal of its own, and `Array` is worth much less without it.
- **Prove how much memory is used.** A type shows who allocates, not how much. A limited allocator finds out when it runs.

## What the compiler needs

In order: M5, `LinearType` and `Drop` with the four rules above, then `std.memory`, which is a library with a few builtins. Reuse in place needs none of these and can come first. Two smaller things came up:

- **A type inside a function or module that mentions a module in scope:** `Player :: { number: Int; next: A.Ptr Player }`. The checker doesn't find `A` there today.
- **A type with a `Type -> Type` parameter that contains itself.** It crashed the compiler, and is now `$unsupportedKind`.

## What changes in `docs/`

Everything accepted so far is there. [Arenas that travel](#arenas-that-travel-proposed) changes only `std.memory`, which `docs/05` describes in one line, so accepting it changes this experiment and not `docs/`.

## Files

| File | What | Runs today |
|---|---|---|
| [`examples/typed_heap.milo`](./examples/typed_heap.milo) | The pointer above | Yes, 5 checks |
| [`examples/arena_types.milo`](./examples/arena_types.milo) | An arena over a list, a queue that owns its memory, and the ring. Nothing checks that a heap is used once. | Yes, 6 checks |
| [`examples/threading.milo`](./examples/threading.milo) | What `&x`, `c.&heap` and `&c.heap` stand for | Yes, 3 checks |
| [`examples/syntax_tree.milo`](./examples/syntax_tree.milo) | A tree with text and lists in one arena, which is returned | Yes, 2 checks |
| [`examples/dungeon.milo`](./examples/dungeon.milo) | Everyday code with arrays inside one function | Yes, 2 checks |
| [`bench/`](./bench/) | The measurements | `./run.sh`, with rustc |
| [`examples/pool.milo`](./examples/pool.milo) | A pool over a list: old handles find nothing | Yes, 3 checks |
| [`examples/ring.milo`](./examples/ring.milo) | The ring in the final syntax | Parses |
| [`std/memory.milo`](./std/memory.milo), [`std/pool.milo`](./std/pool.milo) | The library. They are written without `&`, which the parser doesn't know yet. | Parse |
| [`model/`](./model/) | The model in Haskell | `./check.sh`, with GHC |

## Open questions

1. **Freezing memory from a limited allocator:** the frozen value may outlive the allocator. Copy it, or allow `freeze` only with the default one? I'd copy.
2. **May a program survive a panic,** for example one request of a server? Drops don't run, so what the request held would be lost. I'd allow it only where a whole process or service restarts.
3. **May an arena hold managed values?** I'd say no ([Only plain data](#4-only-plain-data)).

milOS gives the same answers to the first two, for its own reasons.
