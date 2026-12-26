# Experiment: effects as implicits

**Status:** partly merged. `docs/` is authoritative for the merged parts. The code uses the syntax of the time (atom tags such as `$err e`, and blocks without semicolons).

| Part | Status |
|---|---|
| Effects as signatures, forwarding, the root `Interacts`, lambdas receiving implicits, `implicit e` resolving first | Merged (§3) |
| Blocks without semicolons | Rejected: `( … )` blocks keep `;` |
| Borrowing, effect bundles (`.{..Console}`), merging two candidates for an intersection | Rejected |
| **`@effects.allowed` / `@effects.forbidden`** | **Planned for Phase 2** (`docs/05` §4). The matching rules are only here. |
| **The libraries: `std.io`, `std.fs`, `std.log`, `std.clock`, `std.random`** | **Planned for Phase 2** (`docs/05` §5). `Logs` is in the prelude and `std.log` in the compiler since 2026-12-26, without `collected`, which needs `cell`, and without the instances of open question 15. The other drafts are the only ones. |
| **`Bytes`, buffered writers, a slot of linear values** | **Open**, with the libraries |

## Summary

- **An effect is a signature,** named in the third person: `Writes $out`, `Reads`, `Files`, `Logs`. An operation is an ordinary forwarding wrapper: `println .{S: Showable 'T; W: Writes $out} (x: 'T) := …`.
- **An effect propagates through ordinary implicit forwarding.** A function inferred with `:=` gets every requirement it can't resolve as an implicit parameter of its own, concrete requirements included. Its effects are exactly the effects of what it calls.
- **The real world enters at the root.**
  - The runtime supplies `Interacts` below `main`; the test runner supplies a fake one below each `@test`.
  - `Interacts` is a **composition of base effects** (`Terminal & Reads & Args & Clock & Entropy & { files: Files }`).
  - Default handlers ask for the one base effect they need (`terminal_out .{t: Terminal} -> Writes $out`), so they resolve only where that part of the root exists.
- **A handler is a module.** It can end an effect (`recorder`, `memory_files`), wrap the active handler (`indented`, `within`), or scope a body (`section`). Activate it with `implicit` for the rest of a block, or pass it with `.{…}`.
- **Files are linear handles.** Leaking or reusing a handle is a compile error. A handle that has to live inside a handler goes in a `Slot`, and its checks move to run time.
- **Handled code is pure.** A binding with no remaining requirements did no IO, so the website can show it, tests can check it, and the live environment can re-run it.

```text
greet name := println "hello, $(name)"         // inferred: .{S: …; W: Writes $out} -> String -> Status IoError

main () := greet "ana"                         // at the root: W = terminal_out, from the root as Terminal

quiet () := (
    implicit std.io.discard                    // handled: nothing is printed
    greet "ana"
)
```

## Layout: blocks without semicolons

This experiment tries the rule recommended in the docs review, which the docs currently don't use:
- Inside a `( … )` block, a **newline at the block's statement indentation ends a statement**.
- `;` still separates statements on one line: `(a.write s; b.write s)`.
- A line indented deeper than its statement continues that statement. This is the rule modules already use.
- Newlines inside `[ … ]`, inside `{ … }` member values, and inside a parenthesized group with no statements stay insignificant.
- Parentheses form a block when they contain a `;`, a binding, **or** more than one statement line.
- A nested match in a non-final branch still needs parentheses.

## The rules

**1. Forwarding.**

> An inferred definition (`:=`) or lambda forwards every implicit requirement it can't resolve, by taking it as an implicit parameter of its own.

- **Today's docs show this only for generic requirements:** `add x y := x + y` infers `.{S: Add 'A 'B} -> …`. Here it also covers concrete ones (`Writes $out`, `Showable Foo`). That fits §3's description of implicits as a tool for *dependency injection*.
- **Search is unchanged.** A requirement is resolved if a candidate in scope satisfies it, producers included, with their own requirements resolved recursively. If the search fails, the *original* requirement is forwarded. A producer whose requirements can't be met just isn't eligible.
- **Where forwarding stops:**

| Place | Unresolved requirement |
|---|---|
| Inferred function or lambda | Forwarded as an implicit parameter. |
| Checked definition (`-> R =`, or declared first) | Error, unless it's among the declared `.{…}` parameters. A checked signature lists its effects. |
| Value binding, including top-level values | Error: there are no parameters to forward to. Top-level effects become impossible, not just discouraged. |
| `main`, `@test` | Resolved at the root. Error if the root can't satisfy it (`main` requires `Showable Foo`). |

**2. `implicit e` resolves `e` before activating it.** This is the same rule as value bindings never seeing themselves, and it lets a handler wrap the one it replaces: `implicit at_least $warn`. Activating a producer without applying it (`implicit err_to_out`) works as `implicit std.list.showable_list` does today.

**3. A lambda checked against a type with implicit parameters receives them.** This rule is new, and only for ergonomics: `section "x" (\() => …)` means `\.{W: Writes $out} () => …`.

## Effects: base, derived, and the root

### Where each effect appears

There are three layers, and each kind of code only ever sees its own:

| Layer | Effects | Who names them |
|---|---|---|
| **Root** | `Interacts` | Only `std/root.milo`. No ordinary function requires it. |
| **Base** | `Terminal`, `Reads`, `Args`, `Clock`, `Entropy`, `Files` | Default handlers (`terminal_out .{t: Terminal}`), and tests that fake one. |
| **Derived** | `Writes $out`, `Writes $err`, `Random`, `Logs`, and any library effect | Operations (`println`, `int_in`, `warn`), and so, through forwarding, ordinary code. |

So a function requires `Writes $out`, never `Interacts`, because the operation it calls asks for `Writes $out`. Its type lists exactly the effects of what it calls. From `examples/expenses.milo`:

| Function | Inferred requirements | Because it calls |
|---|---|---|
| `parse_entry` | none, so it's pure | — |
| `print_report` | `Writes $out` | `println`, `section` |
| `read_entries` | `Files`, `Logs` | `std.fs.fold_lines`, `warn` |
| `save_report` | `Files` | `file_writer`. Its `print_report` gets `Writes $out` from the file, inside. |
| `main` | `Args`, `Files`, `Logs`, `Writes $out` | all of the above, and `args` |

### Composition

- **Union, by forwarding:** a function's effects are the union of its callees' effects. Nobody writes this union; it is the list of implicit parameters. That's why no effect rows are needed.
- **Intersection (`&`), for effects with distinct members:** `Interacts :: Terminal & Reads & Args & Clock & Entropy & { files: Files }`. A library can define its own bundle the same way, for example `Console :: Terminal & Reads`.
- **Nesting, when members would clash:** `Files` has its own `read_line`, so the root carries it in a field. `system_files .{io: { files: Files }}` takes it out. Its requirement is a structural type written inline: "anything with a `files` member".
- **Derivation, through producers:**
  - `Writes $out` is derived from `Terminal`;
  - `Random` from `Entropy`;
  - `Logs` from `Writes $err` and `Clock`.

  Each link can be replaced on its own.

### Subtyping

It is plain signature width subtyping (§3, rule 1):
- **A bigger capability satisfies a smaller requirement.** The root satisfies `Terminal`, `Reads`, `Args`, `Clock` and `Entropy` directly, so none of them needs a default handler. A fake `Console` would satisfy both `Terminal` and `Reads`.
- **One effect can't appear twice in an intersection.** `Writes $out & Writes $err` both have a `write` member, and their `Channel` members disagree, so the intersection is empty. Two instances of an effect are two parameters, told apart by `Channel`. That's what the type member is for.

### Faking a base effect

Because defaults ask for base effects, a test can fake a single part of the root, and every default built on that part runs on the fake. Give a block a fake `Terminal`, and `terminal_out` and `terminal_err` (and through them `stderr_log`) become eligible on top of it.

## Restricting effects: `@effects`

Effects are inferred, so a function gains one as soon as it calls something that has it. A metadata attribute states a limit, and the compiler enforces it:

```text
@effects.allowed = []                       // requires no effects
parse_entry (line: String) -> Fallible Entry EntryError = …

@effects.forbidden = [Reads, Files]         // may write, may log, never reads input or the disk
print_report (entries: List Entry) := …

@module.effects.forbidden = [Files]         // a whole file: the domain layer never touches the disk
```

- **What's checked:** the requirements left in the definition's type after resolution.
  - A handled effect doesn't count: a function that prints into `captured` is still pure.
  - A requirement on one of the function's own type variables (`Showable 'T`) is a type-class constraint, not an effect. It's always allowed, because the caller's types decide it, not the environment.
- **Matching:** a bare type function matches every application. `Writes` forbids `Writes $out` and `Writes $err`; `Writes $err` forbids only that one. Subtyping matches too: forbidding `Terminal` forbids a requirement on `Console :: Terminal & Reads`.
- **The error points at the cause,** for example: "`print_report` may not use `Files`: it reaches `Files` through `save_settings`, called on line 12".
- **`allowed` also solves accidental forwarding** (open question 1). With an allow-list, a forgotten `use` that would have become a `Showable Foo` parameter fails right there.
- **Reading it back:** `.@effects` is ordinary metadata, so the website and the live environment can show a function's declared limits next to its inferred effects.
- **One new piece:** today metadata values are expressions. These two fields take *type* expressions, so the metadata schema needs a field kind for types.

## The writer API (`std/io.milo`)

Writes can fail (a closed pipe, a full disk): `write: String -> Status IoError`. A failing `println` used as a statement propagates by itself (loose propagation, §4), so code reads as before. Its type just gains `IoError`.

| Name | Kind | What it does |
|---|---|---|
| `print`, `println`, `eprintln` | operation | Write a `Showable` value to `$out` / `$err`. |
| `read_line`, `args` | operation | Read a line (`$none` at the end); get the arguments. |
| `terminal_out`, `terminal_err` | default, from `Terminal` | The real terminal. |
| `discard` | ends | Throws `$out` away. |
| `recorder ()` | ends | Keeps what's written. `.writes` is the handler, `.text ()` the result. |
| `captured body` | ends | Runs `body`, returns its output as a `String`. |
| `feed lines`, `args_from xs` | ends | Fixed input and arguments. |
| `tee a b` | combines | Writes to both. |
| `indented n` | wraps | Indents each line written through it. Nesting adds up. |
| `err_to_out` | wraps | Sends `$err` wherever `$out` goes. |
| `section title body` | scopes | Prints `title`, runs `body` indented under it. |

The other modules follow the same shape:
- **`std/log.milo`:**
  - operations `debug`, `info`, `warn`, `error`;
  - the default `stderr_log`, which ignores its own write failures;
  - wrappers `at_least` and `within`;
  - `collected ()` to keep the entries.
- **`std/clock.milo`:** `now`, `fixed`, `ticking`.
- **`std/random.milo`:** `Entropy`, `int_in`, `system_random` (from `Entropy`), `seeded`.

## Files and linear handles (`std/fs.milo`)

The roadmap's usage kinds (`Type`, `AffineType`, `LinearType`) give files a precise contract. In the roadmap, `Slot` isn't the file type. It's a possibly-empty mutable place, and here it's where a long-lived owner keeps a linear handle (layer 2).

```text
Files :: {
    File: LinearType
    open: (String, List Flag) -> Fallible File IoError
    read: (File, Int) -> Fallible (File * String) IoError
    read_line: File -> Fallible (File * Option String) IoError
    write: (File, String) -> Fallible File IoError
    flush: File -> Fallible File IoError
    close: File -> Status IoError
    exists, metadata, list_dir, create_dir, remove, rename    // on paths, no handle
}
```

**Flags use unions and subtyping:** `Flag :: $read | $write | $append | $create | $truncate | $exclusive`, and `open` takes `Flags :: Flag | List Flag`. So `open path $read` and `open path [$write, $create]` both type-check:
- a single atom is a `Flag`;
- a list literal of atoms is a `List Flag`, by covariance.

The wrapper normalizes to a list (`flag_list`), so handlers only ever see `List Flag`.

**The contract:**
- `File` is linear: every opened file is consumed exactly once.
- Each operation takes the file and, **on success, hands it back**.
- **On failure, the file is gone,** because the runtime has already closed it. That is what makes `?` work: an error propagates with nothing left open.
- `IoError` has no "use after close" case for layer 1, because a closed file is no longer a value.

### Layer 1: threaded handles, checked at compile time

```text
write_text .{F: Files} (path: String) (text: String) -> Status IoError = (
    f := open path [$write, $create, $truncate] ?
    f := F.write f text ?          // consumes the old `f`, binds the new one
    F.close f
)
```

Shadowing is how linear code reads in Milo: each line consumes the handle and rebinds it. The compiler checks every path:

```text
f := open path $write ?
data := compute () ?               // error: on this exit, `f` is still open
```

**Helpers keep the handle out of sight:**
- `read_text` and `write_text`, `append_text`;
- `with_file path flags body`, where `body` hands the file back with its result;
- `fold_lines path init step`.

`read_entries` in the example never sees a handle.

**Where layer 1 gets heavy:** two handles at once. In `copy`, every early exit must close the *other* handle, and removing any `_ := F.close …` line is a compile error. That's correct, but verbose:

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

> **See also `experiments/affine/`:** with a `Drop` implicit, a linear type is promoted to affine at use sites. Each early exit in `copy` would then close the other handle by itself, and the code would shrink to three lines.

### Layer 2: handles in a `Slot`, checked at run time

A handle that must outlive a single call can't be threaded, for example one held inside a `Writes` handler that is called many times. It goes in a `Slot`, an ordinary copyable reference holding a linear value or nothing. `take` moves the value out, `put` moves it back in, and using an empty slot gives `$closed`.

```text
file_writer .{F: Files} (path: String) (flags: Flags) := (
    held := std.slot.guarded.{close_on_drop} (open path flags ?)
    {
        writes := {
            Channel :: $out
            write s := case std.slot.take held of
                | $none => $err ($closed path)
                | $some f => (
                    f := F.write f s ?
                    std.slot.put held f !!
                )
        }
        finish () := case std.slot.take held of
            | $none => $err ($closed path)
            | $some f => F.close f
    }
)
```

- **`guarded` drops what it still holds.** It is given `close_on_drop` (close and ignore the result) and uses it if the slot is collected while still full. *(Updated: this experiment originally kept `Drop` explicit only. `docs/05` Phase 2 §2 now has `std.fs` export `close_on_drop` as an implicit, which makes files close at any scope exit; see experiments/affine/.)*
- **`finish ()` is the honest close.** It reports the close error, which a `Drop` can't.
- **The trade:** layer 2 reintroduces the runtime "already closed" state (`$closed`) that layer 1 rules out. It's the escape hatch, in the same role as Rust's `RefCell`.

### The in-memory filesystem

`memory_files initial` returns `{ files: Files; snapshot: () -> List (String * String) }`:
- Inside, `File` is an ordinary record and every operation is pure: a write returns a new record, and `close` stores it.
- `files :> Files` is what makes it linear for callers. Restricting a copyable type to `LinearType` is always sound.
- The test root's filesystem is `memory_files []`.

## How it leans on the rest of the language

The design adds almost nothing. Most of the work is done by features Core v0 already has, each in its usual role:

| Feature | Where | What it does here |
|---|---|---|
| Modular implicits | everywhere | Effects are signatures, handlers are modules, and forwarding is effect inference. |
| Structural subsumption (§3) | `root.milo` | The root satisfies `Reads`, `Clock`, `Args`, `Terminal` and `Entropy` with no handler. |
| Intersections `&` | `Interacts` | Compose base effects into the root. |
| Type members | `Writes C` | `Channel :: C` gives two instances of one effect separate identities. |
| `Showable` + interpolation | `std/log.milo` | `show_level` makes `"$(level)"` print `warn`. |
| `Ord` + operators | `std/log.milo` | `order_level` makes `level >= min` compare by severity. |
| Multi-clause definitions | `severity` | A private `Level -> Int` table, in LHS style. |
| Multi-clause lambdas | `show_level`, `io_error` | `show = \ \| $debug => …` |
| Typed errors + anonymous implicit `_` | `examples/expenses.milo` | `EntryError :: $shape String \| $amount String`, shown through `_: Showable EntryError`. |
| `Error` + `main`'s result protocol (§4) | `io_error.milo` | A failing `main` exits with "not found: expenses.txt". |
| Loose statement propagation (§4) | every `println` | A failed write in a block propagates by itself. |
| Shadowing | layer 1 of `std/fs.milo` | `f := F.write f text ?` threads a linear handle. |
| Sealing `:>` | `memory_files` | Turns a plain record into a linear `File` for callers. |
| `@expect` | `log.milo`, examples | Handled, pure values double as tests and website content. |
| Derived `Eq` on tuples and atoms | the tests | `logs.entries () == [($info, "…"), …]` |

## End to end: `examples/expenses.milo`

`expenses data.txt [report.txt]` reads entries from a file, logs bad lines, and prints a report or saves it:

```text
read_entries (path: String) := (
    (_, entries) := std.fs.fold_lines path (1, []) (\(line_no, acc) line =>
        case parse_entry line of
            | $err reason => (
                warn.{within "$(path):$(line_no)"} "$(reason)"
                (line_no + 1, acc)
            )
            | entry => (line_no + 1, [entry, ..acc])
    ) ?
    std.list.reverse entries
)

save_report (entries: List Entry) (path: String) := (
    out := std.fs.file_writer path [$write, $create, $truncate] ?
    implicit out.writes
    print_report entries
    out.finish ()
)

main () := (
    paths := args ()
    input := std.list.first paths ?? "expenses.txt"
    info "reading $(input)"
    entries := read_entries input ?
    info "read $(std.list.length entries) entries"
    case std.list.get paths 1 of
        | $none => print_report entries
        | $some output => save_report entries output
)
```

| World | Binding | What changes |
|---|---|---|
| Real machine | `main` | Nothing. At the root: `Args` and `Clock` are the root itself; `Files` comes from its field; `Writes $out` and `Writes $err` come from it as `Terminal`; `Logs` is `stderr_log` built on those. |
| Quieter run | `quiet_main` | `implicit at_least $warn` wraps the forwarded logger. |
| Website | `sample_report` | `captured` ends `Writes $out`, so the report is a `String` with an `@expect`. |
| Tests | `skips_bad_lines`, `saves_the_report`, `transcript`, `missing_file` | An in-memory disk, recorders, fixed arguments and clock. What a test doesn't provide goes to the test root. |

**What this shows at its most powerful:**

1. **Handlers compose by wrapping.** `section` hands its body `indented 2`, built from the writer active at that point, so nested sections indent further with no indentation parameter.
2. **Output can be redirected without touching the code.** `save_report` activates a file-backed writer, and `print_report` writes to the file. `save_report`'s type has no `Writes $out`: the requirement is met inside it.
3. **A handler can apply to a single call.** `warn.{within "…"} reason` adds context to one entry.
4. **Swap a handler, or only what it stands on.**
   - `skips_bad_lines` replaces the logger.
   - `transcript` keeps the real `stderr_log`, and provides only `err_to_out` and `fixed 0`, getting one interleaved transcript with fixed timestamps.
5. **What a test leaves out goes to the test root.** `missing_file` provides no disk, so `main` reads the test root's empty one and returns `$err ($notFound "expenses.txt")`. That is exactly what the real program would report, through `main`'s exit-code protocol.
6. **Purity is a type fact.** `parse_entry` and `sample_report` have no requirements.

## What it can't do

These handlers resume exactly once, immediately: an operation is a function call that returns.

| Control effect | In Milo |
|---|---|
| Exceptions, early exit | Errors as values and `?` (§4). |
| Generators | `Sequence` views (constructors experiment). |
| Async, blocking IO | Runtime fibers: the VM suspends the fiber inside a base-effect operation. |
| Backtracking, user-defined coroutines | Not covered. These need multi-shot continuations. |

## Naming

- **Effects are third-person signatures:** `Writes`, `Reads`, `Logs`, `Interacts`.
- **No atoms as effects.** Atoms label an effect instead (`Writes $err`).
- **No full caps for built-in effects.**

## What changes in `docs/` if accepted

- **§3:**
  - forwarding of concrete requirements, with the table of where it stops;
  - `implicit e` resolves before activating;
  - lambdas receive implicit parameters from their expected type;
  - the root scope.
- **§2:**
  - the prelude's operations require effects;
  - the default handlers;
  - `std.io`, `std.fs`, `std.log`, `std.clock` and `std.random`;
  - top-level effects become an error.
- **§4:** `main` and `@test` are resolved at the root, with a fake root for tests. IO failures are `IoError` values.
- **§5:**
  - replace "one-shot algebraic effects" with this design plus runtime fibers;
  - if usage kinds are adopted, the two-layer file API and `std.slot.guarded`.
- **Separately, if adopted:** the block layout rule.

## Files

| File | What |
|---|---|
| `std/root.milo` | `Interacts`, as a composition of base effects |
| `std/io_error.milo` | `IoError` and its `Error` implementation |
| `std/io.milo` | `Terminal`, `Reads`, `Args`, `Writes`, operations, terminal defaults, the writer API |
| `std/fs.milo` | `Files` with linear `File`, both layers, `file_writer`, `memory_files` |
| `std/log.milo` | `Logs`, levels, `stderr_log`, `at_least`, `within`, `collected` |
| `std/clock.milo` | `Clock`, `now`, `fixed`, `ticking` |
| `std/random.milo` | `Entropy`, `Random`, `int_in`, `system_random`, `seeded` |
| `examples/expenses.milo` | The end-to-end example: files, logging, redirection, four worlds |
| `examples/guess.milo` | A smaller game with three effects, a pure `@expect` and two tests |

## Open questions

1. **Accidental forwarding.** A forgotten `use` for `Showable Foo` becomes a parameter and fails later. I lean towards accepting it, with a diagnostic that shows the chain of forwards.
2. **Rule 3** (lambdas receive implicit parameters): adopt it, or always write `\.{W: Writes $out} () => …`?
3. **Leaking through `implicit`.** A handler activated with `implicit` applies to everything below it in the block, including recursive calls. Is `.{…}` for single calls enough?
4. **Intersection requirements.** If a checked signature asks for `.{C: Terminal & Reads}`, may it be resolved from two separate candidates merged together (`{ ..fake_terminal; ..feed lines }`), or must one candidate satisfy both? I'd require one candidate. Inferred code never produces intersections anyway; it produces one parameter per effect.
5. **Named effect bundles in parameter lists:** something like `.{..Console}`, to spread a signature of implicit parameters into a parameter list?
6. **Failure consumes the handle.** This makes `?` safe, but code can't retry on the same file. Is that acceptable at this level, leaving retries to layer 2 or to re-opening?
7. **`Bytes`.** The file API is text-only here; a real one needs a `Bytes` type and byte reads and writes.
8. **Borrowing.** Threading (`(f, x) := F.read f n ?`) is honest but verbose. Borrowing (`&File`) would remove it, but it's a big feature that the roadmap doesn't have.
9. **Slot semantics with linear contents:** what does the runtime do with a full slot that has no `Drop`? Leak and warn, or make `guarded` the only way to create a slot for linear contents?
10. **Buffered writers.** `buffered n` with an explicit `flush` is the production default for files and pipes.
11. **The test root:** always fake, or real behind a flag? I'd make it always fake.
12. **Bundling arguments:** a function using many effects takes many implicit arguments. Is that a performance concern for the VM, or only a display concern?
13. **`Channel :: 'C`** in generic writers like `tee`: does a type member defined by a generic variable need its own rule?
14. **`panic`** stays outside effects. **`Cell`** is required by stateful handlers.
15. **Instances on unions of global atoms.** `show_level` and `order_level` are exported, so anywhere `std.log` is used:
    - `"$($warn)"` prints `warn`;
    - comparisons between those atoms follow severity, even for values that have nothing to do with logging.

    That's the cost of atoms being global. Ways out: make `Level` a sealed type, keep the instances `@private` and export functions instead, or accept it, since the names were chosen for logging.
