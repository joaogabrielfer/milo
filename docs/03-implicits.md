# 3. Modular Implicits and Effects

Modular implicits provide ad-hoc polymorphism, generic programming, dependency injection, operator overloading, and tracked effects using the same module system—with zero separate trait, typeclass, or algebraic-effect mechanism.

## Core Model

- **Static and lexical:** Implicit arguments are resolved at compile time from the active lexical candidate set and elaborated into explicit module arguments in the core language.
- **Visibility ≠ eligibility:** Having a module in scope does not make it eligible for implicit search. Candidates must be registered explicitly via `@implicit`, `implicit`, or `use`.
- **No global coherence requirement:** Multiple implementations of `Showable Int` can exist; lexical scoping and explicit `.{...}` selection choose which one applies.
- **Runtime evidence allowed:** Static selection picks *which* module is passed; the module itself may contain runtime closures or values.

## Declaring and Registering Implicits

Three forms cover named definitions, anonymous definitions, and activating existing modules:

1. **`@implicit`** — attribute on a **named** definition. It registers the definition throughout its scope (order does not matter, as with any sibling) and exports it at public module boundaries unless marked `@private`.
2. **`implicit T = { … }`** (or **`implicit .{…} -> T = { … }`**) — defines an **anonymous** implicit instance or generic producer. At module level it is order-independent and exported (attach `@private` to keep it local).
3. **`implicit expr`** — a statement that activates an existing module expression from that point to the end of the enclosing block or module (for re-exports or scoped overrides). **`implicit e` resolves `e` before activating it**, just as value bindings never see themselves, so a wrapper can wrap the active handler it replaces (`implicit at_least Warn`).

```text
Showable T :: Pure {                          // `Pure`: see Higher-Order Purity below
    show: T -> String
}

// 1. Named public implicit (exported on `use`):
@implicit
show_int: Showable Int = {
    show x = std.int.to_string x
}

// 2. Named private implicit (active locally, not exported):
@private
@implicit
local_show: Showable Int = {
    show _ = "local"
}

// 3. Anonymous implicit:
implicit Error $timeout = {
    error _ = "operation timed out"
}

// 4. Generic implicit producer (named, LHS style):
@implicit
showable_list .{S: Showable 'Item} -> Showable (List 'Item) = {
    show xs = "[" <> (xs |> map S.show |> join ", ") <> "]"
}

// 5. Anonymous generic implicit producer:
implicit .{S: Showable 'T} -> Showable (Option 'T) = {
    show = \
        | Some x => "Some $(S.show x)"
        | None => "None"
}

// 6. Activating / re-exporting an existing module:
implicit std.list.showable_list
```

## Implicit Parameters and Explicit Arguments (`.{...}`)

Implicit parameters are declared with `.{…}` after the function name, and supplied explicitly with the same token at call sites. The `.{` token is recognized with or without surrounding whitespace and never conflicts with a module literal argument (`div { class = $card }`):

```text
show .{S: Showable 'T} (x: 'T) := S.show x

show 42                                    // resolves show_int automatically
show.{alt_show_int} 42                     // positional explicit argument
show.{S = alt_show_int} 42                 // named explicit argument
show.{=S} 42                               // field pun: .{S = S}
show.{showable_list.{alt_show_int}} [1, 2, 3]
```

- **A parameter list is a signature.** `.{S: KvStore 'K 'V; SK: Showable 'K}` reads like a signature with two members, and the function's type is written the same way: `.{S: Showable 'T} -> 'T -> String`.
- **An explicit argument is a module literal** that implements part of that signature. Names refer to declared parameters, so they use `=` (and support `=name` punning): `logged_store.{S = postgres_users}`.
- **The positional form** `.{m1, m2}` fills parameters in order.
- **Parameters you leave out** are resolved implicitly as usual.
- **With several clauses,** only the first has to write `.{…}`. Its names are in scope in all of them.

## Resolution Rules

1. **Structural subsumption:** A candidate `C` is eligible for required signature `Req` if `C`'s signature is a structural subtype of `Req` (`Sig(C) <: Req`).
   - Example: registering `option_ops: Applicative Option` automatically satisfies `Functor Option`, since `Applicative Option <: Functor Option`.
   - **Intersection requirements:** an intersection requirement (such as `.{C: Terminal & Reads}`) must be satisfied by a **single** candidate; the compiler never stitches two separate candidates together.
2. **Recursive search:** Generic implicit producers (like `showable_list`) are applied recursively during search (e.g., building `Showable (List (List Int))` from `showable_list` and `show_int`). Search detects cycles and terminates.
   - **A producer that needs what it gives wraps the one outside it.** With `indented .{L: Logs} -> Logs`, `implicit indented` adds to the handler that was active.
3. **Ambiguity & shadowing:**
   - **Same lexical level:** Two distinct eligible candidates are always a compile-time ambiguity error (`$ambiguousImplicit`). There is no ranking by specificity, and a direct implementation does not beat a producer. Resolve with an explicit `.{...}` or by moving one candidate into a narrower scope. Two `implicit e` in one block are at the same level, so replacing a handler takes a nested block.
   - **Inner lexical scope:** A candidate registered in an inner scope shadows outer candidates matching the same requirement.
   - **The prelude is the outermost scope,** so any candidate in a file shadows a prelude candidate instead of conflicting with it.
   - **Idempotency:** Using the same module more than once does not create duplicate conflicting candidates (tracked by module identity; each evaluation of a `:>` seal is a new identity, [§2](./02-types-and-modules.md#sealing-and-constructor-identity-are-generative)).
   - **Shadowing a used module:** Shadowing or rebinding a module name introduced by `use` does **not** deactivate the implicits that `use` activated; implicit eligibility tracks lexical activation, not the variable name.
4. **Higher-kinded requirements match by name:** `Functor 'F` is matched against named type-function applications only ([§2](./02-types-and-modules.md#generic-type-variables)).
5. **Definition-site checking:** A polymorphic function is checked against its own declared implicit parameters, never against arbitrary unresolved call-site names.

## Effects Through Implicit Forwarding

Milo tracks side effects using the exact same modular implicit machinery—no separate effect-row syntax or `perform` keyword:

- **An effect is a signature**, named in the third person: `Writes $out`, `Reads`, `Args`, `Clock`, `Entropy`, `Terminal`, `Files`, `Logs`. Type parameters or type members (like `Channel :: $out` vs. `$err`) distinguish separate channels of the same effect.
- **An operation is an ordinary forwarding wrapper:** `println .{S: Showable 'T; W: Writes $out} (x: 'T) -> Status IoError`.
- **A handler is an ordinary module** that ends an effect (`std.io.discard`), wraps the active handler (`std.log.at_least Warn`), or scopes a block (`std.io.section`).
- **Purity is a type fact:** a binding with no remaining effect requirements is pure, so `@expect`, docs, and the live environment can run and re-run it safely.

### Forwarding Rules

An **inferred definition (`:=`)** forwards every implicit requirement it cannot resolve locally—**concrete requirements (`Writes $out`, `Logs`) as well as generic ones (`Add 'A 'B`)**—by taking them as implicit parameters of its own. Mutually recursive inferred functions in a module infer their combined requirements over each strongly connected component (SCC).

| Construct | Unresolved implicit requirement |
|---|---|
| Inferred function (`:=`) | Forwarded as an implicit parameter of the function. |
| Inferred lambda (`\ … => …`) | **Bidirectional:** if the lambda's expected type declares a matching implicit parameter (as in `section`), the lambda **receives** it; otherwise (as in `map`), the lambda resolves it in the enclosing scope and **forwards** it to the enclosing function. |
| Checked definition (`-> R =`, `: T =`, or declared first) | Compile error unless listed in its declared `.{…}` parameters. Checked signatures explicitly state their effects. |
| Value binding (including top-level values) | Compile error: there are no parameters to forward to. Top-level effects are impossible, not just discouraged. The exception is `Panics`, which the root provides for top-level values. |
| `main` and `@test` | Resolved against the root scope (`Interacts`). Error if the root cannot satisfy it (e.g. a missing `Showable Foo`). |

```text
greet name := println "hello, $(name)"
// Inferred: .{W: Writes $out} -> String -> Status IoError

// Lambda captures W and forwards it to `greet_all`:
greet_all names := names |> map (\n => greet n)

// Lambda receives W from `section`'s expected type (so `section` can pass an indented writer):
report () := std.io.section "Users" (\() => println "ana")

// Ending an effect locally makes `quiet` pure (no `Writes $out` requirement):
quiet () := (
    implicit std.io.discard;
    greet "ana"
)

// Wrapping the active handler (`implicit` resolves `at_least Warn` before activating it):
quiet_save path := (
    implicit std.log.at_least Warn;
    save path
)
```

- **Accidental forwarding:** if you forget a `use` for a concrete implicit (such as `Showable Foo`) inside an inferred function, it forwards upward until it hits a checked signature or `main`. The compiler's unresolved-implicit diagnostic reports the full forwarding chain so the missing import is easy to locate.

### The Root Scope (`Interacts`)

The real world enters at the root, organized in three layers so ordinary functions only depend on the narrow effects they actually use:

| Layer | Signatures | Who names them |
|---|---|---|
| **Root** | `Interacts :: Terminal & Reads & Args & Clock & Entropy & Panics & { files: Files }` | Only `std.root` and the runtime / test runner. |
| **Base** | `Terminal`, `Reads`, `Args`, `Clock`, `Entropy`, `Files` | Default handlers (e.g. `terminal_out .{T: Terminal} -> Writes $out`), and tests that fake one base capability. |
| **Derived** | `Writes $out`, `Writes $err`, `Random`, `Logs`, library effects | Operations (`println`, `warn`) and ordinary code via forwarding. |

- **`main ()`** is resolved against the real root `Interacts`.
- **`@test`** bindings are always resolved against a **fake** root (in-memory filesystem, fixed clock, captured streams), so tests never touch the real machine.

### Panics (`Panics`)

`Panics :: Pure { panic: String -> Void }` tells the caller that a function may decide to stop the program. `panic` and `!!` require it. It is forwarded and listed like any effect, and `Interacts` includes it.

- **A handler chooses how to stop,** never whether to: `panic` returns `Void`.
- **It is `Pure`,** so a function that may panic can still be cached or run in parallel.
- **`Showable`, `Eq`, `Ord` and the operator signatures don't list it,** so their implementations can't panic.
- **Not included:** integer overflow, division by zero, running out of memory or stack, `todo`, and `unreachable "why"`, which claims that a place is never reached and stops the program if it is. So a function without `Panics` doesn't *decide* to stop. It isn't a promise that it never stops.

### Higher-Order Purity (`Pure`)

Because effects travel as lexical capabilities, an ordinary function type **`A -> B` allows captured effects**—so higher-order functions like `map: (List 'A, 'A -> 'B) -> List 'B` automatically accept both pure and effectful closures without effect-row variables.

When a callee *requires* values that carry no effects (to cache, parallelize, reorder, or run at compile time), it asks for **`Pure`**:

```text
parallel_map: (List (Pure 'A), Pure ('A -> 'B)) -> List 'B
memoize: .{H: Hash 'A} -> Pure ('A -> Pure 'B) -> (Pure 'A -> 'B)

// Capability-isolated callback: brings no effects along, may ONLY use the `Logs` passed in,
// and can't return a closure that keeps it:
run_isolated: Pure (.{L: Logs} -> () -> Pure 'T) -> 'T
```

**A value is pure if no effect can be reached through it.** `Pure T` works on any type and means "a `T` that is pure":

| Type | Pure? |
|---|---|
| `Int`, `String`, atoms, and other plain data | Always |
| Constructors, tuples, lists, module values | If everything inside is |
| `A -> B` | **No:** it might have captured an effect |
| `Pure (A -> B)` | Yes |
| `Cell T`, `Slot T`, and linear handles such as `File` | Never |
| `'A`, `Any`, and the types of a module that is only known by its signature | No, unless marked `Pure` |

- **A function definition or lambda is pure if everything it captures is pure.** Names from outer scopes count, including top-level ones. Only what is used counts: calling `geo.area` captures that function, not all of `geo`.
- **An ordinary function can't be captured by a pure one,** because its type doesn't say what it carries. This also covers effects: `Writes $out` holds an ordinary function, so base effects need no marker.
- **Subtyping:** `Pure T <: T`. `Pure Any` holds every pure value, and `Pure T` is `T & Pure Any`. So `Pure Int` is `Int`, and `Pure { f: A -> B }` is `{ f: Pure (A -> B) }`.
- **Captures, not parameters:** `Pure (A -> B)` says what a function brings along, not what it is given. A function that takes `.{L: Logs}` can be pure. That is why `parallel_map` asks for pure list items too: in `parallel_map jobs (\job => job ())`, the effects would come from `jobs`.
- `Pure` doesn't promise that a function terminates or doesn't panic. `Panics` tells you about the second.

```text
@expect_error = $impureCapture
twice_logged (log: String -> ()) (xs: List Int) := parallel_map xs (\x => (log "x"; x * 2))

twice_logged_pure (log: Pure (String -> ())) (xs: List Int) := parallel_map xs (\x => (log "x"; x * 2))
```

A pure function that captures something impure is `$impureCapture`. Any other impure value where a pure one is needed is `$impureValue`.

**Definitions keep what the compiler knows.** Purity is inferred, and an annotation doesn't erase it:

| Where a value comes from | What is known |
|---|---|
| A definition, or a member of a module literal, also under `:` or `:>` | Its purity, inferred from its body |
| A type sealed by such a module (`queue.Queue`) | It is as pure as the type behind it |
| A parameter, or a field of a value that is only known by its signature (`w: Component`) | Only its type |
| The result of a function with a declared result type | Only that type |

```text
double (x: Int) -> Int = x * 2
parallel_map [1, 2, 3] double                          // fine: `double` captures nothing

discard: Writes $out = { … }                           // pure, though `Writes $out` doesn't say so

apply_all (f: Int -> Int) := parallel_map [1, 2, 3] f  // error: `f` is a parameter
```

- **To promise purity, write it:** `double: Pure (Int -> Int)`, or `quiet () -> Pure (Writes $out) = { … }`. The definition is then checked, so a later change can't lose it by accident.
- **Inferred functions pass it on:** `compose f g := \x => g (f x)` is as pure as the `f` and `g` it is given.
- **Type-class signatures promise it once:** the prelude's `Showable`, `Error`, `Eq`, `Ord`, `Hash`, `Try`, `Functor`, `Applicative`, and the operator signatures are `Pure { … }`. Generic code can use them inside a pure function, and an implementation can't perform effects. `Functor` still maps effectful functions, since those are parameters of `map`. Effect signatures and `Sequence` are not `Pure`.

## Generic Forwarding Wrappers

Standard library operations expose lightweight forwarding wrappers over signatures:

```text
show .{S: Showable 'T} (x: 'T) := S.show x
map  .{M: Functor 'F} (xs: 'F 'A) (f: 'A -> 'B) := M.map xs f
pure .{M: Applicative 'F} (x: 'A) := M.pure x

lift2 .{M: Applicative 'F} (xs: 'F 'A) (f: ('A, 'B) -> 'C) (ys: 'F 'B) -> 'F 'C =
    ys |> M.apply (xs |> M.map (\x => \y => f x y))
```

### Passing Wrappers as First-Class Values

When a generic wrapper (such as `show` or `(+)`) is passed where a plain non-implicit function `'A -> 'B` is expected, the compiler instantiates its type variables from the expected type and resolves its implicits right there:

```text
xs: List Int = [1, 2, 3]
xs |> map show                             // elaborates `show` to `show.{show_int}`

a: Option Int = Some 10
a |> lift2 (+) (Some 20)                   // elaborates `(+)` to `(+).{int_add}`; result Some 30
```

When bound without a concrete expected type (`f := show`), the binding remains polymorphic (`.{S: Showable 'T} -> 'T -> String`) until called or instantiated.

## Operator Overloading

Operators are ordinary generic forwarding functions backed by standard signatures—no separate trait registry. An operator in parentheses names its forwarding function (`(*)`, `(+)`, `(==)`). The prelude defines them, and a definition in a file shadows the prelude's within that scope:

```text
Mul A B :: Pure {
    R: Type
    mul: (A, B) -> R
}

// How the prelude defines `*`:
(*) .{S: Mul 'A 'B} (a: 'A) (b: 'B) -> S.R =
    S.mul a b

@implicit
int_mul: Mul Int Int = {
    R :: Int
    mul a b = std.int.mul a b
}

@implicit
int_list_scaling: Mul (List Int) Int = {
    R :: List Int
    mul xs n = xs |> map (\x => x * n)
}

[1, 2, 3] * 2                              // [2, 4, 6]
```

Because `int_mul` and `int_list_scaling` use transparent checking (`:`), `S.R` resolves to `Int` and `List Int` at call sites.

### Operator Signatures

| Operator | Signature | Member |
|---|---|---|
| `+` | `Add A B` | `add: (A, B) -> R` |
| `-` | `Sub A B` | `sub: (A, B) -> R` |
| `*` | `Mul A B` | `mul: (A, B) -> R` |
| `/` | `Div A B` | `div: (A, B) -> R` |
| `%` | `Rem A B` | `rem: (A, B) -> R` |
| `<>` | `Concat A B` | `concat: (A, B) -> R` |
| prefix `-` | `Neg T` | `neg: T -> T` |
| `==`, `!=` | `Eq T` | `eq: (T, T) -> Bool` |
| `<`, `<=`, `>`, `>=` | `Ord T` | `compare: (T, T) -> Ordering` (`Less \| Equal \| Greater`) |
| `?`, `?!`, `!!`, `??` | `Try T` | see [§4](./04-patterns-and-errors.md#the-try-signature) |

The binary arithmetic signatures all carry an associated result type `R`, like `Mul`. `and`, `or`, `not`, `is`, pipes and composition, matching, and definitions are not overloadable.

### Equality, Ordering, and Hashing

```text
Ordering ::= Less | Equal | Greater

Eq T   :: Pure { eq: (T, T) -> Bool }
Ord T  :: Pure { compare: (T, T) -> Ordering }
Hash T :: Pure { equality: Eq T; hash: T -> Int }
```

- **Primitives and lists have all three.** Ints and floats order numerically; strings and lists order lexicographically. Your own types [ask for them](#derivation).
- **`Bool`, `Option`, and the prelude's other constructors** have `Eq`, `Hash`, and `Showable`, but no `Ord`: nothing says that `True < False`.
- **`==` compares the fields that the type shows.** Fields that a signature leaves out don't count.
- **A `Hash` carries the `Eq` that it agrees with:** values that are equal by `equality` must have the same `hash`. A map uses that `equality`, so it can't be given one that disagrees.
- **`Ord` has no `Eq`,** since `compare` already says when two values are equal. A function that uses both `==` and `<` asks for both.
- **Functions have no `Eq`,** so comparing them is a compile error.
- **Comparing two types with no value in common is an error** (`$neverEqual`): `port == "80"` with `port: Int` would always be `False`.
- An abstract type sealed with `:>` only has `Eq`, `Ord`, `Hash`, or `Showable` if its signature exports an implementation, so sealing never leaks the representation through comparisons.

### Derivation

`deriving` after a type gives it instances built from its parts:

```milo
Server :: { host: String; port: Int } deriving Eq, Showable

Priority ::= Low | Mid Int | Urgent deriving Eq, Ord

Name ::= Name String deriving Eq, Hash

Tree T ::= Leaf | Node (Tree T) T (Tree T) deriving Eq
```

It is short for an anonymous implicit, which also works for a type from another file:

```milo
implicit Eq Server = derive
implicit .{E: Eq 'T} -> Eq (Tree 'T) = derive
```

- **`derive` is a built-in value of the prelude, not a keyword.** The type that it is checked against says what to build. That type must be one of the signatures below, so `x := derive` is an error.
- **The instances are ordinary implicits.** They are exported unless the type is `@private`, `use` activates them, and two for one type are ambiguous, whoever wrote them.
- **Each part goes through the whole search,** so a hand-written `Eq Name` is used inside a `Server` with a `Name`. A part that is the type itself uses the instance being built.
- **A type parameter is asked from the caller:** `Eq (Tree 'T)` needs an `Eq 'T`.
- **Nothing is derived without asking.** `==` on a type without an `Eq` is `$unresolvedImplicit`, and the message suggests the `deriving` to add, or the `use` that is missing.

| Signature | Modules | Constructors | What it does |
|---|---|---|---|
| `Eq` | yes | yes | Compares part by part |
| `Ord` | yes | yes | Fields, and constructors of one `::=`, go in the order they are written: `Low < Mid 1` |
| `Hash` | yes | yes | Its `equality` is the type's `Eq`, which must be derived too |
| `Showable` | yes | yes | Looks like source code: `Some (Mid (-1))`, `{ host = "db"; port = 80 }` |

**Tuples, atoms, and unions don't ask,** because they have no declaration of their own. The prelude gives them an instance when nothing else fits and all of their parts have one:

| | `Eq`, `Hash`, `Showable` | `Ord` | `Error` |
|---|---|---|---|
| Tuples, `()` | yes | yes, lexicographically | no |
| Atoms | yes | no | no |
| Unions | yes | no | yes |

- **A union needs cases that can be told apart.** `{ a: Int } | { a: Int; b: Int }` has none of these.

**A derived instance is only for modules with exactly its fields.** Without this rule, width subtyping would let a `Point`'s `Eq` compare a `Point3`, and ignore `z`:

```milo
Point  :: { x: Int; y: Int } deriving Eq
Point3 :: { x: Int; y: Int; z: Int }

same (a: Point3) (b: Point3) := a == b      // error: `Point3` has no `Eq`
```

A hand-written `Eq Point` still fits a `Point3`, as any implicit does.

**A derived `Showable` puts quotes around strings.** `show "db"` is `db`, but inside a value it is `"db"`. For this, `Showable` has an optional member that most implementations leave out:

```milo
Place :: $item | $argument                  // between commas, or after a constructor
Showable T :: Pure {
    show: T -> String
    inside?: (T, Place) -> String
}
```

**When it can't, the error is `$cannotDerive`,** at the `deriving`, and names the part that fails:

| Reason | Example |
|---|---|
| A part has no instance | A function, a `Cell`, an `Any`, or a type without a `deriving` of its own |
| The signature can't be derived | `deriving Error`: a person should write the message |
| `Hash` without a derived `Eq` | `Name ::= Name String deriving Hash` next to a hand-written `Eq Name` |
| There are no parts to build from | An abstract type, `Int`, or a union |
| The type never ends | `Nest T ::= Nest (Nest (List T))` |

**An abstract type exports what it shares,** with `@implicit` on a member of its signature. `derive` builds it from the hidden type. If that type already has one, `summon .{S: 'S} -> 'S = S` gives what the search finds:

```milo
Clock :: { Time: Type; @implicit eq_time: Eq Time; at: (Int, Int) -> Time }

clock :> Clock = {
    Time :: Int
    eq_time = summon                        // `Eq Int`
    at hours minutes = hours * 60 + minutes
}
```

### Coherence: Store the Evidence

There is no global coherence, so two `Ord Int` implementations can coexist. A data structure whose invariants depend on an implementation should capture it when built rather than ask for it on every call:

```text
SortedSet T :: {
    ord: Ord T
    items: List T
}

empty .{O: Ord 'T} () -> SortedSet 'T = { ord = O; items = [] }

insert (s: SortedSet 'T) (x: 'T) -> SortedSet 'T =
    { ..s; items = insert_sorted s.ord s.items x }
```

`insert` always uses the ordering the set was built with, so a set cannot be queried with a different one by accident.

## Module Wrappers (Functional Behavior Composition)

Combining first-class modules, `..S` spread, LHS producers, and scoped `implicit` activation provides composable middleware/decorator layers with explicit ordering and full static typing:

```text
StoreError ::= ConnectionLost | ReadOnly

KvStore K V :: {
    get: K -> Fallible (Option V) StoreError
    put: (K, V) -> Status StoreError
    delete: K -> Status StoreError
}

// Before/after logging wrapper:
logged_store .{S: KvStore 'K 'V; SK: Showable 'K; W: Writes $out} -> KvStore 'K 'V = {
    get k = (
        _ := println "GET $(SK.show k)";
        S.get k
    )
    put k v = (
        _ := println "PUT $(SK.show k)";
        S.put k v
    )
    delete k = (
        _ := println "DEL $(SK.show k)";
        S.delete k
    )
}

// Selective override using `..S` spread (result annotation optional):
read_only_store .{S: KvStore 'K 'V} := {
    ..S
    put _ _ := Err ReadOnly
    delete _ := Err ReadOnly
}

// Explicit composition (`SK` and `W` are still resolved implicitly):
prod_users := logged_store.{S = postgres_users}
test_users := read_only_store.{memory_users}

// Scoped instrumentation using lexical implicits:
transfer_user .{S: KvStore String User} (from: String) (to: String) := (
    user := case S.get from ? of
        | Some u => u
        | None => Err $userNotFound ?;
    S.put to user;
    S.delete from
)

debug_transfer () := (
    implicit logged_store.{S = postgres_users};
    transfer_user "alice" "bob"            // logged only inside this block
)
```
