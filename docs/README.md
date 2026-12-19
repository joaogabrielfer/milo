# Milo Language Reference — Core v0

Core v0 defines the lean, cohesive foundation of **Milo** (`.milo`): a **strict, immutable-by-default, module-oriented functional language** with structural typing, static lexical modular implicits, algebraic constructors, and value-based error handling.

## Design Principles

1. **Modules unify everything.** First-class modules (`{ ... }`) serve as records, namespaces, option bags, typeclass dictionaries, effect handlers, components, and abstract data types. There are no classes and no nominal inheritance hierarchies.
2. **No methods, no receivers.** Functions are ordinary values. A function stored in a module is just a field: it receives everything it needs as arguments, never an implicit `self`.
3. **One algebra for types.** Structural width subtyping, labelled constructors, singleton `$atoms`, untagged set-like unions (`|`), set-theoretic intersections (`&`), and differences (`\`) govern both ordinary types and module signatures.
4. **Static, lexical polymorphism and effects.** Modular implicits are ordinary modules resolved at compile time from lexical scope and elaborated to explicit arguments. Operators, effects, and the error operators (`?`, `?!`, `!!`, `??`) are backed by ordinary implicit signatures.
5. **Errors are values, handled ergonomically.** Untagged `Fallible T E`, `Status E`, block-scoped `?`, loose statement propagation, total `case … of`, partial `with`, and `is` narrowing keep error handling concise without exceptions or `try`/`catch`.
6. **Lean by default.** Prefer orthogonal primitives that compose (e.g., `:>` opaque sealing covers both abstract types and existential packaging; optional module fields cover named and default arguments) over overlapping keywords or special cases.
7. **The program is in front of you.** Tooling is part of the language. Compiler metadata (`.@source`, `.@type`), the compiler as a library (`std.milo`), and typed holes (`todo`) are general features, so tools such as the documentation site and the live environment can be written in Milo itself.

## Contents

1. [Syntax and Basics](./01-syntax-and-basics.md) — lexical basics, definitions (`::`, `::=`, `:=`, `=`), constructor heads, scope, recursion and tail calls, LHS patterns and multi-clause definitions, `\` lambdas, application, holes, pipes, blocks, lists, ranges, strings, `for`, `todo`, precedence, and `@` metadata.
2. [Types and Modules](./02-types-and-modules.md) — built-in types, constructors and atoms, tuples (`*`), unions (`|`), intersections (`&`), differences (`\`), modules, option modules (`?:`), exactness and static spreads (`..base`), transparent `:` vs. opaque `:>` (generative), associated types, `module` for files, `std`, `import`, `use`, and `@private`.
3. [Modular Implicits and Effects](./03-implicits.md) — `@implicit` / `implicit`, `.{...}` implicit parameters and explicit arguments, resolution rules, effects through implicit forwarding, the root scope, operator signatures, `Eq` / `Ord` / `Hash`, coherence, and module wrappers.
4. [Patterns and Error Handling](./04-patterns-and-errors.md) — `case … of`, partial `with`, `if` and `is` pattern matching and narrowing, or-patterns, guards, `as`, standard error and absence types, `Fallible` disjointness, type-directed propagation, `Try`, `?` / `?!` / `!!` / `??`, `Error E`, and the program entry point.
5. [Roadmap and Deferred Features](./05-roadmap.md) — Phase 2 features (`Cell`/`Slot`, two usage kinds with `Drop` promotion, views, `@effects`, effect libraries, interactive `todo` and live reload, tooling libraries including `std.css`), the docs-as-a-program direction, exploratory ideas, and explicit non-goals.
6. [Reference](./06-reference.md) — keywords, operators and punctuation, precedence and associativity, a grammar sketch, and conventions.

## Naming Conventions

Capitalization is grammatical for constructors (a `PascalCase` name in a pattern is always a constructor, never a binder); other casing rules are stylistic conventions:

| Role | Convention | Example |
|---|---|---|
| Files & namespaces | `snake_case` | `std.file_system` |
| Types, signatures & constructors | `PascalCase` | `FileError`, `Showable`, `Circle`, `Some` |
| Type-function parameters | `PascalCase` | `Option T`, `KvStore K V` |
| Generic type variables | `'PascalCase` | `'T`, `'Item`, `'F` |
| Compile-time constants | `SCREAMING_SNAKE_CASE` | `MAX_SIZE`, `PI` |
| Modules (including implicit modules and producers) | `snake_case` | `counter`, `show_int`, `logged_store` |
| Functions & values | `snake_case` | `read_file`, `user_count` |
| Atoms | `$camelCase` | `$timeout`, `$card`, `$out` |
| Type-centred module principal type | `module.Module` | `counter.Counter`, `std.queue.Queue` |
| Module interface signature | `…Sig` | `CounterSig`, `QueueSig` |
| Capability / effect signature | Noun/adj or 3rd-person verb | `Showable`, `Sequence`, `Writes`, `Logs` |
