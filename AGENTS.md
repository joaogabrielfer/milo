# AGENTS.md

Guidance for AI agents (and humans) working in this repository.

## What this is

**Milo** (`.milo`) is a programming language in its design phase: a strict, immutable-by-default, module-oriented functional language with structural typing, algebraic constructors, static lexical modular implicits (including tracked effects), and value-based error handling.

- There is **no compiler yet**. Every `.milo` file is design material, checked by reading, not by running. When one exists, the compiler will be written in **Rust**.
- The planned backend direction, not settled: one core IR feeding a bytecode VM (development and the live environment), Cranelift (native), and WebAssembly (web). The web is one target, not the main focus.

## Layout

| Path | What | Status |
|---|---|---|
| `docs/` | The language reference, Core v0 (`01`–`06`) | **Source of truth** |
| `docs/06-reference.md` | Compact index: tokens, precedence, grammar sketch | Read first |
| `examples/` | Small programs in Core v0 | Must follow `docs/` |
| `std/`, `site/` | Drafts of standard modules and of the language website, written in Milo | Drafts on top of `docs/` |
| `experiments/<topic>/` | Proposals and historical records (`constructors`, `effects`, `affine`, `backends`, `named-args`, …) | Ideas / records, not rules |

## Rules

1. **`docs/` changes only with the maintainer's explicit approval, after a review round.** First show what would change (a summary or a diff), wait for approval, then edit. Liking an idea in conversation is not approval to edit `docs/`.
2. **New ideas go in an experiment.** Write a `experiments/<topic>/README.md` with, roughly: **Status**, **Summary**, the design, examples, **What changes in `docs/` if accepted**, **Files**, and **Open questions**. Put example code next to it (`examples/`, `std/`).
   - Say at the top which syntax the experiment uses if it differs from `docs/`.
   - Don't apply one experiment's syntax elsewhere unless asked. Experiments can disagree with each other and with `docs/`.
3. **Read before writing Milo.** Skim `docs/06-reference.md` once per session, and `docs/01-syntax-and-basics.md` (definitions, scope, LHS patterns, lambdas, application) before writing functions or modules. If a rule isn't in the docs, say so instead of inventing one.
4. **Be an opinionated design partner.** When asked about a design, give a recommendation and the reasons for it, point out flaws (including in the maintainer's ideas), and suggest directions. Don't stop at a neutral survey. The maintainer decides.
5. **Git:** commit each finished change once its tests pass, and push it to `origin/main` right away; don't let local commits pile up. Leave the maintainer's untracked files alone unless asked. Never commit secrets. End commit messages with the attribution line your tool requires, if any.
6. **Notes outside the repo:** the maintainer keeps design notes in a separate notes vault. Sync with it only when explicitly asked.

## Milo basics agents get wrong

- **`:=` vs `=`:** `=` only when the binding carries its own type:
  - an inline or result annotation (`y: Int = 10`, `f x -> Int = …`);
  - a prior declaration in the same scope (`sub: (Int, Int) -> Int`, then `sub x y = …`);
  - a member, declared in the signature, of a module literal that is the *immediate* right-hand side of `M: S = {…}`, `M :> S = {…}`, `f … -> S = {…}`, `f … :> S = {…}`, or `module: S = {…}`;
  - a member, declared in the callee's parameter signature, of a module literal passed directly as an argument (`connect "foo" { port = 8080 }`, `div { class = $card } [ … ]`).

  Everything else uses `:=`: `f x := …`, undeclared members of ascribed modules, nested literals. Parameter annotations alone don't count. Metadata (`@doc = "…"`), field puns (`{ =port }`, `{ =cfg.port }`), and named implicit arguments (`show.{S = alt}`) use `=`.
- **Constructors vs. atoms:** constructors are `PascalCase`, behave like n-ary functions with one fixed arity (`Some x`, `Rect 2.0 3.0`), and are introduced by heads or `::=` (`Bool ::= True | False`, `List T ::= Nil | Cons T (List T)`). Atoms (`$timeout`, `$divByZero`, `$card`) are payload-free global singleton labels using `camelCase`—there is no `$tag payload` syntax. In patterns, `PascalCase` is always a constructor (never a binder, and written directly as `Name` or `mod.Name` with no leading `.`), and bare `lowercase` is always a binder.
- **Error and absence types:** `Status E :: Fallible () E` (`() | Err E`), `Fallible T E :: T | Err E`, `Result T E :: Ok T | Err E`, `Nullable T :: T | None`, `Option T :: Some T | None`. `Ok` and `Err` are unary-only (`Err ()` for payload-free failures); the error set is `Err Any`.
- **Conditionals and `is`:** `if` takes only `Bool` (never statuses), plus `expr is pat` / `x is Type` conditions (`x is Int` narrows `x` in `then` and to `Type(x) \ Int` in `else`). Use `filter_map` to narrow lists. Use `if … is …` for a single test; several alternatives are a `case`. A plain type is a pattern: `| Int =>` is `| (_: Int) =>`, and constructors win over types (`| Some =>` is an arity error). To bind the value, write a typed binder `(s: Shape)`, never `Shape as s`.
- **Anonymous implicits and file sealing:** write `implicit T = { … }` (never `@implicit _: T = { … }`), and `module :> S = import …` at file top level.
- **Effects:** effects are third-person implicit signatures (`Writes $out`, `Logs`). Inferred (`:=`) functions forward unresolved concrete requirements; checked (`=`) functions must list them in `.{…}`; top-level values cannot have effects; `main ()` and `@test` resolve at the root (`Interacts`, fake for `@test`).
- **Functions are n-ary, with no implicit currying.** `f x y := …` has type `('A, 'B) -> R`, and `f a b` is one 2-argument call. Over-application is `(f a b) c`, partial application uses holes (`add 2 _`), and curried functions are explicit lambdas (`\x => \y => …`). Never write `A -> B -> C` for an ordinary 2-argument function.
- **`::` right-hand sides are type expressions,** so `MAX :: 1024` is a singleton type (`::` never introduces constructors; `::=` does). Type-function parameters are bare (`Option T ::= …`); `'T` is a generic variable.
- **Value bindings never see themselves:** in `x := x + 1`, the right side reads the outer `x`. Function bindings may recurse, and tail calls are guaranteed.
- **Data-first standard library:** `map xs f`; `|>` fills the first argument.
- **Atoms and nullary constructors never widen:** `state := $idle` has the singleton type `$idle`. Annotate when a wider type is meant (`(verbose: Bool = False)`).
- **Blocks** are `( … )` with `;` between statements, keeping parentheses layout-free. Modules, signatures, and module patterns `{ … }` separate members by newlines or `;`.
- **Postfix `?` binds looser than pipes:** `input |> parse ?` unwraps the whole pipeline.
- **Code blocks in Markdown use ```` ```text ````,** since no highlighter knows Milo.

## Writing style for docs and experiments

Short sentences, bold lead-ins on bullets, tables for comparisons, and real examples over abstract description. Prefer orthogonal features that compose over special cases (`docs/README.md`, Design Principles).
