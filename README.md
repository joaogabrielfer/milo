# Milo

**Milo** (`.milo`) is a strict, immutable-by-default, module-oriented functional language. It has structural typing, algebraic constructors, static lexical modular implicits (including tracked effects), and value-based error handling.

```text
fizzbuzz (n: Int) :=
    for i in 1..=n => println <| case (i % 3 == 0, i % 5 == 0) of
        | (True, True) => "FizzBuzz"
        | (True, False) => "Fizz"
        | (False, True) => "Buzz"
        | (False, False) => "$(i)"

main () := fizzbuzz 100
```

## Where to read

| Path | What |
|---|---|
| [`docs/`](docs/README.md) | **The Core v0 specification**, the source of truth for the language design. Start with [`docs/06-reference.md`](docs/06-reference.md). |
| [`reference/`](reference/README.md) | **What runs today.** Every `milo` block in it is compiled and executed by `cargo test`. |
| [`examples/`](examples/) | Small programs; `fizzbuzz`, `m1_showcase` and `m2_patterns` run on the current compiler. |
| [`std/`](std/), [`site/`](site/) | Drafts of the standard library and of the language website, written in Milo. |
| [`experiments/`](experiments/) | Design proposals that aren't fully decided yet. Not rules. |
| [`editors/tree-sitter-milo/`](editors/tree-sitter-milo/) | Tree-sitter grammar and highlight queries. |

## The compiler

The compiler is written in Rust (edition 2024) and runs programs on a bytecode VM, or as machine code that [Cranelift](https://cranelift.dev) makes (`--native`). Only `milo-native` has `unsafe` code.

| Crate | Role |
|---|---|
| `milo-syntax` | Lexer, layout, parser, AST, diagnostics |
| `milo-hir` | Name resolution and lowering to Core IR |
| `milo-types` | The type checker |
| `milo-ir` | Core IR |
| `milo-vm` | Bytecode compiler and VM |
| `milo-native` | From bytecode to machine code, with Cranelift |
| `milo-driver` | Pipeline, source database, test runner |
| `milo-cli` | The `milo` binary |

Milestones M0–M4 are implemented: functions, closures, guaranteed tail calls, pipes, constructors, lists, pattern matching, error operators, ranges and `for`, a structural type checker with inference and no annotations required, and modules, with signatures, options with defaults, destructuring, abstract types, sealing, and programs of several files. Implicits (M5) have started: they work, the prelude has the first ones, and `deriving` makes them for your types. `show`, `==` and the other operators don't use them yet. See [`reference/README.md`](reference/README.md#implementation-status) for the full status.

## Usage

```text
cargo test                                          # compiler tests, golden snapshots, reference doctests
cargo run -p milo-cli -- run examples/fizzbuzz.milo # run `main ()`
cargo run --release -p milo-cli -- run --native examples/fizzbuzz.milo # the same, in machine code
cargo run --release -p milo-cli -- build examples/fizzbuzz.milo        # make an executable, `./fizzbuzz`
cargo run -p milo-cli -- test examples/m2_patterns.milo  # check `@expect`, `@expect_type`, `@test` and `@expect_error` bindings
```

Install the binary with `cargo install --path crates/milo-cli`, then use `milo parse | check | run | build | test | type-at | dump <tokens|ast|ir|types|all-types>`.
