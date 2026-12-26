# 4. Types

The compiler type-checks every program before running it (milestone M3). Types are inferred: no annotation is required, and recursive and mutually recursive functions need none either. A program with a type error doesn't run.

## Seeing Types

| Command | Prints |
|---|---|
| `milo dump types <file>` | The type of each top-level binding |
| `milo dump all-types <file>` | The type of every expression, parameter and pattern variable, one per line, starting with its position |
| `milo type-at <file>:<line>:<col>` | The type of the smallest expression or name at that position |

Lines and columns start at 1, and a column is a character. For this file:

```text
map xs f := case xs of
    | [] => []
    | [x, ..rest] => Cons (f x) (map rest f)
```

```text
$ milo type-at list.milo:3:28
f : 'A -> 'B
$ milo type-at list.milo:3:27
(f x) : 'B
$ milo type-at list.milo:3:39
rest : List 'A
```

Inside a function, a type variable has the name that the function's own signature gives it: `map` is `(List 'A, 'A -> 'B) -> List 'B`, so `(f x)` is its `'B`.

`type-at` works while the file has type errors, and inside `@expect_error` bindings. It needs the file to parse and its names to resolve.

### Reading a Signature

| In a signature | Means |
|---|---|
| `'A`, `'B` | A type variable: any type. The same name is the same type everywhere in the signature. |
| `Any` | Any value, and the function doesn't use what it is: `const a b := a` is `('A, Any) -> 'A`. |
| `'A & Number` | Any type of number. `'A` is still named, because the result is of the same type. |
| `'A \ None` | `'A` without its `None` ([Narrowing](#narrowing)). |
| `('A -> 'B) & ('B -> 'C)` | A function that is used in both ways ([below](#surprising-types)). |
| `Int \| Err $full` | An `Int`, or the error `$full`. |
| `?` | Something the compiler can't type yet ([Not Yet Checked](#not-yet-checked)). |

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
| `< <= > >=` | two values of a type with an `Ord` | `Bool` |
| `<>` | two `String`s or two lists | the same type |
| `== !=` | two values of a type with an `Eq` | `Bool` |
| `and or not` | `Bool` | `Bool` |

`Int` and `Float` never mix implicitly. The check follows values through generic functions, so `add 1 2.5` is reported at the call:

```milo
add x y := x + y

@expect_error = $mixedOperands
mixed := 1 + 2.5

@expect_error = $mixedOperands
mixed_through_add := add 1 2.5

half_of n := (half := 0.5 * n; half)

@expect_error = $mixedOperands
mixed_through_a_local := half_of 3

@expect_error = $typeMismatch
text_plus := "a" + 1

@expect = "ab"
joined := "a" <> "b"
```

The rules for `+ - * / %` and `<>` stand in for the `Add` and `Concat` implicits until those arrive (M5). [Chapter 8](08-implicits.md#operators-and-text) has what `==` and `<` need.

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

**A binding with its own type uses `=`, and any other uses `:=`.** The type can be in the definition or in a declaration before it. The wrong one is an error with a fix, and so is a declaration that nothing defines:

```milo
@expect_error = $wrongDefinitionOperator
no_type = 1

@expect_error = $wrongDefinitionOperator
has_type: Int := 1

@expect_error = $missingDefinition
only_declared := (n: Int; 1)
```

[Modules](./05-modules.md#-or--in-a-module-literal) has the rule for the members of a module literal. A name in a type must exist, and a type takes all of its arguments. This holds in annotations, declarations, type definitions and `@expect_type`:

```milo
@expect_error = $unknownType
typo (name: Strng) := name

@expect_error = $arityMismatch
option_of_what (x: Option) := x

any_option (x: Option 'A) := x

@expect = None
no_value := any_option None
```

## Constants

`MAX :: 1024` defines a type with one value. A constant is that value too, so it can be used in an expression and in a pattern, also as a bound of a range:

```milo
MAX :: 1024
LOW :: -5

@expect = 512
half := MAX / 2

place (n: Int) := case n of
    | LOW..<0 => "a little too low"
    | 0..<MAX => "in"
    | MAX => "at the end"
    | _ => "out"

@expect = ["a little too low", "in", "at the end", "out"]
places := map [-3, 7, 1024, -6] place
```

- **What can be one:** a number, a string without interpolation, an atom, `()`, or the name of another constant (`PORT :: config.PORT`).
- **From elsewhere:** `m.MAX` works for the constants of a module or a file, and for those that a signature says (`{ LIMIT :: 10; … }`). The standard library has `std.int.MIN` and `std.int.MAX`.
- **Its type** is the one of the literal: `x := MAX` is an `Int`, and `port: 80 | 443 = HTTPS` checks `443`.

The right side of `::` is a type, so it can't compute anything, and a type with several values is only a type. The bounds of a range in a pattern must be known when the program is compiled:

```milo
SIZE :: 2 * 512

@expect_error = $unboundConstructor
double_size := SIZE * 2

@expect_error = $notConstant
under (n: Int) (limit: Int) := case n of
    | 0..<limit => True
    | _ => False
```

## Checking a Type: `@expect_type`

`@expect_type = Type` is a test for a type, as `@expect` is for a value. `milo test` compares `Type` with the type the compiler inferred. The binding itself isn't annotated, so the test can't change what is inferred:

```milo
@expect_type = ('A * 'B) -> 'B * 'A
swap (a, b) := (b, a)

@expect_type = Int -> Nullable Int
half (n: Int) := if n % 2 == 0 then n / 2 else None

// Both kinds of test on one binding.
@expect_type = Int | None
@expect = 4
half_of_eight := half 8
```

**The types must be the same, not just compatible.** What doesn't matter is how they are written:

```milo
Parsed T :: Fallible T $badInput

// An alias is the type it stands for, and a union has no order.
@expect_type = Int -> Parsed Int
@expect_type = Int -> Err $badInput | Int
parse (n: Int) := if n < 0 then Err $badInput else n

// The names of type variables are free, but `'Item` twice must be one type.
@expect_type = (List 'Item, 'Item -> 'Out) -> List 'Out
map xs f := case xs of
    | [] => []
    | [x, ..rest] => Cons (f x) (map rest f)
```

A type copied from `milo dump types` always passes, unless it has a `?`.

When a test fails, the message says how the two types differ:

```text
@expect_type = String
port := 8080
// expected the type `String`, got `Int`

@expect_type = Int -> Int
same x := x
// expected the type `Int -> Int`, got `'A -> 'A`, which fits it but says more

@expect_type = () -> ()
greet () := println "hi"
// expected the type `() -> ()`, got `.{W: Writes $out} -> () -> () | Err IoError`
```

- **"Fits it but says more"** means that the inferred type could be used wherever the expected one is, but not the other way around. `same` works on every type, and the test only claims `Int`. To make a type *less* general on purpose, annotate the binding instead: `same (x: Int) := x`.
- **It works on top-level values and functions.** On a local, on a type definition, or next to `@expect_error` (a binding that must not compile has no type), the test fails and says so.
- **A mistake in the type is a compile error,** as in any annotation. It is not a failed test.

| To say | Write |
|---|---|
| This function must have this type, and callers rely on it | An annotation or a declaration |
| The compiler should infer this type | `@expect_type` |
| This must not type-check | `@expect_error` |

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

- **Literals and ranges are exact.** After `| 0..=9 =>`, what is left of an `Int` is everything else, so the match needs a final `_`, or ranges up to both ends of `Int`, as below.
- **A guard may fail,** so a guarded branch covers nothing.
- **An unannotated scrutinee** gets the type its branches describe: constructors stand for their whole sum, and literals for `Int`, `Float` or `String`.
- **`with` never needs to cover everything:** the rest passes through.

```milo
size (n: Int) := case n of
    | -9_223_372_036_854_775_808..<0 => "negative"
    | 0..=9 => "digit"
    | 10..=9_223_372_036_854_775_807 => "large"

@expect = "digit"
small := size 7
```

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

## Surprising Types

These all follow from the rules above, but are easy to trip over.

### On a Generic Value, Only `Err` Fails

`or_zero` works for any type, so `??` can't know that `None` means "nothing" to this caller. It handles `Err`, and returns `None` as it came. Say what the parameter is, and `None` is handled:

```milo
@expect_type = (Err Any | 'A) -> 'A | Int
or_zero x := x ?? 0

@expect = None
still_none := or_zero None

@expect = 0
handled_error := or_zero (Err $offline)

port_or_zero (x: Nullable Int) := x ?? 0

@expect = 0
handled_none := port_or_zero None
```

The rule keeps a generic function doing the same thing for every type. To handle `None` in a generic function, name it: `x with None => 0`.

### `None` Inside a `Fallible` Is a Result

A lookup can fail in two ways: it couldn't look, or there was nothing there. In `Fallible (Option Int) $offline` only the first one is a failure, so `??` doesn't replace the `None`. Unwrap twice to treat both the same:

```milo
find (id: Int) -> Fallible (Option Int) $offline = case id of
    | 0 => Err $offline
    | 1 => None
    | _ => Some id

@expect_type = Option Int
@expect = None
nothing_there := find 1 ?? Some 7

@expect = Some 7
could_not_look := find 0 ?? Some 7

@expect = 7
either_way := (find 1 ?? None) ?? 7
```

### A Literal Decides Later Than It Seems

`3.14` is a `Float`, so `r` must be one too, but the signature of `area` only says `Number`. The rule that `Int` and `Float` don't mix is checked at each call, with both types in hand:

```milo
@expect_type = ('A & Number) -> 'A | Float
area r := 3.14 * r * r

@expect = 12.56
two := area 2.0

@expect_error = $mixedOperands
two_as_int := area 2

@expect_type = Float -> Float
clear_area (r: Float) := 3.14 * r * r
```

The rest of M5 will put the rule in the signature. Until then, annotate `(r: Float)` to show it.

### A Parameter Can Have Two Types

`twice` passes the result of `f` back to `f`. So `f` must accept an `'A`, and also whatever `f` returned. Both uses are in the signature, joined by `&`. A function from a type to itself fits, and so does one that accepts more than it returns:

```milo
@expect_type = (('A -> 'B) & ('B -> 'C), 'A) -> 'C
twice f x := f (f x)

@expect = 3
number := twice (_ + 1) 1

@expect = "7"
text := twice show 7

@expect_error = $typeMismatch
length_twice := twice (\(s: String) => 1) "a"
```

Declare `twice: ('A -> 'A, 'A) -> 'A` when you want the simpler type. It accepts less.

### A List Belongs to One Member of a Union

`List Int | List String` is a list of numbers or a list of texts, and not a mix of both. A mix is a `List (Int | String)`:

```milo
either (xs: List Int | List String) := show xs
mixed (xs: List (Int | String)) := show xs

@expect = "[\"a\", \"b\"]"
texts := either ["a", "b"]

@expect_error = $typeMismatch
some_of_each := either [1, "a"]

@expect = "[1, \"a\"]"
both := mixed [1, "a"]
```

A value whose type isn't known yet takes the first member that fits: `f x := either [x]` takes an `Int`. Annotate `x` to choose another.

### A Nullary Constructor or an Atom Keeps Its Own Type

`Less` is an `Ordering`, but its type is `Less`, and the type of `$idle` is `$idle`. Nothing widens by itself. Annotate to say what else the value could have been:

```milo
Light ::= Red | Green

@expect_type = Red
light := Red

@expect_type = Light
any_light: Light = Red

@expect_type = Bool -> $idle | $busy
state busy := if busy then $busy else $idle
```

### Printing Can Fail

`println` returns `Status IoError`, which is `() | Err IoError`: writing to the output may fail. A loose statement passes errors on, so a block that prints has the `Err IoError` too. Put `_ :=` in front to drop the error:

```milo
@expect_type = .{W: Writes $out} -> String -> Int | Err IoError
greet (name: String) := (
    println "hi $(name)";
    1
)

@expect_type = .{W: Writes $out} -> String -> Int
quiet (name: String) := (
    _ := println "hi $(name)";
    1
)
```

### A Loop Over an Unannotated Parameter

`for` accepts a list, a range or a `String`, and each has another element type. If the source is a parameter with no annotation, the element is `?`, so a mistake in the body only shows up when it runs. Annotate the source:

```milo
// `n` is `?`
loose ns := for n in ns => println (n + 1)

// `n` is `Int`
strict (ns: List Int) := for n in ns => println (n + 1)

@test
counted () := strict [1, 2]

@expect_error = $typeMismatch
wrong_body (ns: List Int) := for n in ns => println (n <> "!")
```

### A Type Can Get Too Large

Each function here unwraps twice as many options as the one before. Its type says what may be inside each of them, so it is twice as large too, and there is no smaller one. After ten of these it is an error, since each use of a function copies its type:

```milo
f0 x := x with None => 0
f1 x := (f0 x) with Some y => f0 y
f2 x := (f1 x) with Some y => f1 y
f3 x := (f2 x) with Some y => f2 y
f4 x := (f3 x) with Some y => f3 y
f5 x := (f4 x) with Some y => f4 y
f6 x := (f5 x) with Some y => f5 y
f7 x := (f6 x) with Some y => f6 y
f8 x := (f7 x) with Some y => f7 y
f9 x := (f8 x) with Some y => f8 y

@expect_error = $typeTooLarge
f10 x := (f9 x) with Some y => f9 y
```

A definition with a written type ends the growth, because the next ones start from that. Ordinary code is far from the limit: it is 2,000 parts, and functions rarely have more than 40. A module or a file has a higher limit, by its number of members.

## Not Yet Checked

Names from the standard library that don't exist yet, such as `Files`, have an unknown type, shown as `?`. An unknown type is compatible with everything, so it never causes an error. [Implicits](./08-implicits.md#not-yet-implemented) of such signatures (`.{F: Files}`) aren't passed.
