# 2. Types and Modules

## Core Type System

### Built-in Types and Hierarchy

```text
Any                                        // top type
Void                                       // bottom type (uninhabited; e.g., panic, todo, early exit)
()                                         // unit value and type

Int   <: Number <: Any                     // Number is exactly Int | Float
Float <: Number <: Any                     // Int and Float do not subtype each other
String <: Any
$foo  <: Atom <: Any                       // every atom is an Atom

Bool ::= True | False
```

### Widened Literals vs. Singleton Atoms

- **Atoms (`$timeout`, `$card`, `$out`, `$md`) are payload-free, undeclared, global singleton types.** An atom's identity is its spelling. Atoms unify flags, open vocabularies, and symbolic labels (there is no separate `'symbol` syntax).
- **Primitive literals (`10`, `1.0`, `"hi"`) widen by default** at runtime bindings and invariant positions (`x := 10` infers `Int`, avoiding friction with invariant signatures like `Add Int Int`).
- **Compile-time bindings (`::`) and checked singleton/union annotations preserve singleton precision:**

```text
MAX_SIZE :: 1024                           // singleton type 1024
x := 10                                    // Int (widened)
port: 80 | 443 = 443                       // checked against singleton union
tag := $ready                              // singleton $ready
```

A constant whose type is a singleton can also be used as a value (`if n > MAX_SIZE then …`). Because `::` right-hand sides are type expressions, `SIZE :: 2 * 512` is a tuple type of two singletons, not `1024`; compute derived values at runtime instead (`buffer_size := MAX_SIZE * 2`).

Because atoms (and nullary constructors like `None` or `True`) never widen on their own, placing one in an invariant position would lock that position to a single value. The compiler rejects this and suggests an annotation rather than guessing a wider type:

```text
state := cell $idle                        // error: `Cell $idle` can never hold another state   (Cell: Phase 2)
                                           // help: annotate it, e.g. `cell ($idle : State)`
```

**Guideline for constructors vs. atoms:** declare a constructor when you match on it across a codebase or carry structured payloads; use an atom for flags, open vocabularies, simple one-off errors (`Err $timeout`), type-level channel tags (`Writes $out`), or values that become text (CSS classes, diagnostic codes).

### Labelled Values (Constructors), Tuples, Unions, Intersections, and Differences

- **Constructors (labelled values):** every constructor declaration ([§1](./01-syntax-and-basics.md#constructor-heads-and-)) introduces a fresh label `ℓ` with fixed arity `n` (identified by its declaration: module, name, and the evaluation that created it). A constructed value `ℓ(v₁, …, vₙ)` is disjoint from every other constructor, atom, tuple, primitive, module, and function.
  - A constructor type `ℓ T₁ … Tₙ` is the image of its payload types under `ℓ`, so `Some Int` is a real type and a precise subtype of `Option Int`.
  - Constructors obey exact set-theoretic laws:
    - `Some Int | Some String` = `Some (Int | String)`
    - `Some Int & Some Number` = `Some Int`
    - `Option Int \ None` = `Some Int`
    - `Some Int <: Some Number`
    - `fs.NotFound` and `http.NotFound` are disjoint (`fs.NotFound & http.NotFound = Void`), so error unions across libraries never collide.
  - A sum type (`Shape ::= Circle Float | Rect Float Float`) is just a union of fresh constructor labels. Mixing plain types gives untagged overlapping unions (`Nullable T :: T | None`).
- **Tuples:** `A * B` in type position, `(a, b)` in value/pattern position. Tuples are flat: `A * B * C` is a 3-tuple, distinct from `A * (B * C)`.
  - Function types distinguish multi-arg calls from single-tuple calls (the `(A, B)` form only appears before `->`):
    - `(Int, Int) -> Int`: 2-argument function
    - `(Int * Int) -> Int`: 1-argument function taking a pair
    - `Int -> Int -> Int`: curried unary function
    - `.{S: Showable 'T} -> 'T -> String`: implicit-taking function
- **Unions (`|`):** set-like, untagged alternatives. Overlapping alternatives collapse; constructors distinguish variants when needed. A leading `|` is allowed, for multi-line unions.
- **Intersections (`&`):** true **set-theoretic intersection** across both ordinary types and structural signatures (`A & B <: A` and `A & B <: B`). An intersection that reduces to `Void` is rejected (writing `Void` itself is fine). Core v0 has no intersections of function types, so there is no overloading by intersection.
- **Differences (`\`):** `A \ B` is the values of `A` that are not in `B`. You rarely write differences directly; they appear in inferred types and diagnostics—for example, partial `with` removes matched cases and `if x is T` narrows the `else` branch to `Type(x) \ T` ([§4](./04-patterns-and-errors.md)).

```text
Bool         ::= True | False
Option T     ::= Some T | None
Nullable T   :: T | None
List T       ::= Nil | Cons T (List T)

(Int | $foo) & (Int | $bar)                // Int
(Int | String) & Number                    // Int
(Int | String | None) \ None               // Int | String
Int & String                               // error: empty intersection
```

Type functions may be recursive (`List`), and recursive types are structural. List literals and patterns (`[a, b]`, `[x, ..rest]`) are sugar over `List` (`Cons` and `Nil`; see [§1](./01-syntax-and-basics.md#lists)). Because `List` uses `Cons`, lists are disjoint from pairs (`(Int * List Int)` is never a `List Int`).

### Generic Type Variables

Implicitly quantified type variables use ML-style apostrophes (`'A`, `'B`, `'T`, `'F`):

```text
id: 'A -> 'A
first: ('A * 'B) -> 'A
map: .{M: Functor 'F} -> ('F 'A, 'A -> 'B) -> 'F 'B
```

- **Kinds are inferred** from usage: `Functor 'F` infers `'F: Type -> Type` from `Functor`'s parameter kind.
- **Higher-kinded matching is by name.** A higher-kinded variable such as `'F` in `'F 'A` matches an application of a named type function (`Option Int`, `List String`), never an arbitrary raw structural union. Constructors declared via `::=` record their declaring type (`Some 10 |> lift2 (+) (Some 20)` infers `Option`); raw unions built from unrelated types still need an annotation before matching `'F 'A`.
- **No explicit quantifiers:** every type variable is quantified at the outermost level of its declaration. Higher-rank types are deferred ([§5](./05-roadmap.md)).

---

## First-Class Modules and Signatures

A **module** (`{ ... }`) is an immutable first-class value containing runtime values, functions, nested modules, constructors, and compile-time types/signatures. A **signature** (`{ ... }`) is a structural type requiring **at least** the listed public members (width subtyping).

```text
Point :: {
    x: Int
    y: Int
}

// Checked against Point (directly ascribed, so members use `=`):
p: Point = {
    x = 10
    y = 20
}

// Inferred structural module:
inferred_point := {
    x := 10
    y := 20
}

// Structural inference from member access:
get_x m := m.x                             // accepts any module with public field `x`
```

### No `self`

Functions defined inside a module receive no implicit `self` parameter: a module function gets everything it needs as arguments. Members of a module can refer to each other by name, the same way top-level definitions in a file can (see [Scope and Recursion](./01-syntax-and-basics.md#scope-and-recursion)).

A member named like an outer function shadows it inside the module. Refer to the outer one by its full path; the shadowing lint flags the ambiguous case:

```text
show_point: Showable Point = {
    show p = "(" <> std.show.show p.x <> ", " <> std.show.show p.y <> ")"
}
```

### Fields of a Union of Modules

`u.x` works on a union when every member is a module that has `x`. Its type is the union of the field's types:

```text
Shape :: { kind: $circle; name: String; radius: Float } | { kind: $square; name: String; side: Float }

title (s: Shape) := s.name                 // String
wrong (s: Shape) := s.radius               // error: only some of these modules have `radius`
```

- A field that only some members have needs a match first ([§4](./04-patterns-and-errors.md)).
- A field that is optional in one member is optional in the union.
- Constructors have no fields. Match on them, or give the constructor a module: `Rect { width: Float; height: Float }`.

### Optional Signature Fields (`name?: T`) and Soundness

A signature field written **`name?: T`** may be omitted by callers:

```text
ConnectOptions :: {
    port?: Int
    timeout?: Int
}

connect: (String, ConnectOptions) -> Fallible Conn NetError
connect host { port = 80; timeout = 30 } = …
```

Width subtyping normally allows a module to hide extra fields (`v: { name: String } = { name = "a"; port := "x" }`). Accepting such an open `{ name: String }` where `{ name: String; port?: Int }` is expected would be unsound—the callee would read `port` and get a `String`. Two rules keep optional fields completely sound without adding surface syntax:

1. **Exactness rule:** `S <: { port?: T }` holds only when `S` **mentions `port`** (as `port: T'` or `port?: T'` with `T' <: T`) **or `S` is exact**.
   - **Module literals are exact:** the compiler sees every member, so nothing can be hidden (`{ timeout := 5 }` fits `ConnectOptions`).
   - **Inferred bindings keep exactness:** `opts := { timeout := 5 }` stays exact.
   - **Width subtyping, annotations, and sealing forget exactness:** passing a module through `{ name: String }` produces an open type that cannot satisfy `port?: Int`.
   - Exactness is never written by hand—it appears in diagnostics only.
2. **Static-type spreads:** `{ ..v }` copies only the fields visible in `v`'s static type (see [Module Updates](#module-updates-base)). That guarantees module literals—even ones containing spreads—never carry hidden fields, so their types stay honestly exact.

```text
v: { name: String } = { name = "a"; port := "x" }

w := { ..v }                               // exact `{ name: String }`: hidden `port` stays behind
connect "h" v                              // error: `v` might hide a `port` of any type
```

Function subtyping remains contravariant in arguments, so `{ port?: Int } -> R` is not a subtype of `{} -> R`. Intersections combine optional and required fields naturally: `{ port?: Int } & { port: Int }` is `{ port: Int }`.

### Module Updates (`..base`)

Modules are immutable. Construct modified copies using spread syntax (`..base`):

```text
moved := { ..p; x := 30 }                  // copy p, override x
moved2 := { x := 30; ..p }                 // identical: `..base` has lower precedence
changed := { ..p; x := "hi" }              // fields may change type in the resulting module
```

**Spread rules:**
- **Static projection:** `{ ..v }` copies only the fields present in `v`'s static type; hidden fields (forgotten by width subtyping, `@private`, or `:>` sealing) are never copied. This prevents hidden fields from colliding at runtime across `{ ..a; ..b }` and keeps optional-field subtyping sound.
- Explicit fields always take precedence over `..base`, regardless of order.
- If multiple spreads (`{ ..a; ..b }`) supply the same field and no explicit override is given, the conflict is rejected as ambiguous.
- Type members copied by a spread keep their identity: in `{ ..w; state := … }` the new module's `State` is `w.State`.

### Signature Composition (`&`)

Signatures compose with the same set-theoretic `&` operator (there is no separate `+` operator):

```text
HasName :: { name: String }
HasAge  :: { age: Int }
Person  :: HasName & HasAge                // { name: String; age: Int }

Functor (F: Type -> Type) :: Pure {        // `Pure`: its functions carry no effects (§3)
    map: (F 'A, 'A -> 'B) -> F 'B
}

Applicative (F: Type -> Type) :: Functor F & Pure {
    pure: 'A -> F 'A
    apply: (F 'A, F ('A -> 'B)) -> F 'B
}
```

When both sides declare the same field, `&` intersects the field types:
- `{ x: Number; y: String } & { x: Int }` ⇒ `{ x: Int; y: String }`.
- `{ x: Int } & { x: String }` ⇒ `{ x: Void }`, which is **rejected** as an incompatible field conflict.

---

## Associated Types, Transparent Checking (`:`), and Opaque Sealing (`:>`)

### Parameterized Signatures vs. Associated Types

- Use **signature parameters** (`Showable T`, `Mul A B`) for types used to select an implementation.
- Use **associated types** (`R: Type`, `Item: Type`) for types supplied *by* an implementation.
- Associated types use `::` both in definitions and in `&` refinements.
- In a signature, `:` gives only a type member's kind, and `::` says which type it is. Both work for types that take types:

| Member | Meaning |
|---|---|
| `Item: Type` | Some type; the implementation chooses it. |
| `Item :: Int` | Exactly `Int`. |
| `Queue: Type -> Type` | Some type that takes a type, such as `List`. |
| `Queue T :: List T` | Exactly `List`, so `Queue Int` is `List Int`. |

`Sequence` leaves its item type open, and a refinement fixes it:

```text
Sequence S :: {
    Item: Type
    uncons: S -> Nil | Cons Item S
}

// Signature refinement using `& { Item :: Int }`:
sum_ints .{Q: Sequence 'Src & { Item :: Int }} (src: 'Src) -> Int = (
    loop acc s := case Q.uncons s of
        | Nil => acc
        | Cons x rest => loop (acc + x) rest;
    loop 0 src
)
```

`Sequence` is also what `for` loops use ([§1](./01-syntax-and-basics.md#iteration-for)); the prelude implements it for `List` (where `uncons` is simply `\xs => xs`), `Range`, and `String` (grapheme by grapheme).

### Transparent Checking (`:`) vs. Opaque Sealing (`:>`)

| Form | Checks against `Sig`? | Hides members `Sig` doesn't mention? | Preserves associated-type equalities? |
|---|---|---|---|
| `M: Sig = { ... }` | Yes | Yes | **Yes** (`int_mul.R == Int`) |
| `M :> Sig = { ... }` | Yes | Yes | **No** (`counter.Counter` is fresh & abstract) |

Neither form hides whether a member is pure ([§3](./03-implicits.md#higher-order-purity-pure)).

```text
// Transparent checking (`:`): callers see `int_mul.R == Int`
int_mul: Mul Int Int = {
    R :: Int
    mul a b = std.int.mul a b
}

// Opaque sealing (`:>`): hides representation and enforces invariants
CounterSig :: {
    Counter: Type
    new: Int -> Counter
    increment: Counter -> Counter
    value: Counter -> Int
}

counter :> CounterSig = {
    Counter :: { count: Int }

    @private
    clamp n := if n < 0 then 0 else n      // not declared in CounterSig, so `:=`

    new start = { count := clamp start }
    increment c = { count := c.count + 1 }
    value c = c.count
}

c := counter.new 5                         // c: counter.Counter
counter.value c                            // 5
// c.count                                 // ERROR: counter.Counter is abstract
```

Sealing also hides a type's constructors (the smart-constructor pattern): expose `Shape: Type` without exporting `Circle` or `Rect`, and callers must go through your module's validated constructors.

### Sealing and Constructor Identity Are Generative

Every evaluation of a `:>` seal creates fresh abstract types. A top-level `counter :> CounterSig` is evaluated once, so `counter.Counter` is one type everywhere. A function whose result is sealed creates new abstract types on every call:

```text
fresh_counter () :> CounterSig = { … }

a := fresh_counter ()
b := fresh_counter ()
// a.Counter and b.Counter are different types: `a.value (b.new 1)` is rejected
```

Constructors declared inside a function follow the same rule: each evaluation produces a distinct label identity. Transparent (`:`) results keep their type equalities, so nothing about them is fresh.

### Ascription and Sealing as Expressions

`:` and `:>` also apply to any expression inside parentheses:

```text
n := (parse s : Fallible Int ParseError)   // check against a type
pkg := (impl :> Component)                 // seal an existing module
```

On a function definition, `:>` after the parameters seals the function's result, just as `->` checks it: `make_counter (start: Int) :> Component = { … }`.

### Existential Packaging via `:>` (No `exists` Keyword)

Because `:>` seals `State: Type` members into abstract path-dependent types, open heterogeneous collections work directly without a separate `exists` construct (similar in spirit to Rust `dyn Trait`, while supporting pure functional state updates):

```text
Event ::= Click | Key String

Component :: {
    State: Type
    state: State
    update: (State, Event) -> State
    render: State -> Html
}

make_counter (start: Int) :> Component = {
    State :: Int
    state = start
    update s ev = case ev of
        | Click => s + 1
        | _ => s
    render s = p {} "Count: $(s)"
}

make_input (init: String) :> Component = {
    State :: String
    state = init
    update s ev = case ev of
        | Key c => s <> c
        | _ => s
    render s = p {} s
}

widgets: List Component = [make_counter 0, make_input ""]

step_all (ws: List Component) (ev: Event) -> List Component =
    ws |> map (\w => { ..w; state := w.update w.state ev })
```

### Sealing and Defining a File (`module`)

Every `.milo` file is a module. A file can define its own base value at the top level with the special target **`module`** (`module :> S = e`, `module: S = e`, or `module := e`):

```text
// std/queue/queue.milo
QueueSig :: {
    Queue: Type -> Type
    empty: Queue 'T
    push: (Queue 'T, 'T) -> Queue 'T
    uncons: Queue 'T -> Nil | Cons 'T (Queue 'T)
}

module :> QueueSig = import "./impl/two_lists.milo"

// `Queue`, `empty`, `push`, and `uncons` (as sealed by QueueSig) are in scope here too:
from_list xs := std.list.fold xs empty push
```

- **What it exports:** `module :> S = e` makes `e` (sealed by `S`) the file's base value, avoiding an extra nesting level like `std.queue.queue.Queue`. The file's other public bindings (`QueueSig`, `from_list`) are added on top; a name clash between them is a compile error.
- **Lexical scope inside the file:** `module`'s members enter the file's lexical scope as sealed/typed by the `module` declaration, so sibling definitions in the same file can build on them.
- **Definition target only:** like `@module.doc`, `module` is a file-level definition target, not a value you read (`x := module` is an error).
- **Seal boundary:** `:>` seals the right-hand expression `e`, not the file's other top-level bindings—internal helper bindings defined alongside `module :> S = …` still need `@private`.
- **Many-to-many signatures and implementations:** one signature can seal several implementations (`banker :> QueueSig = import "./impl/banker.milo"`), and one implementation can expose several faces. To share an abstract type across two sealed faces, pin it with refinement: `reader :> ReadQueue & { Queue :: queue.Queue } = queue`.

---

## Standard Library, Imports, `use`, and Visibility

### `std` and Prelude

- `std` is an intrinsic root namespace defined by a root `std.milo` file (one static `import` binding per module, e.g., `queue := import "./queue/queue.milo"`). `import` bindings act as static aliases, so modules inside `std` can reference each other through `std.x` without depending on the root file; import cycles are checked only between files actually reached.
- **Naming conventions:** a type-centred module names its principal type after the module (`std.queue.Queue`, `counter.Counter`), its interface signature `…Sig` (`QueueSig`, `CounterSig`), capability signatures as nouns/adjectives (`Showable`, `Sequence`), and effect signatures in the third person (`Writes`, `Logs`).
- A small **prelude** (`std/prelude.milo`) is in scope in every file:
  - the standard constructors and types `Bool` (`True`, `False`), `Option` (`Some`, `None`), `Nullable`, `List` (`Nil`, `Cons`), `Range`, `Status`, `Fallible`, `Result` (`Ok`, `Err`), `Continue`, `Break`, `Less`, `Equal`, `Greater`;
  - the standard signatures `Showable`, `Error`, `Eq`, `Ord`, `Hash`, `Sequence`, `Functor`, `Applicative`, `Try`, the operator signatures `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Concat`, and the base/common effect signatures (`Writes`, `Reads`, `Args`, `Clock`, `Entropy`, `Terminal`, `Files`, `Logs`, `Panics`, `Interacts`);
  - their forwarding functions and operators (`show`, `map`, `pure`, `map_err`, `summon`, `==`, `+`, …) and `derive` ([§3](./03-implicits.md#derivation));
  - basic I/O operations (`println` and `eprintln`, requiring `Showable` and `Writes`, returning `Status IoError`), default effect handlers derived from the root `Interacts`, `panic .{P: Panics} (message: String) -> Void`, and `unreachable: String -> Void`;
  - the standard implicits for built-in types (`show_int`, `int_add`, `list_sequence`, …).
- The prelude sits in a scope **outside** every file, so definitions and implicits in a file shadow it rather than conflicting with it.

### `import` and `use`

- `import "./file.milo"` is an expression that loads a source file as a module value **without** activating its implicit exports: `utils := import "./utils.milo"`. File paths are resolved statically and each file is loaded once per program (cyclic file imports are rejected initially). A path starts with `./` or `../` and is relative to the importing file.
- `use` introduces private lexical bindings and, by default, activates the module's public implicit exports.

| Form | Effect |
|---|---|
| `use foo.bar` | Bind `bar`, activate `bar`'s public implicits |
| `use foo.bar as baz` | Bind as `baz`, activate implicits |
| `use foo.bar.*` | Bind all public members of `bar`, activate implicits |
| `use foo.bar { f, g as h }` | Bind only the selected members (`bar` is not bound), activate implicits |
| `use foo.bar { self, f }` | Bind `bar` and the selected members, activate implicits |
| `use foo.bar.* except { f }` | Bind all public members except `f`, activate implicits |
| `use foo.bar except implicit` | Bind `bar` without activating implicits |
| `use implicit foo.bar` | Activate only `bar`'s public implicits |
| `use "./foo.milo"` | Load file as private `foo`, activate implicits |
| `use "./foo.milo" as baz` | Load file as private `baz`, activate implicits |
| `use "./foo.milo" { f, g }` | Load file, bind selected members (and `self` if listed), activate implicits |

- **Private bindings:** every name introduced by `use` is private to its enclosing scope—it is never exported as a public member of the file or module. `use "./foo.milo"` is shorthand for `@private foo := import "./foo.milo"` followed by `use foo`.
- **Contextual `self`:** inside `use … { … }`, `self` binds the module itself alongside the picked members (`use std.queue { self, Queue }`). Outside a `use` pick list, `self` is not a keyword.
- **Invalid identifier filenames:** `use "./my-file.milo"` (without `as` or a `{ … }` pick list) is a compile error whose diagnostic suggests an `import` binding (`my_file := import "./my-file.milo"`) or `as` renaming.
- **No `except` shorthand:** `use foo.bar except { f }` is rejected; always write `use foo.bar.* except { f }` so excluding members cannot be misread as excluding the module.
- **Implicits and shadowing:** nested modules manage their own implicit exports (`use foo.bar` activates `bar`'s exports, not `foo`'s), and `use` does not automatically re-export implicits. A signature exports one with `@implicit` on a member (`Clock :: { Time: Type; @implicit eq_time: Eq Time }`). Shadowing a module name introduced by `use` does **not** deactivate the implicits it activated ([§3](./03-implicits.md#resolution-rules)).
- **What `.*` accepts:** a file, a module literal, or a value with a signature. Anything else is an error (`$unknownMembers`), because nothing says which names it brings in. Optional members (`port?: Int`) are left out, since they may be missing.
- **Name clashes in one scope:**
  - Your own definitions and names you pick explicitly win over names from `.*`.
  - A name you pick explicitly that clashes with a definition or another pick is an error (`$duplicateDefinition`).
  - A name that two `.*` bring in is an error only where it is used (`$ambiguousName`). A library that adds a name therefore doesn't break files that never use it.

### Module Initialization

A file's top-level value bindings are evaluated once, when the file is first loaded, in dependency order ([§1](./01-syntax-and-basics.md#scope-and-recursion)). Files are initialized in import order. Because value bindings have no parameters to forward effects to, **top-level values cannot have unresolved effects** ([§3](./03-implicits.md#effects-through-implicit-forwarding))—keep program effects inside functions and `main ()` ([§4](./04-patterns-and-errors.md#program-entry-point)).

### Visibility (`@private`) vs. Abstraction (`:>`)

Declarations are public by default. Visibility and abstraction are separate tools:

- **Visibility (`@private`)** controls *who can name* a declaration. Attach `@private` above a definition (avoids keyword prefixes colliding with LHS pattern definitions). Private members are visible only inside their defining lexical scope and are excluded from the module's external structural interface, width subtyping, and `..base` spreads. A private member's metadata (`.@doc`, `.@meta`, etc.) is private too; a public declaration's `.@source` still contains its full source text (use `@hidden` to omit members from an enclosing module's `.@source` and generated docs).
- **Abstraction (`:>`)** controls *what a module's type shows* ([Transparent Checking vs. Opaque Sealing](#transparent-checking--vs-opaque-sealing-)). Sealing hides unmentioned members and turns `T: Type` members into fresh abstract types, even when those members are public inside the implementation.

```text
// math.milo
PI :: 3.14159

@private
fast_sqrt x := …

sqrt x := fast_sqrt x
```
