# Experiment: a `Pure` that can be checked

**Status:** accepted and merged into `docs/03` (December 2026). **`docs/` is authoritative where they overlap.** This file stays until M5 implements it, for the plan in [In the compiler](#in-the-compiler), the reasons, and the open questions. Nothing is implemented yet.

Syntax is Core v0's. The new part was that `Pure` applies to any type, not only to functions.

## Summary

- **The problem:** `Pure` promises that a function captured no effects. But an ordinary `A -> B` may hide captured effects, and its type doesn't say so. A closure over such a function looks pure and isn't.
- **The fix, in one rule:** a value of type `A -> B` might carry an effect, so a `Pure` function can't capture one. It can capture a `Pure (A -> B)`.
- **`Pure T` works on any type.** `Pure (List T)`, `Pure { … }` and `Pure 'A` all mean "a `T` with no effect hidden anywhere inside".
- **Purity is inferred for definitions.** `double (x: Int) -> Int = x * 2` is known to be pure without saying so.
- **No effect marker.** Base effects such as `Terminal` need no tag: they are modules of ordinary functions, so the rule already covers them.

## The hole

Before this change, the docs defined a pure closure as one that captures "nothing transitively derived from `Interacts` or mutable `Cell`/`Slot`". The compiler couldn't check that, because types don't record where a function came from:

```text
parallel_map: (List 'A, Pure ('A -> 'B)) -> List 'B      // as docs/03 had it

// 1. Through a captured function
twice_logged (log: String -> ()) (xs: List Int) := parallel_map xs (\x => (log "x"; x * 2))

// 2. Through a field of a captured module
run_all (job: { run: () -> () }) (xs: List Int) := parallel_map xs (\x => (job.run (); x))

// 3. Through a packed module
draw_all (w: Component) (xs: List Int) := parallel_map xs (\_ => w.render w.state)

// 4. Through the data, with a callback that captures nothing at all
run_jobs (jobs: List (() -> ())) := parallel_map jobs (\job => job ())
```

`log`, `job.run`, `w.render` and each `job` may print. The compiler has two choices, and both are bad: accept them, and `Pure` means nothing; or reject them, by a rule the docs don't state.

**Number 4 is a separate problem.** The callback really is pure. The effects arrive in the list, so looking only at captures can't find them.

## The design

### What `Pure` means

**A value is pure if no effect can be reached through it.** The compiler decides that from the type:

| Type | Pure? |
|---|---|
| `Int`, `String`, atoms, other plain data | Always |
| Constructors, tuples, lists, module values | If everything inside is |
| `A -> B` | **No:** it might have captured an effect |
| `Pure (A -> B)` | Yes |
| `Cell T`, `Slot T`, and linear handles such as `File` | Never |
| An abstract type sealed by a module the compiler knows, such as `queue.Queue` | As pure as the type behind it |
| `'A`, `Any`, an abstract type from a parameter | No, unless it is written `Pure 'A` |

**A function definition or lambda is pure if everything it captures is pure.**

- **Names from outer scopes count,** including top-level ones, so using a top-level `Cell` makes a function impure.
- **Only what is used counts.** A lambda that calls `geo.area` captures that function, not all of `geo`. One impure function in a file doesn't spoil the others.

In type terms, there is one new built-in type, `Pure Any`, which holds every pure value. Then `Pure T` is just `T & Pure Any`. This gives, with no extra rules:
- `Pure T <: T`, so a pure function fits anywhere an ordinary one does.
- `Pure Int` is `Int`.
- `Pure { f: A -> B; n: Int }` is `{ f: Pure (A -> B); n: Int }`.

### Captures, not parameters

`Pure (A -> B)` says what the function *brings along*. What it is *given* is a different matter:

- **A function that requires an effect is still pure.** `greet: .{W: Writes $out} -> String -> Status IoError` captures nothing: the caller hands it `W`. That is why `run_isolated` can take a `Pure (.{L: Logs} -> () -> 'T)`.
- **`greet` still can't be passed as a `Pure (String -> Status IoError)`.** At that point `W` is resolved and captured, and `Writes $out` holds an ordinary function.
- **A callee that must keep effects out of the data says so too.** This closes number 4:

```text
parallel_map: (List (Pure 'A), Pure ('A -> 'B)) -> List 'B
```

- **The result can be constrained as well,** which stops an effect from escaping. Here a callback can't return a closure that still holds `L`:

```text
run_isolated: Pure (.{L: Logs} -> () -> Pure 'T) -> 'T
```

`Pure` doesn't promise that a function terminates or doesn't panic.

### Definitions keep what the compiler knows

Under the rule above alone, `double: Int -> Int` would be impure as soon as someone annotated it. That would make `Pure` unusable, so annotations don't erase purity:

| Where the function comes from | What is known |
|---|---|
| A definition, annotated or not | Its purity is inferred from its body. |
| A member of a module literal, also under `:` or `:>` | The same, for each member |
| A parameter | Only its type |
| A field of a value whose type is a signature, such as `w: Component` | Only its type |
| The result of a function with a declared result type | Only that type |

```text
double (x: Int) -> Int = x * 2
parallel_map [1, 2, 3] double                       // fine: `double` captures nothing

discard: Writes $out = { Channel :: $out; write _ = () }   // pure, though `Writes $out` doesn't say so

apply_all (f: Int -> Int) := parallel_map [1, 2, 3] f       // error: `f` is a parameter
```

- **To promise purity, write it:** `double: Pure (Int -> Int)`. The compiler then checks the definition, and later changes can't lose it by accident.
- **A producer promises it in its result:** `quiet () -> Pure (Writes $out) = { … }`.
- **Inferred functions pass it on.** `compose f g := \x => g (f x)` is as pure as the `f` and `g` it is given.

**The cost:** a definition's purity becomes visible to its users without appearing in its signature. Adding a `Cell` cache inside `double` breaks a caller that passes it to `parallel_map`. Rust made the same trade with `Send`, which it infers for a struct from its private fields. The alternative is `Pure` on nearly every function in `std`.

### Type classes say `Pure` once

Inside a generic function an implicit is a parameter, so the compiler knows only its signature. This would fail if `Showable` were an ordinary signature:

```text
show_all .{S: Showable 'T} (xs: List (Pure 'T)) -> List String =
    parallel_map xs (\x => S.show x)
```

The signature should make the promise:

```text
Showable T :: Pure { show: T -> String }
```

- **`Pure` in the standard library:** `Showable`, `Error`, `Eq`, `Ord`, `Hash`, `Try`, `Functor`, `Applicative` and the operator signatures. Nobody expects `==` to print.
- **Not `Pure`:** effects (`Writes`, `Logs`, …) and `Sequence`, which may read lines from a file.
- **`Functor` can be `Pure` and still map effectful functions.** The callback is a parameter of `map`, not a capture.
- **What it rules out:** a `Showable` that logs each call. A wrapper such as `logged_store` is fine, since `KvStore` is an ordinary signature.

### The error

A new code, `$impureCapture`. It names the captured value and why it isn't pure:

```text
error[$impureCapture]: this function must be pure, but it captures `log`
  |
1 | twice_logged (log: String -> ()) (xs: List Int) := parallel_map xs (\x => (log "x"; x * 2))
  |                    ------------                                            ^^^ captured here
  |                    |
  |                    an ordinary function may carry effects
  |
  = note: `parallel_map` needs a `Pure ('A -> 'B)`
  = help: ask for a pure function: `log: Pure (String -> ())`
```

When the captured value is itself a definition, the error follows the chain to the first impure capture, like the forwarding chain for unresolved implicits. A value that isn't pure itself, such as the parameter `f` in `apply_all` or the list in number 4, gets a sibling code, `$impureValue`.

## The four cases again

| Case | Now |
|---|---|
| 1. `log` | `$impureCapture`. Fixed by `log: Pure (String -> ())`. |
| 2. `job.run` | `$impureCapture`. Fixed by `job: Pure { run: () -> () }`. |
| 3. `w.render` | `$impureCapture`. Fixed by `w: Pure Component`. |
| 4. `jobs` | `$impureValue`: `parallel_map` asks for `List (Pure 'A)`. |

## Alternatives

| Alternative | Why not |
|---|---|
| **Tag the base effects** (`Terminal`, `Files`, …) and follow the tag through types | The tag is lost at the first `() -> ()`, which is exactly the hole. If every ordinary function counts as tagged, that is this proposal and the tag does nothing. It would also bring back the effect marker that the effects design decided against. |
| **Effects on every function type** (`A ->{Logs} B`) | Precise, but `map` and every other higher-order function needs an effect variable. `docs/03` avoids that on purpose. |
| **Name the captures in the type** (Scala 3's capture checking) | Tells you *which* effects are captured. Nothing in Milo needs that yet, and this design can grow into it. |
| **Make `A -> B` pure, and mark the impure ones** | `map`, event handlers and handlers for effects would all need the mark. Impure callbacks are the common case. |
| **Remove `Pure` until something needs it** | Honest, since `parallel_map`, `@view` and comptime don't exist yet. But a function's captures are easiest to record while M5 is being built. |

## In the compiler

- **Function types get a list of what they captured,** used only when something asks for `Pure`. Programs that never use `Pure` should pay almost nothing.
- **`Pure Any` is a new upper bound for the solver.** Checking a type against it follows the table above. A type variable just keeps the bound, so `xs |> parallel_map f` infers `Pure` for the caller's own parameters.
- **Copying a generic function's type copies its captures too.** That is what makes `compose` work.
- **Each definition with a declared type stores one more bit,** and so does each member of a module literal: did what it was inferred to be pass the check? If so, its type is `Pure` of the declared one.
- **Printed types show `Pure` only where it was written or required.** Otherwise nearly every function would say it. Hovering can show "captures no effects" separately.
- **`x is Pure (…)` is `$deepTypeTest`,** as for other function types: nothing at run time records it.

## What changed in `docs/`

- **§3, Higher-Order Purity:** replace "What counts as pure" with the two tables; `Pure` applies to any type; new signatures for `memoize`, `parallel_map` and `run_isolated`; the error codes.
- **§2, §3, §4, signatures:** `Pure { … }` for `Showable`, `Error`, `Eq`, `Ord`, `Hash`, `Try`, `Functor`, `Applicative` and the operators.
- **§2, `:` and `:>`:** neither one hides a definition's purity.
- **§6:** `Pure T` in the conventions.
- **`experiments/comptime` §4** points here instead of repeating the old rule.

`memoize` keeps its arguments and results, so both have to be pure:

```text
memoize: .{H: Hash 'A} -> Pure ('A -> Pure 'B) -> (Pure 'A -> 'B)
```

## Files

| File | What |
|---|---|
| `README.md` | This proposal |
| `examples/pure.milo` | The four cases with their fixes, and the rules above. It parses, but its `@expect_error` tests can't pass yet. |

## Open questions

Decided: `:>` doesn't hide purity, so sealed modules such as `std.queue` work in `parallel_map` right away. The price is that sealing shows one fact about the inside.

1. **Generic functions with declared types can't pass purity on.** `compose` works when it is inferred. Once its type is written, it returns either an ordinary function or, if it demands pure arguments, a pure one. Is that good enough until there is a real need?
2. **Abstract types from a parameter.** With `w: Pure Component`, `w.update w.state ev` gives a `w.State` that isn't known to be pure. Do we need a way to say "every value of this type is pure" in a signature?
3. **`@effects.allowed = []` is described as "pure" too,** but it only looks at requirements: a function that calls an effectful callback passes. Should it be described as "requires no effects", to keep one meaning for the word?
