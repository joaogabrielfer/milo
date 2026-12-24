# Compiler Findings

## `println` in a non-final statement propagates `Err ?`

`println` is typed as returning `() | Err ?` (observable via `milo dump types`), so using it as a bare statement inside an annotated pure-looking function causes the block's inferred type to acquire `| Err ?` unless explicitly discarded with `_ :=`:

```milo
f (s: String) -> Int = (
    if s != "" then println s else ();
    0
)
```

`milo check` reports:

```text
error[$typeMismatch]: mismatched types
  expected `Int`, found `Int | Err ?`
  `Err ?` leaves the block here
```

Discarding the result (`_ := if s != "" then println s else ()` or `_ := println s`) avoids the error. No other compiler bugs were encountered while writing and running this program.
