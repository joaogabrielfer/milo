# 2. Functions, Pipes, and Control Flow

## N-ary Functions and Lambdas

Functions are **n-ary** (there is no implicit currying): `add x y := x + y` takes two arguments at once (`add 2 3`). Anonymous functions use `\` with the same whitespace-separated parameter patterns. Explicit currying is written with nested lambdas:

```milo
add x y := x + y
add_curried x := \y => x + y

@expect = 5
direct := add 2 3

@expect = 5
curried := (add_curried 2) 3

@expect = 25
applied := (\x => x * x) 5
```

## Closures and Recursion

- **Top-level functions** are mutually visible in any order and may be self- or mutually recursive.
- **Local functions** inside blocks capture outer lexical bindings and may self-recurse.

```milo
is_even n := if n == 0 then True else is_odd (n - 1)
is_odd  n := if n == 0 then False else is_even (n - 1)

make_multiplier factor := \x => x * factor

factorial n := (
    loop k acc := if k <= 1 then acc else loop (k - 1) (acc * k);
    loop n 1
)

@expect = True
check_even := is_even 42

@expect = 21
tripled := (make_multiplier 3) 7

@expect = 120
fact_5 := factorial 5
```

## Evaluation Order of Top-Level Values

Top-level values are evaluated once, before `main` or any test, and each one comes after the values and functions it needs. The order in the file doesn't matter:

```milo
@expect = 9
total := double base + offset

double n := n * factor
offset := 3
factor := base + 1
base := 2
```

Values that need each other have no such order, even when the dependency goes through a function they call. That is a `$cyclicValue` error:

```text
start := next 1
         ^^^^ `start` calls `next`
next x := x + start
              ----- `next` needs `start`
```

A function that is only stored or passed along doesn't count as called. If it does run before a value it reads is ready, the program stops with ``runtime error: `x` is used before it has a value``.

## Guaranteed Tail Calls

Every call in tail position—the body of a function, a branch of `if`, or the final expression of a block in tail position—reuses the current call frame in constant stack space:

```milo
sum_to n acc := if n == 0 then acc else sum_to (n - 1) (acc + n)

@expect = 500000500000
sum_one_million := sum_to 1_000_000 0
```

**Other calls have a limit.** A call that isn't in tail position waits for the one it makes. When 1,000,000 calls wait, or fewer with a lot of locals, the program stops with a runtime error. A recursion that never ends stops there too.

```milo
count_down n := if n == 0 then 0 else 1 + count_down (n - 1)

@expect = 900000
within_the_limit := count_down 900_000

forever n := 1 + forever (n + 1)
```

`forever 0` prints:

```text
runtime error: stack overflow: 1000000 calls are waiting for another one to return
```

## Pipes, Composition, and Partial-Application Holes

- **`|>`** supplies its left operand as the **first** argument of the right-hand call (`x |> f a b` becomes `f x a b`). When the right-hand call directly contains a hole `_`, `|>` fills that first hole instead (`x |> f 10 _` becomes `f 10 x`).
- **`<|`** applies right-to-left (`f <| x` becomes `f x`).
- **`>>`** and **`<<`** compose functions left-to-right and right-to-left.
- **`_`** turns its nearest enclosing application into a lambda over the holes, left to right. With operators, it is the whole chain of arithmetic, `<>`, comparisons, `not`, `and` and `or`: `_ % 2 == 0` is `\x => x % 2 == 0`. Parentheses, arguments and looser operators, such as `|>`, end a chain.
- **What is fixed is evaluated once,** when the lambda is made: `add (cost x) _` calls `cost` once. The right side of `and`, `or` and `??` waits, since it may not be needed. So do the members of a module literal.

```milo
sub a b := a - b
mul a b := a * b

double := mul 2 _
inc := (_ + 1)
pipeline := double >> inc

@expect = 11
p1 := 5 |> pipeline

@expect = 7
p2 := 3 |> sub 10 _

@expect = 15
p3 := inc <| mul 2 7

even := (_ % 2 == 0)

@expect = (True, False)
whole_chain := (even 4, even 3)

// Each hole is a parameter of its own.
both_positive := (_ > 0 and _ > 0)

@expect = False
two_holes := both_positive 1 (-1)
```

## Conditionals (`if`) and `todo`

`if` requires a `Bool` condition (`True` or `False`). Omitting `else` yields `()` when the condition is `False`.

```milo
abs n := if n < 0 then -n else n

@expect = 9
pos := abs (-9)

@test
no_else () := if False then println "never"
```

`todo` (or `todo "note"`) acts as a development hole that panics with the note if reached at runtime.

## Tests: `@expect`, `@expect_type`, `@test`, and `@expect_error`

`milo test` checks four kinds of binding:

- **`@expect = value`** evaluates the binding and compares it with `value`.
- **`@expect_type = Type`** compares the binding's inferred type with `Type` ([chapter 4](./04-types.md#checking-a-type-expect_type)).
- **`@test`** runs a function against a fake effect root. It passes when it returns `()` or `True`.
- **`@expect_error = $code`** says the binding must fail to compile with the diagnostic `$code`. The binding is left out of the program, so `run` and the other tests never see it. `milo test` compiles it on its own, together with the rest of the file, and checks for an error with that code inside the binding. A multi-clause function's clauses all belong to it.

```milo
square x := x * x

@expect = 49
@expect_type = Int
seven_squared := square 7

@test
squares_are_positive () := square (-3) > 0

@expect_error = $unboundName
typo := sqaure 7

@expect_error = $arityMismatch
too_many := Some 1 2
```

An `@expect_error` binding fails the test when it compiles cleanly, or when it fails with a different code. A syntax error still fails the whole file, because the file must parse before bindings can be separated.

## Warnings and Lints

Errors stop `run`, `test`, and `check`. **Warnings are printed but never stop a build.**

Lints are warnings with a name, and each lint has a level: `$allow` (silent), `$warn` (a warning), or `$deny` (an error). Set it on one declaration with `@lints.<name> = $level`, or for the whole file with `@module.lints.<name> = $level`. The declaration's level wins over the file's. An unknown lint name or level is an error, with a suggestion when the name is a typo.

| Lint | Default | Reports |
|---|---|---|
| `as_type_test` | `$warn` | `Shape as s`, a type test bound with `as`. The fix-it rewrites it as the typed binder `(s: Shape)`. `as` stays for naming a value you also take apart (`Some x as whole`). |
| `unused_value` | `$warn` | A statement that drops a value other than `()`, such as `n + 1;`. Write `_ := …` to drop it on purpose ([chapter 3](./03-constructors-and-patterns.md#loose-statements)). |
| `useless_try` | `$warn` | `?`, `?!`, `??` or `!!` on a value that can't fail. |

`shadowing` and `implicit_drop` are accepted in `@lints` (they are named in `docs/`), but nothing reports them yet.

```milo
Shape ::= Circle Float | Square Float

@lints.as_type_test = $deny
@expect_error = $asTypeTest
strict x := case x of
    | Shape as s => s
    | _ => Circle 0.0

@lints.useless_try = $deny
@expect_error = $uselessTry
cant_fail (x: Int) := x ?? 0

canonical x := case x of
    | (s: Shape) => s
    | _ => Circle 0.0

@expect = Square 2.0
kept := canonical (Square 2.0)
```
