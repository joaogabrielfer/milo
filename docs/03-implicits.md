# 3. Modular Implicits

Modular implicits provide ad-hoc polymorphism, generic programming, dependency injection, and operator overloading using the same module system—with zero separate trait or typeclass mechanism.

## Core Model

- **Static and lexical:** Implicit arguments are resolved at compile time from the active lexical candidate set and elaborated into explicit module arguments in the core language.
- **Visibility ≠ eligibility:** Having a module in scope does not make it eligible for implicit search. Candidates must be registered explicitly via `@implicit`, `implicit`, or `open`.
- **No global coherence requirement:** Multiple implementations of `Showable Int` can exist; lexical scoping and explicit `.{...}` selection choose which one applies.
- **Runtime evidence allowed:** Static selection picks *which* module is passed; the module itself may contain runtime closures or values.

## Declaring and Registering Implicits

Two complementary forms keep both named and anonymous implicits clean:

1. **`@implicit`** — attribute on a definition (named or anonymous `_`), registering it in the current scope and exporting it at public module boundaries (unless marked `@private`).
2. **`implicit expr`** — activates an already-existing module expression in the current lexical scope (for re-exports or scoped overrides).

```text
Showable T :: {
    show: T -> String
}

// 1. Named public implicit (exported on `open`):
@implicit
ShowInt: Showable Int = {
    show x = int_to_string x
}

// 2. Named private implicit (active locally, not exported):
@private
@implicit
LocalShow: Showable Int = {
    show x = "local"
}

// 3. Anonymous implicit (using wildcard `_`):
@implicit
_: Error $timeout = {
    error _ = "operation timed out"
}

// 4. Generic implicit producer (LHS style, no signature repetition):
@implicit
ShowableList {S: Showable 'Item} -> Showable (List 'Item) = {
    show xs = "[" <> (xs |> map S.show |> join ", ") <> "]"
}

// 5. Anonymous generic implicit:
@implicit
_ {S: Showable 'T} -> Showable (Option 'T) = {
    show = \
        | $some x => "some($(S.show x))"
        | $none => "none"
}

// 6. Activating / re-exporting an existing module:
implicit std.list.ShowableList
```

## Explicit Implicit Application (`.{...}`)

Supply implicit arguments explicitly using `.{...}`. This syntax is whitespace-independent and never conflicts with module literal arguments (`div { class = $card }`):

```text
show {S: Showable 'T} (x: 'T) := S.show x

show 42                            // resolves ShowInt automatically
show.{AltShowInt} 42               // explicit choice
show.{ShowableList.{AltShowInt}} [1, 2, 3]
```

## Resolution Rules

1. **Structural subsumption:** A candidate `C` is eligible for required signature `Req` if `C`'s signature is a structural subtype of `Req` (`Sig(C) <: Req`).
   - Example: registering `OptionOps: Applicative Option` automatically satisfies `Functor Option`, since `Applicative Option <: Functor Option`.
2. **Recursive derivation:** Generic implicit producers (like `ShowableList`) are applied recursively during search (e.g., deriving `Showable (List (List Int))` from `ShowableList` and `ShowInt`). Search must detect cycles and terminate.
3. **Ambiguity & shadowing:**
   - **Same lexical level:** Two distinct equally eligible candidates produce a compile-time ambiguity error (resolved via explicit `.{...}` or narrower scope).
   - **Inner lexical scope:** An `implicit` declared in an inner scope shadows outer candidates matching the same requirement.
   - **Idempotency:** Repeatedly opening the same module does not create duplicate conflicting candidates (tracked by module identity).
4. **Definition-site checking:** A polymorphic function is checked against its own declared implicit parameters, never against arbitrary unresolved call-site names.

## Generic Forwarding Wrappers

Standard library operations expose lightweight forwarding wrappers over signatures:

```text
show {S: Showable 'T} (x: 'T) := S.show x
map  {M: Functor 'F} (xs: 'F 'A) (f: 'A -> 'B) := M.map xs f
pure {M: Applicative 'F} (x: 'A) := M.pure x

lift2 {M: Applicative 'F} (xs: 'F 'A) (f: ('A, 'B) -> 'C) (ys: 'F 'B) -> 'F 'C =
    ys |> M.apply (xs |> M.map (\x => \y => f x y))
```

### Passing Wrappers as First-Class Values

When a generic wrapper (such as `show` or `(+)`) is passed where a plain non-implicit function `'A -> 'B` is expected, the compiler instantiates its type variables from the expected type and resolves its implicits right there:

```text
xs: List Int = [1, 2, 3]
xs |> map show                     // elaborates `show` -> `show.{ShowInt}`
$some 10 |> lift2 (+) ($some 20)   // elaborates `(+)` -> `(+).{IntAdd}` => $some 30
```

When bound without a concrete expected type (`f := show`), the binding remains polymorphic (`{S: Showable 'T} -> 'T -> String`) until called or instantiated.

## Operator Overloading

Operators are ordinary generic forwarding functions backed by standard signatures—no separate trait registry:

```text
StarOperator A B :: {
    R: Type
    star_operator: (A, B) -> R
}

(*) {S: StarOperator 'A 'B} (a: 'A) (b: 'B) -> S.R =
    S.star_operator a b

@implicit
IntMult: StarOperator Int Int = {
    R :: Int
    star_operator a b = mul a b
}

@implicit
IntListScaling: StarOperator (List Int) Int = {
    R :: List Int
    star_operator xs n = xs |> std.list.map (\x => x * n)
}

[1, 2, 3] * 2                      // [2, 4, 6]
```

Because `IntMult` and `IntListScaling` use transparent checking (`:`), `S.R` resolves to `Int` and `List Int` at call sites.

## Module Wrappers (Functional Behavior Composition)

Combining first-class modules, `..S` spread, LHS functors, and scoped `implicit` activation provides composable middleware/decorator layers with explicit ordering and full static typing:

```text
KvStore K V :: {
    get: K -> Fallible (Option V) StoreError
    put: (K, V) -> Status StoreError
    delete: K -> Status StoreError
}

// Before/after logging wrapper:
LoggedStore {S: KvStore 'K 'V, SK: Showable 'K} -> KvStore 'K 'V = {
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

// Selective override using `..S` spread (return annotation optional):
ReadOnlyStore {S: KvStore 'K 'V} := {
    ..S
    put _ _ := $err $readOnly
    delete _ := $err $readOnly
}

// Explicit composition:
ProdUsers := LoggedStore.{PostgresUsers}
TestUsers := ReadOnlyStore.{MemoryUsers}

// Scoped instrumentation using lexical implicits:
transfer_user {S: KvStore String User} (from: String) (to: String) := (
    user := case S.get from ? with
        | $some u => u
        | $none => $err $userNotFound ?;
    S.put to user;
    S.delete from
)

debug_transfer := (
    implicit LoggedStore.{PostgresUsers};
    transfer_user "alice" "bob"    // logged only inside this block
)
```
