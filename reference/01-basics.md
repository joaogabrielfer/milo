# 1. Basics, Literals, and Scope

## Comments

Milo supports three comment forms:

- `// ...` runs to the end of the line.
- `/* ... */` is a block comment and **nests** (`/* outer /* inner */ still comment */`).
- `/// ...` attaches documentation to the declaration below it.

## Primitive Types and Literals

| Type | Runtime Representation | Examples |
|---|---|---|
| `Int` (`I64`) | Signed 64-bit integer; arithmetic overflow and division/remainder by zero panic at runtime. The smallest one is written with its `-`: without it, the number is one too many. | `42`, `1_000_000`, `0xff`, `0b1010`, `0o755`, `-9_223_372_036_854_775_808` |
| `Float` (`F64`) | IEEE 754 64-bit floating-point number; digits are required on both sides of `.`. | `1.0`, `3.14159`, `2.5e3` |
| `Bool` | Boolean constructors `True` and `False`. | `True`, `False` |
| `String` | UTF-8 text with escapes `\n`, `\t`, `\r`, `\\`, `\"`, `\$` and `$(expr)` interpolation. | `"hello"`, `"sum = $(1 + 2)"` |
| `Atom` | Global singleton label starting with `$`. | `$timeout`, `$ok` |
| `()` | Unit value. | `()` |

```milo
@expect = 255
hex_val := 0xff

@expect = 10
bin_val := 0b1010

@expect = 2500.0
sci_val := 2.5e3

@expect = "2 + 3 = 5, flag = $ready"
msg := "2 + 3 = $(2 + 3), flag = $($ready)"
```

## Tuples

Tuples group heterogeneous values with parentheses and commas. Destructuring works in bindings and function parameters:

```milo
swap (a, b) := (b, a)

@expect = (2, "one")
swapped := swap ("one", 2)

@expect = 30
sum_pair := (
    (x, y) := (12, 18);
    x + y
)
```

## Blocks and Immutable Shadowing

Parentheses containing `;` or a binding form a **block**. Statements inside a block are separated by `;` and evaluated sequentially; the final expression is the block's value (a trailing `;` makes the block evaluate to `()`).

Bindings are immutable. A value binding's right-hand side always reads the **outer** scope—never itself—so shadowing updates read naturally:

```milo
@expect = 15
result := (
    x := 10;
    x := x + 5;
    x
)

@expect = ()
discarded := (
    x := 1;
    _ := x + 2;
)
```

A block can define functions too. As at the top level, a declaration (`name: Type`) may come before the definition, which then uses `=`:

```milo
@expect = (3, "abb")
both_types := (
    twice: ('T -> 'T, 'T) -> 'T;
    twice f x = f (f x);
    (twice (_ + 1) 1, twice (_ <> "b") "a")
)
```

## Operators and Short-Circuiting

- Arithmetic: `+`, `-`, `*`, `/`, `%`, prefix `-`.
- String concatenation: `<>`.
- Comparison (non-chaining): `==`, `!=`, `<`, `<=`, `>`, `>=`.
- Boolean: `not`, short-circuiting `and`, short-circuiting `or`.

```milo
@expect = "hello, milo"
joined := "hello" <> ", " <> "milo"

@test
short_circuit () := (
    // Neither right-hand side is evaluated:
    a := False and (1 / 0 == 0);
    b := True or (1 / 0 == 0);
    (not a) and b
)
```
