# 3. Constructors, Lists, Patterns, and Iteration

Milo models structured data with **algebraic constructors**, represents lists as ordinary `Cons`/`Nil` values, and provides unified pattern matching across `case`, `with`, `if … is …`, `for`, multi-clause functions, and multi-clause lambdas.

---

## Algebraic Constructors

Constructors are always `PascalCase` and have one fixed arity. They can be declared together with a type union using `::=`, or individually as standalone heads.

```milo
Shape ::=
    | Circle (radius: Float)
    | Rect (width: Float) (height: Float)

Point ::= Point (x: Int) (y: Int) deriving Eq

area s := case s of
    | Circle r => 3.14159 * r * r
    | Rect w h => w * h

@expect = 6.0
a := area (Rect 2.0 3.0)

@expect = True
same_point := Point 1 2 == Point 1 2

@expect = False
diff_point := Point 1 2 == Point 2 1
```

### Constructors Are First-Class Functions

Every n-ary constructor is a regular n-ary function value: you can pass it directly to higher-order functions or partially apply it with holes (`_`). Nullary constructors (`Nil`, `None`, `True`, `False`, or user-defined zero-argument constructors) evaluate directly to their singleton value.

```milo
Shape ::= Circle Float | Rect Float Float

map [] _ := []
map [x, ..xs] f := [f x, ..map xs f]

area s := case s of
    | Circle r => 3.14159 * r * r
    | Rect w h => w * h

@expect = [Some 1, Some 2, Some 3]
somes := [1, 2, 3] |> map Some

@expect = [2.0, 6.0]
rect_areas := [1.0, 3.0] |> map (Rect 2.0 _) |> map area
```

### Prelude Constructors

The following constructors are always in scope:

| Type | Constructors |
|---|---|
| `Bool` | `True`, `False` |
| `List T` | `Nil`, `Cons T (List T)` |
| `Option T` | `Some T`, `None` |
| `Result T E` | `Ok T`, `Err E` |
| `ControlFlow B C` | `Continue C`, `Break B` |
| `Ordering` | `Less`, `Equal`, `Greater` |

Redeclaring a user constructor with a conflicting arity or duplicate name produces a compile-time `$duplicateConstructor` error.

---

## Lists

List literals are syntactic sugar for `Cons` and `Nil`:

- `[]` lowers to `Nil`
- `[1, 2, 3]` lowers to `Cons 1 (Cons 2 (Cons 3 Nil))`
- `[head, ..tail]` lowers to `Cons head tail`

Lists support structural equality (`==`), concatenation (`<>`), pattern matching, and `show` formatting (`[1, 2, 3]`).

```milo
@expect = True
desugared := [1, 2] == Cons 1 (Cons 2 Nil)

@expect = [1, 2, 3, 4]
concatenated := [1, 2] <> [3, 4]

@expect = "[1, 2, 3]"
shown := show [1, 2, 3]

@expect = [0, 1, 2]
prepended := [0, ..[1, 2]]
```

---

## Pattern Matching

### `case … of`

`case scrutinee of` tries branches top to bottom and evaluates the first matching branch. Tail calls inside branch bodies preserve constant stack depth.

Supported pattern forms:

| Form | Example | Matches |
|---|---|---|
| Wildcard / binder | `_`, `x` | Anything (`x` binds the value) |
| Literals | `0`, `3.14`, `"ok"`, `$idle`, `()` | Structurally equal values |
| Tuples | `(a, b)` | Tuples of the same length |
| Constructors | `Some x`, `Circle r`, `None` | Matching constructor tag and fields (`PascalCase` is always a constructor, never a binder) |
| Lists | `[]`, `[a, b]`, `[h, ..t]` | `Nil` / `Cons` chains |
| Integer ranges | `0..=9`, `10..<100` | `Int` values within bounds |
| Type tests | `(n: Int)`, `(s: Shape)` | Values matching the runtime type tag |
| Or-patterns | `0 \| 1`, `Some x \| Ok x` | Any alternative (all alternatives must bind the same variables) |
| As-patterns | `[h, .._] as whole` | Binds the matched value to `whole` |
| Guards | `n if n > 0 => ...` | Requires the `Bool` guard to evaluate to `True` |

```milo
Expr ::= Lit Int | Neg Expr | Add Expr Expr | Mul Expr Expr

eval e := case e of
    | Lit n => n
    | Neg x => -(eval x)
    | Add a b => eval a + eval b
    | Mul a b => eval a * eval b

@expect = 14
res := eval (Add (Lit 2) (Mul (Lit 3) (Neg (Lit (-4)))))

describe_num n := case n of
    | 0 => "zero"
    | 1..=9 => "digit"
    | 10..<100 => "tens"
    | x if x < 0 => "neg($(x))"
    | _ => "large"

@expect = "digit"
d1 := describe_num 7

@expect = "neg(-5)"
d2 := describe_num (-5)
```

### Multi-Clause Functions and Lambdas

Consecutive definitions of the same function name (top-level or local inside a block) compile into a single pattern-matching function. Multi-clause lambdas use `\ | pat => body | ...`.

```milo
fib 0 := 0
fib 1 := 1
fib n := fib (n - 1) + fib (n - 2)

@expect = 55
fib10 := fib 10

reverse xs := (
    go [] acc := acc;
    go [h, ..t] acc := go t [h, ..acc];
    go xs []
)

@expect = [3, 2, 1]
rev := reverse [1, 2, 3]

label := \
    | Some n | Ok n => "value:$(n)"
    | None | Err _ => "empty"

@expect = "value:9"
l1 := label (Ok 9)

@expect = "empty"
l2 := label None
```

### Partial Matching with `with`

Unlike `case … of`, `expr with …` leaves unmatched values unchanged and passes them through directly. This makes local error recovery concise:

```milo
safe_div a b := if b == 0 then Err $divByZero else a / b

@expect = 0
recovered := (safe_div 10 0) with Err $divByZero => 0

@expect = 5
passed_through := (safe_div 10 2) with Err _ => 0
```

---

## Plain Types as Patterns

A plain type is a pattern: `| Int =>` means `| (_: Int) =>`, so `case`, `with`, and `is` all test types the same way. When the branch needs the value, bind it with a typed binder: `(s: Shape)`. That is the canonical form; `as` is for naming a destructured whole (`Some x as whole`). Writing `Shape as s` compiles, but the `as_type_test` lint warns and offers the rewrite ([chapter 2](./02-functions-and-control.md#warnings-and-lints)).

- Any runtime-testable type works: primitives (`Int`, `Float`, `Number`, `Bool`, `String`, `Atom`, `List`, `Range`), quick-enum unions (`Shape`, `Option`, `Result`), aliases (`Num :: Int | Float`), and type arguments inside constructors (`Some String`).
- **Constructors win over types.** `| Some =>` is an arity error that suggests `Some _`, so a forgotten payload never compiles silently.
- An unknown name such as `Strng` is an error that suggests the closest constructor or type.

```milo
Shape ::= Circle Float | Rect Float Float deriving Showable

describe x := case x of
    | (n: Int) if n > 0 => "positive int $(n)"
    | Int => "another int"
    | (f: Float) => "the float $(f)"
    | (s: Shape) => "a shape: $(s)"
    | Some String => "some text"
    | _ => "something else"

@expect = "positive int 3"
t1 := describe 3

@expect = "the float 2.5"
t2 := describe 2.5

@expect = "a shape: Circle 2.0"
t3 := describe (Circle 2.0)

@expect = "some text"
t4 := describe (Some "hi")
```

---

## `is` Conditions and Narrowing Shorthand

`expr is pat` and `x is Type` test one value in an `if` condition, or produce a `Bool` anywhere else. Reach for `if … is …` when there is **one** test whose binding the `then` branch uses. With several alternatives, write a `case`: a chain of `if … is … else if … is …` is a `case` written the long way.

- Inside `if`, pattern binders (`if opt is Some v and v > 0 then ...`) are in scope on the right-hand side of `and` and in the `then` branch, never in `else`.
- `x is Type` narrows `x` itself, so it needs no binder.
- Outside `if`, `is` evaluates to a `Bool` and must not introduce binders (use `_` instead).

```milo
Shape ::= Circle Float | Rect Float Float

greeting found := if found is Some name and name != "" then "hello, $(name)" else "hello, stranger"

@expect = "hello, ana"
g1 := greeting (Some "ana")

@expect = "hello, stranger"
g2 := greeting None

port_label port := if port is Int then "port $(port)" else "default port"

@expect = "default port"
p1 := port_label None

is_shape (x: Any) := x is Shape

@expect = True
check_type := is_shape (Circle 1.0)

is_found port := port is Some _

@expect = False
check_pat := is_found None
```

A test whose answer is already known is an error: `$irrefutablePattern` when it is always true, `$unreachableBranch` when it is always false.

```milo
@expect_error = $irrefutablePattern
always (n: Int) := n is Int

@expect_error = $unreachableBranch
never (n: Int) := n is String
```

### What a Type Test Checks

A test checks what its type spells out, and its cost never depends on the size of the value:

- **Payloads and tuple elements are checked.** `x is Option Int` accepts `None` and `Some 1`, but not `Some "a"`.
- **A type that contains itself** (`List`, `Tree`) is only told apart by its constructors. `List Any` tests for any list. `List Int` is allowed when the static type already says what the elements are, and is `$deepTypeTest` otherwise: it would have to visit them all.
- **Functions and type variables can't be tested.** `x is (Int -> Int)` is `$untestableType`.

```milo
is_opt_int (x: Any) := x is Option Int

@expect = [True, True, False]
payloads := [is_opt_int (Some 1), is_opt_int None, is_opt_int (Some "a")]

size (x: List Int | String) := if x is List Int then "a list" else "a string"

@expect = "a list"
told_apart := size [1, 2]

@expect_error = $deepTypeTest
scan (x: Any) := x is List Int

@expect_error = $untestableType
callable (x: Any) := x is (Int -> Int)
```
---

## Propagation and Coalescing (`?`, `?!`, `??`, `!!`)

Four operators separate a value's success from its failure:

- **`expr ?`** — **block-scoped** propagation: gives the success, or exits the nearest enclosing `( … )` block with the failure.
- **`expr ?!`** — **function-scoped** propagation: exits the entire enclosing function, even from inside nested blocks.
- **`expr ?? default`** — gives the success, or evaluates `default` on a failure.
- **`expr !!`** — gives the success, or panics on a failure. It needs [`Panics`](./08-implicits.md#printing-and-panics), so a function with a written type lists it.

```milo
safe_div a b := if b == 0 then Err $divByZero else a / b

recover_inner b := (
    step := (
        q := safe_div 100 b ?;
        q + 1
    );
    step with Err _ => -1
)

abort_whole b := (
    step := (
        q := safe_div 100 b ?!;
        q + 1
    );
    step * 10
)

@expect = 21
r_ok := recover_inner 5

@expect = -1
r_err := recover_inner 0

@expect = Err $divByZero
a_err := abort_whole 0

@expect = 42
fallback := (safe_div 10 0) ?? 42
```

A top-level value isn't inside a function, so `?!` has nothing to exit there, and neither does a `?` outside any block. Both are errors:

```milo
load n := if n == 0 then Err $zero else n

@expect_error = $nothingToExit
top := load 1 ?

@expect = 2
in_block := (
    n := load 1 ?;
    n + 1
)

@expect = 1
forced := load 1 !!
```

### What Counts as a Failure

The static type of the operand decides, by its shape. Nothing has to be declared: `Int | None` works as well as `Nullable Int`.

| Type | Fails with | Success |
|---|---|---|
| Only `Ok` and `Err` (`Result T E`) | `Err e` | the `x` of `Ok x` |
| Has an `Err` (`Fallible T E`, `Status E`) | `Err e` | everything else, unchanged |
| Only `Some` and `None` (`Option T`) | `None` | the `x` of `Some x` |
| Has a `None` (`Nullable T`) | `None` | everything else, unchanged |

The first row that fits wins, so an optional value inside a `Fallible` stays whole. Its `None` is a result, not a failure:

```milo
User ::= User String

find_user (id: Int) -> Fallible (Option User) $offline = case id of
    | 0 => Err $offline
    | 1 => None
    | _ => Some (User "ana")

name id := (
    found := find_user id ?;     // found : Option User
    case found of
        | Some (User n) => n
        | None => "nobody"
)

@expect = "nobody"
missing := name 1

@expect = Err $offline
offline := name 0

port text := if text == "" then None else 8080

@expect = 80
default_port := port "" ?? 80
```

On a value that can't fail, these operators do nothing, and the `useless_try` lint says so.

### Loose Statements

A statement whose value isn't used (`foo;`) still can't hide an error. If its type has an `Err`, the error exits the enclosing block, as with `?`. A `None` doesn't.

```milo
write (n: Int) -> Status $full = if n > 2 then Err $full else ()

save n := (
    write n;
    "saved"
)

@expect = "saved"
fits := save 1

@expect = Err $full
too_big := save 3

keep_going n := (
    _ := write n;
    "tried"
)

@expect = "tried"
ignored := keep_going 3

@lints.unused_value = $deny
@expect_error = $unusedValue
forgotten n := (
    n + 1;
    "done"
)
```

- **`_ := …` keeps the error in,** and drops any other value on purpose.
- **Dropping a useful value is a warning,** `$unusedValue`: here, `n + 1` does nothing.
- **A generic value never exits the block.** In `call f := (f (); 1)`, `f` may return anything, so its result is dropped.
- **`main` ends the program with its result:** `()` and `True` exit with 0, `False` and `Err e` with 1. `milo run` prints the error (`error: $full`).

---

## Ranges and `for` Loops

Ranges come in two forms:

- `a..=b` — inclusive (`a` through `b`)
- `a..<b` — half-open (`a` up to, not including, `b`)

`for pat in source => body` iterates over `Range`, `List`, `String` (each item is a `String` with one grapheme, which is what a reader sees as one character: `👍🏽` is one, though it has two code points), or [a type of yours](./08-implicits.md#looping-over-your-types), binds `pat` on every element, and evaluates `body` for its effects. The body is a loose statement: an `Err` stops the loop and becomes its value. Otherwise the loop evaluates to `()`.

```milo
@test
iterate_all_sources () := (
    for i in 1..=3 => println i;
    for (k, v) in [($a, 1), ($b, 2)] => println "$(k):$(v)";
    for ch in "ab" => println ch;
    True
)
```

```milo
write (n: Int) -> Status $full = if n > 2 then Err $full else ()

fill ns := for n in ns => write n

@expect = ()
all_written := fill [1, 2]

@expect = Err $full
stopped := fill [1, 3, 2]
```
