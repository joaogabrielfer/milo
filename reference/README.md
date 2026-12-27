# The Milo Language Reference

This directory is the **living reference** for what the Milo compiler (`milo`) actually implements and executes today. Every fenced `milo` code block in these chapters is automatically compiled and executed by `cargo test`, so the documentation cannot drift from compiler behavior. A block that starts with a file name (`// geometry.milo`) is a file that later blocks of the chapter can import.

> For the full Core v0 target specification (including features scheduled for upcoming milestones), see [`docs/`](../docs/README.md).

## Chapters

1. [Basics, Literals, and Scope](./01-basics.md) — comments, primitive types (`Int` = `I64`, `Float` = `F64`, `Bool`, `String`, `Atom`, `()`), string interpolation, tuples, blocks, immutable shadowing, and operator precedence.
2. [Functions, Pipes, and Control Flow](./02-functions-and-control.md) — n-ary functions, lambdas, closures, mutual & self-recursion, guaranteed tail calls, evaluation order of top-level values, pipes (`|>`, `<|`), composition (`>>`, `<<`), holes (`_`), conditionals (`if`), `todo`, tests (`@expect`, `@expect_type`, `@test`, `@expect_error`), and warnings and lint levels (`@lints`).
3. [Constructors, Lists, Patterns, and Iteration](./03-constructors-and-patterns.md) — algebraic constructors (`::=`, heads), first-class constructors, lists, `case … of`, `with`, multi-clause functions & lambdas, `if … is …` & `x is Type`, run-time type tests, `?`/`?!`/`??`/`!!` and what they treat as a failure, loose statements, ranges (`..=`, `..<`), and `for`.
4. [Types](./04-types.md) — inference without annotations, seeing types (`milo dump types`, `milo type-at`) and reading signatures, `@expect_type`, generic functions, exact call arity, operator typing (`$mixedOperands`), `Bool` conditions, annotations and rigid declarations, exhaustive matches, unreachable branches, narrowing, differences (`\`), error types (`with`, `?`, `??`, `Fallible`'s success part), surprising types with examples, and what isn't checked yet.
5. [Modules](./05-modules.md) — module literals, fields, puns, `@private`, signatures and width subtyping, `=` or `:=` for members, generic members, `&`, copying with `..`, optional fields and hidden ones, module patterns with defaults, options that calls leave out, definitions with a pattern, run-time tests for signatures, fields of a union of modules, types that contain themselves, `Range` as a module, and surprising cases with examples.
6. [Types in Modules and Sealing](./06-types-in-modules.md) — types and constructors as members, paths (`geo.Shape`), type members (`Item: Type`), `:` against `:>`, abstract types, packed modules with different insides in one list, types that take types (`Functor List`), and surprising cases with examples.
7. [Programs of Several Files](./07-files.md) — `import` and paths, every form of `use`, names that clash, `$ambiguousName`, `module :> S` for a file that is an abstract type, the order in which files run, and surprising cases with examples.
8. [Implicits](./08-implicits.md) — `@implicit`, `implicit T = …` and `implicit e`, `.{…}` in definitions, types and calls, producers, which candidate is chosen, forwarding from inferred functions, effects and handlers, what `use` activates, the prelude, lambdas that receive implicits, and surprising cases with examples.
9. [The Standard Library](./09-standard-library.md) — `std` and its modules (`list`, `string`, `int`, `float`, `math`, `option`, `range`, `sequence`, `queue`, `html`, `css`, `log`, `clock`, `random`, `io`), and what isn't there yet.

## Command-Line Usage

```text
milo parse <file>                  # Parse using the full Core v0 grammar
milo check <file>                  # Parse, type-check, and lower to Core IR
milo run <file> [args...]          # Execute `main ()` on the Milo VM
milo run --native <file>           # The same, in machine code: slower to start, faster to run
milo run --time <file>             # Also print how long each stage took, to standard error
milo build <file> [-o <out>]       # Make an executable that runs `main ()`, in machine code
milo test <file...>                # Run `@expect`, `@expect_type`, `@test`, and `@expect_error` bindings
milo test --native <file...>       # The same, in machine code
milo type-at <file>:<line>:<col>   # Show the type of what is at a position
milo dump <tokens|ast|ir|optimized-ir|passes|pure-ir|costs|types|all-types> <file>   # Inspect compiler representations
milo run --without <pass,...> <file>   # Leave out passes of the optimizer, to measure them
```

**`milo build app.milo` makes `app`,** which doesn't check or compile anything when it runs. It prints, stops and exits as `milo run app.milo` does. It needs no other file and no `milo`, and runs on machines with the same operating system and kind of processor. Its arguments are the ones that `args ()` gives.

**The optimizer has passes that can be left out:** `constants`, `specialize`, `fuse`, `inline`, `unbox` and `fold`, or `all`. `--without` also works with `test`, `build` and `dump`. A program does the same without them, only slower.

**`milo dump ir` and `milo dump optimized-ir` say what each function can do** besides giving a result: `pure`, `writes`, `reads` (input, arguments, time, random numbers), `calls` (a function that isn't known there, such as an argument), `may stop` and `may not end`.

**`milo dump passes` shows what each pass changed,** as one line of JSON for the lowered program and one more after each pass, with the functions and values that are different. The body of a function that nothing uses any more is `["Unit"]`. The top of [`crates/milo-ir/src/json.rs`](../crates/milo-ir/src/json.rs) says how expressions are written.

**`milo dump pure-ir` gives the pure functions with values that they had,** as lines of JSON. The first line has the constructors and top-level values. Each other one is a function: its Core IR, and up to a few dozen calls with their arguments, captures, and result or error. The values come from running the file's `@expect`s, its `@test`s and `main ()` with a fake root, so a program without tests has some too. They are written as the expressions that make them. A pure part of a function that isn't pure is a function here, with that one's name in `part_of`. Values with more than 256 parts are left out.

**`milo dump costs` is `pure-ir` with what each function costs:** how many instructions of each kind its bytecode has, how many bytes its machine code has, and in `ns` how long each call takes in machine code. That time is the best of a few loops, without the loop itself. The arguments are made once and stay, so a function that could update them in place copies them here. It is `null` for closures with captures and for calls that stop the program.

## Implementation Status

| Milestone | Status | Summary |
|---|---|---|
| M0–M1 | **Implemented** | Full Core v0 lexer & parser, HIR → Core IR → bytecode VM, checked `I64`/`F64`, n-ary functions, closures, guaranteed tail calls, pipes/holes/composition, tuples, blocks, string interpolation, `@expect`/`@test`. |
| M2 | **Implemented** | Algebraic constructors (`::=`, heads, first-class ctors), lists (`Cons`/`Nil`, `<>`), `case … of`, `with`, multi-clause defs & lambdas, `if … is …` & `x is Type`, `?`/`?!`/`??`/`!!`, ranges (`..=`, `..<`), `for`, `tree-sitter-milo`, LSP UTF-16 span helpers, `@expect_error`, non-fatal warnings and `@lints` levels. |
| M3 | **Implemented** | Structural type checker (`milo-types`): inference without annotations, generic functions, exact call arity, operators, constructors and sums, annotations and rigid declarations, exhaustiveness and reachability, `$deepTypeTest` and payload-checking type tests, differences (`\`) and narrowing, failures decided by the static type (`?`, `?!`, `??`, `!!`, loose statements, `for`), `$errorInSuccess`, `$unusedValue`, `$unknownType`, the type of every expression for editors (`milo type-at`), `@expect_type`. |
| M4 | **Implemented** | Module literals, fields, puns, spreads, `@private` members, signatures with `&`, generic members, optional fields and exactness, `$wrongDefinitionOperator`, recursive `::` types, module patterns with defaults and optional binders, trailing options left out, patterns as definitions in files and modules, `$defaultNeverUsed`, types and constructors in modules, type members, `:>` sealing, packed modules, types that take types, programs of several files (`import`, `use`, `module :> S`). |
| M5 | **Started** | Done: implicits, also across files (`use`, `use implicit`, `except implicit`), with producers, forwarding, handlers, functions that receive implicits, and a prelude written in Milo with `Showable`, `Eq`, `Ord`, `Hash` and `Error`; `deriving` and `derive`; `==`, `<`, `show`, `println` and `$(…)` through implicits, with `$neverEqual`; arithmetic and `<>` for your own types, with result types that the instance says (`S.R`), and definitions of operators; `Writes`, `Reads`, `Args`, `Clock`, `Entropy`, `Terminal` and `Panics`, which `main` and tests get from the root; `Pure`, for values that carry no effects; `for` over your own types, through `Sequence`; `?`, `?!`, `!!` and `??` on them, through `Try`; messages of errors in `main`, tests and `!!`, through `Error`; types that take types (`Functor 'F`, `Applicative 'F`), with `map`, `pure` and `lift2`; constants (`MAX :: 1024`) as values and in patterns; `std`, with sixteen modules, among them the libraries of effects `std.log`, `std.clock`, `std.io` and `std.random`. Next: `std.fs`, and the parts of these that need mutable state. |
