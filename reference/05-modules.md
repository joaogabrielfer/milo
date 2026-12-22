# 5. Modules

A module is a value with named members. It plays the part of a record, an object, a namespace and a set of named arguments.

## Writing a Module

Members are defined like everything else, one per line or separated by `;`. Read one with `.`:

```milo
point := { x := 10; y := 20 }

circle := {
    radius := 2.0
    area () := 3.14 * radius * radius
    scaled n := { radius := radius * n }
}

@expect = 10
x := point.x

@expect = 12.56
area := circle.area ()

@expect = 6.0
bigger := (circle.scaled 3.0).radius

@expect = { y := 20; x := 10 }
same_point := point
```

- **There is no `self`.** Members call each other by name, as `area` does with `radius`.
- **Two modules are equal** if they have the same fields with equal values, in any order.
- **A module is immutable.** `scaled` makes a new one.

### Members See Each Other in Any Order

Functions can call each other, and values are computed after the ones they mention:

```milo
sizes := {
    total := double base
    double n := n * 2
    base := 21
}

@expect = 42
total := sizes.total

parity := {
    is_even n := if n == 0 then True else is_odd (n - 1)
    is_odd n := if n == 0 then False else is_even (n - 1)
}

@expect = True
even := parity.is_even 1000
```

A value that needs itself, directly or through other members, can never be computed. That is `$cyclicValue`, with the way around shown:

```milo
@expect_error = $cyclicValue
cycle := {
    a := b + 1
    b := a
}
```

A value member never sees itself, so inside `{ x := x + 1 }` the right side reads the outer `x`:

```milo
x := 1

@expect = 2
inner := { x := x + 1 }.x
```

### Puns

`=name` makes a member from the outer value with that name, and `=path.name` takes the last name of the path:

```milo
port := 8080
server := { host := "local"; port := 80 }

@expect = { port := 8080; host := "local" }
config := { =port; =server.host }
```

### Private Members

`@private` hides a member from everything outside the braces. The other members still see it:

```milo
counter := {
    @private
    clamp n := if n < 0 then 0 else n

    new n := clamp n
}

@expect = 0
start := counter.new (-5)

@expect_error = $missingField
hidden := counter.clamp 1
```

## Signatures

The type of a module lists its fields. It is called a **signature**, and it can have a name:

```milo
Point :: { x: Int; y: Int }

origin: Point = { x = 0; y = 0 }

@expect_type = Point -> Int
sum (p: Point) := p.x + p.y

@expect = 3
total := sum { x = 1; y = 2 }

@expect_error = $missingField
half: Point = { x = 1 }
```

**A signature is what a module has at least.** A module with more fields fits, because types are structural. Reading a field asks for just that field:

```milo
@expect_type = { name: 'A } -> 'A
name_of thing := thing.name

@expect = "ana"
person := name_of { name := "ana"; age := 30 }

@expect = "rex"
dog := name_of { name := "rex"; breed := "pug" }
```

### `=` or `:=` in a Module Literal

`=` checks a member against a type that was declared for it. `:=` infers a new one. In a module literal, the type comes from the signature right next to it:

| Written | Members use |
|---|---|
| `p := { x := 1 }` | `:=`, since nothing declares `x` |
| `p: Point = { x = 1; y = 2 }` | `=` for the fields of `Point`, `:=` for others |
| `f n -> Point = { x = n; y = n }` | the same |
| `f { x = 1; y = 2 }`, with `f (p: Point)` | the same |
| `[{ x := 1; y := 2 }]`, `{ at := { x := 1 } }` | `:=`: only the literal right after the `=` or in the call counts |

So a misspelled field is caught where it is written:

```milo
Options :: { port?: Int; host?: String }
connect (o: Options) := ()

@expect_error = $wrongDefinitionOperator
typo := connect { prot = 80 }

// `:=` says that the extra field is on purpose.
extra := connect { port = 80; note := "for later" }
```

### Generic Members

In a named signature, each member has its own type variables. `Mapper` has a `map` that works for every `'A` and `'B`, whoever holds the module:

```milo
Mapper :: { map: (List 'A, 'A -> 'B) -> List 'B }

lists: Mapper = {
    map xs f = case xs of
        | [] => []
        | [x, ..rest] => [f x, ..map rest f]
}

@expect = ([2, 3], ["1", "2"])
both := (lists.map [1, 2] (_ + 1), lists.map [1, 2] show)
```

A signature can take type parameters too: `Showable T :: { show: T -> String }`.

### Combining Signatures with `&`

`A & B` has the fields of both. A field in both has to be both types, and an impossible one is an error:

```milo
HasName :: { name: String }
HasAge :: { age: Int }
Person :: HasName & HasAge

@expect_type = Person -> String
greet (p: Person) := "$(p.name), $(p.age)"

@expect = "ana, 30"
hello := greet { name = "ana"; age = 30 }

@expect_error = $emptyIntersection
broken (x: { n: Int } & { n: String }) := x
```

## Copying with `..`

`{ ..p; x := 1 }` is a copy of `p` with another `x`. The fields you write win wherever `..p` is, and can have another type:

```milo
p := { x := 1; y := 2 }

@expect = { x := 30; y := 2 }
moved := { ..p; x := 30 }

@expect = { x := 30; y := 2 }
same := { x := 30; ..p }

@expect_type = { x: String; y: Int }
renamed := { ..p; x := "left" }
```

If two copied modules have the same field, say which one to keep:

```milo
a := { x := 1; y := 1 }
b := { x := 2; z := 2 }

@expect_error = $ambiguousField
unclear := { ..a; ..b }

@expect = { x := 2; y := 1; z := 2 }
clear := { ..a; ..b; =b.x }
```

**`..` copies the fields that the type shows,** so it has to know the type. With nothing known about a parameter, that is an error rather than a copy with missing fields:

```milo
@expect_error = $unknownSpread
move_any p := { ..p; x := 0 }

@expect_type = { x: Int; y: Int } -> { x: Int; y: Int }
move (p: { x: Int; y: Int }) := { ..p; x := 0 }
```

## Optional Fields

`port?: Int` is a field that may be absent:

```milo
Options :: { port?: Int; timeout?: Int }
connect (host: String) (o: Options) -> String = host

@expect = "db"
with_port := connect "db" { port = 5432 }

@expect = "db"
with_none := connect "db" {}
```

**A type that doesn't mention the field doesn't fit.** `config` below is known to have a `name`, and can have anything else. If it has a `port`, it is a `String`, and `connect` would read it as an `Int`:

```milo
Options :: { port?: Int }
connect (o: Options) := ()

config: { name: String } = { name = "db"; port := "high" }

@expect_error = $hiddenField
unsafe := connect config

// A copy has only what the type shows, so it is safe.
safe := connect { ..config }
```

A module literal, and a name bound to one with `:=`, has no hidden fields, so it always fits.

**An optional field can't be read with `.`,** since there may be nothing to read. A [module pattern](#module-patterns) says what to do then.

```milo
@expect_error = $optionalField
port_of (o: { port?: Int }) := o.port
```

## Module Patterns

`{ width; height }` takes a module apart. It works wherever a pattern does: parameters, definitions, `case`, `for`.

```milo
@expect_type = { width: 'A & Number; height: 'A & Number } -> 'A
area { width; height } := width * height

@expect = 6
small := area { width = 2; height = 3 }

page := { title := "Home"; draft := False }
{ title } := page

@expect = "Home"
copied := title
```

| Field | Accepts | Binds |
|---|---|---|
| `port` | a module with `port` | the field |
| `port: Int` | a module with an `Int` there | an `Int` |
| `port: Int = 80`, `port := 80` | one with or without it | an `Int`: the field, or the default |
| `port?: Int` | one with or without it | an `Option Int` |

Fields that the pattern doesn't name are ignored. A field and its variable have the same name: there is no renaming.

### Defaults and Options

A default makes the field optional for callers. That is how Milo spells named and optional arguments:

```milo
@expect_type = (String, { port?: Int; user?: String }) -> String
connect (host: String) { port: Int = 80; user?: String } := case user of
    | Some name => "$(name)@$(host):$(port)"
    | None => "$(host):$(port)"

@expect = "db:5432"
with_port := connect "db" { port = 5432 }

@expect = "ana@db:80"
with_user := connect "db" { user = "ana" }

// The options are the last argument and all optional, so they can be left out.
@expect = "db:80"
plain := connect "db"

@expect = ["a:80", "b:80"]
piped := ["a" |> connect, "b" |> connect]
```

Like any definition, a default uses `=` when the field has a written type and `:=` when it doesn't. `?` and a default exclude each other:

```milo
@expect_error = $optionalWithDefault
listen { port?: Int = 80 } := port
```

**A default is evaluated in each call that needs it,** after the rest of the pattern matches. It sees the parameters and the fields before it:

```milo
slice (text: String) { from := 0; to := from + 10 } := (text, from, to)

@expect = ("abc", 0, 10)
start := slice "abc"

@expect = ("abc", 5, 15)
later := slice "abc" { from = 5 }
```

**Leaving the options out needs another argument before them,** and a callee whose type is known:

```milo
greet { name := "you" } := "hi $(name)"

@expect = "hi you"
hello := greet {}

connect (host: String) { port := 80 } := "$(host):$(port)"
apply f := f "db"

@expect_error = $arityMismatch
passed := apply connect

// `connect _` is a function of one argument.
@expect = "db:80"
wrapped := apply (connect _)
```

**A default has to fit every type** that callers can choose:

```milo
@expect_error = $typeMismatch
zero { x: 'T = 0 } := x

@expect_type = { xs?: List 'T } -> List 'T
items { xs: List 'T = [] } := xs
```

### A Default That Is Never Used

If the field is always there, a default is dead code, and usually a misspelling or a leftover:

```milo
page := { title := "Home" }

@expect_error = $defaultNeverUsed
name () := ({ title := "Untitled" } := page; title)
```

The opposite is an error too, because a pattern in a definition has to match every value:

```milo
options: { port?: Int }
options = {}

@expect_error = $optionalField
port () := ({ port } := options; port)

@expect = 80
port_or_80 := ({ port := 80 } := options; port)
```

### Definitions with a Pattern

A pattern on the left defines all its names, in a file, a block or a module literal. The right side is evaluated once:

```milo
(low, high) := (1, 10)
{ first; last } := low..=high

@expect = 9
distance := last - first

settings := {
    { host; port := 80 } := { host := "db" }
    url := "$(host):$(port)"
}

@expect_type = { host: String; port: Int; url: String }
same := settings
```

These definitions use `:=`, with any types written inside the pattern: `(low: Int, high) := …`. An attribute that checks one value, such as `@expect`, needs a definition with one name.

### Module Patterns in `case`

In a match, `{ x }` tests that the value is a module with an `x`. A written type is tested as well:

```milo
size s := case s of
    | { radius: Float } => radius * 2.0
    | { width: Float; height: Float } => width + height
    | _ => 0.0

@expect = [3.0, 5.0, 0.0]
sizes := [size { radius := 1.5 }, size { width := 2.0; height := 3.0 }, size { radius := "?" }]
```

After `is`, `{ x: Int }` is a **type**, so it tests without binding, and `{ x }` is a pattern:

```milo
x_of (v: Int | { x: Int }) := if v is { x } then x else v

@expect = [1, 2]
both := [x_of 1, x_of { x = 2 }]

has_x (v: Any) := v is { x: Int }

@expect = [True, False]
tested := [has_x { x := 1 }, has_x { x := "one" }]
```

## Modules in Matches

A signature can be tested at run time, which checks that the fields are there and have those types:

```milo
Circle :: { radius: Float }
Rect :: { width: Float; height: Float }

@expect_type = Circle | Rect -> Float
area (s: Circle | Rect) := case s of
    | (c: Circle) => 3.14 * c.radius * c.radius
    | (r: Rect) => r.width * r.height

@expect = 6.0
rect := area { width = 2.0; height = 3.0 }
```

Prefer constructors when you control the type: they are told apart by name, and a missing case is clearer. An atom field works well for data that comes from outside:

```milo
Event :: { kind: $click; x: Int } | { kind: $key; name: String }

describe (e: Event) -> String = case e of
    | (c: { kind: $click; x: Int }) => "click at $(c.x)"
    | (k: { kind: $key; name: String }) => "key $(k.name)"

@expect = "key enter"
enter := describe { kind = $key; name = "enter" }
```

## Fields of a Union of Modules

When a value can be one of several modules, you can read the fields that **all** of them have. The type is the union of the field's types:

```milo
Circle :: { kind: $circle; name: String; radius: Float }
Square :: { kind: $square; name: String; side: Float }
Shape :: Circle | Square

title (s: Shape) := s.name
kind (s: Shape) := s.kind

@expect_type = Shape -> $circle | $square
the_kind := kind

@expect = "box"
box := title { kind = $square; name = "box"; side = 2.0 }
```

A field that only some of them have is `$missingField`. Match first: each branch knows which modules are left, so `s.radius` works in one branch and `s.side` in the other.

```milo
Shape :: { kind: $circle; radius: Float } | { kind: $square; side: Float }

@expect_error = $missingField
too_early (s: Shape) := s.radius

size (s: Shape) := if s is { kind: $circle } then s.radius else s.side

double (s: Shape) := case s of
    | { kind: $circle; radius } => radius * 2.0
    | { side } => side * 2.0

@expect = 3.0
side := size { kind = $square; side = 3.0 }

@expect = 2.0
diameter := double { kind = $circle; radius = 1.0 }
```

- **The value has to be a module.** For `{ name: String } | None`, take the `None` out first, or it is `$notAModule`.
- **Optional in one is optional in all.** Read it with a default or as an `Option`, as in [Optional Fields](#optional-fields):

```milo
Address :: { port?: Int } | { port: Int; host: String }

@expect_error = $optionalField
may_be_absent (a: Address) := a.port

port (a: Address) := ({ port := 80 } := a; port)

@expect = [80, 1]
ports := [port {}, port { port = 1; host = "db" }]
```

- **Constructors don't have fields.** The names in `Rect (width: Float) (height: Float)` are documentation. Use `case`, or give the constructor a module: `Rect { width: Float; height: Float }`.

## Types That Contain Themselves

A `::` type can mention itself inside a module, a constructor, a tuple or a function type:

```milo
Tree :: { value: Int; kids: List Tree }

sum (t: Tree) -> Int = t.value + sum_all t.kids
sum_all (ts: List Tree) -> Int = case ts of
    | [] => 0
    | [t, ..rest] => sum t + sum_all rest

@expect = 6
total := sum { value = 1; kids = [{ value := 2; kids := [] }, { value := 3; kids := [] }] }
```

It keeps its name in messages, and is still compared by its structure. `Tree` fits any other type with the same shape, or a wider one:

```milo
Tree :: { value: Int; kids: List Tree }
Loose :: { value: Number; kids: List Loose }

@expect_type = Tree -> Loose
widen (t: Tree) -> Loose = t
```

A stream is a module whose tail is computed when asked for:

```milo
Stream :: { head: Int; tail: () -> Stream }

from (n: Int) -> Stream = { head = n; tail () = from (n + 1) }

take (s: Stream) (n: Int) -> List Int =
    if n == 0 then [] else [s.head, ..take (s.tail ()) (n - 1)]

@expect = [5, 6, 7]
three := take (from 5) 3
```

Two kinds of recursion are rejected:

| Written | Code | Why |
|---|---|---|
| `T :: T \| Int` | `$cyclicType` | it says nothing about what a `T` is |
| `T A :: { next: T (List A) }` | `$growingType` | the types inside never repeat, so comparing two of them never ends |

## Ranges Are Modules

`Range` is `{ first: Int; last: Int }`, so its ends are fields, and a module with them is a range:

```milo
r := 1..<10

@expect = 9
last := r.last

@expect = True
same := { first := 1; last := 9 } == r

total (r: Range) -> Int = (r.last - r.first + 1) * (r.first + r.last) / 2

@expect = 6
small := total { first = 1; last = 3 }
```

## Surprising Cases

### Hidden Fields Still Count for `==`

The type of `short` shows one field, but the value still has two. `==` compares values, and printing shows them. Copy with `..` to leave the rest behind:

```milo
short: { name: String } = { name = "db"; port := 80 }

@expect = False
hidden_counts := short == { name := "db" }

@expect = True
copied := { ..short } == { name := "db" }
```

This goes away when `==` and `show` come from implicits (M5), which see only the type.

### A Copy of One of Two Modules Has What Both Have

The type of `m` is a union, and only `x` is sure to be there:

```milo
pick (first: Bool) := if first then { x := 1; y := 2 } else { x := "one" }

@expect_type = Bool -> { x: Int | String }
common first := { ..(pick first) }

@expect = { x := 1 }
no_y := common True
```

### Fields Are Not Found by Order

`{ y := 1; x := 2 }` and `{ x := 2; y := 1 }` are the same module with the same type. Only printing keeps the order they were written in.

### `:=` Gives a Default Its Exact Type

`False`, `None` and atoms are never widened, so an inferred default leaves callers only that one value. Write the type when there is a choice:

```milo
log_all { verbose := False } := verbose

@expect_error = $typeMismatch
loud := log_all { verbose = True }

log { verbose: Bool = False } := verbose

@expect = True
fine := log { verbose = True }
```

### An Untested Field Must Have the Right Type in Every Clause

`{ x }` doesn't test what `x` is. A module with a `y` and an unrelated `x` would take the first clause below, so its `x` has to be a number as well. The signature says so:

```milo
@expect_type = { x: 'A & Number; y?: 'A } | { y: 'A; x?: 'A & Number } -> 'A | Int
value { x } := x + 1
value { y } := y

@expect_error = $typeMismatch
mixed := value { y = 1; x = "left" }
```

Written types are tested, so `value { x: Int }` and `value { y: Int }` accept any other `x` or `y`.

### A Pattern Finds Hidden Fields

A match tests the value, which can have more fields than its type shows. What it finds there is an `Any`:

```milo
hiding: { y: Int } = { y = 1; x := "s" }

@expect_type = { y: Int } -> Any
probe (v: { y: Int }) := case v of
    | { x } => x
    | { y } => y

@expect = "s"
found := probe hiding
```

That includes a union where only one of the modules shows the field. A `{ small: Int }` can hide a `size` of any type, so the first branch of `loose` would take it. `strict` tests the type:

```milo
Sized :: { small: Int } | { size: Int }

loose (s: Sized) := case s of
    | { size } => size
    | { small } => small

strict (s: Sized) := case s of
    | { size: Int } => size
    | { small } => small

@expect_type = Sized -> Any
type_of_loose := loose

@expect_type = Sized -> Int
type_of_strict := strict
```

### A Field Like `kind` Tells Modules Apart

No module has two values for `kind`, so the branches don't need to agree on their other fields. Compare the type of `area` with that of `value` in [An Untested Field Must Have the Right Type in Every Clause](#an-untested-field-must-have-the-right-type-in-every-clause), where each module mentions the field of the other one:

```milo
@expect_type = { kind: $circle; radius: 'A & Number } | { kind: $square; side: 'A & Number } -> 'A
area { kind: $circle; radius } := radius * radius
area { kind: $square; side } := side * side

@expect = 4
fine := area { kind = $square; side = 2; radius = "unrelated" }
```

It also makes mistakes easier to explain: `area { kind = $square; radius = 1 }` says that `side` is missing, and nothing about circles.

### `else` Learns Nothing from a Pattern with a Binder

`{ side: Float }` is a type, so a test for it narrows both sides. `{ side }` also binds a name, and only `then` learns from it:

```milo
Sized :: { side: Float } | { radius: Float }

with_a_type (s: Sized) := if s is { side: Float } then s.side else s.radius

@expect_error = $missingField
with_a_binder (s: Sized) := if s is { side } then side else s.radius

@expect = 1.0
fine := with_a_type { radius = 1.0 }
```

### Members Are Stricter Than a File

In a file, a value and a function may mention each other, as long as the function isn't called before the value is ready. In a module literal that is always `$cyclicValue`, because each member is made after all the ones it mentions:

```milo
// In a file, `handlers` only stores a function that will call `run` later.
handlers := [\x => run x]
run x := (_ := handlers; x)

@expect = 1
fine := run 1

@expect_error = $cyclicValue
in_a_module := {
    handlers := [\x => run x]
    run x := (_ := handlers; x)
}
```

Modules can also hold types and hide them: see [Types in Modules and Sealing](./06-types-in-modules.md). A file is a module too: see [Programs of Several Files](./07-files.md).
