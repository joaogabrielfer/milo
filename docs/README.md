# Milo Language Reference — Core v0

Core v0 defines the lean, cohesive foundation of **Milo** (`.milo`): a **strict, immutable-by-default, module-oriented functional language** with structural typing, static lexical modular implicits, and value-based error handling.

## Design Principles

1. **Modules unify everything.** First-class modules (`{ ... }`) serve as records, namespaces, typeclass dictionaries, components, and abstract data types. There are no classes, nominal inheritance hierarchies, or implicit `self` receivers.
2. **Functions live outside modules.** Operations are ordinary functions (or lexical closures). Module members do not automatically capture their enclosing module.
3. **One algebra for types.** Structural width subtyping, singleton `$atoms`, untagged set-like unions (`|`), and true set-theoretic intersections (`&`) govern both ordinary types and module signatures.
4. **Static, lexical polymorphism.** Modular implicits are ordinary modules resolved at compile time from lexical scope and elaborated to explicit arguments.
5. **Errors are values, handled ergonomically.** Untagged `Fallible T E`, block-scoped `?`, loose statement propagation, and general partial matching (`with`) keep error handling concise without exceptions or `try`/`catch`.
6. **Lean by default.** Prefer orthogonal primitives that compose (e.g., `:>` opaque sealing covers both abstract types and existential packaging) over overlapping keywords or special cases.

## Contents

1. [Syntax and Basics](./01-syntax-and-basics.md) — definitions (`::`, `:=`, `=`), LHS patterns, `\` lambdas, whitespace application, pipes, holes, precedence, blocks, and `@` metadata.
2. [Types and Modules](./02-types-and-modules.md) — literals vs. `$atoms`, tuples (`*`), unions (`|`), intersections (`&`), modules, `..base` spread, transparent `:` vs. opaque `:>`, associated types, imports, `open`, and `@private`.
3. [Modular Implicits](./03-implicits.md) — `@implicit` / `implicit`, `.{...}` explicit application, recursive producers, sub-signature subsumption, generic wrappers, module decorators, and operator overloading.
4. [Patterns and Error Handling](./04-patterns-and-errors.md) — `case ... with`, partial `with`, standard sum types, `Fallible` disjointness, loose propagation, `?` / `?!` / `!!` / `??`, `Error E`, and `main`.
5. [Roadmap and Deferred Features](./05-roadmap.md) — Phase 2 features (`Cell`/`Slot`, affine/linear ownership, live REPL/`todo`), exploratory directions, and explicit non-goals.

## Naming Conventions

Naming conventions are stylistic, not separate grammatical categories (capitalization does not change whether a binding is a module or value):

| Role | Convention | Example |
|---|---|---|
| Files & namespaces | `snake_case` | `std.file_system` |
| Types & signatures | `PascalCase` | `FileError`, `Showable` |
| Named implicit modules | `PascalCase` | `ShowInt`, `LoggedStore` |
| Functions & values | `snake_case` | `read_file`, `user_count` |
| Atoms / tags | `$camelCase` | `$some`, `$notFound`, `$ok` |
| Generic type variables | `'PascalCase` | `'T`, `'Item`, `'F` |
