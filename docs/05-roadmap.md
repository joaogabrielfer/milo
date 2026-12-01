# 5. Roadmap and Deferred Features

Core v0 intentionally stays small so the type checker, module elaborator, and ergonomics can be battle-tested (starting with porting `imp` in `imp-implementation/` and small real programs). The features below are planned for later phases or explicitly excluded.

---

## Phase 2 — Planned Additions

### 1. Explicit Local Mutation (`Cell` and `Slot`)
Explicit mutable handles without making ordinary values or modules mutable:
- `Cell T`: always-full mutable location (`cell`, `read`, `modify`, `modify_with`).
- `Slot T`: possibly-empty mutable location (`slot`, `take -> Option T`, `put -> Result () (SlotError T)`).
- Requires a value restriction (or equivalent) for sound polymorphic generalization and safe reentrancy/access rules.

### 2. Affine / Linear Ownership and Optional `Drop`
Usage kinds separated from mutable cells:
- `Type` (unrestricted: copy + discard), `AffineType` (no copy, discard OK), `LinearType` (must consume exactly once).
- Products, modules, unions, closures, `with`, `?`, and `!!` must all preserve linear obligations (no silent leaks through width subtyping, `Any`, or early exits).
- Opt-in managed disposal via `Drop (T: LinearType) :: { drop: T -> () }` and explicit wrapping (never silently changing usage rules solely because a `Drop` implicit is opened).

### 3. Interactive Development (`todo`, `std.repl`, Live Reload)
Bringing Common Lisp's interactive feedback loop to a statically typed module-oriented language:
- **Typed holes (`todo`):** typechecks against any expected type during development, reporting expected type, local bindings, and eligible implicits; rejected in release builds.
- **`std.repl`:** ordinary module auto-opened in the REPL (`reload`, `type_of`, `doc`, `holes`, `inspect`) instead of special parser commands.
- **Signature-checked live reload (dev mode):** top-level bindings go through reloadable indirection; replacements are verified against their declared signature before hot-swapping while preserving compatible `Cell` state.

---

## Exploratory — Future Research

- **Lazy evaluation / Codata:** `Lazy T`, infinite streams, and state-transition codata that respect effects and linear ownership.
- **Compile-time reflection:** Inspecting static signatures at compile time to derive `Showable`, serializers, or default option modules while respecting `@private` and `:>` abstraction.
- **Optional/default module fields:** Making library DSLs (such as typed HTML/CSS builders) even more ergonomic without macros.
- **Static union `where` matching:** Allowing `| (v: 'T) where {S: Showable 'T} => ...` over *closed* static unions by compile-time expansion.
- **One-shot Algebraic Effects:** Typed functional counterpart to Common Lisp conditions & restarts, compatible with linear resources.
- **Numeric ranges & refinement types**; **general `for` iteration protocol**; **string interpolation grammar**; **list literal syntax**.

---

## Explicit Cuts / Non-Goals

These ideas were evaluated and intentionally excluded to keep the language cohesive and lean:

| Excluded Idea | Reason / Replacement |
|---|---|
| Separate `+` signature operator | Replaced by unified set-theoretic `&` everywhere. |
| Dedicated `exists` keyword | Covered directly by `:>` opaque sealing with `T: Type` members. |
| Separate `'symbol` quoting syntax | Unified with `$atom` (`'T` stays exclusively for generic type variables). |
| `private` keyword prefix on bindings | Replaced by `@private` attribute + `:>` sealing (avoids `private clamp` pattern ambiguity). |
| Mutable `.metadata` field on values | Replaced by immutable compile-time `@` attributes and read-only `.@meta`. |
| Runtime implicit search on `Any` | Contradicts lexical modular implicits; use `:>` opaque packages instead. |
| Out-of-line module completion (`m.f = ...`) | Blurs immutable module values with mutable namespaces; use `todo` inside modules. |
| User-defined custom operator tokens | Fixed operator set keeps precedence predictable; overload via implicit signatures. |
| Revo-style user metatables | Overlaps with signatures/implicits and complicates static checking. |
| General syntax macros / `eval` | Out of scope for Core v0; prefer ordinary functions, module wrappers, and future compile-time reflection. |
