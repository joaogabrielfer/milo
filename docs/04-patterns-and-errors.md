# 4. Patterns and Error Handling

## Pattern Matching (`case … of` and Partial `with`)

Matching comes in two forms with different keywords: `case x of` is **total**, and `x with` is **partial**. Because the keywords differ, leaving out `case` is a syntax error rather than a silent switch from total to partial matching. `|` separates branches and is optional before the first one.

### Total Matching (`case … of`)

```text
describe value := case value of
    | $none => "nothing"
    | $some (x: Int) => "integer: $(x)"
    | $some _ => "something else"
    | _ => "unknown"
```

- Branches are tested top-to-bottom.
- `case … of` requires exhaustiveness over the scrutinee's type.

### Patterns

| Pattern | Example |
|---|---|
| Binder, wildcard | `x`, `_` |
| Literal, atom | `0`, `"hi"`, `$none` |
| Tuple | `(a, b)` |
| Tagged value | `$some x`, `$err ($notFound path)` |
| Typed binder (parenthesized) | `(x: Int)` |
| Module fields | `{ x, y }` |
| List | `[]`, `[a, b]`, `[x, ..rest]` |
| Integer range | `0..=9`, `10..<100` |
| Or-pattern | `$timeout \| $connectionLost` |
| Whole-value binding | `$some x as whole` |

```text
classify n := case n of
    | 0 => "zero"
    | 1
    | 2 => "small"
    | x if x < 0 => "negative"
    | _ => "large"

retry_delay err := case err of
    | $timeout | $connectionLost => 100
    | ($rateLimited ms) as e if ms < 5000 => (eprintln "retrying after $(e)"; ms)
    | _ => 0
```

- **Or-patterns:** a branch pattern followed by `|` instead of `=>` is another alternative of the same branch. All alternatives must bind the same names with compatible types. Typed binders must be parenthesized, so `| (x: Int) | (x: Float) =>` is two alternatives, not a union type.
- **`as`:** `pattern as name` binds the whole matched value; `as` applies to the entire pattern on its left (parenthesize to bind part of one).
- **Guards:** `if condition` after a pattern is a guard; for an or-pattern it applies to the whole group. Guarded branches don't count toward exhaustiveness.
- **Range patterns** match integers between bounds, which must be literals or constants (`0..<MAX_SIZE`). Exhaustiveness checking understands them: branches for `std.int.MIN..<0`, `0..=9` and `10..=std.int.MAX` cover every `Int`, though a final `_` is usually clearer.

### Nested Matches

A `|` branch belongs to the innermost open `case … of` or `with`. A match nested inside a branch that is not the last one must be wrapped in parentheses; otherwise the compiler reports an error instead of attaching the following branches to the inner match:

```text
step op stack := case op of
    | $pop => (case stack of
        | [] => $err $stackUnderflow
        | [_, ..rest] => rest)
    | $clear => []
```

### Runtime Type Tests

Typed binder patterns check types at runtime, so only types with a runtime representation can be tested: `Int`, `Float`, `Number`, `String`, `Atom`, specific atoms and literals, and the shapes built from them (tuples, tagged values, lists, module fields). Testing `List Int` checks every element. Function types, type variables (`'T`), and abstract types created by `:>` cannot be tested (checking `(x: counter.T)` would break the abstraction) and are rejected in patterns.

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
4. The result type is `(subject type \ matched patterns) | (branch result types)`, using type difference ([§2](./02-types-and-modules.md#tuples-tagged-values-unions-intersections-and-differences)). With a generic subject the difference stays symbolic: `f x := x with $none => 0` has type `'T -> ('T \ $none) | Int`.
   - Note: if a handler returns `()` (e.g., logging only), `()` is part of the result union unless the branch diverges (`Void`) or returns a replacement value.

### Conditionals (`if`)

```text
if flag then $ok else $err
if flag then (println "yes"; $ok) else (println "no"; $err)
```

`if` accepts `Bool` (`$true | $false`) and the payload-free status `$ok | $err`, never arbitrary truthiness. `else` may be omitted when the `then` branch is a statement (its value is `()` or an error); the missing branch is `()`.

---

## Standard Error & Optional Types

```text
Nullable T   :: T       | $none     // untagged absence
Option T     :: $some T | $none     // tagged absence (safe when T may contain $none)

Status E     :: $ok     | $err E    // effect-only operations reporting failure
Fallible T E :: T       | $err E    // preferred default for value-producing fallible ops
Result T E   :: $ok T   | $err E    // tagged alternative for unconstrained generic composition
```

Bare `$err` is a payload-free error, and `$ok | $err` is a payload-free status, useful for simple checks with `if` and as a result of `main`. Together, `$err | $err Any` form the **error set**: the values that loose propagation reacts to.

### `Fallible` Disjointness (`NonError`)

Because success in `Fallible T E` is untagged, `T <: Fallible T E` and error unions widen naturally:

```text
Fallible Int FileError <: Fallible Int (FileError | ParseError)
```

To prevent a value from representing both success and failure simultaneously, `Fallible T E` enforces an automatic well-formedness constraint: **`NonError T`** (`T` must be disjoint from the error set).

- `Fallible Any E` and `Fallible (Fallible Int E1) E2` are rejected statically.
- Any generic function mentioning `Fallible 'A 'E` automatically carries the `NonError 'A` constraint:
  ```text
  and_then: (Fallible 'A 'E, 'A -> Fallible 'B 'F) -> Fallible 'B ('E | 'F)
  ```
- When you need unrestricted nesting over arbitrary `T` (including errors), use tagged `Result T E`.

---

## Error Propagation and Unwrapping

Errors are ordinary values. Propagation happens only at explicit syntactic positions, never silently on every call.

| Form | Behavior |
|---|---|
| `x := foo;` | Captures the entire union (no propagation). |
| `_ := foo;` | Explicitly discards the value (no propagation). |
| `foo;` | **Loose statement:** if `foo`'s value is in the error set, exits the enclosing block with it; otherwise discards the value. |
| `expr ?` | **Block propagate:** unwraps success; on failure, exits the enclosing block with the failure. |
| `expr ?!` | **Function propagate:** unwraps success; on failure, exits the innermost enclosing function (lambdas included), skipping inner blocks. |
| `expr !!` | **Panic unwrap:** unwraps success; panics (`Void`) on failure. |
| `expr ?? fallback` | **Fallback unwrap:** returns the unwrapped success, or lazily evaluates `fallback` on failure. |

What counts as success and failure for `?`, `?!`, `!!` and `??` is defined by the [`Try` signature](#the-try-signature).

### Propagation Follows the Static Type

Whether a loose statement can propagate is decided by its **static type**: only statements whose type overlaps the error set can exit the block. A statement of generic type `'T` never propagates, even if `'T` is later instantiated with an error type, so generic code behaves the same at every instantiation. Code that wants to propagate generic failures says so in its type (`Fallible 'A 'E`) or uses `?`.

Discarding a value with a loose statement is flagged by the `unused_value` lint when the value's non-error part is anything other than `()` or `$ok`. Write `_ := expr;` to discard on purpose.

### The `Try` Signature

```text
Try T :: {
    Ok: Type                         // what a successful value unwraps to
    Failure: Type                    // what propagates on failure
    split: T -> $ok Ok | $fail Failure
}
```

The postfix operators and `??` resolve a `Try` implementation for their operand's type, like any implicit. The prelude provides:

| Operand type | Unwraps to | Failure |
|---|---|---|
| `Fallible T E` | `T` | `$err E` |
| `Status E` | `$ok` | `$err E` |
| `Result T E` | `T` (strips `$ok`) | `$err E` |
| `Option T` | `T` (strips `$some`) | `$none` |
| `Nullable T` | `T` | `$none` |
| any other type | itself minus the error set | its error-set part |

- **Matching is by name**, as with higher-kinded variables ([§2](./02-types-and-modules.md#generic-type-variables)). An instance is chosen by the named type function that the operand's type applies, so `Result Int E` unwraps `$ok` even though, structurally, it could also be read as a `Fallible`. The named instances therefore never overlap, and the ambiguity rule ([§3](./03-implicits.md#resolution-rules)) needs no exceptions.
- **Unnamed types** (raw unions, inferred types) use the last row: the error set fails and everything else passes through unchanged. Applying `?` to a type with no failure part is flagged by a lint.
- **Libraries** can implement `Try` for their own named types.
- **Loose statements don't use `Try`:** they react only to the error set, so `$none` never propagates by accident.

### Spacing & Precedence

Postfix `?`, `?!`, and `!!` bind looser than pipes and every arithmetic and comparison operator, and tighter than `??`, `with`, and definitions ([§1](./01-syntax-and-basics.md#operator-precedence)). A postfix operator therefore applies to everything on its left up to the nearest looser operator. The idiomatic style places a space before it:

```text
read: String -> Fallible String FileError
parse: String -> Fallible Int ParseError

load path := (
    contents := read path ?;          // (read path) ?
    parse contents ?                  // (parse contents) ?
)
// Type: String -> Fallible Int (FileError | ParseError)

n := input |> trim |> parse ?;        // (input |> trim |> parse) ?
total := price + (parse s ?);         // parenthesize to unwrap one operand

// Loose propagation for Status-returning statements:
save config := (
    write_config config;              // propagates $err FileError if it fails
    println "Saved";
    $ok
)
// Type: Config -> Status FileError
```

### Block-Scoped `?` vs. Function-Scoped `?!`

- **Use `?`** when you want errors to stay contained inside a block—especially for scoped recovery with `with`:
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
- A function body that is not a block acts as one: in `add_parsed a b := (parse a ?) + (parse b ?)`, both `?` exit the function, since the parentheses only group.
- `?!` exits the innermost function, lambdas included: inside `xs |> map (\x => parse x ?!)` it exits the lambda, not the enclosing named function.
- Inside a **loose** `if` or `for` statement, `?` exits the branch or body block, and loose propagation then carries the resulting error out of the outer block too.

### Unconditional Propagation & Reachability

If a loose statement or `?` operand is statically known to always be in the error set, it has type `Void` (it never falls through), so subsequent expressions in that block are unreachable:

```text
user := case S.get from ? of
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
my_error_printer: Error MyError = {
    error $foo = "foo error"
    error ($bar x) = "bar error $(x)"
    error ($baz (s, b)) =
        if b then "baz error with $(s)"
        else "baz error without $(s)"
}
```

An `Error E` implementation formats payloads only—it never causes a bare `$foo` to act as an error without `$err`.

### Errors From Several Sources

Errors widen into unions (`FileError | ParseError`). When every member of a union has an `Error` implementation and their values don't overlap, the compiler derives `Error` for the union by dispatching on the value at runtime. If two members can produce the same value, derivation fails and you write the union's implementation yourself.

### Program Entry Point

```text
main () -> Fallible () MyError = (
    initialize;
    run_application;
    ()
)
```

`main` may be a unit-argument function (idiomatic) or a plain value, `main := ( … )`. The value form is evaluated while the entry file initializes ([§2](./02-types-and-modules.md#module-initialization)), so it also runs whenever another file loads the entry file. Prefer `main ()`.

Its result may be any subtype of `() | $ok | $true | $false | $err | $err Any`:

| Result | Exit |
|---|---|
| `()`, `$ok`, `$true` | Success (exit code 0). |
| `$false` | Failure (exit code 1), no message. |
| `$err` | Failure (exit code 1) with a generic `error` message. |
| `$err e` | Failure (exit code 1). The message comes from `e`'s `Error` implementation (derived for unions); without one, the default rendering of the value is shown (`error: $fooBar`). |

Tests marked `@test` ([§1](./01-syntax-and-basics.md#built-in-attributes)) follow the same protocol: a test passes when it returns a success value.
