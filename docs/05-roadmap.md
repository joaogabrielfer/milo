# 5. Roadmap and Deferred Features

Core v0 intentionally stays small so the type checker, module elaborator, and ergonomics can be battle-tested on real programs. The first of those is the language's own documentation site, written in Milo (see [Docs as a program](#direction-docs-as-a-program-and-a-live-environment)). The features below are planned for later phases, parked as exploratory research, or explicitly excluded.

---

## Phase 2 — Planned Additions

### 1. Explicit Local Mutation (`Cell` and `Slot`)
Explicit mutable handles without making ordinary values or modules mutable:
- `Cell T`: always-full mutable location (`cell`, `read`, `modify`, `modify_with`), restricted to `T: Type`.
- `Slot T`: possibly-empty mutable location (`slot`, `take -> Option T`, `put -> Status (SlotError T)`), accepting any kind including `LinearType` via `guarded`.
- Requires a value restriction (or equivalent) for sound polymorphic generalization and safe reentrancy/access rules.
- Atoms and nullary constructors stored in a cell need an annotation to widen (`cell ($idle : State)`, [§2](./02-types-and-modules.md#widened-literals-vs-singleton-atoms)).

### 2. Two Usage Kinds (`Type`, `LinearType`) and `Drop` Promotion
Usage kinds separated from mutable cells:
- **Two kinds only:** `Type` (copy + discard freely; every Core v0 value) and `LinearType` (must be consumed exactly once). There is no separate `AffineType` kind: an affine type is simply a `LinearType` with a `Drop` implicit in scope.
- **Kinds are inferred** for generic type variables and declared only in signatures (`File: LinearType`). Implicit candidates must be `Type`.
- **`Drop` promotion:** `Drop T :: { drop: T -> () }`. When a linear value reaches a scope exit unconsumed (end of block, or early exit via `?`, `?!`, loose propagation, or `with`) and a `Drop` resolves **where the value was bound**, the compiler inserts `D.drop x` at that exit (in reverse binding order, last bound first). `Drop` lookups are **never forwarded**—if no `Drop` is in scope, forgetting to consume the value is a compile error.
- **`std.fs` exports `close_on_drop` as an implicit,** so `use std.fs` closes files automatically at scope exit (and a second `Drop File` from another library is an ambiguity error rather than a silent override). Inserted drops appear in `std.milo` elaborations, and `@module.lints.implicit_drop = $deny` is the strict-file opt-out (preserving `std.fs`'s other implicits such as `Error IoError`). Close explicitly when you need the close error, since `drop` returns `()`.
- **Nothing may forget a linear value:** width subtyping, `:>`, `{ ..m }` and `Any` can't hide one.
- **Inserted drops run after the last call,** so that call isn't a tail call (lint `drop_after_tail_call`).
- **`Once (A -> B)`** is a function that captured a linear value, and can be called only once. `A -> B <: Once (A -> B)`.
- **`panic` and `!!` run no drops.**
- **`Slot` for non-threaded linear values:** linear handles that outlive a single call (such as a file inside a `Writes` handler) live in a `Slot` created with `std.slot.guarded`, which takes a `Drop` and drops its contents if collected while full.

### 3. Views (`@view`)
Matching on abstract and alternative representations without breaking `:>` sealing:
- `@view` marks a pure, one-parameter function into a union of constructors (`@view polar: Point -> Polar Float Float`), letting callers match `Polar r theta` directly on an opaque `Point`.
- **Purity required:** a view may have no unresolved effect requirements.
- **Three-tier resolution** at each match position (no ambiguity allowed; one position never mixes sources): (1) the scrutinee type's own constructors, (2) the type's own views (declared in its sealing signature or defining module), and (3) views of implicit signatures that resolve for the type (allowing `Sequence.uncons` and `Try.split` to work as views). Calling any other view explicitly (`case unsnoc xs of`) covers non-canonical views without a fourth `use`-imported tier.
- **Standard library views:** compiler syntax (`std.milo`'s `@view syntax`), live DOM (`std.web`'s `@view snapshot`), and automatic display of sealed types in `std.inspect`.

### 4. Effect Restrictions (`@effects.allowed` and `@effects.forbidden`)
Metadata guards that limit which inferred effects a function or file may carry (`@effects.allowed = []` for a function that requires no effects, `@effects.forbidden = [Reads, Files]`). Core v0 already enforces effects on checked signatures; these attributes wait until metadata schemas support type values.

### 5. Effect Libraries
Moving the standard effect modules from drafts into `std/`:
- `std.io` (full writer API: `discard`, `recorder`, `captured`, `feed`, `args_from`, `tee`, `indented`, `err_to_out`, `section`), `std.fs` (linear file handles + `file_writer` + `memory_files`), `std.log` (`Level ::= Debug | Info | Warn | …`, avoiding the name `Error` which names the signature), `std.clock`, and `std.random`.
- `Bytes` and buffered writers (default for files and pipes).
- Stateful handlers (`recorder`, `collected`, `ticking`) build on `Cell`.

### 6. Interactive Development (`todo`, `std.repl`, Live Reload)
Bringing Common Lisp's interactive feedback loop to a statically typed module-oriented language:
- **Interactive `todo` holes:** static `todo` holes (type-checking, diagnostics, `todo "…"`, and release-build rejection) are part of Core v0 ([§1](./01-syntax-and-basics.md#typed-holes-todo)). In Phase 2 development builds, evaluating a hole **pauses** instead of panicking, showing its expected type and scope and resuming with a value you supply (the typed counterpart of Common Lisp's `use-value` restart).
- **`std.repl`:** ordinary module auto-used in the REPL (`reload`, `type_of`, `doc`, `holes`, `inspect`) instead of special parser commands.
- **Signature-checked live reload (dev mode):**
  - Top-level bindings go through reloadable indirection. A replacement is verified against its declared signature before hot-swapping, and compatible `Cell` state is preserved.
  - **Reload keeps abstract type and constructor identity:** re-evaluating a sealed module or constructor whose signature hasn't changed keeps its identity, despite generativity ([§2](./02-types-and-modules.md#sealing-and-constructor-identity-are-generative)), so existing values stay valid.
  - Only bindings that depend on the edited one are re-evaluated.

### 7. Tooling as Standard Libraries
Everything tools need is a general, default part of the toolchain, available to any Milo program and not built for one specific tool. Drafts live in [`std/`](../std/README.md).
- **WebAssembly target:** any Milo program, including the compiler itself, can be compiled to WebAssembly.
- **`std.milo` (the compiler as a library):** load and check programs, and query them for semantic tokens, hovers (types, docs, implicit resolutions), elaborations (source with every inserted `.{…}` and drop), diagnostics, and facts about spans (inferred types, propagation points). It is the same incremental query engine used by the CLI and the language server.
- **`std.trace` (dev-mode tracing):** probes, value provenance (the source span that produced a value), effect logs, error trails, and evaluation steps. In release builds it compiles to nothing.
- **`std.html`, `std.css`, and `std.web`:** HTML as plain data, Tailwind-style utility styling as single-arity constructors (`std.css`, resolving conflicts by type and emitting only styles used by the page; base styles and syntax highlighting stay in CSS), plus a browser runtime that mounts the same values on WebAssembly.
- **`Inspect T`:** a standard signature for displaying values in the REPL, debugger, and live environment, built structurally by default and implementable for custom views. It returns a view for tools, and `Showable` returns text.
- **Deriving other signatures:** Core v0 only derives `Eq`, `Ord`, `Hash`, and `Showable` ([§3](./03-implicits.md#derivation)). Later, the author of a signature writes how to derive it, so that `deriving Json` works ([`experiments/derivation`](../experiments/derivation/README.md)). With typed macros, `derive` becomes one of them.

### 8. Memory
In this order (design in [`experiments/memory`](../experiments/memory/README.md)):
1. **Reuse in place:** when nobody else holds a value, building one of the same size reuses its memory. `@in_place` makes the compiler check that a function never needs new memory.
2. **`Collects` and `Allocates`:** the effects behind managed values, and behind boxes and arrays with one owner. The prelude has a default for both, so everyday types don't mention them. A file can shadow `Allocates`, or leave either out with `use std.prelude except implicit { Allocates, Collects }`.
3. **`std.memory`:** `Box`, `Array`, arenas and pools, built on `LinearType`.

---

## Direction: Docs as a Program and a Live Environment

The language website (reference, tour, and API docs) is written in Milo, in [`site/`](../site/README.md). It does three jobs at once:

1. **Website:** pages are `std.html` values. Code shown on a page is a real binding, rendered from its compiler-provided metadata (`.@source`, `.@type`, `.@diagnostics`).
2. **Test suite:** building the site type-checks every example; `milo test` checks every `@expect`, and every `@expect_error` binding must fail with the stated diagnostic. The reference becomes the language's conformance suite.
3. **Live environment:** compiled to WebAssembly, the same pages become editable. Snippets re-check and re-run as you type, values appear inline, `todo` holes pause and resume, and clicking any element of the page jumps to the Milo code that produced it.

The site may only use general features (see Phase 2 §7); anything it needs that doesn't exist yet becomes a language or toolchain feature for every program.

---

## Long-Term North Star: milOS

A long-term direction (post-Phase 2, recorded in [`experiments/milo-os/`](../experiments/milo-os/README.md), with an [illustrated plan](../experiments/milo-os/plan.html)) is a small capability microkernel with Solaris-style Doors and a live, declarative Milo userspace image:

1. **Stage 1 (hosted):** a live Milo shell, declarative `.milo` system configuration, typed IPC services, and signature-checked hot reload running in userspace on Linux/macOS.
2. **Stage 2 (bare-metal microkernel):** a ~10k LOC Rust capability microkernel (QEMU / VirtIO and select hardware—Mezzano / Hubris / Oberon scale, not a mainstream desktop replacement) swapping in directly behind `Interacts`.

Keeping `Interacts` capability-clean (no ambient global IO) and standardizing opaque units (`Duration`, `ByteSize`) keeps this path open at zero cost to Core v0.

---

## Exploratory — Future Research

- **Occurrence typing (latent type predicates):** threading positive/negative type filters through `Bool`-returning arrows so `values |> filter (\v => v is Int)` infers `List Int` (Core v0 uses `filter_map`).
- **`<>`, interpolation, and `Regex` string views:** splitting monoids on a constant side (`| "/users/" <> id => …` via views and `Unconcat`), string interpolation patterns (`| "$(name).milo" => name`), and parameterized `PascalCase` comptime views such as `Regex "(?<key>[a-z_]+)=(?<val>.*)" { key; val }` (keeping the ironclad rule that `lowercase` binds and `PascalCase` matches/extracts, with regexes compiled and typed at comptime rather than baked into core syntax).
- **Copatterns and lazy codata:** defining infinite streams by their observations (`(nats_from n).tail := nats_from (n + 1)`), waiting on purity rules.
- **`Monoid` and friends:** `Monoid T :: Concat T T & { empty: T }` once libraries need it (writers form one via `tee` and `discard`).
- **Internal files and `"std:…"` import paths:** `@module.visibility = $internal` and a static `"std:…"` path prefix, waiting on the privacy design.
- **Defaults in multi-clause definitions & signatures:** allowing option defaults across multi-clause definitions, or default member implementations in signatures (`Ord T :: { …; lt: … = … }`).
- **`main` options as CLI flags:** turning `main () { limit := 20; verbose: Bool = False }` into `--limit`/`--verbose` through `std.cli`, waiting on compile-time reflection.
- **`Finite` marker for sequences:** distinguishing finite sequences (`length`) from infinite streams once std has infinite sequences.
- **Stack-safe list construction (`tail_mod_cons` / destination passing):** compiling `[f x, ..map rest f]` into a constant-stack loop, potentially promoted to a guarantee like tail calls.
- **Async through runtime fibers:** suspending a fiber inside base-effect operations on the VM (requires no new effect syntax).
- **Inferred comptime, Lispy typed macros, and compile-time reflection** ([`experiments/comptime/`](../experiments/comptime/README.md)): stage-polymorphic pure functions with optional `@comptime`, backtick code quotes/patterns (`Code 'T` default + untyped host-grammar `Syntax` opt-in), `Quotable T`, `ComptimeRoot` (deterministic `Diagnostics` and `Reflect` capabilities without runtime IO), and typed existential reflection (`Field T`, `R.summon`, derivation without `#[derive]`). Architectural seams to preserve from Core v0 onward: reserve backtick `` ` `` for code quotes, assign lexical block IDs for `?` control-flow hygiene, and keep the bytecode VM IR clean for stage-0 execution.
- **Serializable values:** derived encoding for data (not functions), for saving and sharing live-environment sessions.
- **Higher-rank types** and explicit quantifiers.
- **Range and refinement types:** in type position, `0..=150` would naturally mean the set of those integers (a union of singleton types), as in `age: 0..=150`. Range *values* and patterns are already in Core v0 ([§1](./01-syntax-and-basics.md#ranges)).

---

## Explicit Cuts / Non-Goals

These ideas were evaluated and intentionally excluded to keep the language cohesive and lean:

| Excluded Idea | Reason / Replacement |
|---|---|
| Atom payloads (`$tag payload`) | Replaced by `PascalCase` constructors; atoms stay payload-free global labels. |
| Constructor arity overloading (`Ok` / `Ok 'T`) | One arity per constructor, matching functions; keeps every constructor a first-class value or function without hole workarounds. |
| Parentheses for constructors (`Rect(2.0, 3.0)`) | Juxtaposition; commas build tuples, so `Rect (2.0, 3.0)` means one tuple argument. |
| Dedicated `data` keyword | Constructor heads and `::=` follow the binding principle without a separate keyword. |
| Separate `+` signature operator | Replaced by unified set-theoretic `&` everywhere. |
| Dedicated `exists` keyword | Covered directly by `:>` opaque sealing with `T: Type` members. |
| Separate `'symbol` quoting syntax | Unified with `$atom` (`'T` stays exclusively for generic type variables). |
| `fn` keyword for functions | Lambdas use `\` with the same parameter patterns as LHS definitions. |
| `instance` declarations | Named implicits use `@implicit`; anonymous implicits use `implicit T = { … }`. |
| `@implicit _: T` anonymous form | Replaced by `implicit T = { … }`; no reason to keep two spellings before v0 exists. |
| `private` keyword prefix on bindings | Replaced by `@private` attribute + `:>` sealing (avoids `private clamp` pattern ambiguity). |
| `open` keyword | Renamed `use`: it binds private lexical names rather than unpacking a module's members. |
| `except` shorthand (`use m except { f }`) | Always write `use m.* except { f }` so excluding members cannot be misread. |
| `case … with` as the total form | `case … of` is total and `with` is partial, so the two can't be confused. |
| One-shot algebraic effects (`perform`) | Replaced by effects through ordinary implicit forwarding. |
| Effect bundles in parameter lists (`.{..Console}`) | Use intersections: `.{C: Terminal & Reads}`. |
| Three usage kinds (`AffineType`) | Replaced by two kinds (`Type`, `LinearType`) plus `Drop` promotion. |
| Borrowing (`&File`) | Threading by shadowing and `Slot`; borrowing is too big for the gain. |
| `Clone` for linear types | Nothing needs it. |
| Dedicated named-parameter kind | Covered by option modules (`?:`, defaults, trailing omission, `=name` punning). |
| Semicolon-free `( … )` blocks | Keep `;` in `( … )` blocks so parentheses stay layout-free, whitespace application never depends on indentation, and grouping vs. block `?` scoping stays purely syntactic. |
| Static union `where` matching | Ambiguous on overlapping unions and expensive to check; use a constructor type with one implicit or explicit branches. |
| Arithmetic views (`\| n + 1 =>`) | Use guards and ordinary arithmetic. |
| Specificity ranking for implicits | Ambiguity is always an error; choose with `.{…}` or scoping. |
| Mutable `.metadata` field on values | Replaced by immutable compile-time `@` attributes and read-only `.@meta`. |
| Runtime implicit search on `Any` | Contradicts lexical modular implicits; use `:>` opaque packages instead. |
| Out-of-line module completion (`m.f = ...`) | Blurs immutable module values with mutable namespaces; use `todo` inside modules. |
| User-defined custom operator tokens | Fixed operator set keeps precedence predictable; overload via implicit signatures. |
| Revo-style user metatables | Overlaps with signatures/implicits and complicates static checking. |
| Unhygienic token-stream macros / runtime `eval` | Out of scope for Core v0; future metaprogramming targets typed hygienic `Code 'T` macros and `ComptimeRoot` reflection without embedding a runtime compiler (`eval`). |
