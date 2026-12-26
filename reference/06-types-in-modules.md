# 6. Types in Modules and Sealing

Modules can hold types and constructors, not only values. A signature can then name a type without saying what it is, and `:>` hides it. That is how Milo writes abstract types, and collections of things with different insides.

## Types and Constructors as Members

A module literal can declare types with `::` and constructors with `::=`. Outside, they are named through the module, in types, expressions and patterns:

```milo
geo := {
    Shape ::= Circle Float | Rect Float Float
    Point :: { x: Int; y: Int }

    area (s: Shape) := case s of
        | Circle r => 3.0 * r * r
        | Rect w h => w * h
}

@expect = 12.0
round := geo.area (geo.Circle 2.0)

is_wide (s: geo.Shape) := case s of
    | geo.Rect w h => w > h
    | geo.Circle _ => False

@expect = True
wide := is_wide (geo.Rect 2.0 1.0)

corner: geo.Point = { x = 0; y = 0 }
```

- **Each module has its own.** `a.Id` and `b.Id` are different constructors, even if both are written `Id ::= Id Int`.
- **A path shows in types,** but not in values: `show (geo.Circle 2.0)` is `"Circle 2.0"`.
- **Order doesn't matter.** A member can use a type that is declared after it.
- **Types exist only while checking.** A module at run time has only its values and constructors.
- **`::` types can also be declared in a block or in a function:**

```milo
@expect = 3
local := (Size :: Int; n: Size = 3; n)
```

Copying a module copies its types, and they stay the same types:

```milo
geo := { Shape ::= Dot | Line Int; origin := Dot }
drawing := { ..geo; title := "plan" }

length (s: drawing.Shape) := case s of
    | geo.Dot => 0
    | drawing.Line n => n

@expect = 5
long := length (geo.Line 5)
```

A path has to name something that is there, and that isn't `@private`:

```milo
geo := {
    Shape ::= Circle Float | Dot

    @private
    Secret ::= Key Int
    lock n := Key n
}

@expect_error = $unknownType
typo: geo.Shap = geo.Dot

@expect_error = $unboundConstructor
no_such := geo.Circel 1.0

@expect_error = $unboundConstructor
hidden := geo.Key 1

// A value of a private type can still be passed around.
kept := geo.lock 1
```

### Constructors Can't Be Declared in a Function Yet

Each call would make new ones, which the compiler can't do yet. Declare them outside:

```milo
@expect_error = $localConstructor
make () := (
    Level ::= Low | High;
    Low)
```

## Types in Signatures

A signature can ask for a type:

| In a signature | Meaning |
|---|---|
| `Item: Type` | The module says which type `Item` is. |
| `Item :: Int` | `Item` is `Int`, in every module with this signature. |
| `F: Type -> Type` | The module gives a [type that takes a type](#types-that-take-types), such as `List`. |
| `F T :: List T` | `F` is `List`, in every module with this signature. |

The other members can use it:

```milo
Source S :: {
    Item: Type
    next: S -> None | Some (Item * S)
}

ints: Source (List Int) = {
    Item :: Int
    next s = case s of
        | [] => None
        | [x, ..rest] => Some (x, rest)
}

@expect = Some (1, [2])
first := ints.next [1, 2]

one: ints.Item = 1
```

- **Parameters are chosen by who asks, and members by the module.** `Source (List Int)` picks the source. The module answers that its items are `Int`.
- **A module must define every type** that its signature lists, or `$missingField` says which one is missing.
- **Members are checked with the type filled in:** `next` above has to return an `Int`.

```milo
Store :: { Key: Type; default: Key }

@expect_error = $missingField
no_type: Store = { default = 1 }

@expect_error = $typeMismatch
wrong_type: Store = { Key :: Int; default = "a" }
```

**A module for a generic type** says what its items are with the type variable of its own type. Here `Item` is whatever the bag has:

```milo
Bag T ::= Bag (List T) (List T)

Source S :: { Item: Type; next: S -> Nil | Cons Item S }

bags: Source (Bag 'T) = {
    Item :: 'T
    next b = case b of
        | Bag [] [] => Nil
        | Bag [x, ..one] other => Cons x (Bag one other)
        | Bag [] [x, ..other] => Cons x (Bag [] other)
}

@expect_type = Nil | Cons Int (Bag Int)
one := bags.next (Bag [1] [])

@expect_type = Nil | Cons String (Bag String)
other := bags.next (Bag ["a"] [])
```

`Nil | Cons Item S` looks like a list, but what is after the first item is an `S`. Only `Nil | Cons 'T (List 'T)` is a `List 'T`.

Add `& { Item :: Int }` to ask for a module whose type is a certain one:

```milo
Source S :: { Item: Type; next: S -> None | Some (Item * S) }

ints: Source (List Int) = {
    Item :: Int
    next s = case s of | [] => None | [x, ..rest] => Some (x, rest)
}

sum (from: Source 'S & { Item :: Int }) (s: 'S) -> Int = case from.next s of
    | None => 0
    | Some (x, rest) => x + sum from rest

@expect = 6
total := sum ints [1, 2, 3]
```

## `:` Checks, `:>` Seals

Both check a module against a signature. They differ in what everyone else sees afterwards:

| | `m: S = …` | `m :> S = …` |
|---|---|---|
| **`T: Type`** | `m.T` is the type that the module gave it | `m.T` is a new type, equal only to itself |
| **Fields** | those of `S` | those of `S` |
| **Use it for** | checking your own work | hiding how something is made |

```milo
Counter :: {
    Counter: Type
    new: Int -> Counter
    value: Counter -> Int
}

open: Counter = { Counter :: Int; new n = n; value n = n }
sealed :> Counter = { Counter :: Int; new n = n; value n = n }

@expect = 3
seen := open.new 1 + 2

@expect_error = $typeMismatch
unseen := sealed.new 1 + 2

@expect_error = $typeMismatch
forged := sealed.value 1

@expect = 1
through_the_module := sealed.value (sealed.new 1)
```

- **An abstract type can only be used through its module.** That is what makes a rule hold everywhere: if `new` never makes a negative counter, there are none.
- **It can be named:** `(c: sealed.Counter)`, `List sealed.Counter`, `Some sealed.Counter`.
- **`==` and `show` need an instance,** and only the module that hides the type can give one: an `@implicit` member of its signature, which `use implicit sealed` activates. Without it, comparing two is `$unresolvedImplicit`.
- **It can't be tested for at run time.** `x is sealed.Counter` is `$untestableType`, because at run time it is just an `Int`.
- **`:>` needs a signature.** `n :> Int = 3` is `$notASignature`.

Sealing also hides constructors, so the only way to make a value is a function that checks it:

```milo
PercentSig :: {
    Percent: Type
    new: Int -> None | Some Percent
    value: Percent -> Int
}

percent :> PercentSig = {
    Percent ::= Percent Int
    new n = if n >= 0 and n <= 100 then Some (Percent n) else None
    value p = case p of | Percent n => n
}

@expect = None
too_much := percent.new 120

@expect_error = $unboundConstructor
forged := percent.Percent 120
```

`:>` also works after a function's parameters, and on an expression in parentheses:

```milo
IdSig :: { Id: Type; first: Id; next: Id -> Id; @implicit eq_id: Eq Id }

ids :> IdSig = { Id :: Int; first = 0; next n = n + 1; eq_id = summon }
short := ({ Id :: Int; first := 0; next (n: Int) := n + 1 } :> { Id: Type; first: Id; next: Id -> Id })

@expect_type = short.Id
second := short.next short.first

use implicit ids
@expect = False
moved := ids.next ids.first == ids.first
```

### Every Seal Makes a New Type

```milo
IdSig :: { Id: Type; make: Int -> Id; value: Id -> Int }
make_ids () :> IdSig = { Id :: Int; make n = n; value n = n }

users := make_ids ()
orders := make_ids ()

@expect_error = $typeMismatch
mixed := orders.value (users.make 1)
```

Giving a module another name doesn't seal it again, so `again := users` has the types of `users`.

Use `&` to say that two sealed modules share a type:

```milo
ReaderSig :: { File: Type; read: File -> String }
WriterSig :: { File: Type; write: String -> File }

reader :> ReaderSig = { File ::= File String; read f = case f of | File s => s }

@expect_error = $typeMismatch
unrelated :> WriterSig & { File :: reader.File } = { File :: String; write s = s }

files :> ReaderSig & WriterSig = { File :: String; read f = f; write s = s }
just_read :> ReaderSig & { File :: files.File } = files

@expect = "hi"
shared := just_read.read (files.write "hi")
```

## Packed Modules

A function that returns a sealed module hides a type that can differ from call to call. All the results have the same signature, so they fit in one list:

```milo
Widget :: {
    State: Type
    state: State
    click: State -> State
    render: State -> String
}

counter (start: Int) :> Widget = {
    State :: Int
    state = start
    click n = n + 1
    render n = "count $(n)"
}

toggle (on: Bool) :> Widget = {
    State :: Bool
    state = on
    click b = not b
    render b = if b then "on" else "off"
}

map xs f := case xs of
    | [] => []
    | [x, ..rest] => [f x, ..map rest f]

widgets: List Widget = [counter 0, toggle False]
clicked := map widgets (\w => { ..w; state := w.click w.state })

@expect = ["count 1", "on"]
shown := map clicked (\w => w.render w.state)
```

- **Naming a module opens it.** In `\w => …`, `w` is one certain module, and `w.State` its type. So `w.render w.state` fits.
- **`{ ..w; state := … }` packs it again,** with the same hidden type.
- **Two modules never share a hidden type:**

```milo
Widget :: { State: Type; state: State; render: State -> String }

@expect_error = $typeMismatch
swap (a: Widget) (b: Widget) := a.render b.state
```

### A Packed Module Can Be Generic Too

`T` below is the same for every part, and each part has a `Value` of its own. So a list can describe the parts of any type, and a function that knows neither can use them:

```milo
Part T :: { Value: Type; get: T -> Value; look: Value -> String }

look_all (parts: List (Part 'T)) (x: 'T) -> List String = case parts of
    | [] => []
    | [p, ..rest] => [p.look (p.get x), ..look_all rest x]

parts: List (Part (Int * String)) = [
    { Value :: Int; get (n, _) := n; look n := "$(n + 1)" },
    { Value :: String; get (_, s) := s; look s := s <> "!" },
]

@expect = ["2", "a!"]
both := look_all parts (1, "a")
```

### A Hidden Type Stays with Its Module

`w.State` means something only where `w` does. So a function can't ask its callers for one, because they have no way to name or make it:

```milo
Widget :: { State: Type; state: State; render: State -> String }

@expect_error = $escapingType
render (w: Widget) s := w.render s

@expect_error = $escapingType
renderer (w: Widget) := \s => w.render s
```

There are two ways out. Take the value from the module, or return a module that has the type as well:

```milo
Widget :: { State: Type; state: State; render: State -> String }
label (text: String) :> Widget = { State :: String; state = text; render s = s }

show_now (w: Widget) := w.render w.state

frame (w: Widget) := {
    State :: w.State
    state := w.state
    render (s: State) := "[$(w.render s)]"
}

@expect = "hi"
now := show_now (label "hi")

framed := frame (label "hi")

@expect = "[hi]"
later := framed.render framed.state
```

One module's type can't be used by another parameter yet, as in `f (w: Widget) (s: w.State)`. That comes with the rest of M5.

## Types That Take Types

`List` alone isn't the type of any value, but it can be a member or an argument where a type that takes a type is wanted. Write its kind, `Type -> Type`:

```milo
StackSig :: {
    Stack: Type -> Type
    empty: Stack 'T
    push: (Stack 'T, 'T) -> Stack 'T
    pop: Stack 'T -> None | Some ('T * Stack 'T)
}

stack :> StackSig = {
    Stack :: List
    empty = []
    push s x = [x, ..s]
    pop s = case s of
        | [] => None
        | [x, ..rest] => Some (x, rest)
}

top (s: stack.Stack 'T) -> None | Some 'T = case stack.pop s of
    | None => None
    | Some (x, _) => Some x

@expect = Some "b"
last := top (stack.push (stack.push stack.empty "a") "b")
```

- **In the module,** `Stack :: List` and `Stack T :: List T` mean the same. A new `::=` type works too.
- **More than one argument:** `Map: (Type, Type) -> Type`.

With `::`, a signature says which type it is, so everyone can use it as that type, even when the module is sealed:

```milo
StackSig :: {
    Stack T :: List T
    push: (Stack 'T, 'T) -> Stack 'T
}

stack :> StackSig = { Stack :: List; push s x = [x, ..s] }

// A plain list is a `Stack`.
@expect = [2, 1]
pushed := stack.push [1] 2

// Asks for a module whose `Stack` is `List`, among those that could have any.
AnyStack :: { Stack: Type -> Type; push: (Stack 'T, 'T) -> Stack 'T }
push_one (m: AnyStack & { Stack T :: List T }) -> List Int = m.push [] 1

@expect = [1]
one := push_one stack

@expect_error = $typeMismatch
wrong: StackSig = { Stack T :: Option T; push s x = Some x }
```

- **`:` and `::` say different things.** `Stack: Type -> Type` lets each module choose, and `Stack T :: List T` chooses for all of them.
- **A parameter belongs to its own member,** and hides other types with that name there.

A signature can take one as a parameter:

```milo
Mapper (F: Type -> Type) :: { map: (F 'A, 'A -> 'B) -> F 'B }

lists: Mapper List = {
    map xs f = case xs of
        | [] => []
        | [x, ..rest] => [f x, ..map rest f]
}
options: Mapper Option = {
    map o f = case o of
        | None => None
        | Some x => Some (f x)
}

@expect = ([2, 3], Some 2)
mapped := (lists.map [1, 2] (_ + 1), options.map (Some 1) (_ + 1))
```

The kind is needed, and the argument is the bare name:

```milo
@expect_error = $arityMismatch
Boxed F :: { value: F Int }

@expect_error = $notAKind
Sized (N: Int) :: { size: Int }

Mapper (F: Type -> Type) :: { map: (F 'A, 'A -> 'B) -> F 'B }

@expect_error = $arityMismatch
applied (m: Mapper (List Int)) := m
```

Two things don't work yet, and both are `$unsupportedKind`: a `::=` type can't have such a parameter, and a `::` type that has one can't contain itself. Take the whole type instead:

```milo
@expect_error = $unsupportedKind
Node (P: Type -> Type) :: { value: Int; next: P (Node P) }

Cell P :: { value: Int; next: P }
last: Cell (Option Int) = { value = 1; next = None }

@expect = 1
value := last.value
```

## Mistakes in Signatures

```milo
// A type can't be tested for at run time, so it can't be optional.
@expect_error = $optionalType
Maybe :: { T?: Type }

// After `:` goes a kind. To say which type it is, write `T :: Int`.
@expect_error = $notAKind
Fixed :: { T: Int }

// These two never say what they are.
@expect_error = $cyclicType
Loop :: { A :: B; B :: A }

@expect_error = $notASignature
three :> Int = 3

@expect_error = $duplicateDefinition
Same :: { Pair A A :: A * A }
```

These don't parse, so there is nothing to run:

| Written | Write instead |
|---|---|
| `Stack T: Type` | `Stack: Type -> Type`, or `Stack T :: List T` |
| `Shape ::= Circle \| Dot` | `Shape: Type`, with the constructors in the module |

## Surprising Cases

### A Hidden Type Becomes `Any` Outside Its Function

Returning a value of a hidden type is allowed, but nobody outside can name its type. What is left is an `Any`:

```milo
Widget :: { State: Type; state: State; render: State -> String }
label (text: String) :> Widget = { State :: String; state = text; render s = s }

@expect_type = { State: Type; state: State; render: State -> String } -> Any
leak (w: Widget) := w.state

w := label "hi"

@expect_error = $typeMismatch
lost := w.render (leak w)
```

Return the whole module to keep the type.

### Reading the Module Twice Opens It Twice

`make ()` makes a new module each time, so the two below have nothing in common. Give it a name first:

```milo
Widget :: { State: Type; state: State; render: State -> String }
make () :> Widget = { State :: Int; state = 1; render n = "$(n)" }

@expect_error = $typeMismatch
twice := (make ()).render (make ()).state

w := make ()

@expect = "1"
once := w.render w.state
```

### `:` Shows the Type, Not the Extra Fields

`open` below keeps `T = Int`, but `extra` isn't in the signature, so it can't be read. Sealing isn't what hides it:

```milo
open: { T: Type; v: T } = { T :: Int; v = 1; extra := 2 }

@expect = 2
known := open.v + 1

@expect_error = $missingField
gone := open.extra
```

### A Signature Hides Constructors, Even with `:`

A signature lists types and values, but it can't list constructors. So they are gone as soon as a module has one:

```milo
LampSig :: { State: Type; start: State }

lamp: LampSig = { State ::= On | Off; start = On }

@expect_error = $unboundConstructor
hidden := lamp.Off
```

Declare them outside if others need them:

```milo
Light ::= On | Off
LampSig :: { State: Type; start: State }

lamp: LampSig = { State :: Light; start = On }

@expect = True
lit := case lamp.start of
    | On => True
    | Off => False
```
