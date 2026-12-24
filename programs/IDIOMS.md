# Idiomatic Milo

What the first versions of these programs did, and how they should be written. The compiler accepts all of the left column: the operators and the types were right. What was wrong is the style, which came from C, Rust and OCaml. The rules are from [`docs/`](../docs); the last section is about costs that we measured.

## Names and types

- **Small closed sets are constructors, not numbers.** A chess piece is `Knight`, not `2`. The checker then says which case is missing. Numbers are right only where the program computes with them (a packed table entry), and then one module makes and reads them.
- **No prefixes on constructors.** `JNull`, `QField` and `PEq` repeat what the module says already. Write `Null` and `Field` in `json.milo`, and `json.Null` where another file could mean something else.
- **A record with more than two parts is a module type.** `Table :: { bits: Int; mask: Int; entries: Array Int }`, not `HuffTable Int Int (Array Int)`: fields have names, and `{ ..t; mask = m }` changes one.
- **Whole words.** `file_distance`, not `cd` or `center_file_dist`. A short name is fine for a few lines (`x`, `xs`, `n`).

## Functions

- **Clauses, not `case` on a parameter.**

  ```milo
  lookup: (List (String * Int), String) -> Option Int
  lookup [] _ = None
  lookup [(key, value), ..rest] name = if key == name then Some value else lookup rest name
  ```

- **Take a parameter apart where it is named:** `size (Array n _ _) := n` and `area { width; height } := width * height`, not `case a of | Array n _ _ => n`.
- **A pipeline reads in order.** `orders |> list.filter is_open |> list.map total |> list.sum`, not `list.sum (list.map (list.filter orders is_open) total)`. Functions take their data first for this.
- **Holes for small functions:** `list.map (_ * 2)`, `list.any (_ == c)`, `Rect 1.0 _`. A lambda when a name says something.
- **`map`, `filter`, `fold`, `any` before a loop.** A recursive `go` is for what none of them does, or for a loop that is hot and was measured.
- **Annotate the functions that a file exports,** and the ones that are recursive over a tree. Leave out the types of small private ones.
- **`@private`** for what other files don't need.

## Conditions

- **`case` over a chain of `==`:** `case code of | 10 => "\n" | 9 => "\t" | 48..=57 => … | _ => "?"`. Ranges are patterns.
- **`is` for one test:** `if xs is [] then …`, not a `case` with two branches of which one is `_`.
- **No `else if` ladder that returns `True` and `False`:** `and` and `or` do that.
- **Parentheses around a `case` inside a `case`,** because it takes all the branches that follow. Often the inner one can be a pattern of the outer one: `| [92, 110, ..rest] =>`.

## Failures

- **`?` for "or fail",** `with` to handle some failures, `??` for a default. Not a `case` with `| Err e => Err e`.
- **`Option T` or `Fallible T E` as a result,** never `-1`.
- **A constructor for an error that carries something,** an atom for one that doesn't (`Err $unexpectedEnd`).

## Layout

- **Doc comments (`///`) say what a function is for.** No lines like `// --- Section ---` around two functions.
- **One statement per line in a block,** and no block around one expression.
- **Lines up to about 110 characters.**

## What it costs today

- **Updates in place need the old value to be gone.** `go (array.set a i x) …` is in place. Keeping `a` in a tuple or a closure copies the path to `i`.
- **`f` as an argument is a call through a closure.** `list.fold` with a lambda takes about 1.7 times as long as the same loop by hand. In a hot loop that is a reason for `go`, with a comment.
- **Annotate a function that updates a record it is given.** `{ ..position; side = … }` needs to know what `position` holds, or the checker says `$unknownSpread`. This goes for small private functions too.
- **A big `case` can read better than clauses,** when the other parameters stay the same in every clause, as in `compile expression scope`.
- **Members of a module literal see each other.** In `{ cursor := next cursor; byte := get window cursor }`, the second `cursor` is the new one, not the parameter. Compute such values before the literal, or give them other names.
- **Take a record with a big array apart before a hot loop.** `{ ..output; window = array.set output.window … }` keeps the old record alive, so the array is copied. Pass the array as a parameter of its own.
- **Unannotated functions that call each other over a tree take the checker very long.** Annotate them.
