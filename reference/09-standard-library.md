# 9. The Standard Library

`std` is a name that every file has. Its modules are Milo files that the compiler has inside it, in [`std/`](../std/README.md).

```milo

use std.list

@expect = "3, 5"
odd := [2, 3, 4, 5] |> list.filter (_ % 2 == 1) |> list.map show |> list.join ", "

// The full path works without a `use`.
@expect = Some 3
first_odd := std.list.find [2, 3, 4, 5] (_ % 2 == 1)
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
| `std.int` | `add`, `sub`, `mul`, `min`, `max`, `clamp`, `abs`, `parse`, `to_string`, and the constants `MIN` and `MAX` |
| `std.float` | `from_int`, `to_int`, `parse`, `to_string`, `floor`, `ceil`, `round`, `sqrt`, `min`, `max`, `abs` |
| `std.math` | Constants `PI`, `TAU`, `E` · `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`, `ln`, `log2`, `log10`, `pow`, `hypot` · `gcd`, `lcm`, `pow_int` |
| `std.option` | `is_some`, `is_none`, `and_then`, `or_else`, `filter`, `ok_or`, `to_list` |
| `std.range` | `length`, `is_empty`, `contains`, `reverse`, `step`, `to_list` |
| `std.sequence` | `fold`, `length`, `to_list`, `equal`, for anything with a `Sequence` · `unsnoc` and `Snoc`, for the end of a list |
| `std.atom` | `name`, the text of an atom without its `$` |
| `std.html` | `Html`, `Attrs`, `Content` · `element` and one function for each common tag, `stylesheet`, `document` · `render`, `escape`, `styles_of` |
| `std.css` | `Style` and its constructors · `sheet`, `class_name`, `normalize`, `utilities` |
| `std.log` | `debug`, `info`, `warn`, `error`, `log` · `at_least`, `within`, `silent` · `Level`, `severity` |
| `std.clock` | `now`, `fixed` |
| `std.io` | `discard`, `tee`, `err_to_out`, `args_from` |
| `std.random` | `Random` · `int_in`, `system_random`, `one_of`, `shuffle` |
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

## Math

`std.math` has the rest of the `Float` functions and three on `Int`. Angles are in radians. A result that doesn't exist is NaN, as for `sqrt` of a negative number, and nothing panics.

```milo

use std.math

@expect = (0.0, 1.0, 1024.0)
values := (math.sin 0.0, math.cos 0.0, math.pow 2.0 10.0)

@expect = (6, 12, 4611686018427387904)
whole := (math.gcd 48 18, math.lcm 4 6, math.pow_int 2 62)
```

- **`gcd` and `lcm`** never give a negative number, and `gcd 0 0` is `0`. The smallest `Int` stops the program, since its absolute value doesn't fit.
- **`pow_int`** stops on a negative exponent, since a whole number can't have a fraction, and on a result that doesn't fit; `2^63` is one past the last.
- **`hypot`** doesn't overflow for big sides, as `3.0e300` and `4.0e300` show.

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

## Pages

`std.html` makes pages as values, and `render` gives their text. Each function takes the attributes, then what is inside: text, an element, or a list of both. `std.css` has styles as values too, with the class names of Tailwind:

```milo
use std.html.*
use std.css.*

card := [Pad 4, Rounded $md]

@expect = "<p class=\"note rounded-md p-2\">1 &lt; 2, <a href=\"/why\">see why</a></p>"
note := render (p { class = $note; css = card <> [Pad 2] } ["1 < 2, ", a { href = "/why" } "see why"])

@expect = ".hover\\:bg-blue-600:hover { background-color: var(--color-blue-600) }"
rules := sheet [On $hover [Bg $blue 600]]
```

- **Text is escaped.** `Raw` puts text in a page as it is, so only give it markup that you trust.
- **The last style wins.** `Pad 2` replaces the `Pad 4` of `card`, since both set `padding`.
- **`document`** makes a whole page. It collects the styles that its body uses in one `<style>` element.

## Logging

`std.log` has messages for the people who run a program. Logging is an effect: a function that logs takes a `Logs`, and the ones that call it forward that. At the root, each message is a line on `$err` with the time in UTC, so what the program prints stays apart:

```milo
use std.log { info, warn, at_least, within, silent }

@expect_type = .{L: Logs} -> Int -> Int
work (n: Int) := (
    info "start";
    warn.{within "item $(n)"} "too large";
    n * 2
)

main () := (
    small := work 1;
    large := (implicit at_least $warn; work 2);
    println (small + large)
)

@expect = 6
in_a_value := (implicit silent; work 3)
```

This program prints `6`, and writes something like this on `$err`:

```text
2026-12-26T19:42:55Z info start
2026-12-26T19:42:55Z warn item 1 › too large
2026-12-26T19:42:55Z warn item 2 › too large
```

- **`at_least`** leaves out what matters less than a level, and **`within`** puts a context before each message. Each changes the logger that is active, so two of them go in nested blocks. In one block they are `$ambiguousImplicit`.
- **`silent`** leaves out everything. With it, code that logs can be used where there are no effects, as in a value at the top of a file.
- **Logging never makes a program fail.** A message that can't be written is lost.
- **A logger of your own** is a module: `mine: Logs = { log level message = … }`. The usual one is made of a `Writes $err` and a `Clock`, so it uses yours if there are some.

## Time

`std.clock` reads the time through the prelude's `Clock`. At the root it is the real time; a test's clock stands still at 0, and `fixed` sets a time:

```milo
use std.clock { now, fixed }

@expect_type = .{C: Clock} -> () -> Int
time () := now ()

@expect = 1_700_000_000_000
at := (implicit fixed 1_700_000_000_000; time ())
```

- **`now`** gives milliseconds since the start of 1970 (UTC). A function that calls it takes a `Clock` and forwards it like any effect.
- **`fixed t`** always gives `t`.
- **`ticking`** waits for mutable state (`Cell`): it would move forward on each reading.

## Random numbers

`std.random` has random numbers through `Random`. At the root it is `system_random`, made from the prelude's `Entropy`; a fake `Entropy` makes the choices repeatable:

```milo
use std.random { Random, int_in, one_of, shuffle }

three: Entropy = { entropy () = 3 }
always_last: Random = { int_in range = range.last }

@expect = (4, Some 3)
picked := (
    (implicit three; int_in (1..=6)),
    (implicit always_last; one_of [1, 2, 3])
)

@test
shuffles () := (
    xs := [1, 2, 3, 4, 5];
    ys := shuffle xs;
    std.list.sort ys == xs and (
        case one_of xs of
            | Some _ => True
            | None => False
    )
)

main () := println (int_in (1..=6))
```

- **`int_in range`** gives a number with both ends included, so `0..<n` excludes `n`. An empty range stops the program with a message (`Panics`).
- **`system_random`** is the default, from `Entropy`. It works for every range without overflow, including `std.int.MIN..=std.int.MAX`, and every number in a range is possible. The numbers of ranges with more than about 2^50 of them aren't all equally likely.
- **`use std.random` is what brings the default in.** Without it, `std.random.int_in` in `main` is `$unresolvedImplicit`.
- **List `Random` in a function whose callers may choose it:** `pick .{R: Random} xs := …`. If it is inferred, it uses the default that is in scope, and asks for its `Entropy`.
- **`one_of`** gives an item, or `None` when the list is empty.
- **`shuffle`** gives the items in a random order, sorting them by a random key for each, so it isn't quadratic.
- **`seeded`** waits for mutable state (`Cell`): it would keep and advance a seed for repeatable runs.

## Input and output

The prelude has `print`, `println`, `eprintln`, `read_line` and `args`, and the writers that turn a `Terminal` into `$out` and `$err`. `std.io` has the handlers that replace or combine writers:

```milo
use std.io { discard, tee, err_to_out, args_from }

refuse: Writes $out = { Channel :: $out; write text = Err (Other "first:$(text)") }
also_refuse: Writes $out = { Channel :: $out; write text = Err (Other "second:$(text)") }
marked: Writes $out = { Channel :: $out; write text = Err (Other "out:$(text)") }

@expect = ()
quiet := (implicit discard; println "hidden")

@expect = Err (Other "first:a\n")
both := (implicit tee refuse also_refuse; println "a")

@expect = Err (Other "out:error\n")
redirected := (implicit marked; (implicit err_to_out; eprintln "error"))

@expect = ["in.txt", "out.txt"]
arguments := (implicit args_from ["in.txt", "out.txt"]; args ())
```

- **`discard`** throws away `$out`; `$err` still goes wherever it went.
- **`tee a b`** writes to `a`, then `b`. If `a` fails, it stops with the error and doesn't try `b`.
- **`err_to_out`** sends `$err` wherever `$out` goes. It isn't `@implicit`, so activate it on purpose with `implicit err_to_out`.
- **`args_from`** gives fixed command-line arguments.
- **`indented`, `section`, `recorder`, `captured` and `feed`** wait for mutable state (`Cell`): they keep state between calls.

## Not Yet Implemented

- **The other modules:** `std.fs`, and the drafts `std.inspect`, `std.milo`, `std.trace` and `std.web`. Naming one is `$missingField`, with a note that it is planned.
- **`@builtin` outside of `std`.** A declaration without a value is `$missingDefinition`.
