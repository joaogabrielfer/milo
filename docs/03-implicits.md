# 3. Modular Implicits

Modular implicits provide ad-hoc polymorphism, generic programming, dependency injection, and operator overloading using the same module system—with zero separate trait or typeclass mechanism.

## Core Model

- **Static and lexical:** Implicit arguments are resolved at compile time from the active lexical candidate set and elaborated into explicit module arguments in the core language.
- **Visibility ≠ eligibility:** Having a module in scope does not make it eligible for implicit search. Candidates must be registered explicitly via `@implicit`, `implicit`, or `use`.
- **No global coherence requirement:** Multiple implementations of `Showable Int` can exist; lexical scoping and explicit `.{...}` selection choose which one applies.
- **Runtime evidence allowed:** Static selection picks *which* module is passed; the module itself may contain runtime closures or values.

## Declaring and Registering Implicits

Two complementary forms keep both named and anonymous implicits clean:

1. **`@implicit`** — attribute on a definition (named or anonymous `_`). It registers the definition throughout its scope (order does not matter, as with any sibling) and exports it at public module boundaries, unless the definition is marked `@private`.
2. **`implicit expr`** — a statement that activates an existing module expression from that point to the end of the enclosing block or module (for re-exports or scoped overrides).

```text
Showable T :: {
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

// 3. Anonymous implicit (using wildcard `_`):
@implicit
_: Error $timeout = {
    error _ = "operation timed out"
}

// 4. Generic implicit producer (LHS style, no signature repetition):
@implicit
showable_list .{S: Showable 'Item} -> Showable (List 'Item) = {
    show xs = "[" <> (xs |> map S.show |> join ", ") <> "]"
}

// 5. Anonymous generic implicit:
@implicit
_ .{S: Showable 'T} -> Showable (Option 'T) = {
    show = \
        | $some x => "some($(S.show x))"
        | $none => "none"
}

// 6. Activating / re-exporting an existing module:
implicit std.list.showable_list
```

## Implicit Parameters and Explicit Arguments (`.{...}`)

Implicit parameters are declared with `.{…}` after the function name, and supplied explicitly with the same token at call sites. The `.{` token is recognized with or without surrounding whitespace and never conflicts with a module literal argument (`div { class := $card }`):

```text
show .{S: Showable 'T} (x: 'T) := S.show x

show 42                              // resolves show_int automatically
show.{alt_show_int} 42               // positional explicit argument
show.{S = alt_show_int} 42           // named explicit argument
show.{showable_list.{alt_show_int}} [1, 2, 3]
```

- **A parameter list is a signature.** `.{S: KvStore 'K 'V; SK: Showable 'K}` reads like a signature with two members, and the function's type is written the same way: `.{S: Showable 'T} -> 'T -> String`.
- **An explicit argument is a module literal** that implements part of that signature. Names refer to declared parameters, so they use `=`: `logged_store.{S = postgres_users}`.
- **The positional form** `.{m1, m2}` fills parameters in order.
- **Parameters you leave out** are resolved implicitly as usual.

## Resolution Rules

1. **Structural subsumption:** A candidate `C` is eligible for required signature `Req` if `C`'s signature is a structural subtype of `Req` (`Sig(C) <: Req`).
   - Example: registering `option_ops: Applicative Option` automatically satisfies `Functor Option`, since `Applicative Option <: Functor Option`.
2. **Recursive derivation:** Generic implicit producers (like `showable_list`) are applied recursively during search (e.g., deriving `Showable (List (List Int))` from `showable_list` and `show_int`). Search must detect cycles and terminate.
3. **Ambiguity & shadowing:**
   - **Same lexical level:** Two distinct eligible candidates are always a compile-time ambiguity error (`$ambiguousImplicit`). There is no ranking by specificity, and a direct implementation does not beat a producer. Resolve with an explicit `.{...}` or by moving one candidate into a narrower scope.
   - **Inner lexical scope:** A candidate registered in an inner scope shadows outer candidates matching the same requirement.
   - **The prelude is the outermost scope,** so any candidate in a file shadows a prelude candidate instead of conflicting with it.
   - **Idempotency:** Using the same module more than once does not create duplicate conflicting candidates (tracked by module identity; each evaluation of a `:>` seal is a new identity, [§2](./02-types-and-modules.md#sealing-is-generative)).
4. **Higher-kinded requirements match by name:** `Functor 'F` is matched against named type-function applications only ([§2](./02-types-and-modules.md#generic-type-variables)).
5. **Definition-site checking:** A polymorphic function is checked against its own declared implicit parameters, never against arbitrary unresolved call-site names.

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
xs |> map show                       // elaborates `show` to `show.{show_int}`

a: Option Int = $some 10
a |> lift2 (+) ($some 20)            // elaborates `(+)` to `(+).{int_add}`; result $some 30
```

When bound without a concrete expected type (`f := show`), the binding remains polymorphic (`.{S: Showable 'T} -> 'T -> String`) until called or instantiated.

## Operator Overloading

Operators are ordinary generic forwarding functions backed by standard signatures—no separate trait registry. An operator in parentheses names its forwarding function (`(*)`, `(+)`, `(==)`). The prelude defines them, and a definition in a file shadows the prelude's within that scope:

```text
Mul A B :: {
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

[1, 2, 3] * 2                        // [2, 4, 6]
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
| `<`, `<=`, `>`, `>=` | `Ord T` | `compare: (T, T) -> $lt \| $eq \| $gt` |
| `?`, `?!`, `!!`, `??` | `Try T` | see [§4](./04-patterns-and-errors.md#the-try-signature) |

The binary arithmetic signatures all carry an associated result type `R`, like `Mul`. `and`, `or`, `not`, pipes and composition, matching, and definitions are not overloadable.

### Equality, Ordering, and Hashing

```text
Eq T   :: { eq: (T, T) -> Bool }
Ord T  :: Eq T & { compare: (T, T) -> $lt | $eq | $gt }
Hash T :: Eq T & { hash: T -> Int }
```

- `==` is structural. The compiler derives `Eq`, `Ord` and `Hash` for primitives, atoms, tuples, tagged values, lists, and modules whose fields all have them, comparing component by component. Ints and floats order numerically; strings, atoms (by name), tuples and lists order lexicographically.
- Functions have no `Eq`, so comparing them is a compile error.
- An abstract type sealed with `:>` only has `Eq`, `Ord` or `Hash` if its signature exports an implementation, so sealing never leaks the representation through comparisons.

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
StoreError :: $connectionLost | $readOnly

KvStore K V :: {
    get: K -> Fallible (Option V) StoreError
    put: (K, V) -> Status StoreError
    delete: K -> Status StoreError
}

// Before/after logging wrapper:
logged_store .{S: KvStore 'K 'V; SK: Showable 'K} -> KvStore 'K 'V = {
    get k = (
        println "GET $(SK.show k)";
        S.get k
    )
    put k v = (
        println "PUT $(SK.show k)";
        S.put k v
    )
    delete k = (
        println "DEL $(SK.show k)";
        S.delete k
    )
}

// Selective override using `..S` spread (result annotation optional):
read_only_store .{S: KvStore 'K 'V} := {
    ..S
    put _ _ := $err $readOnly
    delete _ := $err $readOnly
}

// Explicit composition (`SK` is still resolved implicitly):
prod_users := logged_store.{S = postgres_users}
test_users := read_only_store.{memory_users}

// Scoped instrumentation using lexical implicits:
transfer_user .{S: KvStore String User} (from: String) (to: String) := (
    user := case S.get from ? of
        | $some u => u
        | $none => $err $userNotFound ?;
    S.put to user;
    S.delete from
)

debug_transfer () := (
    implicit logged_store.{S = postgres_users};
    transfer_user "alice" "bob"      // logged only inside this block
)
```
