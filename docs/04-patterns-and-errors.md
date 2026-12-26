# 4. Patterns and Error Handling

## Pattern Matching (`case … of` and Partial `with`)

Matching comes in two forms with different keywords: `case x of` is **total**, and `x with` is **partial**. Because the keywords differ, leaving out `case` is a syntax error rather than a silent switch from total to partial matching. `|` separates branches and is optional before the first one.

### Total Matching (`case … of`)

```text
describe value := case value of
    | None => "nothing"
    | Some (x: Int) => "integer: $(x)"
    | Some _ => "something else"
    | _ => "unknown"
```

- Branches are tested top-to-bottom.
- `case … of` requires exhaustiveness over the scrutinee's type.
- **Unreachable branches are compile errors (`$unreachableBranch`):** a branch whose pattern can never match the scrutinee's static type is rejected, catching typos in atoms and constructors alike (`with Err $timout =>` against `$timeout | $offline`). Only open scrutinee types (`Any`, `Atom`) accept arbitrary atoms.

### Patterns

| Pattern | Example |
|---|---|
| Binder, wildcard | `x`, `_` |
| Literal, atom | `0`, `"hi"`, `$timeout` |
| Tuple | `(a, b)` |
| Constructor (lexical or qualified) | `Some x`, `Circle r`, `fs.NotFound path` |
| Typed binder (parenthesized) | `(x: Int)` |
| Plain type (a typed wildcard) | `Int`, `Shape`, `Some String` |
| Module fields (with `;`, defaults, `?:`) | `{ x; y }`, `{ port: Int = 80; host?: String }` |
| List | `[]`, `[a, b]`, `[x, ..rest]` |
| Integer range | `0..=9`, `10..<100` |
| Or-pattern | `$timeout \| $connectionLost` |
| Whole-value binding | `Some x as whole` |

```text
classify n := case n of
    | 0 => "zero"
    | 1
    | 2 => "small"
    | x if x < 0 => "negative"
    | _ => "large"

retry_delay err := case err of
    | $timeout | $connectionLost => 100
    | (RateLimited ms) as e if ms < 5000 => (eprintln "retrying after $(e)"; ms)
    | _ => 0
```

- **Constructor resolution in patterns:**
  - **Bare `lowercase`** is **always** a variable binder (`x`, `rest`, `pat as whole`). The only non-binding lowercase identifier in a pattern is a module qualifier followed by `.PascalCase` (`fs.NotFound path`).
  - **`PascalCase`** is **always** a constructor (or view/extractor), never a binder; an unbound `PascalCase` name is a compile error (`$unboundConstructor`), catching typos like `Circel` instead of silently binding a variable.
  - Bare `Name` and qualified `foo.Name` resolve through lexical scope—the exact same syntax used in expressions and types.
- **Plain types:** a runtime-testable type is a pattern by itself, so `| Int =>` means `| (_: Int) =>`, matching `x is Int`. When the branch needs the value, the canonical form is a typed binder: `(s: Shape)`, not `Shape as s` (`as` names a destructured whole, as in `Some x as whole`). Constructors take precedence over types: `| Some =>` is an arity error (fix: `Some _`), never a type test, so a forgotten payload can't compile silently.

  ```text
  describe (x: Int | Float | Shape | Option String) := case x of
      | Int => "an int"
      | (f: Float) => "the float $(f)"
      | (s: Shape) => "a shape: $(s)"
      | Some String => "some text"
      | None => "nothing"
  ```
- **Or-patterns:** a branch pattern followed by `|` instead of `=>` is another alternative of the same branch. All alternatives must bind the same names with compatible types. Typed binders must be parenthesized, so `| (x: Int) | (x: Float) =>` is two alternatives, not a union type.
- **`as`:** `pattern as name` binds the whole matched value; `as` applies to the entire pattern on its left (parenthesize to bind part of one).
- **Guards:** `if condition` after a pattern is a guard; for an or-pattern it applies to the whole group. Guarded branches don't count toward exhaustiveness.
- **Range patterns** match integers between bounds, which must be literals or constants (`0..<MAX_SIZE`). Exhaustiveness checking understands them: branches for `std.int.MIN..<0`, `0..=9` and `10..=std.int.MAX` cover every `Int`, though a final `_` is usually clearer.

### Nested Matches

A `|` branch belongs to the innermost open `case … of` or `with`. A match nested inside a branch that is not the last one must be wrapped in parentheses; otherwise the compiler reports an error instead of attaching the following branches to the inner match:

```text
step op stack := case op of
    | Pop => (case stack of
        | [] => Err $stackUnderflow
        | [_, ..rest] => rest)
    | Clear => []
```

### Runtime Type Tests

Typed binder patterns, plain type patterns, and `is` tests check types at runtime, so only types with a runtime representation can be tested: `Int`, `Float`, `Number`, `String`, `Atom`, specific atoms and literals, and the shapes built from them (constructors, tuples, lists, module fields). Function types, type variables (`'T`), and abstract types created by `:>` cannot be tested (checking `(x: counter.Counter)` would break the abstraction) and are rejected in patterns (`$untestableType`).

**A test checks only what its pattern spells out; the static type covers the rest.** Its cost is bounded by the size of the pattern, never by the size of the value:

- **Members of the static type are told apart by their tag.** With `x: List Int | String`, testing `List Int` only asks "list or string?", because the elements are already known to be `Int`.
- **Spelled-out structure is checked:** literals, constructor payloads, tuple elements, module fields. Testing `Option Int` on an `Any` checks for `None`, or for `Some` with an `Int` inside.
- **A test that would have to scan a recursive type is an error (`$deepTypeTest`).** `List Int` tested on an `Any` or on a `List (Int | String)` would visit every element, and so would the type argument of any type that contains itself (`Tree Int`). Check the elements with `all`, or keep the matching ones with `filter_map`, so the loop is visible.
- **`List Any` tests for any list,** since every list is a `List Any`.

| Static type of `x` | Test | Result |
|---|---|---|
| `List Int \| String` | `x is List Int` | ok: list or string |
| `Any` | `x is List Any` | ok: list or not |
| `Any`, `List (Int \| String)` | `x is List Int` | `$deepTypeTest` |
| `Any`, `Option (Int \| String)` | `x is Option Int` | ok: `Option` isn't recursive |

### Partial Matching (`expr with`)

Partial matching transforms only the branches you specify and passes all unmatched values through unchanged:

```text
// Single-branch inline (leading `|` omitted):
x := maybe_number with None => 0

// Selective error recovery:
foo: Fallible Int ($notFound | $permissionDenied)
recovered := foo with Err $notFound => 0
// Type: Fallible Int $permissionDenied

// Multi-branch recovery:
clean := foo with
    | Err $notFound => 0
    | Err $permissionDenied => -1
// Type: Int
```

Semantics of `subject with | p1 => e1 | p2 => e2`:
1. Evaluate `subject` once.
2. Test patterns in order; return the first matching branch's result.
3. If no pattern matches, return `subject` unchanged.
4. The result type is `(subject type \ matched patterns) | (branch result types)`, using type difference ([§2](./02-types-and-modules.md#labelled-values-constructors-tuples-unions-intersections-and-differences)). With a generic subject the difference stays symbolic: `f x := x with None => 0` has type `'T -> ('T \ None) | Int`.
   - Note: if a handler returns `()` (e.g., logging only), `()` is part of the result union unless the branch diverges (`Void`) or returns a replacement value.

### Conditionals (`if`) and Pattern Testing (`is`)

```text
if flag then "yes" else "no"
if verbose then println "done"             // Status IoError: omitted `else` is ()
```

`if` accepts only `Bool` (`True | False`)—never arbitrary truthiness and never statuses. `else` may be omitted when the `then` branch is a statement (`()` or `Status E`); the missing branch is `()`. Because `Status E` is `() | Err E`, `if verbose then println "done"` has exact type `Status IoError`.

#### Pattern and Type Testing (`expr is target`)

Use `if … is …` for **one** test whose binding the `then` branch uses, as Rust uses `if let`. Several alternatives belong in a `case`: a chain of `if x is A … else if x is B …` is a `case` written the long way.

`expr is target` tests at runtime whether `expr` matches a pattern or belongs to a runtime-testable type (precedence level 7, alongside `==`, non-chaining; union/or-pattern `|` binds inside `target` until `and`, `or`, `then`, or `)`):

```text
// Type-narrowing shorthand (`x is Int` acts as `x is (x: Int)`):
x: Nullable Int = lookup k
if x is Int then println "got $(x + 1)"    // x: Int; whole `if` has type Status IoError

// Negated branch narrows via type difference (Type(x) \ Int = None):
label := if x is Int then "$(x)" else "none"

// Pattern binding chained with `and`:
if lookup k is Some user and user.active then
    greet user

// Contextual constructor pattern:
if shape is Circle r then println "radius $(r)"

// Binder-free `is` is a plain Bool expression usable anywhere:
has_int := values |> any (\v => v is Int)
ints := values |> filter_map (\v => if v is Int then Some v else None)
```

- **Types and patterns are unambiguous:** `PascalCase` names are never binders, tuple types use `*` while tuple patterns use `,`, and signatures use `:` while module patterns use `;`/`=`. Nullary constructors (`None`) and atoms (`$timeout`) denote the same value set as a pattern or a singleton type.
- **Runtime-testable subset only:** the same restriction as [Runtime Type Tests](#runtime-type-tests).
- **Static checks:** if `expr`'s static type is already a subtype of `target` (or `target` is an irrefutable pattern like `x is a`), the compiler reports `$irrefutablePattern`. If `expr` and `target` are disjoint, the compiler reports `$unreachableBranch`. If the test would have to scan a recursive type, it reports `$deepTypeTest` ([Runtime Type Tests](#runtime-type-tests)).
- **Expression vs. `if` condition:**
  - **Without new binders** (`x is Int`, `opt is Some _`, `res is Err $timeout`): an ordinary `Bool` expression usable anywhere.
  - **With binders** (`opt is Some v`, `shape is Circle r`, `x is (n: Int)`): allowed only in the positive condition of `if` (alone or chained with `and`, never under `or` or `not`). Bindings are in scope to the right of `and` and throughout `then`.
- **The `x is T` narrowing shorthand:**
  - Applies when the left-hand side is a **plain local identifier `x`** (not `f ()` or `m.field`) and the right-hand side is a **type with no explicit binders**.
  - Inside `then` (and to the right of `and`), `x` narrows to `Type(x) & T` without triggering the `shadowing` lint.
  - Because bindings are immutable, a single-test `if x is T then … else …` also narrows `x` in `else` to `Type(x) \ T` (and `if not (x is T) then …` narrows `then` to `Type(x) \ T`). Compound `and` conditions narrow `then` only, since `else` could have failed a later clause.
  - Arbitrary expressions (`if lookup k is Int`) are valid boolean tests without introducing a binding; write `lookup k is (n: Int)` to bind one.
- **Narrowing lists:** use `filter_map` with `is` or a multi-clause lambda (`values |> filter_map (\ | (v: Int) => Some v | _ => None)`) to turn `List (Int | String)` into `List Int`.

---

## Standard Error & Absence Types

```text
Option T     ::= Some T | None             // tagged absence (safe when T may contain None)
Nullable T   ::  T | None                  // untagged absence (default)

Ok (value: 'T)
Err (error: 'E)

Fallible T E ::  T | Err E                 // preferred default for value-producing fallible ops
Status E     ::  Fallible () E             // () | Err E — effect-only operations reporting failure
Result T E   ::  Ok T | Err E              // tagged alternative for unconstrained generic composition
```

- **One success and one failure per type:** `Ok` and `Err` are unary-only constructors (never overloaded with a nullary arity), so `Ok` and `Err` are always first-class functions (`[1, 2] |> map Ok`).
- **The error set is `Err Any`:** every failure across `Fallible`, `Status`, and `Result` uses `Err`, so one generic `map_err` works on all of them:
  ```text
  map_err (x: 'T | Err 'E) (f: 'E -> 'F) -> 'T | Err 'F =
      x with Err e => Err (f e)
  ```
- **Error payloads come in three sizes:** an atom for a simple error (`Err $timeout`), a constructor for a structured error (`Err (NotFound path)`), and `Err ()` when there is nothing to say (`Status ()`, carrying zero runtime payload bits).
- **`Status E` is an alias for `Fallible () E`:** making `()` the sole success of `Status` reduces the error taxonomy to two shapes (untagged `Fallible` and tagged `Result`) and lets `if cond then action` widen directly to `Status E`.

### `Fallible` Disjointness (`NonError`)

Because success in `Fallible T E` is untagged, `T <: Fallible T E` and error unions widen naturally:

```text
Fallible Int FileError <: Fallible Int (FileError | ParseError)
```

To prevent a value from representing both success and failure simultaneously, `Fallible T E` enforces an automatic well-formedness constraint: **`NonError T`** (`T & Err Any = Void`).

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
| `foo;` | **Loose statement:** if `foo`'s value is in `Err Any`, exits the enclosing block with it; otherwise discards the value. |
| `expr ?` | **Block propagate:** unwraps success; on failure, exits the enclosing block with the failure. |
| `expr ?!` | **Function propagate:** unwraps success; on failure, exits the innermost enclosing function (lambdas included), skipping inner blocks. |
| `expr !!` | **Panic unwrap:** unwraps success; panics (`Void`) on failure. Requires `Panics`. The message comes from the error's `Error` implementation, if there is one ([below](#error-formatting-and-main)). |
| `expr ?? fallback` | **Fallback unwrap:** returns the unwrapped success, or lazily evaluates `fallback` on failure. |

What counts as success and failure for `?`, `?!`, `!!`, and `??` is defined by the [`Try` signature](#the-try-signature).

### Propagation Follows the Static Type

Whether a loose statement can propagate is decided by its **static type**: only statements whose type overlaps `Err Any` can exit the block. A statement of generic type `'T` never propagates, even if `'T` is later instantiated with an error type, so generic code behaves the same at every instantiation. Code that wants to propagate generic failures says so in its type (`Fallible 'A 'E`) or uses `?`.

Discarding a value with a loose statement is flagged by the `unused_value` lint when the value's non-error part is anything other than `()`. Write `_ := expr;` to discard on purpose.

### The `Try` Signature

```text
Continue (value: 'V)
Break (failure: 'F)

Try T :: Pure {
    Value: Type                            // what a successful value unwraps to
    Failure: Type                          // what propagates on failure
    split: T -> Continue Value | Break Failure
}
```

The postfix operators and `??` use the `Try` implementation of their operand's type. For the standard types the compiler chooses it by the **shape** of the static type. The first row that fits wins:

| Shape of the operand's type | Unwraps to (`Value`) | Propagates (`Failure`) |
|---|---|---|
| only `Ok` and `Err` (`Result T E`) | `T` (strips `Ok`) | `Err E` |
| has an `Err` (`Fallible T E`, `Status E`) | the rest, unchanged | `Err E` |
| only `Some` and `None` (`Option T`) | `T` (strips `Some`) | `None` |
| has a `None` (`Nullable T`) | the rest, unchanged | `None` |

- **Names don't matter.** An inferred `Int | None` behaves like `Nullable Int`, and `Fallible (Option T) E` fails only with `Err`: its `None` is a result. `Nullable (Option T)` is the same type as `Option T`, so it behaves like one.
- **Generic operands** (`'T`) fail only with `Err`, at every instantiation.
- **The shape must be known where the operator is written.** When a recursive function's result turns out to have another shape than the one inferred so far, the compiler reports `$unclearFailure`. Annotate the function.
- **Useless operators:** using one on a type that can't fail is flagged by the `useless_try` lint.
- **Libraries** can implement `Try` for the sums they declare (`Validation T E ::= Valid T | Invalid E`). Constructors are disjoint, so such an instance never overlaps with the rows above.
- **Loose statements don't use `Try`:** they react only to `Err Any`, so `None` never propagates by accident.

```text
port: Nullable Int = None
port ?? 80                        // 80: the type has a `None`, and no `Err`

find: String -> Fallible (Option User) IoError
find "ana" ?                      // an Option User: only the `Err` fails, `None` is a result
find "ana" ? ?                    // a User: the second `?` unwraps the Option

or_zero x := x ?? 0               // x : 'T, so only `Err` is replaced
or_zero None                      // None
or_zero (Err $offline)            // 0

none_or_zero x := x with None => 0    // name `None` to handle it in generic code
none_or_zero None                 // 0
```

### Spacing & Precedence

Postfix `?`, `?!`, and `!!` bind looser than pipes and every arithmetic and comparison operator, and tighter than `??`, `with`, and definitions ([§1](./01-syntax-and-basics.md#operator-precedence)). A postfix operator therefore applies to everything on its left up to the nearest looser operator. The idiomatic style places a space before it:

```text
read: String -> Fallible String FileError
parse: String -> Fallible Int ParseError

load path := (
    contents := read path ?;               // (read path) ?
    parse contents ?                       // (parse contents) ?
)
// Type: String -> Fallible Int (FileError | ParseError)

n := input |> trim |> parse ?;             // (input |> trim |> parse) ?
total := price + (parse s ?);              // parenthesize to unwrap one operand

// Loose propagation for Status-returning statements:
save config := (
    write_config config;                   // propagates Err FileError if it fails
    println "Saved"                        // Status IoError; () is the success value
)
// Inferred: .{W: Writes $out} -> Config -> Status (FileError | IoError)
```

### Block-Scoped `?` vs. Function-Scoped `?!`

- **Use `?`** when you want errors to stay contained inside a block—especially for scoped recovery with `with`:
  ```text
  config := (
      path := parse_body request_body ?;
      contents := read_from path ?;
      parse_config contents
  ) with
      | Err $fileNotFound => default_config
      | Err $wrongFormat => (
          _ := eprintln "bad config format";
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
- **A top-level value has nothing to exit:** `?` outside any block and `?!` outside any function are errors there (`$nothingToExit`). In `top := load path ?`, write `!!`, `?? default`, or a block.
- Inside a **loose** `if` or `for` statement, `?` exits the branch or body block, and loose propagation then carries the resulting error out of the outer block too.

### Unconditional Propagation & Reachability

If a loose statement or `?` operand is statically known to always be in `Err Any`, it has type `Void` (it never falls through), so subsequent expressions in that block are unreachable:

```text
user := case S.get from ? of
    | Some u => u
    | None => Err $userNotFound ?          // exits block -> type Void; `user` has type `User`
```

---

## Error Formatting and `main`

Error messages are formatted via an ordinary implicit signature:

```text
Error E :: Pure {
    error: E -> String
}

MyError ::= Foo | Bar Int | Baz String Bool

implicit Error MyError = {
    error Foo = "foo error"
    error (Bar x) = "bar error $(x)"
    error (Baz s b) =
        if b then "baz error with $(s)"
        else "baz error without $(s)"
}
```

An `Error E` implementation formats payloads only—it never causes a bare `Foo` to act as an error without `Err`.

`main`, `@test`, and `!!` use it for the errors that end them. They never require it: without an implementation, or for an error of a generic type, they show the value's default rendering, and nothing is forwarded to callers. Two implementations that both fit are still an ambiguity error.

### Errors From Several Sources

Errors widen into unions (`FileError | ParseError`). When every member of a union has an `Error` implementation and their values don't overlap, the union has one too, which dispatches on the value at runtime ([§3](./03-implicits.md#derivation)). A single constructor or module gets none, because a person should write the message. Because constructors are disjoint by declaration identity, unions of constructor error types across libraries never collide. If two members can produce the same value, there is none, and you write the union's implementation yourself.

Where an implementation is optional (`main`, `@test`, `!!`), one member without it doesn't take the messages of the others away: each member uses its own, and the ones without show their default rendering. Code that asks for an `Error (A | B)` still needs one for every member.

### Program Entry Point

```text
main () := (
    initialize;
    run_application
)
```

`main` is resolved against the real root scope (`Interacts`, [§3](./03-implicits.md#the-root-scope-interacts)). Because top-level value bindings cannot have effects, `main` is always a unit-argument function (`main ()`).

Its result may be any subtype of `() | True | False | Err Any`:

| Result | Exit |
|---|---|
| `()`, `True` | Success (exit code 0). |
| `False` | Failure (exit code 1), no message. |
| `Err ()` | Failure (exit code 1) with a generic `error` message. |
| `Err e` | Failure (exit code 1). The message comes from `e`'s `Error` implementation; without one, the default rendering of the value is shown (`error: Foo` or `error: $fooBar`). |

Tests marked `@test` ([§1](./01-syntax-and-basics.md#built-in-attributes)) follow the same result protocol and are always resolved against a **fake** root scope so they never touch the real machine.
