# 8. Implicits

An implicit is a module that the compiler passes for you. A function says which signature it needs, and the compiler looks for a module that fits among those that were declared for it.

Nothing is chosen at run time: every implicit argument is decided while compiling, and is then an ordinary argument.

## Declaring and Using One

- **`.{S: Showable 'T}`** after a function's name lists the modules it needs. It reads like a signature.
- **`@implicit`** makes a definition available to the search, in the whole scope that it is in. Its place among its siblings doesn't matter.
- **`implicit T = { … }`** does the same without a name.

`Showable T :: { show: T -> String }` comes from [the prelude](#the-prelude), as do its instances for numbers, strings and lists. What a file declares comes before them.

```milo

@expect_type = .{S: Showable 'A} -> 'A -> String
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }

implicit Showable Bool = { show b = if b then "yes" else "no" }

@expect = "42"
number := display 42

@expect = "yes"
answer := display True
```

A module that is only in scope is never chosen. Here nothing registers `in_celsius`:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

Celsius (degrees: Int)
in_celsius: Showable (Celsius Int) = { show = \(Celsius d) => "$(d)°C" }

@expect_error = $unresolvedImplicit
missing := display (Celsius 21)
```

## Giving One

`.{…}` in a call gives the argument, and nothing is searched for. Arguments go by position or by name, and the ones left out are still found.

```milo
display .{S: Showable 'T} (x: 'T) := S.show x
both .{A: Showable 'A; B: Showable 'B} (x: 'A) (y: 'B) := A.show x <> B.show y

@implicit
show_int: Showable Int = { show x = "$(x)" }
loud: Showable Int = { show x = "$(x)!" }

@expect = "42!"
by_position := display.{loud} 42

@expect = "42!"
by_name := display.{S = loud} 42

@expect = "12!"
only_the_second := both.{B = loud} 1 2

@expect_error = $unknownImplicit
no_such_one := display.{T = loud} 42
```

## Producers

An implicit may need others. It is then a function of them, and the search builds what it needs:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }

@implicit
show_list .{S: Showable 'Item} -> Showable (List 'Item) = {
    show xs = "[" <> items xs <> "]"
    items xs := case xs of
        | [] => ""
        | [x] => S.show x
        | [x, ..rest] => S.show x <> ", " <> items rest
}

implicit .{S: Showable 'T} -> Showable (Option 'T) = {
    show = \
        | Some x => "Some $(S.show x)"
        | None => "None"
}

@expect = "[[1, 2], [3]]"
nested := display [[1, 2], [3]]

@expect = "[Some 1, None]"
mixed := display [Some 1, None]

// A producer can be given its own argument.
loud: Showable Int = { show x = "$(x)!" }
@expect = "[1!, 2!]"
by_hand := display.{show_list.{loud}} [1, 2]
```

A type that contains itself works too, because an instance can use itself:

```milo
display .{S: Showable 'T} (x: 'T) -> String = S.show x

Tree ::= Leaf | Node Tree Int Tree

@implicit
show_int: Showable Int = { show x = "$(x)" }

@implicit
show_tree: Showable Tree = {
    show t = case t of
        | Leaf => "."
        | Node l x r => "($(display l) $(display x) $(display r))"
}

@expect = "((. 1 .) 2 .)"
tree := display (Node (Node Leaf 1 Leaf) 2 Leaf)
```

## Which One Is Chosen

The search goes from the innermost scope out, and stops at the first scope that has one that fits. **`implicit e`** registers a module that already exists, from there to the end of the block. `e` itself still sees what was registered before.

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }
loud: Showable Int = { show x = "$(x)!" }

@expect = "1!"
inner := (
    implicit loud;
    display 1
)

@expect = "1 1!"
from_there_on := (
    before := display 1;
    implicit loud;
    before <> " " <> display 1
)
```

Two that fit in one scope are an error. Neither being more specific nor coming later makes one win:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

plain: Showable Int = { show x = "$(x)" }
loud: Showable Int = { show x = "$(x)!" }

@expect_error = $ambiguousImplicit
which := (
    implicit plain;
    implicit loud;
    display 1
)
```

What fits is decided by the signature, so a module with more in it also fits. The result can decide too:

```milo
Default T :: { default: T }
default .{D: Default 'T} () -> 'T = D.default

@implicit
zero: Default Int = { default = 0 }

@implicit
nothing: Default String = { default = "" }

@expect = 1
from_the_operator := default () + 1

annotated: String = default ()

@expect = ""
same := annotated
```

## Forwarding

A function defined with `:=` doesn't have to list what it needs. What it can't find becomes a parameter of its own:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }

twice x := display x <> display x
@expect_type = .{S: Showable 'A} -> 'A -> String
quoted x := "<$(twice x)>"

@expect = "<77>"
used := quoted 7
```

A definition with a written type can't change it, so it has to say what it needs:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

quoted .{S: Showable 'T} (x: 'T) -> String = "<$(display x)>"

@expect_error = $unresolvedImplicit
forgot (x: 'T) -> String = "<$(display x)>"
```

A value has no parameters either, so everything has to be found there. The message shows every function that the requirement came through:

```text
error[$unresolvedImplicit]: no implicit gives `S: Showable Foo`
   |
10 | inner x := disp x
   |            ---- `inner` takes it because `disp` needs it here
11 | middle () := inner (Foo 1)
   |              ----- `middle` takes it because `inner` needs it here
12 | checked () -> String = middle ()
   |                        ^^^^^^ `middle` needs it
```

## Types From an Implicit

A signature can leave a type to the module, with `R: Type`. A function that takes such a module `S` writes that type `S.R`, and each call knows what it is:

```milo
Times A B :: {
    R: Type
    times: (A, B) -> R
}
times .{S: Times 'A 'B} (a: 'A) (b: 'B) -> S.R = S.times a b

implicit Times Int Int = { R :: Int; times a b = a * b }
implicit Times String Int = {
    R :: String
    times s n = if n <= 0 then "" else s <> times s (n - 1)
}

@expect = (6, "ababab")
@expect_type = Int * String
results := (times 2 3, times "ab" 3)
```

Functions pass it on like the rest. What one use gives can be what the next one takes, and then each is a parameter of its own:

```milo
Times A B :: { R: Type; times: (A, B) -> R }
times .{S: Times 'A 'B} (a: 'A) (b: 'B) -> S.R = S.times a b
implicit Times Int Int = { R :: Int; times a b = a * b }

@expect_type = .{S: Times 'A 'A; S2: Times S.R 'A} -> 'A -> S2.R
cube x := times (times x x) x

@expect = 27
used := cube 3
```

## Effects

An effect is a signature with a verb for a name, and a handler is a module of it. Forwarding does the rest: the type of a function says which effects it still has.

```milo
Logs :: { log: String -> String }
log .{L: Logs} (s: String) := L.log s

brackets: Logs = { log s = "[$(s)]" }

@expect_type = .{L: Logs} -> String -> String
greet name := log ("hello, " <> name)

// Ends the effect: `quiet` needs nothing.
@expect_type = () -> String
quiet () := (
    implicit brackets;
    greet "ana"
)

@expect = "[hello, ana]"
result := quiet ()
```

A handler can be made of the one that it replaces:

```milo
Logs :: { log: String -> String }
log .{L: Logs} (s: String) := L.log s
brackets: Logs = { log s = "[$(s)]" }

indented .{L: Logs} -> Logs = { log s = L.log "  $(s)" }

@expect = "[one][  two]"
report := (
    implicit brackets;
    one := log "one";
    two := (implicit indented; log "two");
    one <> two
)
```

**A lambda receives what the parameter's type gives it.** Otherwise it takes what it needs from around it, and the function that it is in forwards that:

```milo
Logs :: { log: String -> String }
log .{L: Logs} (s: String) := L.log s
brackets: Logs = { log s = "[$(s)]" }
indented .{L: Logs} -> Logs = { log s = L.log "  $(s)" }

section .{L: Logs} (title: String) (body: .{L: Logs} -> () -> String) -> String =
    L.log title <> body.{indented.{L}} ()

apply f x := f x

@expect = "[Users][  ana]"
received := (
    implicit brackets;
    section "Users" (\() => log "ana")
)

@expect_type = .{L: Logs} -> String -> String
captures name := apply (\n => log n) name
```

### Printing and Panics

The prelude has the effects that every program needs:

| Expression | What it needs |
|---|---|
| `println x` | `Writes $out`, and `Showable T` for the text |
| `eprintln x` | `Writes $err`, and `Showable T` |
| `panic "why"`, `x !!` | `Panics` |

`main` and tests are where they come from (the **root**). Everything in between passes them on: an inferred function takes them by itself, and one with a written type lists them.

```milo
@expect_type = .{W: Writes $out} -> String -> Status IoError
greet (name: String) := println "hello, $(name)"

listed .{W: Writes $out} (n: Int) -> Status IoError = println n

@expect_error = $unresolvedImplicit
not_listed (n: Int) -> Status IoError = println n

@expect_type = .{P: Panics} -> Option Int -> Int
force (o: Option Int) := o !!

@test
at_the_root () := (greet "ana"; listed 1; force (Some 2) == 2)
```

**A value outside of functions can't print,** because it is made once, before `main`. It can stop the program:

```milo
@expect_error = $unresolvedImplicit
printed := println 1

@expect = 3
forced := Some 3 !!
```

**A module of `Writes $out` takes the place of the terminal.** `Channel` is what keeps the two outputs apart, so it has to be there:

```milo
discard: Writes $out = { Channel :: $out; write _ = () }
refuse: Writes $out = { Channel :: $out; write text = Err (Other text) }

greet name := println "hello, $(name)"

@expect = ()
quiet := (implicit discard; greet "ana")

@expect = Err (Other "hello, ana\n")
refused := (implicit refuse; greet "ana")

@expect_error = $missingField
no_channel: Writes $out = { write _ = () }
```

`Writes $out` comes from a `Terminal`, so a module of that one replaces both outputs at once.

**A handler of `Panics` can say more, but not go on:** `panic` gives a `Void`, which nothing is.

```milo
in_brackets .{P: Panics} -> Panics = { panic message = P.panic "[$(message)]" }

@expect_error = $typeMismatch
goes_on: Panics = { panic _ = () }
```

`unreachable "why"` stops the program too, and needs nothing. It is for a place that is never reached.

### Input, Arguments, Time and Random Numbers

| Effect | What it has | What `main` gets |
|---|---|---|
| `Reads` | `read_line: () -> Fallible (Option String) IoError` | The next line of the input without its end, or `None` after the last one |
| `Args` | `args: () -> List String` | What was written after the name of the program |
| `Clock` | `now: () -> Int` | Milliseconds since the start of 1970, in UTC |
| `Entropy` | `entropy: () -> Int` | A number that nobody can guess, never negative |

The prelude has the functions `read_line ()` and `args ()`. It also has `print x`, which is `println x` without the new line. The other two are used through their module, since `now` and random numbers belong to the standard library:

```milo
@expect_type = .{W: Writes $out; R: Reads} -> String -> Fallible (Option String) IoError
ask (question: String) := (print question ?; read_line ())

Random :: { int_in: Range -> Int }

@implicit
from_entropy .{E: Entropy} -> Random = {
    int_in r = r.first + E.entropy () % (r.last - r.first + 1)
}

roll .{R: Random} () := R.int_in (1..=6)

discard: Writes $out = { Channel :: $out; write _ = () }
ana: Reads = { read_line () = Some "ana" }
three: Entropy = { entropy () = 3 }

@expect = (Some "ana", 4)
fixed := (
    implicit discard;
    implicit ana;
    implicit three;
    (ask "name? ", roll ())
)
```

**A test gets a fake root,** which is the same in every run: there is nothing to read, there are no arguments, the clock stands still at 0, and the random numbers are always the same ones.

```milo
now .{C: Clock} () := C.now ()

@test
in_a_test () := (read_line () ?) == None and args () == [] and now () == 0
```

**`Interacts` is all of them,** and one module can stand for several:

```milo
Console :: Terminal & Reads

console: Console = {
    print _ text = Err (Other "on the console: $(text)")
    read_line () = Some "typed"
}

@expect = (Err (Other "on the console: hi\n"), Some "typed")
both := (implicit console; (println "hi", read_line ()))
```

**Reading and writing can fail** with an `IoError`, for example when nobody reads what the program writes any more (`BrokenPipe`), or when a disk is full. A loop or a block that prints stops there, and `main` ends with that error.

| `IoError` | |
|---|---|
| `NotFound path`, `AlreadyExists path`, `PermissionDenied path`, `IsDirectory path`, `NotEmpty path`, `Closed path` | Only files give these, which don't exist yet |
| `BrokenPipe` | Nobody reads the output any more |
| `Other why` | Anything else, in the words of the operating system |

They are names like `Some`: a file that declares its own `Closed` or `Other` hides these.

```milo
Door ::= Closed | Ajar Int deriving Showable

@expect = "Closed"
mine := show Closed

message .{E: Error 'E} (e: 'E) := E.error e

@expect = "not found: notes.txt"
explained := message (NotFound "notes.txt")
```

## Implicits of Other Modules

`use` activates the implicits that a module exports, in the scope that it is in. `import` doesn't, since it only gives a value.

```milo
// showing.milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "#$(x)" }

// Only for this file.
@private
@implicit
show_string: Showable String = { show s = "'$(s)'" }

quoted (s: String) := "<$(display s)>"

loud := {
    @implicit
    loud_int: Showable Int = { show x = "$(x)!" }
}
```

```milo
use "./showing.milo" { display, quoted, loud }

@expect = "#1"
from_the_file := display 1

// `$(…)` finds `show_string` too, so there are two pairs of quotes.
@expect = "<''a''>"
inside_the_file := quoted "a"

// This is the one of the prelude.
@expect = "a"
private_there := display "a"

// A block is a scope of its own, so this one comes first. It wraps the `show_int` around it.
@expect = "#1!"
from_a_module := (
    use loud;
    display 1
)
```

| Form | What it activates |
|---|---|
| `use m`, `use m as n`, `use m { a, b }`, `use m.*` | Every implicit that `m` exports |
| `use m except implicit` | Nothing |
| `use implicit m` | Every implicit, and it brings in no names |

```milo
use "./showing.milo" as s except implicit

@expect = "1"
off := s.display 1

@expect = "#1"
on := (
    use implicit s;
    s.display 1
)
```

- **What a file uses, it doesn't export.** To pass an implicit on, register it again with `implicit s.show_int`. It is still the same module, so having it twice is not ambiguous.
- **A signature can export implicits too,** with `@implicit` on a member: `Units :: { Unit: Type; @implicit show_unit: Showable Unit }`. That is how an abstract type comes with its instances.
- **The compiler has to know what the module has:** it is a file, a module written out in braces, or it has a signature. For any other, `use implicit m` is `$unknownMembers`, and plain `use m` activates nothing.

## The Prelude

The prelude is a Milo file, [`std/prelude.milo`](../std/prelude.milo), that the compiler has inside it. Its names and implicits are in a scope outside of every file, so whatever a file declares comes first.

| Name | What it is |
|---|---|
| `Showable T :: { show: T -> String; inside?: (T, Place) -> String }` | For every built-in type but functions |
| `Eq T :: { eq: (T, T) -> Bool }` | For the same types |
| `Ord T :: { compare: (T, T) -> Ordering }` | For `Int`, `Float`, `String` and lists |
| `Hash T :: { equality: Eq T; hash: T -> Int }` | For what has an `Eq` |
| `Error E :: { error: E -> String }` | For `IoError` |
| `Sequence S :: { Item: Type; uncons: S -> Nil \| Cons Item S }` | For lists, ranges and strings |
| `Try T :: { Value: Type; Failure: Type; split: T -> Continue Value \| Break Failure }` | For `Fallible`, `Result`, `Option` and `Nullable` |
| `map_err x f` | Changes the error in an `Err` |
| `unreachable why` | Stops the program, for a place that is never reached |

```milo
largest .{O: Ord 'T} (x: 'T) (y: 'T) :=
    if O.compare x y is Greater then x else y

@expect = "pear"
word := largest "apple" "pear"

display .{S: Showable 'T} (x: 'T) := S.show x

@expect = "[[1, 2], []]"
from_the_prelude := display [[1, 2], []]

// A list needs its items to be `Showable`, and the closest one is chosen for them.
implicit Showable Bool = { show b = if b then "yes" else "no" }
@expect = "[yes, no]"
partly_ours := display [True, False]

@expect = Err "not found: 7"
explained := map_err (Err 7) (\code => "not found: $(code)")
```

**What fits is decided by the signature's members, not by its name.** The prelude's implicits also fit a signature of yours that says the same:

```milo
Pretty T :: { show: T -> String }
pretty .{P: Pretty 'T} (x: 'T) := P.show x

@expect = "42"
fits := pretty 42
```

## Operators and Text

| Expression | What it needs |
|---|---|
| `a == b`, `a != b` | `Eq T` |
| `a < b`, `a <= b`, `a > b`, `a >= b` | `Ord T` |
| `show x`, `println x`, `eprintln x`, `"$(x)"` | `Showable T`, and [an effect](#printing-and-panics) to print |

They find an implicit like any function that asks for one, so a type of yours needs an instance. [`deriving`](#deriving-instances) writes it:

```milo
Suit ::= Hearts | Spades deriving Eq, Ord, Showable
Card ::= Card Suit Int deriving Eq, Ord, Showable
Plain ::= Plain Int

@expect = True
same := Card Spades 3 == Card Spades 3

// The first part that differs decides.
@expect = True
lower := Card Hearts 12 < Card Spades 2

@expect = "[Card Hearts 12]"
text := show [Card Hearts 12]

@expect_error = $unresolvedImplicit
not_comparable := Plain 1 == Plain 1

@expect_error = $unresolvedImplicit
not_showable := "$(Plain 1)"
```

**An instance of yours comes first,** also inside a list or a constructor:

```milo
@implicit
in_hex: Showable Bool = { show b = if b then "0x1" else "0x0" }

@expect = "0x1, [0x0], Some 0x1"
text := "$(True), $([False]), $(Some True)"
```

**A function passes on what it needs,** so one definition works for every type that has an instance. With a type written, nothing is left to pass on:

```milo
@expect_type = .{O: Ord 'A} -> ('A, 'A) -> 'A
larger a b := if a > b then a else b

@expect_type = (Int, Int) -> Int
larger_int (a: Int) (b: Int) := if a > b then a else b

// A lambda with a name does the same.
@expect_type = .{S: Showable 'A} -> 'A -> String
shout := \x => "$(x)!"

@expect = ("pear", 7, "[1]!")
used := (larger "apple" "pear", larger_int 7 3, shout [1])
```

A function that says its result has to list what it needs, or give its parameters a type:

```milo
@expect_error = $unresolvedImplicit
unlisted a b -> Bool = a == b

listed .{E: Eq 'T} (a: 'T) (b: 'T) -> Bool = a == b
```

- **Text inside other values has quotes:** `show "a"` is `a`, and `show ["a"]` is `["a"]`. A negative number after a constructor has parentheses: `Some (-1)`.
- **Two types with no value in common can't be equal,** so comparing them is an error and not `False`:

```milo
port := 80

@expect_error = $neverEqual
as_text := port == "80"

@expect_error = $neverEqual
atoms := $red == $blue

// These have `None` in common.
either (a: Option Int) (b: Option String) := a == b
@expect = True
both_empty := either None None
```

**A `Float` that is no number** isn't equal to anything, also not to itself, and has no order. All of `<`, `<=`, `>`, `>=` and `==` are `False` for it, in every function:

```milo
nan := 0.0 / 0.0
in_order a b := a <= b or a > b

@expect = (False, False, True)
direct := (nan < 1.0, nan >= 1.0, nan != nan)

@expect = (False, True)
generic := (in_order nan 1.0, in_order 2.0 1.0)
```

`a > b` asks `Ord` for `compare b a`, which is what makes that work. `a` is still evaluated first.

**Built-in types cost nothing.** Where the compiler knows that a type is built in, and no instance of yours comes first, `==` and `<` are one instruction. So are the operators below.

## Arithmetic for Your Types

| Expression | What it needs | Member |
|---|---|---|
| `a + b`, `a - b`, `a * b`, `a / b`, `a % b` | `Add A B`, `Sub A B`, `Mul A B`, `Div A B`, `Rem A B` | `add`, `sub`, `mul`, `div`, `rem` |
| `a <> b` | `Concat A B` | `concat` |
| `-a` | `Neg T` | `neg` |

All but `Neg` say what the result is, with a type `R`. The prelude has them for `Int` and `Float`, and `Concat` for strings and lists.

```milo
Vec ::= Vec Float Float deriving Showable

implicit Add Vec Vec = {
    R :: Vec
    add (Vec x y) (Vec a b) = Vec (x + a) (y + b)
}
implicit Mul Vec Float = {
    R :: Vec
    mul (Vec x y) k = Vec (x * k) (y * k)
}
// The dot product.
implicit Mul Vec Vec = {
    R :: Float
    mul (Vec x y) (Vec a b) = x * a + y * b
}

@expect = "Vec 3.0 4.0"
moved := show (Vec 1.0 2.0 + Vec 1.0 1.0 * 2.0)

@expect = 5.0
length_squared := Vec 1.0 2.0 * Vec 1.0 2.0
```

**A function works for every type that has the instance.** What it needs is in its type, like with `==`:

```milo
implicit Add (Option Int) Int = {
    R :: Option Int
    add a n = case a of
        | Some x => Some (x + n)
        | None => None
}

@expect_type = .{S: Add 'A Int} -> 'A -> S.R
next x := x + 1

@expect = (4, 1.5, Some 3)
used := (next 3, 0.5 + 1.0, next (Some 2))

@expect_type = .{S: Add 'A 'B} -> ('A, 'B) -> S.R
plus := (+)

@expect_error = $unresolvedImplicit
mixed := next 1.0
```

- **`Int` and `Float` still don't mix.** `1 + 2.0` is `$mixedOperands`, unless you write an `Add Int Float`.
- **A program that never names one of these signatures** has nothing but numbers, strings and lists to combine. Its functions then say so: `next x := x + 1` is `('A & Number) -> 'A | Int`.
- **A function with a written type** that leaves a parameter open takes numbers there, unless it lists what it needs:

```milo
implicit Mul String Int = { R :: String; mul s n = if n <= 0 then "" else s <> s * (n - 1) }

square .{S: Mul 'T 'T} (x: 'T) -> S.R = x * x

// `n` is an `Int`, because that is what goes with `x`.
power (x: Int) n -> Int = if n == 0 then 1 else x * power x (n - 1)

@expect = (9, 8, "ababab")
used := (square 3, power 2 3, "ab" * 3)
```

### Defining an Operator

`(*)` is the function that `*` calls. Defining it changes what `*` means in the scope of the definition, whatever the implicits say:

```milo
ranges := {
    (-) from to := "$(from) to $(to)"
    morning := 8 - 12
}

@expect = ("8 to 12", -4)
used := (ranges.morning, 8 - 12)
```

- **Inside its own definition, the operator is already the new one,** because functions see themselves. `(+) a b := a + b` never ends.
- **Each operator is on its own:** defining `(==)` doesn't change `!=`.
- **Arithmetic, `<>` and comparisons can be defined.** `and`, `or`, pipes, `>>`, `<<` and `??` mean the same everywhere (`$notOverloadable`).

## Looping Over Your Types

`for x in s` works for every type that has a `Sequence`. Its `uncons` gives the first item and what is left:

```milo
Countdown ::= Countdown Int

implicit Sequence Countdown = {
    Item :: Int
    uncons (Countdown n) = if n == 0 then Nil else Cons n (Countdown (n - 1))
}

@expect = Err 2
stopped := for n in Countdown 5 => (if n == 2 then Err n else ())
```

- **Lists, ranges and strings** have one in the prelude, and a loop over them makes nothing on the way.
- **A function that doesn't write its type asks its caller.** One that does lists `Sequence`, and `Q.Item` is the type of the items:

```milo
Countdown ::= Countdown Int
implicit Sequence Countdown = {
    Item :: Int
    uncons (Countdown n) = if n == 0 then Nil else Cons n (Countdown (n - 1))
}

@expect_type = .{Q: Sequence 'A} -> ('A, Q.Item -> Any) -> ()
each xs f := for x in xs => f x

to_list .{Q: Sequence 'S} (s: 'S) -> List Q.Item = case Q.uncons s of
    | Nil => []
    | Cons x rest => [x, ..to_list rest]

@expect = [[3, 2, 1], [7, 8]]
lists := [to_list (Countdown 3), to_list (7..=8)]

@expect = ["h", "i"]
letters := to_list "hi"
```

- **An instance can be made from another**, as any implicit can:

```milo
Doubled S ::= Doubled S

@implicit
sequence_doubled .{Q: Sequence 'S & { Item :: Int }} -> Sequence (Doubled 'S) = {
    Item :: Int
    uncons (Doubled s) = case Q.uncons s of
        | Nil => Nil
        | Cons x rest => Cons (x * 2) (Doubled rest)
}

@expect = Err 6
found := for x in Doubled (1..=10) => (if x > 5 then Err x else ())
```

- **A loop goes over one kind of sequence.** For a `List Int | Range`, both of the prelude's, that is no problem. With a type of yours in the union, use `case` first.
- **What has no `Sequence`** can't be walked:

```milo
@expect_error = $typeMismatch
over_a_number () := for x in 5 => println x
```

## Types That Take Types

`map` works for every type that holds values: a list, an option, or one of yours. A function can say so with a type variable that is given a type, `'F 'A`:

```milo
@expect = [2, 3]
listed := [1, 2] |> map (\x => x + 1)

@expect = Some "1"
optional := Some 1 |> map show

lengths .{M: Functor 'F} (xs: 'F (List 'A)) -> 'F Int = M.map xs (\x => length x)

length xs := case xs of
    | [] => 0
    | [_, ..rest] => 1 + length rest

@expect = (Some 2, [1, 0])
both := (lengths (Some [1, 2]), lengths [[1], []])
```

Here `'F` is `List` or `Option`, and `Functor 'F` is a signature with a [parameter that takes a type](./06-types-in-modules.md#types-that-take-types). The prelude has two of them:

| Signature | Its functions | What the prelude has for every one |
|---|---|---|
| `Functor F` | `map: (F 'A, 'A -> 'B) -> F 'B` | `map xs f` |
| `Applicative F`, which is a `Functor` too | `pure: 'A -> F 'A`<br>`apply: (F 'A, F ('A -> 'B)) -> F 'B` | `pure x`<br>`lift2 xs f ys` |

`List` and `Option` have both. `lift2` combines two of them with a function of two parameters:

```milo
@expect = Some 30
sum: Option Int = Some 10 |> lift2 (+) (Some 20)

@expect = [11, 21, 12, 22]
every_pair := lift2 [1, 2] (+) [10, 20]

@expect = ([5], Some 5)
made: List Int * Option Int = (pure 5, pure 5)
```

- **An instance names the type without its argument:**

```milo
Tree T ::= Leaf | Node (Tree T) T (Tree T)

implicit Functor Tree = {
    map tree f = case tree of
        | Leaf => Leaf
        | Node l x r => Node (map l f) (f x) (map r f)
}

@expect = Node Leaf "1" (Node Leaf "2" Leaf)
shown := Node Leaf 1 (Node Leaf 2 Leaf) |> map show
```

- **A function that doesn't write its type asks its caller,** as with any implicit:

```milo
@expect_type = .{M: Functor 'F} -> 'F 'A -> 'F (Some 'A)
wrapped xs := map xs (\x => Some x)
```

- **Your own signatures work the same way,** also with a type that takes two:

```milo
Bifunctor (F: (Type, Type) -> Type) :: { bimap: (F 'A 'B, 'A -> 'C, 'B -> 'D) -> F 'C 'D }

Either A B ::= Left A | Right B

implicit Bifunctor Either = {
    bimap e f g = case e of
        | Left a => Left (f a)
        | Right b => Right (g b)
}

swap_sign .{B: Bifunctor 'F} (e: 'F Int Int) -> 'F Int Int = B.bimap e (\x => -x) (\x => -x)

@expect = [Left (-1), Right 2]
swapped := (
    es: List (Either Int Int) = [Left 1, Right (-2)];
    es |> map (\e => swap_sign e)
)
```

**Only a type with a name fits.** `'F` is found by the name of a `::=` type, a constructor, or an abstract type. `Some 1` belongs to `Option`, but `Nullable Int` is only the union `Int | None`, and `Result` and `Fallible` are unions too:

```milo
maybe: Nullable Int = 5

@expect_error = $typeMismatch
unnamed := map maybe (\x => x + 1)
```

**Something has to say which type is meant.** `pure 5` alone could be any of them. A type, or a pattern, does:

```milo
@expect_error = $ambiguousImplicit
which := pure 5

@expect = 5
by_pattern := case pure 5 of
    | Some n => n
    | None => 0
```

**A type variable always takes the same number of types:**

```milo
@expect_error = $arityMismatch
f (xs: 'F Int) (x: 'F) := xs
```

## Failing With Your Types

`?`, `?!`, `!!` and `??` work on a type of yours that has a `Try`. Its `split` says whether a value is a success, and what is in it:

```milo
Validation T E ::= Valid T | Invalid E

implicit Try (Validation 'T 'E) = {
    Value :: 'T
    Failure :: Invalid 'E
    split v = case v of
        | Valid x => Continue x
        | Invalid e => Break (Invalid e)
}

positive (n: Int) := if n > 0 then Valid n else Invalid "$(n) isn't positive"

@expect_type = (Int, Int) -> Validation Int String
add a b := (
    x := positive a ?;
    y := positive b ?;
    Valid (x + y)
)

@expect = [Valid 5, Invalid "0 isn't positive"]
sums := [add 2 3, add 2 0]

@expect = 7
replaced := positive 0 ?? 7
```

- **What fails leaves as it is.** `?` gives the block what is in the `Break`, so a block can fail with an `Invalid` and with an `Err`.
- **The compiler knows the standard types by itself:** what is in the [table of failures](02-functions-and-control.md) comes first, and an instance of yours changes nothing there. A `Validation Int String | Err $offline` has an `Err`, so only that fails.
- **Generic code still fails only with `Err`.** `x ?? 0` in a function that takes anything does the same for a `Validation` as for a number.
- **Loose statements don't use `Try`.** `positive 0;` goes on to the next statement, with a warning about the value that is dropped.
- **Without a `Try`**, the type can't fail, which is the `useless_try` warning. For a union of your type and another, use `case` first.

A function can also ask for a `Try`. Then the standard types fit too, each by the kind that it is:

```milo
or_else .{T: Try 'M} (x: 'M) (d: T.Value) -> T.Value = case T.split x of
    | Continue v => v
    | Break _ => d

@expect = [1, 2]
of_options := [or_else (Some 1) 5, or_else None 2]

parse s := if s == "one" then 1 else Err "not a number"

@expect = [1, 0]
of_errors := [or_else (parse "one") 0, or_else (parse "?") 0]
```

## Messages of Errors

When `main` ends with an `Err e`, the program prints a message and its exit code is 1. The message comes from the `Error` of `e`:

```milo
LoadError ::= Missing String | Broken Int

implicit Error LoadError = {
    error e = case e of
        | Missing name => "there is no $(name)"
        | Broken line => "line $(line) makes no sense"
}

load name := if name == "ok" then 1 else Err (Missing name)

main () := (
    x := load "config" ?;
    println x
)
```

```text
$ milo run load.milo
error: there is no config
```

- **Tests and `!!` use it too:** `test failed: there is no config`, and ``unwrap `!!` failed: there is no config``.
- **No `Error` is needed.** Without one, the value is shown as it is: `error: Missing "config"`. That is also what generic code does, so `x !!` in a function that takes any `x` doesn't ask its callers for an `Error`.
- **In a union of errors, each has its own message.** Above, `println` can fail with an `IoError`, which has one in the prelude. A case without one is shown as it is.
- **`Err ()`** says nothing, so the message is only `error`.
- **`main ()` itself still gives the value**, when something else calls it.

## Deriving Instances

`deriving` after a type gives it instances made from its parts, for `Eq`, `Ord`, `Hash` and `Showable`:

```milo
same .{E: Eq 'T} (a: 'T) (b: 'T) := E.eq a b
order .{O: Ord 'T} (a: 'T) (b: 'T) := O.compare a b
display .{S: Showable 'T} (x: 'T) := S.show x

Server :: { host: String; port: Int } deriving Eq, Showable
Priority ::= Low | Mid Int | Urgent deriving Eq, Ord, Showable
Tree T ::= Leaf | Node (Tree T) T (Tree T) deriving Eq

db: Server = { host = "db"; port = 80 }

@expect = "{ host = \"db\"; port = 80 }"
shown := display db

@expect = "Some (Mid (-1))"
nested := display (Some (Mid (-1)))

// Constructors and fields go in the order that they are written.
@expect = (Less, Less)
ordered := (order Low (Mid 9), order (Mid 1) (Mid 2))

@expect = (True, False)
trees := (same (Node Leaf 1 Leaf) (Node Leaf 1 Leaf), same Leaf (Node Leaf 1 Leaf))
```

**It is short for `implicit Eq Server = derive`.** Write that for a type of another file, or to make an instance that a signature asks for. The instances are ordinary implicits: `use` activates those of another file.

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

Password ::= Password String
implicit Showable Password = { show _ = "***" }

// What a part has by hand is used.
Login :: { user: String; password: Password }
implicit Showable Login = derive
ann: Login = { user = "ann"; password = Password "secret" }

@expect = "{ user = \"ann\"; password = *** }"
shown := display ann
```

**Tuples, atoms and unions don't ask.** They have instances when their parts do. Unions and atoms have no `Ord`:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x
id: Int | String = "a"

@expect = ("(1, $on)", "a", "[1, \"b\", None]", "[]")
shown := (display (1, $on), display id, display [1, "b", None], display [])
```

**When a part has no instance, the error is at the `deriving`:**

```milo
@expect_error = $cannotDerive
Handler :: { name: String; run: () -> () } deriving Eq

// The message has to be written by a person.
@expect_error = $cannotDerive
NotFound ::= NotFound String deriving Error

// Equal values must have the same hash.
@expect_error = $cannotDerive
Name ::= Name String deriving Hash
```

**A derived instance is only for modules with exactly its fields.** Otherwise a `Point`'s `Eq` would compare two `Point3` and ignore `z`:

```milo
same .{E: Eq 'T} (a: 'T) (b: 'T) := E.eq a b
Point :: { x: Int; y: Int } deriving Eq
Point3 :: { x: Int; y: Int; z: Int }
p: Point3 = { x = 1; y = 2; z = 3 }

@expect_error = $unresolvedImplicit
compared := same p p
```

**A sealed type exports its instances** as `@implicit` members of its signature. `summon` gives what the search finds:

```milo
same .{E: Eq 'T} (a: 'T) (b: 'T) := E.eq a b
Clock :: { Time: Type; @implicit eq_time: Eq Time; at: (Int, Int) -> Time }

clock :> Clock = {
    Time :: Int
    eq_time = summon
    at hours minutes = hours * 60 + minutes
}
use implicit clock

@expect = True
equal := same (clock.at 1 30) (clock.at 0 90)
```

- **`Option` has no `Ord`,** so a module with optional fields can't derive one.
- **A recursive `::` union** (`Json :: None | Int | List Json`) gets no instance. With `::=` it can derive one.

## Functions That Carry No Effects

**An ordinary `A -> B` may carry an effect,** because it can use a module from where it was made. A function that runs its calls in any order, or keeps their results, can ask for one that doesn't, with `Pure`:

```milo
parallel_map: (List (Pure 'A), Pure ('A -> 'B)) -> List 'B
parallel_map xs f = case xs of
    | [] => []
    | [x, ..rest] => [f x, ..parallel_map rest f]

double (x: Int) -> Int = x * 2

@expect = [2, 4]
doubled := parallel_map [1, 2] double

@expect_error = $impureCapture
printed (xs: List Int) := parallel_map xs (\x => println x)
```

**A function is pure if everything it uses from outside is.** Nobody has to say it for a definition: the compiler knows what `double` uses, also when its type is written. For a parameter it only knows the type:

```milo
twice (f: Pure (Int -> Int)) -> Pure (Int -> Int) = \x => f (f x)

@expect = 12
quadrupled := (twice (\x => x * 2)) 3

@expect_error = $impureCapture
twice_any (f: Int -> Int) -> Pure (Int -> Int) = \x => f (f x)

@expect_error = $impureValue
passed_on (f: Int -> Int) := twice f
```

- **`$impureCapture`** is a function that uses something impure. It says what, and through which other functions.
- **`$impureValue`** is any other value that isn't pure.

**`Pure T` works for every type,** and changes nothing for plain data: `Pure Int` is `Int`. `Pure (List T)` is `List (Pure T)`, and in `Pure { run: () -> () }` it is `run` that is pure. `'T`, `Any` and the types that only a module knows can be anything, so they need the word:

```milo
Widget :: {
    State: Type
    state: State
    render: State -> String
}

Lazy T :: Pure (() -> T)

later (w: Pure Widget) -> Lazy String = \() => w.render w.state

@expect_error = $impureCapture
later_any (w: Widget) -> Lazy String = \() => w.render w.state

@expect = "3"
rendered := (later { State :: Int; state = 3; render n = "$(n)" }) ()
```

**What a function is given doesn't count,** only what it brings along. So a function that takes a module can be pure, and one that ends an effect inside is pure too:

```milo
Logs :: { log: String -> () }

info .{L: Logs} (text: String) := L.log text

/// `f` can log, with the `Logs` from here, and do nothing else.
run_quietly: Pure (.{L: Logs} -> () -> Pure 'T) -> 'T
run_quietly f = (
    implicit Logs = { log _ = () };
    f ()
)

@expect = 42
answer := run_quietly (\() => (info "working"; 42))

/// The function that it gives back would keep the `Logs`.
@expect_error = $impureCapture
kept () := run_quietly (\() => (\() => info "later"))
```

**Signatures about types are `Pure`:** `Showable`, `Eq`, `Ord`, `Hash`, `Error` and the ones of the operators. So a pure function can use them, and an instance can't print. `Panics` is one too: a pure function can stop the program, and it doesn't have to end.

## Functions as Values

A function that needs implicits can be passed along. If the place that it goes to gives none, they are decided there and then:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }

map xs f := case xs of
    | [] => []
    | [x, ..rest] => [f x, ..map rest f]

@expect = ["1", "2"]
strings := map [1, 2] display

// Another name for it still needs what it needs.
to_text := display

@expect = "3"
later := to_text 3
```

## Surprising Cases

**Two activations in one block are the same scope.** To replace a handler, open a block:

```milo
Logs :: { log: String -> String }
log .{L: Logs} (s: String) := L.log s
brackets: Logs = { log s = "[$(s)]" }
indented .{L: Logs} -> Logs = { log s = L.log "  $(s)" }

@expect_error = $ambiguousImplicit
same_block := (
    implicit brackets;
    implicit indented.{brackets};
    log "a"
)

@expect = "[  a]"
own_block := (
    implicit brackets;
    (
        implicit indented;
        log "a"
    )
)
```

**A function sees the implicits of the place where it is written,** not those of its callers, unless it forwards. `stars` has nothing left to ask for:

```milo
display .{S: Showable 'T} (x: 'T) := S.show x

@implicit
show_int: Showable Int = { show x = "$(x)" }
loud: Showable Int = { show x = "$(x)!" }

stars (x: Int) := "*$(display x)*"
any_stars x := "*$(display x)*"

@expect = "*1*"
decided_already := (implicit loud; stars 1)

@expect = "*1!*"
decided_here := (implicit loud; any_stars 1)
```

**An instance doesn't find itself for its own type.** Inside its definition it comes last, so it can wrap the one that it replaces:

```milo
@implicit
in_euros: Showable Int = { show x = "€$(x)" }

@expect = "€5"
price := "$(5)"
```

**A module without a name for its type can be derived too.** Nothing is derived without asking, also not for `{ x := 1 }`:

```milo
@expect_error = $unresolvedImplicit
unasked := show { x := 1 }

implicit Showable { y: Int } = derive
@expect = "{ y = 1 }"
asked := show { y := 1 }
```

**A producer that needs more and more never ends,** so it doesn't count as one that fits:

```milo
Loops T :: { loop: T -> String }
run .{L: Loops 'T} (x: 'T) := L.loop x

implicit .{L: Loops (List 'T)} -> Loops 'T = { loop x = L.loop [x] }

@expect_error = $unresolvedImplicit
endless := run 1
```

**Every clause has the same implicit parameters.** Write them in the first one:

```milo

@implicit
show_int: Showable Int = { show x = "$(x)" }

all .{S: Showable 'T} [] := ""
all [x, ..rest] := S.show x <> all rest

@expect = "12"
joined := all [1, 2]
```

## Not Yet Implemented

- **The other signatures of the standard library.** `Files`, `Logs` and the others don't exist yet. A parameter such as `.{F: Files}` is accepted and does nothing, and using `F` is `$unknownType`. A file can declare its own.
- **The files of `Interacts`.**
