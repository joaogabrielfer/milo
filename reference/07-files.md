# 7. Programs of Several Files

Every `.milo` file is a module. `import` gives that module as a value, `use` brings names from a module into scope, and `module` says what a file is when it's more than its own definitions.

In this chapter, a block that starts with a file name is that file. The other blocks are programs that import it.

## Importing a File

```milo
// geometry.milo
Shape ::= Circle Float | Square Float

Point :: { x: Float; y: Float }

pi := 3.0

area (s: Shape) := case s of
    | Circle r => pi * r * r
    | Square a => a * a

origin: Point = { x = 0.0; y = 0.0 }

@private
half x := x / 2.0
```

`import` is an expression, so a definition can give the module any name:

```milo
geo := import "./geometry.milo"

@expect = 12.0
round := geo.area (geo.Circle 2.0)

is_round (s: geo.Shape) := case s of
    | geo.Circle _ => True
    | geo.Square _ => False

@expect = False
square_is_round := is_round (geo.Square 1.0)

@expect_error = $missingField
private := geo.half 2.0
```

- **Paths start at the file that has the `import`,** and begin with `./` or `../`. Anything else is `$invalidImportPath`. A path has the file's ending, and a file that isn't there is `$fileNotFound`.
- **A file is loaded once,** however many files import it. So `geo.Shape` is the same type for all of them.
- **What isn't `@private` can be used from outside,** without a list of exports.
- **A file sees only its own definitions,** what it imports, and the prelude. A name in one file can't break another.

A module is a value like any other, also when it's a file. It can be passed to a function that takes a module with some of its fields:

```milo
use "./geometry.milo" as geo

area_of_unit (m: { pi: Float }) := m.pi

@expect = 3.0
from_a_file := area_of_unit geo

@expect = 3.14
from_a_literal := area_of_unit { pi = 3.14 }
```

## Bringing Names into Scope: `use`

`use` is a definition whose names come from a module. They are private to the place where the `use` is, so a file that imports this one doesn't see them.

| Form | What it defines |
|---|---|
| `use "./geometry.milo"` | `geometry` |
| `use "./geometry.milo" as geo` | `geo` |
| `use "./geometry.milo" { area, Circle as Round }` | `area` and `Round` |
| `use "./geometry.milo" { self, area }` | `geometry` and `area` |
| `use "./geometry.milo".*` | everything in it that isn't private |
| `use "./geometry.milo".* except { pi }` | the same without `pi` |

The same forms work for a module that is already in scope: `use shapes.round { area }`.

```milo
use "./geometry.milo" { self, Shape, Circle, area as size }

@expect = 3.0
one := size (Circle 1.0)

twice (s: Shape) := 2.0 * size s

@expect = 2.0
two := twice (geometry.Square 1.0)
```

A type and its constructors are separate names: `use "./geometry.milo" { Shape }` doesn't bring in `Circle`.

`use` also works in a block and in a module literal. In a block it counts from there on, like a definition:

```milo
use "./geometry.milo"

unit_area () := (
    use geometry { area, Circle };
    area (Circle 1.0)
)

@expect = 3.0
unit := unit_area ()

doubled := {
    use geometry.*
    area2 s := 2.0 * area s
}

@expect = 2.0
two := doubled.area2 (geometry.Square 1.0)

@expect_error = $missingField
not_exported := doubled.area
```

It can take a module apart that is a parameter, with its types:

```milo
Component :: { State: Type; start: State; step: State -> State; count: State -> Int }

run (c: Component) := (
    use c { State, start, step, count };
    twice (s: State) := s |> step |> step;
    count (twice start)
)

@expect = 2
counted := run { State :: Int; start = 0; step n = n + 1; count n = n }
```

### Names That Clash

- **Two definitions with one name are an error,** also if one of them is a `use`: `$duplicateDefinition`. `as` gives one of them another name.
- **A name from `.*` gives way** to one that you wrote yourself, in a definition or in a pick list. So a file that starts to export another name doesn't break the files that use it with `.*`.
- **A name that two `.*` bring in is ambiguous,** which is reported where the name is used: `$ambiguousName`. Both files can be used together as long as nobody needs that name.

```milo
// metric.milo
unit := "m"
factor := 1.0
name := "metric"
```

```milo
// imperial.milo
unit := "ft"
factor := 3.28
```

```milo
use "./metric.milo".*
use "./imperial.milo".* except { factor }

// This file's own `name` is meant, not the one from `metric`.
name := "mine"

@expect = "mine 1.0"
own_name_and_factor := "$(name) $(factor)"

@expect_error = $ambiguousName
which := unit
```

### `.*` Needs Names That Are Written Down

`use m.*` works for a file, a module literal, or a value with a signature. For anything else, nothing in the text says which names there are, and a typo would silently mean something else. That is `$unknownMembers`. An optional field may not be there, so `.*` leaves it out.

```milo
Named :: { name: String }

@expect = "Ana"
from_signature := (f (m: Named) := (use m { name }; name); f { name = "Ana" })

@expect_error = $unknownMembers
from_nowhere m := (use m.*; name)
```

## What a File Is: `module`

`module :> S = e` makes the members of `e` members of the file. `:>` hides what `S` doesn't say, as in [Sealing](./06-types-in-modules.md). It's how a file is an abstract type with its operations, without another module inside:

```milo
// two_lists.milo
// The second list is the back of the queue, last one first.
Queue T :: List T * List T

empty := ([], [])

push (front, back) x := (front, [x, ..back])

pop q := case q of
    | ([x, ..front], back) => Some (x, (front, back))
    | ([], []) => None
    | ([], back) => pop (reverse back [], [])

reverse xs done := case xs of
    | [] => done
    | [x, ..rest] => reverse rest [x, ..done]
```

```milo
// queue.milo
QueueSig :: {
    Queue: Type -> Type
    empty: Queue 'T
    push: (Queue 'T, 'T) -> Queue 'T
    pop: Queue 'T -> Option ('T * Queue 'T)
}

module :> QueueSig = import "./two_lists.milo"

// `Queue`, `empty`, `push` and `pop` are in scope here, as `QueueSig` shows them.
from_list xs := add empty xs

@private
add q xs := case xs of
    | [] => q
    | [x, ..rest] => add (push q x) rest
```

```milo
use "./queue.milo" { self, Queue }

first (q: Queue Int) := case queue.pop q of
    | Some (x, _) => x
    | None => 0

@expect = 1
one := first (queue.from_list [1, 2, 3])

@expect_error = $missingField
hidden := queue.reverse [1] []

@expect_error = $typeMismatch
sealed := case queue.empty of | (front, _) => front
```

- **The file's own definitions are added to it.** `from_list` is next to `push`. `:>` doesn't seal them, so a helper still needs `@private`.
- **`module: S = e` checks without hiding types,** and `module := e` needs no signature if `e` is a file or a module literal.
- **A file has at most one `module`,** and it can't define a name that `module` already has (`$duplicateDefinition`).
- **`module` isn't a value.** `x := module` is `$unboundName`.

## When Files Run

The values of a file are computed once, before those of the files that import it, in the order of the imports. `main ()` runs last, and only that of the file that `milo run` was given. In the same way, `milo test` checks only the bindings of the files it was given, and not the ones they import.

**Files can't import each other in a circle.** That is `$cyclicImport`, and the message lists the files on the way. Move what both need to a file that imports neither.

## Surprising Cases

### A Plain `use` Needs a File Name That Can Be a Name

`use "./my-file.milo"` would define `my-file`, which isn't a name in Milo. The error, `$invalidModuleName`, suggests `use "./my-file.milo" as my_file`. A pick list without `self` is fine as it is.

### Two Files Can Have One Name

`a/util.milo` and `b/util.milo` are different files with different types. Messages use the names that your file gives them:

```milo
// metric/length.milo
Length ::= Meters Float
```

```milo
// imperial/length.milo
Length ::= Feet Float
```

```milo
use "./metric/length.milo" as metric
use "./imperial/length.milo" as imperial

in_meters (l: metric.Length) := case l of
    | metric.Meters m => m

@expect = 2.0
two := in_meters (metric.Meters 2.0)

// "expected `metric.Length`, found `imperial.Feet Float`"
@expect_error = $typeMismatch
mixed := in_meters (imperial.Feet 2.0)
```

### A Definition Can Hide the Prelude in One File Only

A file can define its own `show` or `Option`. The files it imports still mean the prelude's:

```milo
// labels.milo
label x := "<$(show x)>"
```

```milo
use "./labels.milo"

show x := "something"

@expect = "something"
mine := show 1

@expect = "<1>"
theirs := labels.label 1
```

It works the same for types and constructors, also without imports:

```milo
Range :: { start: Int; count: Int }

r: Range = { start = 5; count = 2 }

@expect = 5
mine := r.start

// `1..=3` is still the prelude's.
@expect = 3
theirs := (1..=3).last
```

**Repeating what the prelude says doesn't hide it.** `Option T ::= Some T | None` is the `Option` that every file has. With anything different in it, it is a new type:

```milo
Option T ::= Some T | None
Ordering ::= Lower | Same | Higher

first (xs: List 'T) -> Option 'T = case xs of
    | [x, .._] => Some x
    | [] => None

next (xs: List Int) -> Option Int = (
    x := first xs ?;        // so `?` works on it
    Some (x + 1)
)

@expect = Some 2
found := next [1]

@expect_error = $typeMismatch
other: Ordering = Less
```

## Not Yet Implemented

- **Implicits.** `use` will also activate the implicits of a module (M5). They work [within one file](./08-implicits.md). Until then `use implicit m` and `except implicit` are accepted, and make no difference.
- **`std`.** The standard library needs implicits, so `use std.list` is `$unboundName`.
