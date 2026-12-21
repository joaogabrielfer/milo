# Experiment: usage kinds and `Drop` promotion

**Status:** accepted, with one change, into `docs/05-roadmap.md` Phase 2 §2 (merge review, December 2026). **`docs/` is authoritative where they overlap.** This file stays because the details that Phase 2 still has to put in §2–§4 (how linearity spreads to containers and closures, subkinding, branches, exits, `Slot`) are only here.

- **The change:** activation is not a separate module. `std.fs` exports `close_on_drop` as an implicit, so `use std.fs` makes files close at scope exit. This proposal's `use std.fs.auto_close` is superseded, and the sections below have been updated to match.
- **Kept as proposed:** two kinds, `Drop` promotion, lookup at the binding, reverse drop order, visible drops, and the `implicit_drop` lint.

The effects experiment's file API (`experiments/effects/std/fs.milo`) is the main client.

Syntax is Core v0's. Blocks are written without semicolons, as in the effects experiment.

## Summary

- **Two kinds instead of three:**
  - `Type` can be copied and discarded freely; every value in Core v0 is one.
  - `LinearType` must be consumed exactly once.

  An affine type is not a third kind: **it is a linear type with a `Drop` in scope**.
- **`Drop` promotion (your idea).** `File` is linear. Where a `Drop F.File` implicit resolves, a file left unconsumed at a scope exit is dropped there automatically, including the early exits of `?`. Underneath it stays linear: the compiler inserts the `drop` call, and the value is still consumed exactly once.
- **`std.fs` exports `close_on_drop` as an implicit,** so `use std.fs` makes files close at scope exit. (The proposal had a separate `use std.fs.auto_close`; see below for why the decision differs.)
- **`Slot` is where linear values live when they can't be threaded.** `Cell` only holds `Type` values.

## The conflict with the roadmap (resolved)

The roadmap (§5, Phase 2.2) used to say the opposite:

> Opt-in managed disposal via `Drop (T: LinearType) :: { drop: T -> () }` and explicit wrapping (never silently changing usage rules solely because a `Drop` implicit is in scope).

Your version changes the usage rules exactly *because* a `Drop` is in scope.

**The risk the roadmap guards against:** a `use some_lib` that happens to export a `Drop File` would silently turn every "you forgot to close this" error in the file into a hidden close.

**The decision (now in `docs/05`):**
- **`std.fs` owns the `Drop`.** It is the file type's own module, so `use std.fs` activating `close_on_drop` is no more surprising than it activating `Error IoError`. A *second* `Drop File` from another library is an ambiguity error, never a silent override. That answers the risk above. (The proposal put the `Drop` in a separate `std.fs.auto_close` module instead; that extra line bought little once ambiguity is an error.)
- **Drops are visible.** Every inserted drop appears in `std.milo`'s elaborations, the same view that shows every inserted `.{…}`. Hovering over the end of a block shows "drops `target` (close_on_drop)".
- **A lint for strict code.** `@module.lints.implicit_drop = $deny` makes inserted drops an error in a file that wants every resource closed by hand, such as a database layer. It keeps `std.fs`'s other implicits, which `except implicit` would also remove.

## Usage kinds

| Kind | May copy | May discard | Examples |
|---|---|---|---|
| `Type` | yes | yes | every Core v0 value |
| `LinearType` | no | no, unless a `Drop` resolves | `File`, `Tx`, a fork of a continuation |

- **Declared in signatures:** `File: LinearType`, the way `Queue: Type -> Type` declares a kind. Sealing a copyable representation as linear is always sound, because it only removes abilities. The in-memory filesystem does exactly that.
- **Subkinding:** a `Type` value fits where a `LinearType` is expected. A function generic over linear values accepts `Int`s too.
- **Linearity spreads to whatever holds a linear value:**
  - a tuple, module, list or union holding one;
  - a closure capturing one. Such a closure can be called only once.
- **Consuming a value** means passing it to a parameter, returning it, destructuring it, or storing it in a linear container.
- **Threading by shadowing:** `f := F.write f text ?` consumes the old `f` and binds a new one.
- **Branches** must consume the same linear values. The check follows each path.
- **Early exits:** `?`, `?!`, `!!`, loose statement propagation and partial `with` are exits. On each one, every live linear value must already be consumed, or have a `Drop`. Otherwise it's a compile error that names the value and the exit.
- **Implicit candidates must be `Type`,** because resolution may use a candidate any number of times.
- **`Cell T` requires `T: Type`** (`read` copies). **`Slot T` takes any kind** (`take` moves).

## `Drop` promotion

```text
Drop T :: { drop: T -> () }
```

**When a linear value reaches a scope exit unconsumed** (the end of its block, or an early exit), and a `Drop` for its type resolves where it was *bound*, the compiler inserts `D.drop x` at that exit. Without one, the program doesn't compile.

- **Resolution is lexical, like every implicit.** It's decided at the binding, not at the exit.
- **Order:** values are dropped in reverse binding order. The last one bound is dropped first.
- **It stays linear underneath.** Each value is still consumed exactly once, either by your code or by the inserted drop. Only the duty to *write* the consumption goes away.
- **Explicit consumption wins:** calling `F.close f` consumes `f`, so nothing is dropped. You still close explicitly when you want the error, because `drop` returns `()` and can't report one.
- **Generic code:** a `.{D: Drop 'T}` parameter makes `'T` affine inside the function, so it may discard `'T` values. "Affine = linear + `Drop`" holds at the type level as well.

### Files: `copy`, before and after

Without a `Drop` (layer 1 of the effects experiment), every early exit closes the other handle by hand:

```text
copy .{F: Files} (from: String) (to: String) -> Status IoError = (
    source := open from $read ?
    case open to [$write, $exclusive] of
        | $err e => (
            _ := F.close source
            $err e
        )
        | target => pump source target
)
```

With `use std.fs` and its `close_on_drop` (`examples/copy.milo`):

```text
copy .{F: Files} (from: String) (to: String) -> Status IoError = (
    source := open from $read ?
    target := open to [$write, $exclusive] ?       // fails → `source` is dropped (closed)
    pump source target
)

pump .{F: Files} (source: F.File) (target: F.File) -> Status IoError = (
    (source, chunk) := F.read source 65536 ?       // fails → `target` is dropped
    if chunk == "" then F.close target             // `source` is dropped at the end of this branch
    else (
        target := F.write target chunk ?           // fails → `source` is dropped
        pump source target
    )
)
```

The close that matters, the target's, is still explicit so its error is reported. Everything else is a drop.

### Transactions: `Drop` as rollback (`examples/transfer.milo`)

A transaction is the textbook linear value: it must end in exactly one of commit or rollback. Here `Drop` is the rollback:

```text
Db :: {
    Tx: LinearType
    begin: () -> Fallible Tx DbError
    run: (Tx, Query) -> Fallible (Tx * Rows) DbError
    commit: Tx -> Status DbError
    rollback: Tx -> ()
}

transfer .{D: Db} (from: Account) (to: Account) (amount: Int) -> Status (DbError | TransferError) = (
    tx := D.begin () ?
    check_limits from amount ?                     // fails → `tx` is rolled back
    (tx, _) := D.run tx (debit from amount) ?
    (tx, _) := D.run tx (credit to amount) ?
    D.commit tx                                    // the only way to make it stick
)
```

Forgetting `D.commit` can't silently commit or leak: the transaction is rolled back at the end of the block, and the drop is visible in the elaboration.

## `Slot`: linear values that can't be threaded

A linear value that has to outlive a single call can't be threaded. Examples are a file inside a `Writes` handler, a pooled connection, or a cached parser. It goes in a `Slot` (`std/slot.milo`):

- `slot ()`, `take: Slot 'T -> Option 'T`, `put: (Slot 'T, 'T) -> Status (SlotError 'T)`, as in the roadmap.
- **`guarded .{D: Drop 'T} (x: 'T) -> Slot 'T`** is a full slot that drops its contents if it is collected while still full. With promotion, this is simply a slot whose contents have a `Drop`.
- **The checks move to run time:** taking from an empty slot gives `$none`, and the "already closed" state comes back. A slot is the escape hatch, in the same role as Rust's `RefCell`.

## The other direction: `Clone`

Symmetrically, `Clone T :: { clone: T -> (T * T) }` would let a linear value be duplicated, for example to duplicate an OS file handle. That's how Rust separates `Clone` from `Copy`. It was only noted, never proposed, and the merge review dropped it: no current example needs it.

## How it fits

- **Effects experiment:**
  - Linear handles are why "a failing operation consumes the handle" works with `?`.
  - With `close_on_drop`, its layer-1 code gets as short as layer 2, and keeps compile-time checking.
  - `guarded` uses the same `close_on_drop` for a slot collected while still full.
- **Backends:** an inserted drop is an ordinary call, so it costs nothing beyond the call. On an interaction-net runtime (the IVM notes in `experiments/backends/`), linear values are the native discipline and `Drop` is an eraser.
- **Live environment:** a binding that holds a linear value can't simply be re-run, because re-running would open the file twice. That is the same purity signal the effects experiment already gives.

## What changed in `docs/`

- **Applied:** §5 Phase 2.2 now has two kinds plus `Drop` promotion, `close_on_drop` exported by `std.fs`, visible drops, the `implicit_drop` lint, inferred kinds declared only in signatures, `Type`-only implicit candidates, lookup at the binding (never forwarded), and the exit list for `?`, `?!`, `!!`, loose propagation and `with`.
- **Still to write when Phase 2 lands in §2–§4:** kind annotations in signatures (§2), the candidate and lookup rules (§3), and the exit rules (§4). Today they live only in the roadmap.

## Files

| File | What |
|---|---|
| `std/slot.milo` | `Slot`, `take`, `put`, `guarded` |
| `examples/copy.milo` | `copy` with promotion |
| `examples/transfer.milo` | A transaction where `Drop` is the rollback |

## Questions (all answered in the merge review)

| Question | Answer |
|---|---|
| 1. Promotion or explicit wrapping? | Promotion, with `close_on_drop` exported by `std.fs` and the `implicit_drop` lint for strict files. |
| 2. Kind syntax for type variables | Inferred from use, as kinds are today. Declared only in signatures. |
| 3. Std functions over linear values | Default to `Type`, with linear-aware versions where they matter (`fold` yes, `length` no). |
| 4. Drop point | The end of the scope, the last binding first. |
| 5. Errors in `drop` | `drop` returns `()`. Close explicitly to get the error. |
| 6. A full slot with no `Drop` | Only `guarded` can hold linear values. |
| 7. `Clone` | Removed. |
