# 1. Syntax and Basics

## Definition Operators

Three operators cover all definitions uniformly:

| Operator | Phase | Typing rule |
|---|---|---|
| `::` | Compile-time | Introduces types, signatures, compile-time constants, and type-level functions. |
| `:=` | Runtime | **Inferred** definition. Used when the LHS has no explicit result type. |
| `=` | Runtime | **Checked** definition. Used whenever an expected type is supplied — via inline `: T`, `-> T`, `:> T`, a prior type declaration, or an enclosing ascribed/sealed module. |

```text
MaxSize :: 1024                       // compile-time constant (singleton 1024)
Option T :: $some T | $none           // compile-time type function

x := 10                               // inferred: Int
y: Int = 10                           // checked: Int

add x y := x + y                      // inferred: (Int, Int) -> Int (via arithmetic)
add (x: Int) (y: Int) -> Int = x + y  // checked against `-> Int`

// Separate declaration and implementation:
sub: (Int, Int) -> Int
sub x y = x - y
```

Bindings are immutable by default. Shadowing in nested scopes creates a new binding rather than mutating an existing location.

## LHS Pattern Definitions

The left-hand side of `:=`, `=`, or `::` is a **pattern**:

- Starting with `(`, `{`, or `$` destructures a value. Direct LHS bindings must be **irrefutable** (refutable matching belongs in `case` or `with`).
- Starting with an identifier followed by parameter patterns defines a function.

```text
(a, b) := (1, 2)                      // tuple destructuring
{ x, y } := point                     // module field destructuring

add x y := x + y                      // 2-arg function: (A, B) -> C
first (x, _) := x                     // 1 tuple-arg function: (A * B) -> A
unit_fn () := 42                      // unit-arg function: () -> Int

// Explicit parameter types, implicit params, and return annotations:
show {S: Showable 'T} (x: 'T) := S.show x
show_explicit {S: Showable 'T} (x: 'T) -> String = S.show x
```

Each whitespace-separated item after the function name is one parameter pattern; a comma inside `(...)` is a single tuple pattern.

**Idiomatic default:** Prefer LHS style for named functions and module functors; use `\` lambdas for anonymous callbacks, curried functions, and multi-clause pattern functions.

## Anonymous Functions (`\`)

Anonymous functions begin with `\` and use the **exact same whitespace-separated parameter patterns** as LHS definitions (removing the need for a `fn` keyword):

```text
square := \x => x * x
add := \x y => x + y
add_typed := \(x: Int) (y: Int) -> Int => x + y
first := \(x, _) => x                 // one tuple argument (no double parens)
thunk := \() => 42                    // unit argument

// Explicit currying (distinct from 2-arg `\x y => x + y`):
add_curried x := \y => x + y          // Int -> Int -> Int

// Implicit parameters on lambdas:
show := \{S: Showable 'T} (x: 'T) -> String => S.show x

// Multi-clause pattern-matching lambdas:
unwrap_or_zero := \
    | $some x => x
    | $none => 0
```

## Application, Pipes, and Holes

### Whitespace application (n-ary)

Function calls use whitespace juxtaposition and are **n-ary** (no implicit currying: `add 1 2` is a single 2-argument call, not `(add 1) 2`):

```text
add 1 2                               // 2-arg call
first (1, 2)                          // 1-arg call with a tuple
thunk ()                              // 1-arg call with unit
```

### Partial application holes (`_`)

`_` in expression position creates a lambda over the missing argument(s). Fixed arguments are evaluated once when the partial function is created:

```text
add 2 _                               // \x => add 2 x
f _ 10 _                              // \a b => f a 10 b
```

### Pipes and composition

- `|>` supplies its left operand as the **first** argument of the right-hand call: `x |> f a b` desugars to `f x a b`.
- `<|` applies right-to-left: `println <| concat "foo" "bar"` desugars to `println (concat "foo" "bar")`.
- `>>` composes left-to-right; `<<` composes right-to-left.

```text
2 |> square |> println
xs |> map (\x => x + 1) |> join ", "
```

## Blocks and Parentheses

Parentheses serve three roles:
1. **Grouping:** `(1 + 2) * 3`
2. **Tuples:** `(1, "a")` (empty `()` is unit, alias of `$unit`)
3. **Semicolon-separated expression blocks:**

```text
calculate x := (
    half := x / 2;
    doubled := half * 2;
    doubled + 1
)
```

A block evaluates expressions sequentially and returns the value of its final expression. Non-final expressions returning `$err` trigger loose error propagation (see [§4](./04-patterns-and-errors.md)).

## Operator Precedence

From tightest to loosest:

| Precedence | Category | Forms |
|---|---|---|
| 1 (tightest) | Primary, projection, explicit implicit | `x`, `(e)`, `{...}`, `[...]`, `m.field`, `f.{M}` |
| 2 | Application & tag construction | `f a b`, `$some x` |
| 3 | Postfix error / unwrap | `?`, `?!`, `!!` (spaced style idiomatic: `S.get from ?`) |
| 4 | Multiplicative | `*`, `/` |
| 5 | Additive & concatenation | `+`, `-`, `<>` |
| 6 | Comparison | `==`, `!=`, `<`, `<=`, `>`, `>=` |
| 7 | Fallback unwrap | `??` |
| 8 | Pipes & composition | `|>`, `<|`, `>>`, `<<` |
| 9 | Pattern matching | `with` |
| 10 (loosest) | Definitions | `::`, `:=`, `=` |

All operator tokens have fixed precedence and associativity. Arbitrary user-created operator tokens are not supported.

## Compile-Time Metadata (`@`)

Metadata is **compile-time and immutable**, attached directly above a declaration (or via `@module.*` at the top of a file):

```text
@module.doc = "Math helpers"
@module.lints.shadowing = $warning

@private
@doc = "clamps n to non-negative"
clamp n := if n < 0 then 0 else n

// Updating multiple metadata fields at once via spread:
@meta = { ..@meta; doc = "doubles x"; deprecated = $true }
double x := x * 2

// Suppressing a lint on a specific binding:
@lints.shadowing = $false
new x := ...
```

- Attributes are stored in compiler-owned static metadata, never as mutable runtime fields.
- Read-only inspection (for compile-time tooling and REPL helpers) uses `.@meta` (e.g., `double.@meta.doc`). Because `.@meta` lives in the `@` channel, it never collides with user module fields named `metadata` and is never copied by `{ ..m }` spreads.
- Built-in shorthand attributes: `@private` (`@visibility = $private`) and `@implicit` (see [§3](./03-implicits.md)).
