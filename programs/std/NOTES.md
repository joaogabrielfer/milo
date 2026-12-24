# Notes for the real `std/`

`programs/std` was written to be used now, by eight programs. `std/` was written to be right after M5, and nobody has run it. **Each has what the other lacks.** These are notes for a design round, and nothing in `std/` was changed.

## What each does better

| | `std/` (drafts) | `programs/std` (used) |
|---|---|---|
| Generality | `Sequence`: one `fold` for lists, ranges, text and queues | `fold` for lists, another for maps |
| Abstraction | `queue` is sealed, so its insides can change | Everything is open: a program can build an unbalanced `Map` |
| Tests | None | An `@expect` next to most functions |
| Loops | `to_list` and `unsnoc` aren't tail calls: a long list uses much stack | Everything that walks a list is a tail call |
| What programs needed | No list, map, array or text module | `array` and `map` in five programs of eight, `text` in all that read input |
| Speed | Not measured | Measured, and shaped by updates in place |

## What I would do

1. **Keep `Sequence` as the way in, with fast versions for `List`.** `list.fold` with a lambda costs 1.7 times a loop by hand today. Through a dictionary it will cost more, until calls to known functions are inlined across it. So `std.list` should have its own `map`, `filter` and `fold`, and `std.sequence` the general ones.
2. **Seal `Map`, `Set` and `Array`,** as `queue` does. `Map K V` needs an order. Pass it once, when the map is made (`Ord` in the module, `map.for ord`), so that two maps with different orders have different types. An implicit at every call lets somebody insert with one order and look up with another.
3. **`Array` is the module that matters most for speed.** Ours is a tree of four parts, written in Milo. With a million elements, a `get` or a `set` in a random order takes 1.2 µs. A builtin flat array, with the updates in place that the VM does already, would need one read or one write. `4-inflate`, `6-bzip2` and `7-sqlite` go through such a tree for all of their memory. It needs no new syntax.
4. **`Bytes` before anything clever about text.** Every program that reads input works on `List Int`, with a cell on the heap for each character. `Bytes` (flat, `get`, `slice` without a copy) and `String.to_bytes`/`from_bytes` would replace our `text.milo`.
5. **Bits are functions of `Int`:** `int.and`, `int.or`, `int.xor`, `int.shift_left`. They are builtins that can't be written well in Milo: ours take up to 16 steps for one `xor`. Wrapping arithmetic for 32 bits (`int.wrap32`) belongs here too.
6. **`int.to_float` and `float.to_int`.** There is no way to write them now. The programs count up digit by digit.
7. **One order for arguments, everywhere.** `html.milo` has both `join " " names` and `names |> join ""`. Data first, always: `join xs between`.
8. **Names:** `get` gives an `Option`, and `get_or` takes a default. Our `array.get` panics out of range, which is right for a hot loop and wrong as the default name. I would call that one `array.at`.
9. **`@expect` as the documentation of each function.** It is the cheapest test there is, and the website can show it.

## Questions for you

- Should `for` be able to give a value (`for x in xs with total := 0 => …`)? Half of the `go` functions in the programs are a loop with one accumulator, and `fold` with a lambda reads backwards when the body is long.
- Should `_ is Some _` make a function, as `_ == 3` does? Today it's `$misplacedHole`. The docs say "application or operator expression", and `is` could be either.
