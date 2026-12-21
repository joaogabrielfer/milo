# 4. Types

The compiler type-checks every program before running it (milestone M3, slice 3.4). Types are inferred: no annotation is required, and recursive and mutually recursive functions need none either. A program with a type error doesn't run.

`milo dump types <file>` prints the inferred type of each top-level binding.

## Inference

```milo
Shape ::= Circle Float | Rect Float Float

area s := case s of
    | Circle r => 3.14 * r * r
    | Rect w h => w * h

@expect = 6.0
six := area (Rect 2.0 3.0)

@expect_error = $typeMismatch
not_a_shape := area 5
```

`area` is inferred as `Shape -> Float`: the patterns name `Shape`'s constructors, and the arithmetic makes the result a `Float`. Passing `5` is a `$typeMismatch` that points at the argument and at the `case` that expects a `Shape`.

Functions are generic when nothing pins a type down. `swap` is `('A * 'B) -> 'B * 'A`, and `map` below is `(List 'A, 'A -> 'B) -> List 'B`:

```milo
swap (a, b) := (b, a)

map xs f := case xs of
    | [] => []
    | [x, ..rest] => Cons (f x) (map rest f)

@expect = ("b", 1)
swapped := swap (1, "b")

@expect = ["a!", "b!"]
shouted := map ["a", "b"] (\s => s <> "!")
```

Unions are untagged, so a list may mix types: `[1, "two"]` is a `List (Int | String)`.

## Calls Have Exact Arity

Functions are n-ary and never curried, so a call must supply every argument. Use a hole for partial application:

```milo
add x y := x + y

@expect_error = $arityMismatch
partial := add 1

@expect = 3
with_hole := (add 1 _) 2

@expect_error = $notAFunction
called_number := 5 3
```

## Operators

| Operators | Operands | Result |
|---|---|---|
| `+ - * / %`, unary `-` | two `Int`s or two `Float`s | the same type |
| `< <= > >=` | two `Int`s, `Float`s or `String`s | `Bool` |
| `<>` | two `String`s or two lists | the same type |
| `== !=` | any two values | `Bool` |
| `and or not` | `Bool` | `Bool` |

`Int` and `Float` never mix implicitly. The check follows values through generic functions, so `add 1 2.5` is reported at the call:

```milo
add x y := x + y

@expect_error = $mixedOperands
mixed := 1 + 2.5

@expect_error = $mixedOperands
mixed_through_add := add 1 2.5

@expect_error = $typeMismatch
text_plus := "a" + 1

@expect = "ab"
joined := "a" <> "b"
```

These rules stand in for the `Add`, `Ord` and `Concat` implicits until modular implicits arrive (M5).

## Conditions Are `Bool`

```milo
@expect_error = $typeMismatch
truthy := if 1 then "yes" else "no"

@expect = "yes"
real_bool := if 1 < 2 then "yes" else "no"
```

## Annotations and Declarations

An annotation or a prior declaration gives a binding its type, and the definition is checked against it. In a declaration, `'A` is *rigid*: the definition must work for every type, so `x + 1` doesn't fit `'A -> 'A`.

```milo
sub: (Int, Int) -> Int
sub x y = x - y

@expect = 2
two := sub 3 1

@expect_error = $typeMismatch
wrong := sub "a" 1

port: Int = 8080

@expect_error = $typeMismatch
not_generic: 'A -> 'A
not_generic x = x + 1
```

## Matches Must Cover the Value

A `case`, a multi-clause function, and every pattern that has no alternative (a parameter, a `for` binder, the left side of `:=`) must match every value that can reach it. The error names what is missing:

```milo
Color ::= Red | Green | Blue

@expect_error = $nonExhaustiveMatch
only_some (o: Option Int) := case o of
    | Some n => n

// Missing: `(Green, Blue)` and `(Blue, Green)`.
@expect_error = $nonExhaustiveMatch
mix a b := case (a, b) of
    | (Red, _) => 1
    | (_, Red) => 2
    | (Green, Green) => 3
    | (Blue, Blue) => 4

@expect_error = $nonExhaustiveMatch
head_of (Some x) := x

either (o: Option Int) := case o of
    | Some n => n
    | None => 0

@expect = 0
none_case := either None
```

- **Literals and ranges are exact.** After `| 0..=9 =>`, what is left of an `Int` is everything else, so the match needs a final `_`. The smallest `Int` can't be written yet (`std.int.MIN` arrives with modules), so ranges alone never cover `Int`.
- **A guard may fail,** so a guarded branch covers nothing.
- **An unannotated scrutinee** gets the type its branches describe: constructors stand for their whole sum, and literals for `Int`, `Float` or `String`.
- **`with` never needs to cover everything:** the rest passes through.

## Branches Must Be Reachable

A branch that no value can reach is `$unreachableBranch`: the branches above it already took everything, or the value never has that shape. Often it is a typo:

```milo
load (n: Int) -> Fallible Int $timeout = if n == 0 then Err $timeout else n

@expect_error = $unreachableBranch
typo := load 0 with Err $timout => 0

@expect_error = $unreachableBranch
taken (n: Int) := case n of
    | 0..=9 => "digit"
    | 3 => "three"
    | _ => "big"

@expect_error = $unreachableBranch
all_taken (o: Option Int) := case o of
    | Some n => n
    | None => 0
    | _ => 1
```

The last one applies to a final `_` too. A branch that can't run today would silently swallow a constructor added tomorrow; without it, the new constructor is reported as missing.

## Narrowing

Testing a value changes its type. Each branch sees only what can still reach it: a `case` branch doesn't see what the branches above it took, and the `else` of `if x is T` sees `x` without `T`.

```milo
label (x: Nullable Int) := if x is Int then "port $(x + 1)" else "default"

@expect = "port 81"
custom := label 80

join (x: Int | String) := case x of
    | (n: Int) => "$(n + 1)"
    | text => text <> "!"

@expect = "hi!"
text_left := join "hi"

@expect_error = $typeMismatch
wrong_side (x: Nullable Int) := if x is Int then 0 else x + 1
```

In the `else` of `wrong_side`, `x` can only be `None`, so `x + 1` is reported.

- **`not` swaps the sides:** `if not (x is None) then …` narrows `x` in `then` to what isn't `None`.
- **After `and`, `else` narrows nothing:** either test may have failed.
- **A guard may fail,** so a guarded branch takes nothing away from the branches below it.

The type of what is left is a **difference**, `T \ P`: the values of `T` that aren't in `P`. On known types it is worked out at once (`Nullable Int \ None` is `Int`). On a generic one it stays in the signature, and is worked out at each call:

```milo
// zero : 'A -> ('A \ None) | Int
zero x := x with None => 0

present (x: Nullable Int) := zero x + 1

@expect = 1
from_none := present None

not_text (x: Any \ String) := x

@expect_error = $typeMismatch
text := not_text "a"
```

## Errors in Types

`with` removes the errors it handles, and leaves the others in the type:

```milo
load (n: Int) -> Int | Err ($notFound | $denied) =
    if n == 0 then Err $notFound else if n == 1 then Err $denied else n

@expect = 1
all_handled := (load 0 with Err _ => 0) + 1

@expect_error = $typeMismatch
one_left := (load 0 with Err $notFound => 0) + 1
```

The error says that `one_left` still has an `Err $denied`.

| Expression | Its type | What else happens |
|---|---|---|
| `x ?` | the success part of `x` ([chapter 3](./03-constructors-and-patterns.md#what-counts-as-a-failure)) | the failures join the type of the enclosing block, or of the function when there is none |
| `x ?!` | the same | the failures join the type of the function |
| `x ?? d` | the same, or the type of `d` | |
| `x !!` | the same | it panics on a failure |
| `x;` | | every `Err` in `x` joins the type of the enclosing block |

When a function declares its result, that result must have room for what `?` returns:

```milo
safe_div a b := if b == 0 then Err $divByZero else a / b

// half_of : ('A & Number, 'A & Number) -> 'A | Int | Err $divByZero
half_of a b := (safe_div a b ?) / 2

@expect = Err $divByZero
failed := half_of 1 0

@expect_error = $typeMismatch
no_room (a: Int) -> Int = (safe_div a 2 ?) + 1
```

### The Success Part of `Fallible`

`Fallible T E` is `T | Err E`, with no wrapper around `T`. If `T` could be an `Err` itself, nobody could tell the two apart, so that is an error. `Result T E` has no such limit, because `Ok` marks the success:

```milo
@expect_error = $errorInSuccess
any_success (x: Fallible Any $timeout) := x

any_result (x: Result Any $timeout) := x ?? 0

@expect = Err $inner
wrapped := any_result (Ok (Err $inner))
```

A generic function that takes or returns a `Fallible 'A 'E` gets the same rule for `'A`, checked at each call.

### When the Type Comes Too Late

What fails depends on the type, so `?` needs to know it. An unannotated parameter is treated as generic, and only `Err` fails. In a recursive function, the result can turn out to have another shape than the one seen so far, and that is an error:

```milo
@expect_error = $unclearFailure
late n := if n == 0 then Some 1 else late (n - 1) ?

in_time (n: Int) -> Option Int = if n == 0 then Some 1 else (
    m := in_time (n - 1) ?;
    Some (m + 1)
)

@expect = Some 3
annotated := in_time 2
```

`for` loops over a list, a range or a `String`, and each element has that source's element type. Any other source is a `$typeMismatch`.

## Not Yet Checked

Module literals, field access and implicits have an unknown type for now. An unknown type is compatible with everything, so it never causes an error.
