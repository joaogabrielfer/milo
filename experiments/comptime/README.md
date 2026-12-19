# Experiment: inferred comptime and Lispy typed macros (`Code 'T`)

**Status:** proposal (exploratory, post-Core v0). Nothing in `docs/` changes until accepted.
- Uses **Core v0 syntax** from [`docs/`](../../docs/README.md) (constructors, `Status E :: Fallible () E`, `;`-separated blocks, tracked effects via implicits), plus one new syntax form: code quotes `` `(…) `` / `` `{…} `` / `` `[…] ``.
- Builds on `std.milo` (Phase 2) for source/elaboration inspection and compile-time reflection (exploratory) for `Type`-driven derivation.

## Design goal: tiny surface, deep foundation

At the **surface**, macros and comptime should feel native—not like a second language bolted onto Milo:
- **Zero new keywords:** no `macro`, `defmacro`, `comptime`, `inline`, `quote`, or `unquote`.
- **One new syntax token (`` ` ``):** `` `(…) ``, `` `{…} ``, and `` `[…] `` quote expressions/blocks, modules, and lists—in both **expressions and patterns**.
- **Reuses existing Milo syntax inside quotes:**
  - `$( expr )` unquotes/splices a value (mirroring string interpolation `"hello $(name)"`).
  - `..$( expr )` unquote-splices a list of expressions, statements, module members, or match branches (mirroring `[0, ..xs]` and `{ ..base }`—Lisp's `,@xs`).
- **Two active syntax lanes:** typed **`Code 'T`** (default) and untyped host-grammar **`Syntax`** (opt-in for lightweight DSLs). Raw **`Tokens`** stays parked for later.

**Underneath**, the compiler runs a multi-stage typed calculus with implicit binding-time analysis (inferred comptime), bidirectional auto-quoting/auto-splicing elaboration, variable + control-flow (`?`) hygiene, and `ComptimeRoot` effect checking—so features other languages hard-code (`assert`, `dbg`, `#[derive]`, `std.cli`, compile-time regex/SQL validation, loop unrolling) become small, ordinary Milo functions.

```text
// 1. Ordinary pure functions are stage-polymorphic (no `comptime` keyword):
pow (base: Int) (exp: Int) -> Int =
    if exp == 0 then 1 else base * pow base (exp - 1)

// 2. Macros are ordinary functions over `Code 'T`, using `(…)`, `$(…)`, `..$(…)`:
unroll_pow (base: Code Int) (n: Int) -> Code Int =
    if n == 0 then `(1)
    else if n == 1 then base
    else if n % 2 == 0 then
        `(half := $(unroll_pow base (n / 2)); half * half)
    else
        `($(base) * $(unroll_pow base (n - 1)))

// 3. Quoted patterns make syntax matching just as native as syntax building:
simplify: Code Int -> Code Int
simplify `(0 + $(x)) = simplify x
simplify `($(x) + 0) = simplify x
simplify `(1 * $(x)) = simplify x
simplify `($(a) + $(b)) = `($(simplify a) + $(simplify b))
simplify other = other

// 4. Call sites look completely ordinary:
fifth (x: Int) -> Int = unroll_pow x 5     // auto-quotes `x`, runs at stage 0, auto-splices
```

---

## 1. Surface Syntax: Lisp Quasiquote in Milo's Idiom

Just as Milo uses one `"` delimiter for both plain strings (`"hi"`) and interpolated strings (`"hi $(name)"`), it uses one backtick `` ` `` prefix for both **quote** and **quasiquote**:

| Lisp | Milo | Meaning |
|---|---|---|
| `'(+ 1 2)` | `` `(1 + 2) `` | Plain code quote (`Code Int`) |
| `` `(+ 1 ,x) `` | `` `(1 + $(x)) `` | Quasiquote + unquote (`x: Code Int` or `Quotable`) |
| `` `(+ ,@xs) `` | `` `[1, ..$(xs)] ``, `` `(..$(stmts); end) ``, `` `{ ..$(members) } ``, `` `(case v of ..$(branches)) `` | Unquote-splicing a list of items |
| `(syntax-case …)` | `` case e of \| `($(a) + $(b)) => … `` | Quoted pattern matching on `Code` or `Syntax` |

- **Three delimited forms:** `` `(…) `` quotes an expression or `;`-separated block (no double parens needed for blocks), `` `{…} `` quotes a module literal, and `` `[…] `` quotes a list literal. Requiring a matching delimiter keeps precedence unambiguous and visual noise minimal.
- **Splicing inside quotes (`$(…)`):**
  - If `expr` has type `Code 'A`, splices that syntax directly.
  - If `expr` has a `Quotable 'A` type (`Int`, `String`, `Bool`, atoms, constructors, tuples, lists, modules of quotable fields), quotes it to `Code 'A` via `Quotable.quote`.
  - Inside a quoted string literal (`` `("x = $(x)") ``), `$(x)` stays ordinary runtime string interpolation; quote comptime strings outside the string literal (`"got: " <> $(src)`).
- **Unquote-splicing (`..$(…)`):** works uniformly across all four list-like constructs in Milo:
  - Lists: `` `[0, ..$(xs)] `` (`List (Code 'T)` splices elements at comptime; `Code (List 'T)` is Milo's normal runtime list rest).
  - Blocks: `` `(..$(stmts); final) `` splices a `List (Code ())` as sequential statements.
  - Modules: `` `{ ..$(members) } `` splices generated module members.
  - Matches: `` `(case v of ..$(branches)) `` splices generated `case` branches.
- **Quoted patterns:** `` `(…) ``, `` `{…} ``, and `` `[…] `` work in `case`, `with`, `is`, and multi-clause definitions. `$(x)` inside a quoted pattern binds a sub-expression `Code` (or `Syntax`) value.
- **Variable and control-flow (`?`) hygiene:**
  - Bindings introduced inside `` `( half := …; half * half ) `` get fresh identities and never capture caller names; free names resolve in the macro's defining lexical scope, not the caller's.
  - **Block-scoped `?` is hygienic too:** a `?` written inside a caller's argument (`timed "fetch" (fetch_user id ?)`) exits the *caller's* enclosing block, never an internal `( … )` block introduced by `timed`. Under the hood, `?` resolves to the enclosing lexical block ID where `?` was written—the same scope-ID mechanism used for variable hygiene.

---

## 2. Three Syntax Lanes (`Code 'T`, `Syntax`, and parked `Tokens`)

| Input type | What it accepts | Call-site marker? | Tooling before expansion | Best for |
|---|---|---|---|---|
| **`Code 'T`** (default) | Valid, well-typed Milo expressions of type `'T` | No | Full (hovers, types, formatting) | `unroll_pow`, `assert`, `dbg`, `timed`, `derive`, `std.cli` |
| **`Syntax`** (opt-in DSL lane) | Anything that **parses** under Milo's host grammar, even if identifiers aren't bound or don't type-check yet | No | Parses & formats as Milo; types after splicing | Lightweight keyword DSLs (`foo ((Some "10") and_then parse_int)`) |
| **`Tokens`** *(parked)* | Arbitrary non-Milo grammar (`SELECT * FROM`, custom precedence) | Yes (parser must know before name resolution) | Minimal until expanded | Heavy embedded DSLs (covered today by `Code String`, e.g. `sql "…" { =id }`) |

```text
// Untyped `Syntax` lane: parses under Milo's normal grammar, expands at stage 0,
// then type-checks as `Option Int` after splicing:
foo: Syntax -> Syntax
foo `($(fst) and_then $(snd)) = `($(fst) |> std.option.and_then $(snd))

result := foo ((Some "10") and_then parse_int)
```

- **Caveats of `Syntax`:** arguments still obey Milo's host grammar (so `(Some "10")` needs parens to group before `and_then`, since whitespace application is flat), and type errors report after expansion. Prefer `Code 'T` whenever the input is valid Milo.

---

## 3. Implicit Staging (Inferred Comptime)

Because Milo bindings are immutable and side effects are tracked in types ([§3](../../docs/03-implicits.md#effects-through-implicit-forwarding)), the compiler infers whether expressions run at **stage 0** (compile time) or **stage 1** (runtime) via binding-time analysis.

### What determines a stage?

| Context | Stage | Examples |
|---|---|---|
| **Demands stage 0 (guaranteed comptime)** | Compile time | Spliced macro calls, static reflection (`Type`), `@expect` / metadata values, `@comptime` bindings. |
| **Demands stage 1 (runtime)** | Runtime | Runtime inputs (`main` args, `Reads`, `Files`, `Clock`, `Entropy`), runtime function parameters, `Cell`/`Slot` mutation. |
| **Stage-polymorphic (flexible)** | Either | Any pure function or expression whose inputs are all available at the requested stage. |

### Guaranteed comptime (`@comptime`) vs. opportunistic folding

1. **Guaranteed comptime (stage 0):** triggered whenever a macro splice, reflection query, metadata attribute, or **`@comptime`** demands a compile-time result.
   - Must terminate within the compiler's step budget; panicking (`panic`, `!!`, division by zero) or exceeding the budget is a **compile error**.
   - Passing a runtime value into a stage-0 position is a **`$stagingConflict`**, with a diagnostic tracing why stage 0 was needed and where the runtime value came from.
2. **Opportunistic folding (stage 1 optimization):** for ordinary pure runtime bindings (`kib := pow 2 10`), the compiler *may* evaluate at compile time within a strict time and binary-size budget.
   - Never alters observable semantics: dead branches (`if False then 1 / 0 else 42`) never turn into compile errors, and huge computations fall back to runtime unless marked `@comptime`.

`::` stays untouched ([§1](../../docs/01-syntax-and-basics.md#definition-operators)): its right-hand side remains a type expression (`2 * 512` is a tuple type), while pure runtime bindings fold automatically.

### Auto-quoting, auto-splicing, and runtime macro use

Elaboration is bidirectional—just like implicit resolution (`.{…}`) and first-class wrapper instantiation ([§3](../../docs/03-implicits.md#passing-wrappers-as-first-class-values)):

1. **Auto-quoting:** when a parameter expects `Code 'T` (or `Syntax`) and the caller passes a plain expression, the compiler quotes the argument instead of evaluating it.
2. **Auto-splicing:** when a call returns `Code 'U` (or `Syntax`) in a position expecting `'U`, the compiler evaluates the call at **stage 0** and splices the result into the caller.
3. **Plain data / runtime use:** when the caller explicitly passes `Code 'T` and expects `Code 'U` (for example `unroll_pow base n |> simplify |> std.code.render`), **no splicing occurs**. The macro runs as an ordinary `Code 'T -> Code 'U` function—at compile time *or* at runtime.

> **Why splicing itself cannot move to runtime:** constructing and transforming `Code` values is ordinary data manipulation and works at runtime; *splicing* a `Code 'U` back into compiled code requires type-checking and compiling it. Moving a splice to runtime would require embedding a compiler/JIT (`eval`), which Milo intentionally excludes ([§5 Explicit Cuts](../../docs/05-roadmap.md#explicit-cuts--non-goals)). So passing a runtime non-`Code` argument (`user_n`) to a spliced macro (`unroll_pow x user_n`) is always a `$stagingConflict`.

### Quoting values across stages (`Quotable T`)

Following the consistent adjective convention for capability signatures (`Showable`, `Quotable`, `Hashable`, `Inspectable`, with `show`, `quote`, `hash`, `inspect` as their main functions):

```text
Quotable T :: {
    quote: T -> Code T
}
```

When a stage-0 value `v: T` is spliced via `$(v)` into a quote expecting `Code T`, the compiler resolves `Q: Quotable T` and inserts `Q.quote v`:

- **Derived structurally** (like `Eq`, `Ord`, `Hashable`) for primitives, atoms, constructors, tuples, lists, and modules whose public fields are all `Quotable`.
- **Custom `Quotable` for sealed (`:>`) types:** an opaque type such as a compiled `Regex` cannot derive `Quotable` (that would leak its representation), so its module can export an explicit `implicit Quotable Regex` that emits a constructor call from its compiled DFA table—zero runtime parsing without breaking abstraction.
- **Not `Quotable`:** closures capturing runtime or comptime-only environments, opaque compiler handles (`Type`, `Diagnostics`, `Reflect`, `std.milo.Node`), `Cell`/`Slot`, and linear handles (`File`, `Tx`). Letting one escape from stage 0 to stage 1 fails statically with `$unresolvedImplicit` / `$stagingConflict`.
- **Large values:** quoting a large table (`List Int`) lowers into a read-only constant data blob in the backend rather than pretty-printing and re-parsing source text.

---

## 4. Purity, `ComptimeRoot`, and `Pure (A -> B)`

### `ComptimeRoot`

Arbitrary runtime IO in macros breaks reproducible builds, breaks incremental query caching in `std.milo`, breaks the browser live environment, and turns `milo check` into a security hazard. Because Milo already resolves effects against scoped roots (`Interacts` for `main ()`, fake root for `@test`), stage 0 simply resolves against a third root: **`ComptimeRoot`**.

| Capability | In `ComptimeRoot`? | Purpose |
|---|---|---|
| Pure computation | Yes | Ordinary functions, data structures, local `Cell`/`Slot` (cannot escape). |
| `Diagnostics` | Yes | Emit compile-time errors/warnings at a `Span` (e.g., invalid port, regex, or SQL literal). |
| `Reflect` | Yes | Inspect static `Type` / signature members and `.@meta`, respecting `@private` and `:>` sealing. |
| `ReadAsset` (optional) | Yes, if tracked | Read declared project files, registered as build dependencies for cache invalidation. |
| `Terminal`, `Files`, `Clock`, `Entropy`, `Reads` | **No** | Calling `println` or `std.clock.now ()` at stage 0 fails with a normal `$unresolvedImplicit` error. |

### Stage-0 effects vs. stage-1 effects in generated code

- An implicit **outside** `Code` (`checked_port .{D: Diagnostics} (p: Code Int) -> Code Int`) is a **stage-0** requirement, resolved against `ComptimeRoot`.
- An implicit **inside** `Code` (`timed (label: String) (body: Code 'T) -> Code (.{C: Clock; L: Logs} -> 'T)`) is a **stage-1** requirement of the generated code.
- **No mandatory annotation on `:=`:** an inferred macro `timed label body := `( … )` infers `Code (.{C: Clock; L: Logs} -> 'T)` automatically, and the LSP (`std.milo.hover` / `Types` overlay) displays the inferred stage-1 effects everywhere. Checked (`=`) macros list them explicitly, matching the rest of Milo.

### Higher-order purity: `A -> B` vs. `Pure (A -> B)`

In Milo's capability-passing effect model, a normal function type **`A -> B` allows captured effects** (effect-polymorphic by default): `map: (List 'A, 'A -> 'B) -> List 'B` accepts both pure and effectful lambdas without effect-row variables, because the lambda captures capabilities from its caller's scope.

For the ~5% of functions whose correctness *requires* a genuinely pure callback (`memoize`, `parallel_map`, `@view`, comptime callbacks), a first-class type constraint **`Pure (A -> B)`** (`Pure (A -> B) <: A -> B`) requires that the closure capture **zero** effect capabilities (nothing transitively derived from `Interacts` or `Cell`/`Slot`; pure typeclass implicits like `Showable Int` and pure handlers like `std.io.discard` are still `Pure`):

```text
// Normal HOF: accepts pure or effectful closures alongside typeclass implicits:
map_show .{S: Showable 'T} (xs: List 'T) (f: String -> 'R) -> List 'R

// Requires a genuinely pure callback (no clash with `.{…}` typeclasses!):
memoize: Pure ('A -> 'B) -> ('A -> 'B)
parallel_map: (List 'A, Pure ('A -> 'B)) -> List 'B

// Capability-isolated callback (captures zero outer effects; may ONLY use `Logs`):
run_isolated (f: Pure (.{L: Logs} -> () -> 'T)) -> 'T
```

---

## 5. Typed Reflection & Foundation Libraries (`derive`, `std.cli`, `sql`)

Reflection uses Milo's own `:>` existential module pattern so reflection-driven macros stay statically typed at macro definition time:

```text
Field T :: {
    Value: Type
    name: String
    optional: Bool
    get: Code T -> Code Value
}

TypeInfo T ::=
    | Primitive Atom
    | AtomLit Atom
    | Record (fields: List (Field T))
    | Ctor String (args: List (Arg T))
    | Union (members: List (Member T))
    | Abstract String                        // sealed with :> — representation hidden
    | Function
```

- **`R.summon (Showable f.Value)`** searches the caller's implicit scope at stage 0, returning `Option (Code (Showable f.Value))`.
- **`R.build_record T (\f => …)`** calls a callback for every field of `T`, demanding a `Code f.Value` for each one and returning a guaranteed `Code T` (note: uses a path-dependent callback type; splice-time `std.code.check` on `{ ..$(members) }` is the simpler fallback if path-dependent callbacks are deferred).
- **One unified `derive.showable`:** handles records (`Field T`), nullary/n-ary constructors (`Ctor`), atoms (`AtomLit`), and all unions (`Direction`, `Shape`, `$idle | $running`, `Int | $auto`) via `(case v of ..$(branches))`, emitting self-recursive `show` calls for recursive types (`Tree T`).
- **No `#[derive]` syntax needed:** because implicits are ordinary module values, `implicit Showable Person = std.derive.showable Person` and `implicit FromArg Format = std.derive.from_arg Format` are ordinary definitions.
- **Fixed-arity DSLs via modules:** `sql "SELECT name FROM users WHERE id = :id AND active = :active" { =id; =active }` checks every `:placeholder` against the module parameter's static signature using `Reflect` and `=name` punning.

---

## What changes in `docs/` if accepted

- **§1:** code quotes `` `(…) ``, `` `{…} ``, `` `[…] ``, unquote `$(…)`, unquote-splice `..$(…)`, quoted patterns, `@comptime`, `$stagingConflict`.
- **§2:** built-in `Code T` and `Syntax` types; implicit staging rules (stage 0 vs. stage 1, guaranteed comptime vs. opportunistic folding); `Pure (A -> B)` subtyping.
- **§3:** `Quotable T` signature (derived structurally); `ComptimeRoot` alongside `Interacts` and the test root; `Diagnostics` and `Reflect`; stage-1 implicits inside `Code`.
- **§5:** promote typed `Code 'T` / `Syntax` macros and reflection from Exploratory; refine the "General syntax macros / `eval`" cut to distinguish hygienic typed macros from raw token-stream macros and runtime `eval`.
- **§6:** add `` ` `` quotes, `Code`, `Syntax`, and `Pure` to the token and grammar tables.

## Files

| File | What |
|---|---|
| `README.md` | This proposal |
| `examples/staging.milo` | Stage-polymorphic functions, `@comptime`, `unroll_pow`, `$stagingConflict`, quoted patterns (`simplify`, `assert`), `Syntax` DSL (`and_then`), `dbg`, `timed` + `?` hygiene, `..$(…)` splicing, `ComptimeRoot` `Diagnostics`, `derive.showable`, `std.cli.parse` + `derive.from_arg`, and `Pure (A -> B)` |

## Open questions

1. **Call-site marker (on the backburner):** keep transparent call sites (`assert (x == y)`, highlighted as `$macro` and shown in `std.milo.elaborate`) for now; keep a lightweight marker (`#assert` or `assert!`) in reserve if hidden non-strictness proves surprising in real code.
2. **`R.build_record` path-dependent callback vs. splice-time `std.code.check`:** `build_record` gives 100% definition-site soundness for `std.cli.parse` and `derive.from_json` at the cost of path-dependent callback types; `{ ..$(members) }` + `std.code.check` keeps the type checker simpler.
3. **Adjective convention in `docs/`:** align existing `Hash` / `Inspect` with `Hashable` / `Inspectable` alongside `Showable` and `Quotable`.
4. **`Tokens` lane (parked):** only consider raw balanced token-tree macros (with a call marker) if `Syntax` + `Code String` prove insufficient for real embedded DSLs.
5. **Value-indexed types (`Matrix (rows: Int) (cols: Int)`):** keep out of scope until range/refinement types are explored.
