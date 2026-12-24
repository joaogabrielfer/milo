# Findings (`2-json`)

No compiler crashes, miscompilations, or memory issues were encountered. The full ~1.0 MB dataset (`out/data.json` = 1,059,466 bytes, 1,350 orders; `data.milo` = 33,112 lines) compiles and runs under 4 GB RAM in under 2 seconds.

## Language and type-checker notes

### 1. `println` returns `() | Err ?`, rejecting `-> ()`

Annotating a function that calls `println` with `-> ()` fails with `$typeMismatch`:

```milo
f (x: Int) -> () = (
    println "$(x)";
    ()
)
```

Workaround: omit the return annotation and use `:=` (e.g., `run_doc (doc: Json) := (...)`).

### 2. Nested `case` inside `case` captures outer arms

Because `case` extends right, an unparenthesized nested `case` consumes subsequent `|` branches of the outer `case`, reporting `$nonExhaustiveMatch` and `$unreachableBranch`:

```milo
T ::= A | B

f (x: T) (y: T) -> Int = case x of
    | A => case y of
        | A => 1
        | _ => 2
    | B => 3
```

Workaround: parenthesize the inner `case`: `| A => (case y of ...)`.

### 3. No `String` byte access or `Int`/`Float` conversion builtins

Without `String -> List Int` or `Int -> Float` / `Float -> Int`, the parser builds `Float` values from decimal digits via `digit_to_float`, `JStr`/`JField` retain decoded `List Int` codes alongside `String`, and `compact_checksum` formats `Int`/`Float` directly to byte codes (`int_to_codes`, `float_to_codes`).
