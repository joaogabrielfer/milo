# 1. Syntax and Basics

## Lexical Basics

- **Comments:** `//` runs to the end of the line; `/* … */` is a block comment and may nest. `///` is a doc comment for the declaration below it (shorthand for `@doc`, see [Metadata](#compile-time-metadata-)).
- **Literals:** integers (`42`, `1_000`, `0xff`), floats (`1.0`, `2.5e3`; digits are required on both sides of the dot), strings (`"hi"`, see [Strings](#strings)), atoms (`$ok`, `$notFound`), and unit `()`.
- **Names:** values, functions and modules are `snake_case`, types `PascalCase`, constants `SCREAMING_SNAKE_CASE`, type variables `'PascalCase` (see the [naming table](./README.md#naming-conventions)).
- **Keywords:** `case of with if then else for in use import implicit except as and or not`. The full token list is in [§6](./06-reference.md).

## Definition Operators

Three operators cover all definitions uniformly:

| Operator | Phase | Rule |
|---|---|---|
| `::` | Compile-time | Introduces types, signatures, type functions, and compile-time constants. The right-hand side is always a **type expression**; a constant such as `MAX_SIZE :: 1024` is a singleton type. |
| `:=` | Runtime | **Inferred** definition: the binding carries no type of its own. |
| `=` | Runtime | **Checked** definition: the binding carries its own type. |

```text
MAX_SIZE :: 1024                      // compile-time constant (singleton type 1024)
Option T :: $some T | $none           // type function

x := 10                               // inferred: Int
y: Int = 10                           // checked: Int

add x y := x + y                      // inferred: .{S: Add 'A 'B} -> ('A, 'B) -> S.R
add_ints (x: Int) (y: Int) -> Int = x + y   // checked against `-> Int`

// Separate declaration and implementation:
sub: (Int, Int) -> Int
sub x y = x - y
```

A binding **carries its own type** when:

1. it has an inline annotation (`y: Int = 10`) or a result annotation (`f x -> Int = …`, `f x :> Sig = …`);
2. a prior declaration in the same scope gives its type (`sub: (Int, Int) -> Int`, then `sub x y = …`); or
3. it is a member, declared in `S`, of a module literal that is the immediate right-hand side of an ascribed or sealed header: `M: S = { … }`, `M :> S = { … }`, `f … -> S = { … }`, or `f … :> S = { … }`.

Expected types that reach an expression any other way never count. This includes types from inference, from a function's parameter type, or from a nested position. So a module literal passed as an argument uses `:=` (`div { class := $card }`), and so do members of an ascribed module that its signature does not declare. Parameter annotations alone do not make a definition checked. Using the wrong operator is a compile error (`$wrongDefinitionOperator`) with a suggested fix.

Two places use `=` because they fill in names that are already declared: metadata attributes (`@doc = "…"`, checked against the compiler's metadata schema) and named explicit implicit arguments (`show.{S = alt_show_int}`, see [§3](./03-implicits.md)).

## Scope and Recursion

Bindings are immutable. Shadowing creates a new binding; nothing is ever mutated.

- **Modules and files** (every file is a module): members are mutually visible regardless of order. Function definitions (bindings with parameters) may be self- and mutually recursive. Value bindings may refer to siblings but not to themselves, and may not depend on each other in a cycle; they are evaluated in dependency order.
- **Blocks:** bindings are sequential, so each sees the ones before it. A function binding also sees itself (self-recursion); mutual recursion belongs in a module.
- **Value bindings never see themselves:** in `x := x + 1` the right-hand side reads the *outer* `x`.
- **Shadowing lint:** when a member shadows an outer name it also uses (for example a `show` member that wants the generic `show`), the `shadowing` lint warns. Refer to the outer binding by its full path (`std.show.show`).

```text
// math.milo
sqrt x := fast_sqrt x                 // siblings are visible in any order

@private
fast_sqrt x := …

is_even n := if n == 0 then $true else is_odd (n - 1)
is_odd n := if n == 0 then $false else is_even (n - 1)   // mutual recursion
```

## LHS Pattern Definitions

The left-hand side of `:=` or `=` is a **pattern**:

- Starting with `(`, `{`, `[`, or `$` destructures a value. Direct LHS bindings must be **irrefutable** (refutable matching belongs in `case … of` or `with`).
- Starting with an identifier followed by parameter patterns defines a function. Implicit parameters come first, in `.{…}`.

```text
(a, b) := (1, 2)                      // tuple destructuring
{ x, y } := point                     // module field destructuring

pair x y := (x, y)                    // 2-arg function: ('A, 'B) -> 'A * 'B
first (x, _) := x                     // 1 tuple-arg function: ('A * 'B) -> 'A
unit_fn () := 42                      // unit-arg function: () -> Int

// Implicit parameters, parameter types, and result annotations:
show .{S: Showable 'T} (x: 'T) := S.show x
show_explicit .{S: Showable 'T} (x: 'T) -> String = S.show x
```

Each whitespace-separated item after the function name is one parameter pattern; a comma inside `(...)` is a single tuple pattern.

### Multi-Clause Definitions

A function may be defined by consecutive clauses with the same name and arity. They behave like one multi-clause lambda and are tested top to bottom. With a declared type the clauses must be exhaustive; inferred definitions follow the same rules as `case … of`.

```text
describe: Option Int -> String
describe ($some 0) = "zero"
describe ($some n) = "number $(n)"
describe $none = "nothing"
```

**Idiomatic default:** Prefer LHS style (single or multi-clause) for named functions and module producers; use `\` lambdas for anonymous callbacks and curried functions.

## Anonymous Functions (`\`)

Anonymous functions begin with `\` and use the **exact same whitespace-separated parameter patterns** as LHS definitions (removing the need for a `fn` keyword):

```text
square := \x => x * x
add := \x y => x + y
add_typed := \(x: Int) (y: Int) -> Int => x + y
first := \(x, _) => x                 // one tuple argument (no double parens)
thunk := \() => 42                    // unit argument

// Explicit currying (distinct from 2-arg `\x y => x + y`):
add_curried (x: Int) := \(y: Int) => x + y   // Int -> Int -> Int

// Implicit parameters on lambdas:
show := \.{S: Showable 'T} (x: 'T) -> String => S.show x

// Multi-clause pattern-matching lambdas:
unwrap_or_zero := \
    | $some x => x
    | $none => 0
```

A lambda body extends as far to the right as possible.

## Application, Tags, Pipes, and Holes

### Whitespace application (n-ary)

Function calls use whitespace juxtaposition and are **n-ary** (no implicit currying: `add 1 2` is a single 2-argument call, not `(add 1) 2`):

```text
add 1 2                               // 2-arg call
first (1, 2)                          // 1-arg call with a tuple
thunk ()                              // 1-arg call with unit
```

### Tags in head position

`$tag payload` builds a tagged value only when the atom is the **head** of an application, and it takes exactly one payload. In argument position an atom is a plain value:

```text
$some 5                               // tagged value
$err $notFound                        // tag `$err` with the atom `$notFound` as payload
set_flag $true 3                      // 2-arg call: `$true` is a plain argument
wrap ($some 5)                        // a tagged argument needs parens, like any nested call
$baz (s, b)                           // several values travel as one tuple payload
```

### Partial application holes (`_`)

`_` in expression position turns the **nearest enclosing application or operator expression** into a lambda over its holes, taken left to right. Fixed arguments are evaluated once, when the lambda is created:

```text
add 2 _                               // \x => add 2 x
f _ 10 _                              // \a b => f a 10 b
f (g _)                               // f (\x => g x): the hole belongs to `g _`
xs |> map (_ + 1)                     // operators too: \x => x + 1
```

### Pipes and composition

- `|>` supplies its left operand as the **first** argument of the right-hand call: `x |> f a b` desugars to `f x a b`. If the right-hand call contains holes directly, the piped value fills the first one instead: `x |> f 10 _` desugars to `f 10 x`.
- `<|` applies right-to-left: `println <| concat "foo" "bar"` desugars to `println (concat "foo" "bar")`.
- `>>` composes left-to-right and `<<` right-to-left: `f >> g` takes the same arguments as `f` and passes its result to `g`.
- `|>` and `>>` group to the left, `<|` and `<<` to the right. Mixing `|>` with `<|` (or `>>` with `<<`) without parentheses is an error.

```text
2 |> square |> println
xs |> map (\x => x + 1) |> join ", "
parse_all := split_lines >> map _ parse
```

**Data-first convention:** standard functions take the value being operated on first (`map xs f`, `join xs sep`, `put k v`), so pipelines read left to right. Libraries should follow it.

## Blocks and Parentheses

Parentheses serve three roles:
1. **Grouping:** `(1 + 2) * 3`
2. **Tuples:** `(1, "a")` (empty `()` is unit, alias of `$unit`)
3. **Blocks:** a parenthesized sequence that contains at least one `;` or binding.

```text
calculate x := (
    half := x / 2;
    doubled := half * 2;
    doubled + 1
)
```

A block evaluates its statements in order and returns its final expression; a trailing `;` makes its value `()`. Non-final statements that evaluate to an error trigger loose error propagation (see [§4](./04-patterns-and-errors.md)).

Only blocks are targets for `?`. Plain grouping is transparent: `(parse s ?) + 1` contains no block, so the `?` exits the enclosing block or function body instead of producing `$err e + 1`. A function body that is not a block acts as one for `?`.

**Layout:** statements inside `( … )` blocks are separated by `;`. Members inside `{ … }` modules and signatures are separated by newlines or `;`; a line indented deeper than its member continues that member. List items and tuple elements are separated by `,`, and a trailing `,` is allowed. Newlines are otherwise insignificant.

## Lists and Strings

### Lists

```text
xs := [1, 2, 3]                       // List Int
ys := [0, ..xs]                       // [0, 1, 2, 3]: `..rest` continues with an existing list
empty: List Int = []
```

`[a, b]` is sugar for `$cons (a, $cons (b, $nil))`, `[]` is `$nil`, and `[x, ..rest]` is `$cons (x, rest)`; `..rest` may only appear last. List patterns mirror the literals (see [§4](./04-patterns-and-errors.md)).

### Ranges

```text
digits := 0..=9                       // 0, 1, …, 9 (includes the end)
indices := 0..<length xs              // 0, 1, …, length xs - 1 (excludes the end)
for i in 1..=n => println i
evens := 0..<10 |> to_list |> std.list.filter (_ % 2 == 0)
```

- `a..=b` includes `b`, and `a..<b` stops before it. Both build a value of the prelude type `Range :: { first: Int; last: Int }`: `a..<b` is `{ first = a; last = b - 1 }`, and a range whose `last` is below its `first` is empty (`0..<0`).
- Ranges are integer-only and lazy. `Range` implements `Iterator` (so `for` walks it without building a list), `Eq`, and `Showable`. `to_list` builds a list, and steps and reverse order are library functions (`std.range.step`, `std.range.reverse`).
- `..=` and `..<` are single tokens, so they never clash with `..` in spreads and list rests. Float literals need digits on both sides of the dot, so `1..=n` always lexes as a range.
- Ranges also work as patterns (`| 0..=9 => "digit"`, see [§4](./04-patterns-and-errors.md#patterns)).

### Strings

- Escapes: `\n`, `\t`, `\\`, `\"`, `\$`.
- **Interpolation:** `$( expr )` inside a string inserts a value through `Showable`, resolved like any implicit. The prelude's `Showable String` is the identity, so strings are inserted unchanged. A `$` that is not followed by `(` is literal text.

```text
greeting := "hello, $(name)!"
report := "count: $(n), items: $(xs)"     // uses Showable Int and Showable (List …)
```

## Iteration (`for`)

```text
for x in xs => println x

for line in lines => (
    entry := parse line ?;
    store entry
)
```

`for pattern in source => body` runs `body` once per item, using the `Iterator` implementation for `source`'s type (resolved implicitly; see [§2](./02-types-and-modules.md#parameterized-signatures-vs-associated-types)). It is a statement whose value is `()`, and the pattern must be irrefutable. The body behaves like a loose statement: an error it returns exits the enclosing block. A `?` inside a body block exits that block, and the resulting error then propagates out of the loop.

## Operator Precedence

From tightest to loosest:

| Level | Category | Forms | Associativity |
|---|---|---|---|
| 1 | Primary, projection, explicit implicits, metadata | names, literals, `(e)`, `{…}`, `[…]`, `m.field`, `f.{M}`, `x.@meta` | — |
| 2 | Application & tag construction | `f a b`, `$some x` | — |
| 3 | Prefix | `-x`, `not x` | — |
| 4 | Multiplicative | `*`, `/`, `%` | left |
| 5 | Additive & concatenation | `+`, `-`, `<>` | left |
| 6 | Ranges | `..=`, `..<` | none |
| 7 | Comparison | `==`, `!=`, `<`, `<=`, `>`, `>=` | none |
| 8 | Conjunction | `and` | left |
| 9 | Disjunction | `or` | left |
| 10 | Pipes & composition | `\|>`, `>>` (left); `<\|`, `<<` (right) | see above |
| 11 | Postfix error / unwrap | `?`, `?!`, `!!` | postfix |
| 12 | Fallback unwrap | `??` | right |
| 13 | Matching & control | `with`, `case … of`, `if … then … else`, `\ … =>`, `for … =>` | extend right |
| 14 | Definitions | `::`, `:=`, `=` | — |

- Ranges bind looser than arithmetic and tighter than comparison: `0..<n + 1` is `0..<(n + 1)`, and `0..=9 |> to_list` ranges first. They don't chain: `a..<b..<c` is an error.
- Comparison does not chain: `a < b < c` is an error.
- The forms that extend right (`case`, `if`, `\`, `for`) may be the right operand of any binary operator without parentheses: `println <| case x of …` and `xs |> map <| \x => x + 1`. As a plain function argument they still need parentheses: `map (\x => x + 1) xs`.
- `and` and `or` short-circuit.
- Prefix `-` applies only where an operand is expected: `f -1` is a subtraction, so write `f (-1)`.
- Postfix operators apply to everything on their left up to the nearest looser operator: `input |> trim |> parse ?` unwraps the whole pipeline, while `a + (parse s ?)` unwraps one operand. The idiomatic style puts a space before them.
- Type ascription and sealing (`(e : T)`, `(e :> S)`) are only written inside parentheses (see [§2](./02-types-and-modules.md)).

All operator tokens have fixed precedence and associativity. Arbitrary user-created operator tokens are not supported; existing operators are overloaded through implicit signatures (see [§3](./03-implicits.md#operator-overloading)).

## Compile-Time Metadata (`@`)

Metadata is **compile-time and immutable**, attached directly above a declaration (or via `@module.*` at the top of a file):

```text
@module.doc = "Math helpers"
@module.lints.shadowing = $warn

/// Clamps n to non-negative.
@private
clamp n := if n < 0 then 0 else n

// Several fields at once via spread:
@meta = { ..@meta; doc = "doubles x"; since = "0.1" }
double x := x * 2

@deprecated = "use `double`"
twice x := x * 2

// Allowing a lint on one binding:
@lints.shadowing = $allow
new x := …
```

- `@name = value` sets field `name` of the declaration's metadata record. `@meta = { ..@meta; … }` sets several at once, and `@module.name = value` at the top of a file sets the file module's metadata.
- Metadata lives in compiler-owned static storage, never in mutable runtime fields, and is never copied by `{ ..m }` spreads.
- Read it with `.@`: `x.@name` is shorthand for `x.@meta.name` (e.g., `double.@doc`). The `.@` channel is resolved statically by name, so it never collides with a user field named `meta` and works even for bindings that have no runtime value.

### Built-in attributes

| Attribute | Meaning |
|---|---|
| `@private` | Shorthand for `@visibility = $private` (see [§2](./02-types-and-modules.md#visibility-private)). |
| `@implicit` | Registers the declaration as an implicit candidate (see [§3](./03-implicits.md)). |
| `@doc = "…"` / `///` | Documentation. |
| `@deprecated = "…"` | Warns at every use site with the given message. |
| `@since = "…"` | Version in which the declaration appeared. |
| `@lints.<name> = $allow \| $warn \| $deny` | Lint level for this declaration (or the whole file via `@module.lints.<name>`). |
| `@hidden` | Omitted from generated documentation and from the enclosing module's `.@source` excerpts. |
| `@test` | Run by `milo test`. A test follows the same result protocol as `main` (see [§4](./04-patterns-and-errors.md#program-entry-point)). |
| `@expect = value` | `milo test` evaluates the binding and compares it with `value` using `Eq`. |
| `@expect_error = $code` | The binding must fail to type-check with the diagnostic `$code`. It is excluded from the program but keeps its metadata. |
| `@builtin` | The declaration has no body because the toolchain implements it. Only allowed in `std`. |

### Compiler-provided fields

Every declaration also carries read-only fields that the compiler fills in. They are what tools written in Milo build on: a documentation generator or the language website can show real, type-checked code without any runtime reflection.

| Field | Type | Contents |
|---|---|---|
| `.@source` | `String` | The declaration's source text, without its metadata lines and `@hidden` members. |
| `.@span` | `std.milo.Span` | File and position of the declaration. |
| `.@path` | `String` | Fully qualified name (`std.list.map`). |
| `.@type` | `String` | The declaration's type, as the compiler prints it. |
| `.@diagnostics` | `List std.milo.Diagnostic` | Warnings and errors reported for the declaration, including the expected error of an `@expect_error` binding. |
| `.@attributes` | `List (String * String)` | Every attribute set on the declaration, as name and source text. |

`x.@meta` returns the whole record (type `std.milo.Meta`).
