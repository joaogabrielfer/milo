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

## Guaranteed Tail Calls

Every call in tail position—the body of a function, a branch of `if`, or the final expression of a block in tail position—reuses the current call frame in constant stack space:

```milo
sum_to n acc := if n == 0 then acc else sum_to (n - 1) (acc + n)

@expect = 500000500000
sum_one_million := sum_to 1_000_000 0
```

## Pipes, Composition, and Partial-Application Holes

- **`|>`** supplies its left operand as the **first** argument of the right-hand call (`x |> f a b` becomes `f x a b`). When the right-hand call directly contains a hole `_`, `|>` fills that first hole instead (`x |> f 10 _` becomes `f 10 x`).
- **`<|`** applies right-to-left (`f <| x` becomes `f x`).
- **`>>`** and **`<<`** compose functions left-to-right and right-to-left.
- **`_`** turns its nearest enclosing application or binary operator into a lambda over the holes left-to-right.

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
```

## Conditionals (`if`) and `todo`

`if` requires a `Bool` condition (`True` or `False`). Omitting `else` yields `()` when the condition is `False`.

```milo
abs n := if n < 0 then -n else n

@expect = 9
pos := abs (-9)

@expect = ()
no_else := if False then println "never"
```

`todo` (or `todo "note"`) acts as a development hole that panics with the note if reached at runtime.
