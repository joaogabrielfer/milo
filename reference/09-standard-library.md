# 9. The Standard Library

`std` is a name that every file has. Its modules are Milo files that the compiler has inside it, in [`std/`](../std/README.md).

```milo

use std.list

@expect = "3, 5"
odd := [2, 3, 4, 5] |> list.filter (\n => n % 2 == 1) |> list.map show |> list.join ", "

// The full path works without a `use`.
@expect = Some 3
first_odd := std.list.find [2, 3, 4, 5] (\n => n % 2 == 1)
```

- **Any form of `use` works:** `use std.list`, `use std.list { sort, reverse }`, `use std { list, string }`, `use std.*`.
- **`std` itself isn't a value.** `x := std` is `$stdAsValue`. Its modules are values, as files are.
- **A file can have a `std` of its own,** which hides this one.
- **A program only gets what it uses.** A module that it doesn't name isn't read, and a function that it doesn't reach isn't checked or compiled.
- **The prelude is apart from it.** What every file has without a `use` is in [chapter 8](./08-implicits.md#the-prelude).

Every function takes the value that it works on first, so pipelines read from left to right. One that may find nothing gives an `Option`, since an item can be `None` itself.

## Modules

| Module | What it has |
|---|---|
| `std.list` | `fold`, `length`, `is_empty`, `sum`, `join`, `all`, `any`, `contains`, `count` · `first`, `last`, `at`, `find`, `find_map`, `min`, `max` · `map`, `filter`, `filter_map`, `flat_map`, `flatten`, `partition`, `zip`, `enumerate` · `reverse`, `take`, `drop`, `split_at`, `take_while`, `drop_while`, `repeat` · `sort`, `sort_by`, `sort_with`, `dedupe`, `dedupe_by` |
| `std.string` | `length`, `is_empty`, `chars`, `lines`, `split`, `split_once`, `take`, `drop`, `split_at`, `replace`, `contains`, `starts_with`, `ends_with`, `without_start`, `without_end`, `trim`, `to_lower`, `to_upper`, `repeat` |
| `std.int` | `add`, `sub`, `mul`, `min`, `max`, `clamp`, `abs`, `parse`, `to_string` |
| `std.float` | `from_int`, `to_int`, `parse`, `to_string`, `floor`, `ceil`, `round`, `sqrt`, `min`, `max`, `abs` |
| `std.option` | `is_some`, `is_none`, `and_then`, `or_else`, `filter`, `ok_or`, `to_list` |
| `std.range` | `length`, `is_empty`, `contains`, `reverse`, `step`, `to_list` |
| `std.sequence` | `fold`, `length`, `to_list`, `equal`, for anything with a `Sequence` · `unsnoc` and `Snoc`, for the end of a list |
| `std.queue` | `Queue`, `empty`, `push`, `uncons`, and `banker`, another implementation |

The comments in each file say what its functions do. [`tests/programs/std.milo`](../tests/programs/std.milo) has examples of all of them.

## Lists

```milo

use std { list, string }

@expect = ["fig", "kiwi", "apple"]
by_length := list.sort_by ["apple", "fig", "kiwi"] string.length

@expect = [(0, "a"), (1, "b")]
numbered := list.enumerate ["a", "b"]

@expect = ([1, 2], [3, 4])
halves := list.split_at [1, 2, 3, 4] 2

@expect = 10
total := list.sum [1, 2, 3, 4] 0
```

- **Sorting keeps the order of equal items.** `sort` needs an `Ord` for the items, `sort_by` one for the key, and `sort_with` takes the comparison.
- **Lists can have any length.** None of the functions waits on one call for each item.
- **`sum` takes what an empty list gives,** since nothing says which zero that is.

`map` of `std.list` is for lists, and hides the prelude's in a file that picks it by name. That one works for any type with a `Functor`.

## Text

```milo

use std.string

@expect = Some ("host", "localhost:80")
setting := string.split_once "host=localhost:80" "="

@expect = (5, "hé", "llo")
pieces := (string.length "héllo", string.take "héllo" 2, string.drop "héllo" 2)

@expect = "a-b"
clean := "  a b " |> string.trim |> string.replace " " "-"
```

**A character is what a reader sees as one.** An emoji or an accented letter counts once, as in a `for` over the text. Finding where the characters are takes time, so `length`, `take` and `drop` walk the text.

## Numbers

```milo

@expect = (Some 42, None, Some 1.5)
parsed := (std.int.parse "42", std.int.parse "42px", std.float.parse "1.5")

@expect = (2.5, Some 2)
converted := (std.float.from_int 5 / 2.0, std.float.to_int 2.5)
```

`parse` takes all of the text or gives `None`. Spaces around the number aren't part of it, so `string.trim` comes first if there may be some.

## Queues

A `Queue` is abstract: only its module knows what is in it. `use std.queue` activates its `Sequence`, so `for` and `std.sequence` work on one.

```milo

use std.queue { Queue, empty, push }
use std.sequence

waiting: Queue String = empty |> push "ana" |> push "bia"

@expect = ["ana", "bia"]
in_order := sequence.to_list waiting

@expect_error = $typeMismatch
not_a_queue: Queue Int = [1]
```

## Surprising Cases

**A hole belongs to the operator next to it.** `_ % 2 == 1` compares the function `_ % 2` with a number. Write the lambda.

```milo

@expect_error = $typeMismatch
odd := [1, 2, 3] |> std.list.filter (_ % 2 == 1)

@expect = [2, 3]
one_operator := [1, 2, 3] |> std.list.filter (_ > 1)
```

**A signature after `.{…}` can use the types of the ones before it.** `equal` compares sequences of two types that have the same items.

```milo

@expect = True
same := std.sequence.equal (1..=3) [1, 2, 3]

@expect_type = .{A: Sequence 'S; B: Sequence 'T & { Item :: A.Item }} -> ('S, 'T) -> List A.Item
firsts .{A: Sequence 'S; B: Sequence 'T & { Item :: A.Item }} (a: 'S) (b: 'T) -> List A.Item =
    case (A.uncons a, B.uncons b) of
        | (Cons x _, Cons y _) => [x, y]
        | _ => []

@expect = ["a", "b"]
both := firsts "ab" ["b", "c"]
```

## Not Yet Implemented

- **The other modules:** `std.io`, `std.fs`, `std.log`, `std.clock`, `std.random`, `std.atom`, `std.math`, and the drafts `std.html`, `std.css`, `std.inspect`, `std.milo`, `std.trace` and `std.web`. Naming one is `$missingField`, with a note that it is planned.
- **Constants such as `std.int.MAX`.** `MAX :: 1024` can't be used as a value or in a pattern yet.
- **`@builtin` outside of `std`.** A declaration without a value is `$missingDefinition`.
