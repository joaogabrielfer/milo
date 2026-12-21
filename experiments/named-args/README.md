# Experiment: options as modules (named and default arguments)

**Status:** merged into `docs/01` and `docs/02` (options as modules, `?:`, defaults, `=name` puns, exactness, static-type spreads). `docs/` is authoritative; this file is the record. **Still open, and why it stays:** defaults in multi-clause definitions, default members in signatures, and `main`'s options as command-line flags (all three are on the exploratory list in `docs/05`). The code uses the syntax of the time (`$none`, `$false`).

**Round 3.** Round 1 added a new kind of optional named parameter, and round 2 added paren forms that desugar to modules. Both are dropped as bloat. **Modules handle named and default arguments,** with four small additions.

## Summary

```text
connect (host: String) { port: Int = 80; timeout: Int = 30 } -> Fallible Conn NetError = …
// connect: (String, { port?: Int; timeout?: Int }) -> Fallible Conn NetError

connect "foo"                         // options left out: {}
connect "foo" { port = 8080 }         // `=`: connect's signature declares `port`
connect "foo" { =port }               // pun: { port = port }
connect "foo" { ..saved; port = 1 }   // options are values: stored, spread, forwarded
```

The four additions:

1. **`name?: T` in a signature means "may be omitted".** It's the roadmap's draft for optional module fields, and `std.html` already uses it.
2. **Defaults in module patterns:** `{ port: Int = 80 }` or `{ port := 80 }`. A field with a default is optional for the caller, so the pattern's type is `{ port?: Int }`. `{ port?: Int }` with no default binds an `Option Int`.
3. **A last parameter whose fields are all optional may be left out,** and it's then `{}`. So `connect "foo"` works. This is the only way a call can be shorter than its function's arity.
4. **`=name` puns a member,** in any module literal: `{ =port }` is `{ port = port }`. A path binds its last name: `{ =cfg.port }` is `{ port = cfg.port }`.

And a fix to an existing rule: **a module literal passed to a parameter whose signature declares its members uses `=`** for those members (`{ port = 8080 }`), as `.{S = alt}` already does. That settles two of the roadmap's open design questions: `=` in literal arguments and field punning.

## `?`, a default, or `Option`?

You asked whether `{ port?: Int = 80 }` needs the `?`, and whether to drop `?:` and let an omitted `Option` field be `$none`. My answer:

| Written | Where | Caller | Callee sees |
|---|---|---|---|
| `port?: Int` | signature | may omit | — |
| `{ port: Int = 80 }` | pattern | may omit | `Int`, 80 if omitted |
| `{ port?: Int }` | pattern | may omit | `Option Int` |
| `{ port: Option Int }` | pattern or signature | **must** pass, possibly `$none` | `Option Int` |

- **No `?` together with a default.** The default already says "may be omitted", so `{ port?: Int = 80 }` would say it twice. Two spellings for one thing is the bloat you just removed. It's an error with a fix-it.
- **Keep `?:`, and don't make `Option` fields omittable.**
  - **It would silently change existing types.** Every signature with an `Option` field would start accepting modules without it. Sometimes `$none` should be an explicit decision, like `parent: Option Node` in a tree.
  - **"May be omitted" is part of the API,** like a parameter's type. It belongs in the signature, where docs and `.@type` show it, not in a convention about `Option`.
  - **`Nullable` doesn't work at all.** `Nullable Atom` collapses, because `$none` is an atom, so an omitted field and a passed `$none` couldn't be told apart.
  - **Defaults would be lost.** With `Option` fields, every default becomes `port ?? 80` in the body, instead of sitting in the pattern where callers and docs can see it.
- **Inside the callee, `?:` without a default is just `Option`,** so nothing new appears in the body.

## Defining

```text
slice (xs: List 'T) { from := 0; to := length xs } := …          // defaults see earlier parameters
join (xs: List String) { sep: String = ", " } -> String = …
read_line () { prompt?: String } := …                            // prompt: Option String
area { width; height } := width * height                         // required named members

// With a declaration, the types come from it:
connect: (String, ConnectOptions) -> Fallible Conn NetError
connect host { port = 80; timeout = 30 } = …
```

- **Separators (decided):** module patterns use `;` or newlines, like literals and signatures: `{ x; y } := p`. The docs' comma form (`{ x, y }`) goes, which settles the roadmap's separators question. With defaults, patterns look like literals anyway.
- **`:=` vs `=` follows the usual rule.** A default binds a name, so it's `=` with an annotation or a declaration, and `:=` otherwise.
- **Defaults are evaluated at each call that omits them, in the callee's scope.** They can use earlier parameters, and their implicit requirements become the function's.
- **Defaults must fit every instantiation:** `{ x: 'T = 0 }` is an error.
- **Atoms don't widen,** so the compiler asks for `{ verbose: Bool = $false }` instead of `{ verbose := $false }`.
- **A function needs one positional parameter** if its only other one is an options module that can be left out, because `f` alone is the function and not a call: `connect_local () { port := 8080 }`, called as `connect_local ()`.

## Calling

| Call | Meaning |
|---|---|
| `connect "foo"` | Options left out, so `{}` (addition 3) |
| `connect "foo" { port = 8080 }` | `=` for a member the parameter declares |
| `connect "foo" { =port; timeout = t }` | Pun plus an ordinary member |
| `connect "foo" { =cfg.port }` | Path pun: `{ port = cfg.port }` |
| `connect "foo" { ..saved; port = 1 }` | Spread, later members win |
| `connect "foo" saved` | Any module value that fits |
| `connect _ { port = 8080 }` | Hole: `\h => connect h { port = 8080 }` |
| `opts := { port := 8080 }` | No declared signature, so `:=` |

- **Typos are caught.** The members written in a literal are checked against the declared signature, as for `M: S = {…}`, so `{ prot = 1 }` is an error with a suggestion. `=` already implies "this name is declared". Fields that arrive through a spread are allowed by width subtyping.
- **Forwarding is free:** `logged_connect host opts := (…; connect host opts)` passes "given or not" through unchanged. If the caller leaves `opts` out, it is `{}`.
- **Addition 3 needs the callee's type.** For an unannotated higher-order parameter, leaving out the options is an arity error.

## The soundness catch: optional fields and width subtyping

It applies to `?:` and to the `Option` alternative alike.

Width subtyping lets a module hide fields. `{ name := "a"; port := "x" }` can be passed as a `{ name: String }`. If `{ name: String }` were then accepted where `{ name: String; port?: Int }` is expected, the callee would find `port`, but holding a `String`. TypeScript has exactly this hole.

Two rules close it:

1. **`S <: { port?: T }` only when `S` mentions `port`** (as `port: T'` or `port?: T'` with `T' <: T`) **or `S` is exact.** A type that says nothing about `port` might be hiding one of any type, so it isn't accepted.
   - **Literals have exact types:** the compiler saw every member, so nothing is hidden.
   - **Inferred bindings keep exactness:** `opts := { timeout := 5 }` stays exact.
   - **Width subtyping forgets it:** passing a value to a `{ name: String }` parameter, or annotating it with one, gives an open type.
   - **Exactness is never written by hand.** It shows in diagnostics only, so it's not a new surface feature.
2. **A spread copies only the fields of its source's static type.** `{ ..v }` with `v: { name: String }` contains `name` and nothing else, even if `v` holds more at run time.

**Why both are needed.** Rule 1 alone isn't enough, because `{ ..v; timeout = 5 }` *looks* like a literal. If spreads copied everything, the hidden `port := "x"` would ride along inside it. With rule 2, a module literal, spreads included, holds exactly the members its type lists, so its type can honestly be exact.

**Why it holds.** A field typed `port?: T` is read only from values whose static type mentions `port` with a compatible type (rule 1). A value whose type mentions `port` really has a compatible `port` or none at all, either because it was built by an exact literal (rule 2) or by induction through subtyping. Hidden fields exist only in values whose types don't mention them, and those values never reach a `port?:` read.

**What else it covers:**
- **Function types:** subtyping is contravariant in arguments, so `{ port?: Int } -> R` is not a `{} -> R`. That's correct, because a `{}`-typed value could hide a `port`.
- **Unions** are checked branch by branch, and intersections combine field types as today: `{ port?: Int } & { port: Int }` is `{ port: Int }`.
- **Runtime type tests** (`| (m: { port?: Int }) =>` on an `Any`) check the actual value, so they were never at risk.
- **Sealed modules** and ascribed modules with undeclared members (`f … -> S = {…}`) hide fields the same way. They fall under rule 1, and spreading them under rule 2.

**Rule 2 also fixes something already in the docs.** §2 rejects two spreads that supply the same field, but that check is static. With copy-everything spreads, two hidden fields could still collide at run time. Projection makes the existing rule hold, and it fits module wrappers: `{ ..S; get = … }` with `S: KvStore` copies exactly `KvStore`'s members. The cost is that a spread drops fields its source's type doesn't show, which is what an abstraction should do anyway.

## What `{ x: T = d }` means in other patterns

It's the same module pattern everywhere, not only in parameters:

```text
{ title; width := 80 } := page_options         // width: 80 if `page_options` omits it
```

- **On a field typed `x?: T`:** the default fills it in.
- **On a field that is always present:** error `$defaultNeverUsed`.
- **`=` is never an equality test** in a pattern. Use `3 as x` or a guard.

Possibly later: defaults in **signatures** (`Ord T :: { compare: …; lt: (T, T) -> Bool = … }`), which would give Haskell-style default methods. It puts runtime code in a type, so it's only noted here.

## Effect on the rest

- **`std.html` is unchanged,** except that `=` replaces `:=`: `div { class = $card; id = "main" } [ … ]`. `div {} [ … ]` stays, because `attrs` comes first and addition 3 only applies to the last parameter.
- **Constructors** (constructors experiment): a head with a module parameter gives named construction, `Rect { width; height }` and `Rect { width = 2.0; height = 3.0 }`. That's the experiment's "possible later", with no new syntax.
- **`main`'s options as command-line flags:** `main () { input := "data.csv"; limit := 20; verbose: Bool = $false }`, filled from `--input`, `--limit` and `--verbose` through a `FromArg T` implicit per field. `std.cli` could do it as a library, by reading the signature.
- **Implicits stay separate:** `.{…}` is resolved, and options are defaulted. `.{=S}` puns too, since `.{…}` arguments are module literals.

## What changes in `docs/` if accepted

- §1: addition 3 (leaving out a trailing options module); `=name` punning; the local definition rule's case for module literal arguments.
- §2: `name?: T` in signatures, promoted from the roadmap's exploratory list; the subtyping rule for optional fields; spreads copy their source's static fields (Module Updates).
- §1 and §4: `;` as the separator in module patterns (`{ x; y } := p`); defaults and `?:` in module patterns; `$defaultNeverUsed`.
- §5: the open questions on `=` in literal arguments, field punning and separators are resolved. Optional fields leave "Exploratory".
- §6: grammar and token table.

## Files

| File | What |
|---|---|
| `README.md` | This proposal |
| `examples/usage.milo` | `slice`, `join`, `connect`, `area`, punning, forwarding, `std.html`, `main` flags, expected errors |

## Open questions

Decided: path puns are allowed, and module patterns use `;`.

1. **Defaults in multi-clause definitions:** allow them if every clause has the same options pattern?
2. **Default members in signatures:** someday, or never?
