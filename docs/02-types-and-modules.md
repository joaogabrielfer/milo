# 2. Types and Modules

## Core Type System

### Built-in Types and Hierarchy

```text
Any                              // top type
Void                             // bottom type (uninhabited; e.g., panic, early exit)
()                               // unit value and type (alias of $unit)

Int   <: Number <: Any
Float <: Number <: Any           // Int and Float do not subtype each other
String <: Any
```

### Widened Literals vs. Singleton Atoms

- **Atoms (`$ok`, `$err`, `$some`, `$none`, `$foo`) are always singleton types.** Atoms unify variant tags, boolean values, and symbolic labels (there is no separate `'symbol` syntax).
- **Primitive literals (`10`, `1.0`, `"hi"`) widen by default** at runtime bindings and invariant positions (`x := 10` infers `Int`, avoiding friction with invariant signatures like `Numeric Int` and mutable cells).
- **Compile-time bindings (`::`) and checked singleton/union annotations preserve singleton precision:**

```text
MaxSize :: 1024                  // singleton type 1024
x := 10                          // Int (widened)
port: 80 | 443 = 443             // checked against singleton union
tag := $ready                    // singleton $ready
```

### Tuples, Tagged Products, Unions, and Intersections

- **Tuples:** `A * B` in type position, `(a, b)` in value/pattern position.
  - Function types distinguish multi-arg calls from single-tuple calls:
    - `(Int, Int) -> Int` — 2-argument function
    - `(Int * Int) -> Int` — 1-argument function taking a pair
    - `Int -> Int -> Int` — curried unary function
    - `{S: Showable 'T} -> 'T -> String` — implicit-taking function
- **Tagged products:** `$tag payload` is sugar for `($tag, payload)` in values/patterns and `$tag * Payload` in types. Bare `$err` is distinct from `$err E` (`$err * E`), and `$ok` is distinct from `$ok ()`.
- **Unions (`|`):** Set-like, untagged alternatives. Overlapping alternatives collapse; tags distinguish variants when needed.
- **Intersections (`&`):** True **set-theoretic intersection** across both ordinary types and structural signatures (`A & B <: A` and `A & B <: B`).

```text
Bool         :: $true | $false
Option T     :: $some T | $none
Nullable T   :: T | $none
List T       :: $nil | (T * List T)

// Set-theoretic intersection on general types:
(Int | $foo) & (Int | $bar)      // Int
(Int | String) & Number          // Int
```

### Generic Type Variables

Implicitly quantified type variables use ML-style apostrophes (`'A`, `'B`, `'T`, `'F`):

```text
id: 'A -> 'A
first: ('A * 'B) -> 'A
map: {M: Functor 'F} -> ('F 'A, 'A -> 'B) -> 'F 'B
```

Higher-kinded variable kinds are inferred from usage (e.g., `Functor 'F` infers `'F: Type -> Type` from `Functor`'s parameter kind). Explicit `forall` remains available if complex higher-rank quantifier scoping is needed.

---

## First-Class Modules and Signatures

A **module** (`{ ... }`) is an immutable first-class value containing runtime values, functions, nested modules, and compile-time types/signatures. A **signature** (`{ ... }`) is a structural type requiring **at least** the listed public members (width subtyping).

```text
Point :: {
    x: Int
    y: Int
}

// Checked against Point (`=` uses expected member types):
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

### No Automatic `self` or Module Capture

Functions defined inside a module do **not** receive an implicit `self` parameter and do **not** automatically capture sibling fields of their enclosing module. Ordinary lexical closures (e.g., capturing parameters of a module-producing function) remain fully supported.

This also means implementing a member like `show` inside `{ show p = ... }` does **not** shadow an outer generic `show` function—preventing accidental infinite recursion when formatting nested fields.

### Module Updates (`..base`)

Modules are immutable. Construct modified copies using spread syntax (`..base`):

```text
moved := { ..p; x := 30 }        // copy p, override x
moved2 := { x := 30; ..p }       // identical — `..base` has lower precedence
changed := { ..p; x := "hi" }    // fields may change type in the resulting module
```

**Spread rules:**
- Explicit fields always take precedence over `..base`, regardless of order.
- If multiple spreads (`{ ..a; ..b }`) supply the same field and no explicit override is given, the conflict is rejected as ambiguous.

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

- Use **signature parameters** (`Showable T`, `StarOperator A B`) for types used to select an implementation.
- Use **associated types** (`R: Type`, `Item: Type`) for types supplied *by* an implementation.
- Associated types use `::` both in definitions and in `&` refinements:

```text
Iterator Source :: {
    Item: Type
    next: Source -> Option (Item * Source)
}

// Signature refinement using `& { Item :: Int }`:
sum_ints {I: Iterator 'Src & { Item :: Int }} (src: 'Src) -> Int = (
    loop acc s := case I.next s with
        | $none => acc
        | $some (x, rest) => loop (acc + x) rest;
    loop 0 src
)
```

### Transparent Checking (`:`) vs. Opaque Sealing (`:>`)

| Form | Checks against `Sig`? | Preserves associated-type equalities? | Hides extra fields & creates abstract types? |
|---|---|---|---|
| `M: Sig = { ... }` | Yes | **Yes** (`IntMult.R == Int`) | No |
| `M :> Sig = { ... }` | Yes | **No** (`counter.T` is fresh & abstract) | **Yes** |

```text
// Transparent checking (`:`): callers see `IntMult.R == Int`
IntMult: StarOperator Int Int = {
    R :: Int
    star_operator a b = mul a b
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
    clamp n := if n < 0 then 0 else n

    new start = { count := clamp start }
    increment c = { count := c.count + 1 }
    value c = c.count
}

c := counter.new 5               // c: counter.T
counter.value c                  // 5
// c.count                       // ERROR: counter.T is abstract
```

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
    update s ev = case ev with
        | $click => s + 1
        | _ => s
    render s = p {} "Count: $(show s)"
}

make_input (init: String) :> Component = {
    State :: String
    state = init
    update s ev = case ev with
        | $key c => s <> c
        | _ => s
    render s = p {} s
}

widgets: List Component = [ make_counter 0, make_input "" ]

step_all (ws: List Component) (ev: Event) -> List Component =
    ws |> map (\w => { ..w; state := w.update w.state ev })
```

---

## Standard Library, Imports, `open`, and Visibility

### `std` and Prelude

- `std` is an intrinsic root namespace (`std.list.List`, `std.io.read_file`, `std.show.Showable`).
- A small prelude is automatically opened in every file (`Bool`, `Option`, `Nullable`, `Status`, `Result`, `Fallible`, core operators, and standard implicits like `ShowInt`). Prelude candidates obey normal lexical resolution rules with no special priority.

### `import` and `open`

- `import "./file.milo"` loads a local source file as a module value **without** activating its implicit exports. File paths are resolved statically and cached once per program (cyclic file imports are rejected initially).
- `open` introduces lexical bindings and, by default, activates the module's public implicit exports.

| Form | Effect |
|---|---|
| `open foo.bar` | Bind `bar`, activate `bar`'s public implicits |
| `open foo.bar as baz` | Bind as `baz`, activate implicits |
| `open foo.bar.*` | Bind all public members of `bar`, activate implicits |
| `open foo.bar { f, g as h }` | Bind selected members, activate implicits |
| `open foo.bar.* except { f }` | Bind all public members except `f`, activate implicits |
| `open foo.bar except implicit` | Bind `bar` without activating implicits |
| `open implicit foo.bar` | Activate only `bar`'s public implicits |
| `open "./foo.milo"` | Load file, bind basename `foo`, activate implicits |

Nested modules manage their own implicit exports: `open foo.bar` activates `bar`'s exports, not `foo`'s. Opening a module does not automatically re-export its implicits. Duplicate names from conflicting wildcard opens are rejected as ambiguous.

### Visibility (`@private`)

Declarations are public by default. Restrict visibility in two ways:
- **Per-declaration:** attach `@private` above a definition (avoids keyword prefixes colliding with LHS pattern definitions).
- **Module-wide:** seal the module with `:>` against a public signature.

```text
// math.milo
PI :: 3.14159

@private
fast_sqrt x := ...

sqrt x := fast_sqrt x
```

Private members are visible inside their defining lexical scope and excluded from the module's external structural interface. Width subtyping and `..base` spreads cannot expose private members.
