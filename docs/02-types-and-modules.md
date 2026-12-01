# 2. Types and Modules

## Core Type System

### Built-in Types and Hierarchy

```text
Any                              // top type
Void                             // bottom type (uninhabited; e.g., panic, early exit)
()                               // unit value and type (alias of $unit)

Int   <: Number <: Any           // Number is exactly Int | Float
Float <: Number <: Any           // Int and Float do not subtype each other
String <: Any
$foo  <: Atom <: Any             // every atom is an Atom

Bool :: $true | $false
```

### Widened Literals vs. Singleton Atoms

- **Atoms (`$ok`, `$err`, `$some`, `$none`, `$foo`) are always singleton types.** Atoms unify variant tags, boolean values, and symbolic labels (there is no separate `'symbol` syntax).
- **Primitive literals (`10`, `1.0`, `"hi"`) widen by default** at runtime bindings and invariant positions (`x := 10` infers `Int`, avoiding friction with invariant signatures like `Add Int Int`).
- **Compile-time bindings (`::`) and checked singleton/union annotations preserve singleton precision:**

```text
MAX_SIZE :: 1024                 // singleton type 1024
x := 10                          // Int (widened)
port: 80 | 443 = 443             // checked against singleton union
tag := $ready                    // singleton $ready
```

A constant whose type is a singleton can also be used as a value (`if n > MAX_SIZE then …`). Because `::` right-hand sides are type expressions, `SIZE :: 2 * 512` is a tuple type of two singletons, not `1024`; compute derived values at runtime instead (`buffer_size := MAX_SIZE * 2`).

Because atoms never widen, an atom stored in an invariant position would lock that position to a single atom. The compiler rejects this and suggests an annotation rather than guessing a wider type:

```text
state := cell $idle              // error: `Cell $idle` can never hold another state   (Cell: Phase 2)
                                 // help: annotate it, e.g. `cell ($idle : State)`
```

### Tuples, Tagged Values, Unions, Intersections, and Differences

- **Tuples:** `A * B` in type position, `(a, b)` in value/pattern position. Tuples are flat: `A * B * C` is a 3-tuple, distinct from `A * (B * C)`.
  - Function types distinguish multi-arg calls from single-tuple calls (the `(A, B)` form only appears before `->`):
    - `(Int, Int) -> Int`: 2-argument function
    - `(Int * Int) -> Int`: 1-argument function taking a pair
    - `Int -> Int -> Int`: curried unary function
    - `.{S: Showable 'T} -> 'T -> String`: implicit-taking function
- **Tagged values:** `$tag payload` (value, built in head position; see [§1](./01-syntax-and-basics.md#tags-in-head-position)) has type `$tag Payload`. A tagged value is its own runtime form, not a tuple: `$some (1, 2)` and `($some, (1, 2))` are different values. A tag carries exactly one payload; use a tuple for more. Bare `$err` is distinct from `$err E`, and `$ok` is distinct from `$ok ()`.
- **Unions (`|`):** set-like, untagged alternatives. Overlapping alternatives collapse; tags distinguish variants when needed. A leading `|` is allowed, for multi-line unions.
- **Intersections (`&`):** true **set-theoretic intersection** across both ordinary types and structural signatures (`A & B <: A` and `A & B <: B`). An intersection that reduces to `Void` is rejected (writing `Void` itself is fine). Core v0 has no intersections of function types, so there is no overloading by intersection.
- **Differences (`\`):** `A \ B` is the values of `A` that are not in `B`. You rarely write differences; they appear in inferred types and diagnostics. For example, partial `with` removes the cases it matched ([§4](./04-patterns-and-errors.md#partial-matching-expr-with)).

```text
Bool         :: $true | $false
Option T     :: $some T | $none
Nullable T   :: T | $none
List T       :: $nil | $cons (T * List T)

(Int | $foo) & (Int | $bar)      // Int
(Int | String) & Number          // Int
(Int | String | $none) \ $none   // Int | String
Int & String                     // error: empty intersection
```

Type functions may be recursive (`List`), and recursive types are structural. List literals and patterns (`[a, b]`, `[x, ..rest]`) are sugar over `List` (see [§1](./01-syntax-and-basics.md#lists)).

### Generic Type Variables

Implicitly quantified type variables use ML-style apostrophes (`'A`, `'B`, `'T`, `'F`):

```text
id: 'A -> 'A
first: ('A * 'B) -> 'A
map: .{M: Functor 'F} -> ('F 'A, 'A -> 'B) -> 'F 'B
```

- **Kinds are inferred** from usage: `Functor 'F` infers `'F: Type -> Type` from `Functor`'s parameter kind.
- **Higher-kinded matching is by name.** A higher-kinded variable such as `'F` in `'F 'A` only matches an application of a named type function (`Option Int`, `List String`), never a raw structural type. `$some Int | $none` can be split into a constructor and an argument in many ways, so it needs an annotation before it can be used as `'F 'A`. Values get these names from annotations and from the declared types of the functions that produce them.
- **No explicit quantifiers:** every type variable is quantified at the outermost level of its declaration. Higher-rank types are deferred ([§5](./05-roadmap.md)).

---

## First-Class Modules and Signatures

A **module** (`{ ... }`) is an immutable first-class value containing runtime values, functions, nested modules, and compile-time types/signatures. A **signature** (`{ ... }`) is a structural type requiring **at least** the listed public members (width subtyping).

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
get_x m := m.x                   // accepts any module with public field `x`
```

### No `self`

Functions defined inside a module receive no implicit `self` parameter: a module function gets everything it needs as arguments. Members of a module can refer to each other by name, the same way top-level definitions in a file can (see [Scope and Recursion](./01-syntax-and-basics.md#scope-and-recursion)).

A member named like an outer function shadows it inside the module. Refer to the outer one by its full path; the shadowing lint flags the ambiguous case:

```text
show_point: Showable Point = {
    show p = "(" <> std.show.show p.x <> ", " <> std.show.show p.y <> ")"
}
```

### Module Updates (`..base`)

Modules are immutable. Construct modified copies using spread syntax (`..base`):

```text
moved := { ..p; x := 30 }        // copy p, override x
moved2 := { x := 30; ..p }       // identical: `..base` has lower precedence
changed := { ..p; x := "hi" }    // fields may change type in the resulting module
```

**Spread rules:**
- Explicit fields always take precedence over `..base`, regardless of order.
- If multiple spreads (`{ ..a; ..b }`) supply the same field and no explicit override is given, the conflict is rejected as ambiguous.
- Type members copied by a spread keep their identity: in `{ ..w; state := … }` the new module's `State` is `w.State`.

### Signature Composition (`&`)

Signatures compose with the same set-theoretic `&` operator (there is no separate `+` operator):

```text
HasName :: { name: String }
HasAge  :: { age: Int }
Person  :: HasName & HasAge      // { name: String; age: Int }

Functor (F: Type -> Type) :: {
    map: (F 'A, 'A -> 'B) -> F 'B
}

Applicative (F: Type -> Type) :: Functor F & {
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
- Associated types use `::` both in definitions and in `&` refinements:

```text
Iterator Source :: {
    Item: Type
    next: Source -> Option (Item * Source)
}

// Signature refinement using `& { Item :: Int }`:
sum_ints .{I: Iterator 'Src & { Item :: Int }} (src: 'Src) -> Int = (
    loop acc s := case I.next s of
        | $none => acc
        | $some (x, rest) => loop (acc + x) rest;
    loop 0 src
)
```

`Iterator` is also what `for` loops use ([§1](./01-syntax-and-basics.md#iteration-for)); the prelude implements it for `List` and `Range`.

### Transparent Checking (`:`) vs. Opaque Sealing (`:>`)

| Form | Checks against `Sig`? | Preserves associated-type equalities? | Hides extra fields & creates abstract types? |
|---|---|---|---|
| `M: Sig = { ... }` | Yes | **Yes** (`int_mul.R == Int`) | No |
| `M :> Sig = { ... }` | Yes | **No** (`counter.T` is fresh & abstract) | **Yes** |

```text
// Transparent checking (`:`): callers see `int_mul.R == Int`
int_mul: Mul Int Int = {
    R :: Int
    mul a b = std.int.mul a b
}

// Opaque sealing (`:>`): hides representation and enforces invariants
CounterSig :: {
    T: Type
    new: Int -> T
    increment: T -> T
    value: T -> Int
}

counter :> CounterSig = {
    T :: { count: Int }

    @private
    clamp n := if n < 0 then 0 else n    // not declared in CounterSig, so `:=`

    new start = { count := clamp start }
    increment c = { count := c.count + 1 }
    value c = c.count
}

c := counter.new 5               // c: counter.T
counter.value c                  // 5
// c.count                       // ERROR: counter.T is abstract
```

### Sealing Is Generative

Every evaluation of a `:>` seal creates fresh abstract types. A top-level `counter :> CounterSig` is evaluated once, so `counter.T` is one type everywhere. A function whose result is sealed creates new abstract types on every call:

```text
fresh_counter () :> CounterSig = { … }

a := fresh_counter ()
b := fresh_counter ()
// a.T and b.T are different types: `a.value (b.new 1)` is rejected
```

Transparent (`:`) results keep their type equalities, so nothing about them is fresh.

### Ascription and Sealing as Expressions

`:` and `:>` also apply to any expression inside parentheses:

```text
n := (parse s : Fallible Int ParseError)    // check against a type
pkg := (impl :> Component)                  // seal an existing module
```

On a function definition, `:>` after the parameters seals the function's result, just as `->` checks it: `make_counter (start: Int) :> Component = { … }`.

### Existential Packaging via `:>` (No `exists` Keyword)

Because `:>` seals `T: Type` members into abstract path-dependent types, open heterogeneous collections work directly without a separate `exists` construct (similar in spirit to Rust `dyn Trait`, while supporting pure functional state updates):

```text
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
        | $click => s + 1
        | _ => s
    render s = p {} "Count: $(s)"
}

make_input (init: String) :> Component = {
    State :: String
    state = init
    update s ev = case ev of
        | $key c => s <> c
        | _ => s
    render s = p {} s
}

widgets: List Component = [make_counter 0, make_input ""]

step_all (ws: List Component) (ev: Event) -> List Component =
    ws |> map (\w => { ..w; state := w.update w.state ev })
```

---

## Standard Library, Imports, `use`, and Visibility

### `std` and Prelude

- `std` is an intrinsic root namespace (`std.list.List`, `std.io.read_file`, `std.show.Showable`).
- A small **prelude** is in scope in every file:
  - the standard types `Bool`, `Option`, `Nullable`, `List`, `Range`, `Status`, `Fallible`, `Result`;
  - the standard signatures `Showable`, `Error`, `Eq`, `Ord`, `Hash`, `Iterator`, `Functor`, `Applicative`, `Try`, and the operator signatures `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Concat`;
  - their forwarding functions and operators (`show`, `map`, `pure`, `==`, `+`, …);
  - basic I/O: `println` and `eprintln` (print any `Showable` value) and `panic: String -> Void`;
  - the standard implicits for built-in types (`show_int`, `int_add`, `list_iter`, …).
- The prelude sits in a scope **outside** every file, so definitions and implicits in a file shadow it rather than conflicting with it.

### `import` and `use`

- `import "./file.milo"` is an expression that loads a source file as a module value **without** activating its implicit exports: `utils := import "./utils.milo"`. File paths are resolved statically and each file is loaded once per program (cyclic file imports are rejected initially).
- `use` introduces lexical bindings and, by default, activates the module's public implicit exports.

| Form | Effect |
|---|---|
| `use foo.bar` | Bind `bar`, activate `bar`'s public implicits |
| `use foo.bar as baz` | Bind as `baz`, activate implicits |
| `use foo.bar.*` | Bind all public members of `bar`, activate implicits |
| `use foo.bar { f, g as h }` | Bind selected members, activate implicits |
| `use foo.bar.* except { f }` | Bind all public members except `f`, activate implicits |
| `use foo.bar except implicit` | Bind `bar` without activating implicits |
| `use implicit foo.bar` | Activate only `bar`'s public implicits |
| `use "./foo.milo"` | Load file, bind basename `foo`, activate implicits |

Nested modules manage their own implicit exports: `use foo.bar` activates `bar`'s exports, not `foo`'s. Using a module does not automatically re-export its implicits. Duplicate names from conflicting wildcard uses are rejected as ambiguous.

### Module Initialization

A file's top-level value bindings are evaluated once, when the file is first loaded, in dependency order ([§1](./01-syntax-and-basics.md#scope-and-recursion)). Files are initialized in import order. Effects at the top level are allowed but discouraged: they run whenever the file is loaded, including by tests and tools. Prefer functions (`debug_transfer () := …`) and keep program effects behind `main ()` ([§4](./04-patterns-and-errors.md#program-entry-point)).

### Visibility (`@private`)

Declarations are public by default. Restrict visibility in two ways:
- **Per-declaration:** attach `@private` above a definition (avoids keyword prefixes colliding with LHS pattern definitions).
- **Module-wide:** seal the module with `:>` against a public signature.

```text
// math.milo
PI :: 3.14159

@private
fast_sqrt x := …

sqrt x := fast_sqrt x
```

Private members are visible inside their defining lexical scope and excluded from the module's external structural interface. Width subtyping and `..base` spreads cannot expose private members.
