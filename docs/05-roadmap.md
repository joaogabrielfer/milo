# 5. Roadmap and Deferred Features

Core v0 intentionally stays small so the type checker, module elaborator, and ergonomics can be battle-tested on real programs. The first of those is the language's own documentation site, written in Milo (see [Docs as a program](#direction-docs-as-a-program-and-a-live-environment)). The features below are planned for later phases or explicitly excluded.

---

## Phase 2 — Planned Additions

### 1. Explicit Local Mutation (`Cell` and `Slot`)
Explicit mutable handles without making ordinary values or modules mutable:
- `Cell T`: always-full mutable location (`cell`, `read`, `modify`, `modify_with`).
- `Slot T`: possibly-empty mutable location (`slot`, `take -> Option T`, `put -> Status (SlotError T)`).
- Requires a value restriction (or equivalent) for sound polymorphic generalization and safe reentrancy/access rules.
- Atoms stored in a cell need an annotation to widen (`cell ($idle : State)`, [§2](./02-types-and-modules.md#widened-literals-vs-singleton-atoms)).

### 2. Affine / Linear Ownership and Optional `Drop`
Usage kinds separated from mutable cells:
- `Type` (unrestricted: copy + discard), `AffineType` (no copy, discard OK), `LinearType` (must consume exactly once).
- Products, modules, unions, closures, `with`, `?`, and `!!` must all preserve linear obligations (no silent leaks through width subtyping, `Any`, or early exits).
- Opt-in managed disposal via `Drop (T: LinearType) :: { drop: T -> () }` and explicit wrapping (never silently changing usage rules solely because a `Drop` implicit is in scope).

### 3. Interactive Development (`todo`, `std.repl`, Live Reload)
Bringing Common Lisp's interactive feedback loop to a statically typed module-oriented language:
- **Typed holes (`todo`):**
  - A hole type-checks against any expected type during development and reports the expected type, local bindings, and eligible implicits. Holes are rejected in release builds.
  - In development builds, evaluating a hole **pauses** instead of crashing. The environment shows the same information and resumes with a value you supply (the typed counterpart of Common Lisp's `use-value` restart).
- **`std.repl`:** ordinary module auto-used in the REPL (`reload`, `type_of`, `doc`, `holes`, `inspect`) instead of special parser commands.
- **Signature-checked live reload (dev mode):**
  - Top-level bindings go through reloadable indirection. A replacement is verified against its declared signature before hot-swapping, and compatible `Cell` state is preserved.
  - **Reload keeps abstract type identity:** re-evaluating a sealed module whose signature hasn't changed keeps its abstract types, despite generative sealing ([§2](./02-types-and-modules.md#sealing-is-generative)), so existing values stay valid.
  - Only bindings that depend on the edited one are re-evaluated.

### 4. Tooling as Standard Libraries
Everything tools need is a general, default part of the toolchain, available to any Milo program and not built for one specific tool. Drafts live in [`std/`](../std/README.md).
- **WebAssembly target:** any Milo program, including the compiler itself, can be compiled to WebAssembly.
- **`std.milo` (the compiler as a library):** load and check programs, and query them for semantic tokens, hovers (types, docs, implicit resolutions), elaborations (source with every inserted `.{…}`), diagnostics, and facts about spans (inferred types, propagation points). It is the same incremental query engine used by the CLI and the language server.
- **`std.trace` (dev-mode tracing):** probes, value provenance (the source span that produced a value), effect logs, error trails, and evaluation steps. In release builds it compiles to nothing.
- **`std.html` and `std.web`:** HTML as plain data with rendering to text, plus a browser runtime that mounts the same values on the WebAssembly target.
- **`Inspect T`:** a standard signature for displaying values in the REPL, debugger, and live environment, derived structurally by default and implementable for custom views.
- **Optional module fields** (see Exploratory) are needed to make `std.html` attributes pleasant.

---

## Direction: Docs as a Program and a Live Environment

The language website (reference, tour, and API docs) is written in Milo, in [`site/`](../site/README.md). It does three jobs at once:

1. **Website:** pages are `std.html` values. Code shown on a page is a real binding, rendered from its compiler-provided metadata (`.@source`, `.@type`, `.@diagnostics`).
2. **Test suite:** building the site type-checks every example; `milo test` checks every `@expect`, and every `@expect_error` binding must fail with the stated diagnostic. The reference becomes the language's conformance suite.
3. **Live environment:** compiled to WebAssembly, the same pages become editable. Snippets re-check and re-run as you type, values appear inline, `todo` holes pause and resume, and clicking any element of the page jumps to the Milo code that produced it.

The site may only use general features (see Phase 2 §4); anything it needs that doesn't exist yet becomes a language or toolchain feature for every program.

---

## Exploratory — Future Research

- **Optional/default module fields:** fields that may be left out of a literal (draft syntax `name?: T`, read as `Option T`), making library DSLs such as `std.html` ergonomic without macros.
- **Lazy evaluation / Codata:** `Lazy T`, infinite streams, and state-transition codata that respect effects and linear ownership.
- **Compile-time reflection:** inspecting static signatures at compile time (`members`, field iteration) to derive `Showable`, serializers, or default option modules while respecting `@private` and `:>` abstraction.
- **Static union `where` matching:** allowing `| (v: 'T) where .{S: Showable 'T} => ...` over *closed* static unions by compile-time expansion.
- **One-shot algebraic effects:** a typed functional counterpart to Common Lisp conditions & restarts, compatible with linear resources. Effects would also tell the live environment which bindings are safe to re-run.
- **Serializable values:** derived encoding for data (not functions), for saving and sharing live-environment sessions.
- **Higher-rank types** and explicit quantifiers.
- **Range and refinement types:** in type position, `0..=150` would naturally mean the set of those integers (a union of singleton types), as in `age: 0..=150`. Range *values* and patterns are already in Core v0 ([§1](./01-syntax-and-basics.md#ranges)).

---

## Open Design Questions

- **Separators and field punning:** destructuring uses commas (`{ x, y } := p`) while module literals use `;`, and there is no shorthand for building `{ x; y }` from same-named bindings.
- **`todo` in Core v0:** holes are cheap to specify and power the tour's exercises; they may move out of Phase 2.
- **`=` in module literal arguments:** the local definition rule makes every attribute literal use `:=` (`p { class := $text }`), which is noisy in DSLs like `std.html`.

---

## Explicit Cuts / Non-Goals

These ideas were evaluated and intentionally excluded to keep the language cohesive and lean:

| Excluded Idea | Reason / Replacement |
|---|---|
| Separate `+` signature operator | Replaced by unified set-theoretic `&` everywhere. |
| Dedicated `exists` keyword | Covered directly by `:>` opaque sealing with `T: Type` members. |
| Separate `'symbol` quoting syntax | Unified with `$atom` (`'T` stays exclusively for generic type variables). |
| `fn` keyword for functions | Lambdas use `\` with the same parameter patterns as LHS definitions. |
| `instance` declarations | Implementations are ordinary modules registered with `@implicit`. |
| `private` keyword prefix on bindings | Replaced by `@private` attribute + `:>` sealing (avoids `private clamp` pattern ambiguity). |
| `open` keyword | Renamed `use`: it binds names rather than unpacking a module's members. |
| `case … with` as the total form | `case … of` is total and `with` is partial, so the two can't be confused. |
| Specificity ranking for implicits | Ambiguity is always an error; choose with `.{…}` or scoping. |
| Mutable `.metadata` field on values | Replaced by immutable compile-time `@` attributes and read-only `.@meta`. |
| Runtime implicit search on `Any` | Contradicts lexical modular implicits; use `:>` opaque packages instead. |
| Out-of-line module completion (`m.f = ...`) | Blurs immutable module values with mutable namespaces; use `todo` inside modules. |
| User-defined custom operator tokens | Fixed operator set keeps precedence predictable; overload via implicit signatures. |
| Revo-style user metatables | Overlaps with signatures/implicits and complicates static checking. |
| General syntax macros / `eval` | Out of scope for Core v0; prefer ordinary functions, module wrappers, and future compile-time reflection. |
