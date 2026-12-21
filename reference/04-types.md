# 4. Types

The compiler type-checks every program before running it (milestone M3, slice 3.1). Types are inferred: no annotation is required, and recursive and mutually recursive functions need none either. A program with a type error doesn't run.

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

When a `case` (or a multi-clause function) names constructors of one sum, its scrutinee must be of that sum, and a constructor with no branch is reported:

```milo
@expect_error = $nonExhaustiveMatch
only_some (o: Option Int) := case o of
    | Some n => n

either (o: Option Int) := case o of
    | Some n => n
    | None => 0

@expect = 0
none_case := either None
```

This is a first approximation of exhaustiveness checking. Full exhaustiveness, including literals, ranges, guards and nested patterns, arrives with slice 3.3.

## Not Yet Checked

Slice 3.1 leaves some types unknown. An unknown type is compatible with everything, so it never causes an error:

- the results of `with`, `?`, `?!`, `!!` and `??`;
- the narrowed type of `x` in the `else` of `if x is T`;
- the elements of a `for` over a list;
- module literals, field access, and implicits.

Slice 3.2 adds type differences (`\`) and narrowing, which cover the first three.
