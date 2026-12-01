# 4. Patterns and Error Handling

## Pattern Matching (`case ... with` and Partial `with`)

`with` is the single keyword for pattern matching—total when introduced by `case`, partial when used standalone as an infix operator. `|` is a branch separator and is optional before the first branch.

### Total Matching (`case ... with`)

```text
describe value := case value with
    | $none => "nothing"
    | $some (x: Int) => "integer: $(show x)"
    | $some _ => "something else"
    | _ => "unknown"
```

- Branches are tested top-to-bottom.
- Patterns include binders, wildcards (`_`), literals, `$atoms`, tuples `(a, b)`, tagged products `$some x`, typed binders `(x: Int)`, and module field destructuring `{ x, y }`.
- `case ... with` requires exhaustiveness over the scrutinee's type.

### Partial Matching (`expr with`)

Partial matching transforms only the branches you specify and passes all unmatched values through unchanged:

```text
// Single-branch inline (leading `|` omitted):
x := maybe_number with $none => 0

// Selective error recovery:
foo: Fallible Int ($notFound | $permissionDenied)
recovered := foo with $err $notFound => 0
// Type: Fallible Int $permissionDenied

// Multi-branch recovery:
clean := foo with
    | $err $notFound => 0
    | $err $permissionDenied => -1
// Type: Int
```

Semantics of `subject with | p1 => e1 | p2 => e2`:
1. Evaluate `subject` once.
2. Test patterns in order; return the first matching branch's result.
3. If no pattern matches, return `subject` unchanged.
4. Result type is `(unmatched remainder of subject) | (types of reachable replacement branches)`.
   - Note: if a handler returns `()` (e.g., logging only), `()` is part of the result union unless the branch diverges (`Void`) or returns a replacement value.

### Conditionals (`if`)

```text
if flag then $ok else $err
if flag then (println "yes"; $ok) else (println "no"; $err)
```

`if` accepts `Bool` (`$true | $false`) and the payload-free status `$ok | $err`—not arbitrary truthiness.

---

## Standard Error & Optional Types

```text
Nullable T   :: T       | $none     // untagged absence
Option T     :: $some T | $none     // tagged absence (safe when T may contain $none)

Status E     :: $ok     | $err E    // effect-only operations reporting failure
Fallible T E :: T       | $err E    // preferred default for value-producing fallible ops
Result T E   :: $ok T   | $err E    // tagged alternative for unconstrained generic composition
```

### `Fallible` Disjointness (`NonError`)

Because success in `Fallible T E` is untagged, `T <: Fallible T E` and error unions widen naturally:

```text
Fallible Int FileError <: Fallible Int (FileError | ParseError)
```

To prevent a value from representing both success and failure simultaneously, `Fallible T E` enforces an automatic well-formedness constraint: **`NonError T`** (`T` must be disjoint from `$err | ($err * Any)`).

- `Fallible Any E` and `Fallible (Fallible Int E1) E2` are rejected statically.
- Any generic function mentioning `Fallible 'A 'E` automatically carries the `NonError 'A` constraint:
  ```text
  and_then: (Fallible 'A 'E, 'A -> Fallible 'B 'F) -> Fallible 'B ('E | 'F)
  ```
- When you need unrestricted nesting over arbitrary `T` (including errors), use tagged `Result T E`.

---

## Error Propagation and Unwrapping

Errors are ordinary values. Propagation happens only at explicit syntactic positions—never silently on every call.

| Form | Behavior |
|---|---|
| `x := foo;` | Captures the entire union (no propagation). |
| `_ := foo;` | Explicitly discards the value (no propagation). |
| `foo;` | **Loose expression:** if `foo` evaluates to `$err` or `$err E`, exits the enclosing `(...)` block with that error; otherwise discards the value. |
| `expr ?` | **Block propagate:** unwraps non-error success; on `$err` / `$err E`, exits the enclosing `(...)` block with that error. |
| `expr ?!` | **Function propagate:** unwraps non-error success; on `$err` / `$err E`, exits the enclosing function directly (skipping inner blocks). |
| `expr !!` | **Panic unwrap:** unwraps success; panics (`Void`) on failure. |
| `expr ?? fallback` | **Fallback unwrap:** returns unwrapped success, or lazily evaluates `fallback` on failure / `$none`. |

### Spaced Postfix & Precedence

Postfix `?`, `?!`, and `!!` bind looser than whitespace application and tighter than arithmetic/comparison/`??`/`|>`/`with`. The idiomatic style places a space before the operator so its scope is visually clear:

```text
read: String -> Fallible String FileError
parse: String -> Fallible Int ParseError

load path := (
    contents := read path ?;          // parses as `(read path)?`
    parse contents ?                  // parses as `(parse contents)?`
)
// Type: String -> Fallible Int (FileError | ParseError)

// Loose propagation for Status-returning statements:
save config := (
    write_config config;              // propagates $err FileError if it fails
    println "Saved";
    $ok
)
// Type: Config -> Status FileError
```

### Block-Scoped `?` vs. Function-Scoped `?!`

- **Use `?`** when you want errors to stay contained inside a `(...)` block—especially for scoped recovery with `with`:
  ```text
  config := (
      path := parse_body request_body ?;
      contents := read_from path ?;
      parse_config contents
  ) with
      | $err $fileNotFound => default_config
      | $err $wrongFormat => (
          eprintln "bad config format";
          default_config
      )
  ```
- **Use `?!`** when capturing a nested `if`/`case` result and wanting to bail straight out of the enclosing function without wrapping the `if`:
  ```text
  load_or_zero flag path := (
      n := if flag then (
          raw := read path ?!;
          parse raw ?!
      ) else 0;
      n + 1
  )
  ```
- Note that inside a **loose** `if` or `for` statement, `?` exits the branch block and loose propagation automatically bubbles the resulting `$err` out of the outer block too.

### Unconditional Propagation & Reachability

If a loose expression or `?` operand is statically known to always be `$err` / `$err E`, it has type `Void` (never falls through), so subsequent expressions in that block are unreachable:

```text
user := case S.get from ? with
    | $some u => u
    | $none => $err $userNotFound ?    // exits block -> type Void; `user` has type `User`
```

---

## Error Formatting and `main`

Error messages are formatted via an ordinary implicit signature:

```text
Error E :: {
    error: E -> String
}

MyError :: $foo | $bar Int | $baz (String * Bool)

@implicit
MyErrorPrinter: Error MyError = {
    error = \
        | $foo => "foo error"
        | $bar x => "bar error $(show x)"
        | $baz (s, b) =>
            if b then "baz error with $(s)"
            else "baz error without $(s)"
}
```

An `Error E` implementation formats payloads only—it never causes a bare `$foo` to act as an error without `$err`.

### Program Entry Point

```text
main: () -> Fallible () MyError = \() => (
    initialize;
    run_application;
    ()
)
```

- Returning `()` or `$ok` exits successfully.
- Returning an unhandled `$err` or `$err e` exits with failure, formatting `e` using statically selected `Error` evidence if available (falling back to a default diagnostic rendering of the value otherwise).
