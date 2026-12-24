# Memory You Manage

**Status:** proposal, waiting for review. Nothing in `docs/` has changed. It builds on Phase 2's `LinearType` and `Drop` ([`docs/05`](../../docs/05-roadmap.md#2-two-usage-kinds-type-lineartype-and-drop-promotion), details in [`experiments/affine`](../affine/README.md)) and on M5, so none of it can be built before those. What runs today is in [Files](#files). Syntax is Core v0's, except for `&x`, which is a separate part.

## Summary

- **One rule:** a pointer says **where**, and a linear value says **you may**. Pointers are plain data. Every read, write and free also takes the permission, and there is only one.
- **From that rule alone,** use after free, double free, leaks and data races are type errors. There are no lifetimes and no borrow checker.
- **Three library types,** no new syntax: `Box` (one owner), an arena with `Ptr` (many pointers, freed together), and `Array` (values in a row, changed in place).
- **`Drop` makes it RAII:** what is left at the end of a scope is freed there, by the rule that is already on the roadmap.
- **Ordinary Milo doesn't change.** Values are still managed for you. This is for the parts of a program that need to know when memory is freed.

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

```text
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
| Many holders, freed one at a time | a pool with numbered handles, as a library over `Array` | When running: `get` gives an `Option` |
| To share something that never changes | an ordinary value | Nothing to check |

### Box

```text
Allocates :: {
    Box: LinearType -> LinearType
    box: 'T -> Box 'T
    unbox: Box 'T -> 'T                              // moves the value out and frees the box
    swap: (Box 'T, 'T) -> Box 'T * 'T
    update: (Box 'T, 'T -> 'T * 'R) -> Box 'T * 'R   // in place
}
```

- **The allocator is a module and `Box` is one of its types,** like `F.File`. So giving a box back to the wrong allocator is a type error, and a box doesn't have to remember where it came from.
- **You only see allocators if you want to.** The prelude's default is found like any implicit. A function that should work with any allocator says `.{A: Allocates}`.
- **There is no `read`.** Reading copies, which is wrong for a linear value. `peek b := update b (\x => (x, x))` uses `x` twice, so its type variable is inferred to be copyable. That way signatures need no way to write the kind of a type variable.

### Arenas

```text
Arena :: {
    Heap: LinearType                                 // the permission: there is one
    Ptr: Type -> Type                                // where: copy it, store it, compare it
    Frozen: Type
    alloc: (Heap, 'T) -> Heap * Ptr 'T
    alloc_self: (Heap, Ptr 'T -> 'T) -> Heap * Ptr 'T
    read: (Heap, Ptr 'T) -> Heap * 'T
    write: (Heap, Ptr 'T, 'T) -> Heap
    free: Heap -> ()
    freeze: Heap -> Frozen
    get: (Frozen, Ptr 'T) -> 'T
}

with_arena: (.{A: Arena} -> A.Heap -> 'R) -> 'R
```

- **Cycles are easy.** [`ring.milo`](./examples/ring.milo) is a ring of players that point at each other, where nobody owns anybody. That is the case that is painful with ownership alone.
- **A pointer that outlives its arena is harmless.** It is a number, and nothing will take it without the heap. `with_arena` also makes a new `A` per call, so a result can't mention it.
- **`freeze`** is for data that is built once and then read by many. It gives up the permission to write, for good.
- **`alloc_self` is safe,** though its pointer exists before the cell is filled: the function has no permission to look.
- **A structure can own its arena and point into it:** `{ heap: Heap; root: Ptr Node; … }`, sealed with `:>`. In Rust this is the "self-referential struct" problem.
- **An arena holds `Type` values only,** by the kind of `Ptr`. Two pointers to one linear value would be two owners.

### RAII

`Drop` works as accepted for the roadmap: `implicit .{A: Arena} -> Drop A.Heap = { drop heap = A.free heap }`. A box also drops what is inside. Tuples, modules and constructors that hold linear values would get their `Drop` from [derivation](../derivation/README.md): drop each part.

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
- **Memory isn't an effect.** A function that takes a heap and hands it back is `Pure`: nobody else can see the change. So `@expect` can run it.

### Rules that linear types still need

Working this out turned up holes in the accepted design of `LinearType`. They matter for files too, so they are worth settling whatever happens to the rest:

1. **Nothing may forget a linear value.** Width subtyping lets `{ x: Int; f: File }` pass as `{ x: Int }`, and then nobody closes `f`. The same goes for `:>` hiding a member, `{ ..m }` leaving one behind, and `Any`. So: a linear field can't be hidden, and a linear value isn't an `Any`.
2. **An inserted drop comes after the last call, so that call isn't a tail call.** In `(b := box 1; loop (n - 1))`, `b` is freed after `loop` returns, and the stack grows. Dropping earlier would break other things: a lock would be released before the work it protects. **Recommendation:** keep the order, and warn when a drop comes after a recursive call in tail position (`drop_after_tail_call`). The fix is to free it by hand first.
3. **A function that captured a linear value can be called only once,** and its type should say so. **Recommendation:** `Once (A -> B)`, in the style of `Pure (A -> B)`, with `A -> B <: Once (A -> B)`. `with_arena` would take one.
4. **`panic` runs no drops.** The memory is lost with the program, and never used wrongly. `!!` should do the same, though the roadmap lists it among the exits that drop.

## Separate part: `&x`

Threading is the cost of having no borrowing. `&x` is short for passing a value and getting it back under the same name:

| Written | Means |
|---|---|
| `player := A.read &heap p;` | `(heap, player) := A.read heap p;` |
| `A.write &heap p player;` | `heap := A.write heap p player;` |
| `line := F.read_line &file ?;` | `(file, line) := F.read_line file ?;` |

- **It is only shadowing,** decided by the syntax alone: the names marked with `&` go in front of the pattern on the left. There is no reference, nothing to outlive, and nothing new in the type checker.
- **It isn't only for memory.** Files, parsers and random numbers thread their state the same way: `n := next_int &rng`.
- **Limits:** only in the outermost call of a statement, and never in a block's last expression, where nothing is left to rebind. In a branch, it rebinds inside that branch.
- **The risk:** it looks like mutation, and in a branch it isn't. For a linear value that is a compile error. For others, a lint would have to say that the new value is lost.

`&File` as *borrowing* stays excluded, as `docs/05` says.

## What it doesn't do

- **Pointers into the middle of a value.** A `Ptr` points to a whole cell. For a field, `read` and `write` the cell.
- **Reading from several threads while one of them will write again.** `freeze` is one-way. A temporary version would have to stop the frozen view from being kept, which is what lifetimes do.
- **Exact layout.** Systems code also needs `U8` to `U64`, packed fields and known sizes. That is a proposal of its own, and `Array` is worth much less without it.
- **A promise that a function never uses managed memory.** Constructors, closures, strings and lists still do. A kernel needs that promise, and it has to hold for everything the function calls.

## What the compiler needs

In order: M5, `LinearType` and `Drop` with the four rules above, then `std.memory`, which is a library with builtins. Two smaller things came up:

- **A type inside a function or module that mentions a module in scope:** `Player :: { number: Int; next: A.Ptr Player }`. The checker doesn't find `A` there today.
- **A type with a `Type -> Type` parameter that contains itself.** It crashed the compiler, and is now `$unsupportedKind`.

## What changes in `docs/` if accepted

- **`docs/05`, Phase 2 §2:** the four rules, whether or not the rest is accepted.
- **`docs/05`, Phase 2:** a new item, "Managed by hand: `std.memory`", with the one rule, `Box`, arenas and `Array`.
- **`docs/05`, Phase 2:** `&x`, if that part is accepted, and a pointer to it from the "Borrowing" row of the exclusions.

## Files

| File | What | Runs today |
|---|---|---|
| [`examples/typed_heap.milo`](./examples/typed_heap.milo) | The pointer above | Yes, 5 checks |
| [`examples/arena_types.milo`](./examples/arena_types.milo) | An arena over a list, a structure that owns its memory, and the ring. Nothing checks that a heap is used once. | Yes, 5 checks |
| [`examples/ring.milo`](./examples/ring.milo) | The ring in the final syntax | Parses |
| [`std/memory.milo`](./std/memory.milo) | The library | Parses |
| [`model/`](./model/) | The model in Haskell | `./check.sh`, with GHC |

## Open questions

1. **Are the four rules right?** Mainly the second: warn about the lost tail call, or free early when that is safe?
2. **Is `&x` worth it?** I think so, but only after writing real code with files and arenas. It can come at any time, since it is only syntax.
3. **What happens when memory runs out?** Panic, with `try_box` and `try_alloc` that hand the value back, for kernels? Or always an error to handle? I'd take the first.
4. **Should an arena be able to free single cells,** with a check at run time, or is that a separate pool? I'd keep it separate, so that an arena never fails.
