# Experiment: constructors

**Status:** proposal. Nothing in `docs/` changes until it is accepted. This folder holds the design, its theory, an analysis against the rest of the language, and a full translation of the website (`site/`, `std/`) and the stack-machine example (`examples/`).

## Summary

- **Atoms lose their payloads.** `$tag payload` goes away, and so does the head-position rule it needed. Atoms and unions of atoms stay for simple things: simple errors, flags, open vocabularies.
- **Constructors** are PascalCase, behave like functions, are n-ary, and can be overloaded by arity. They are declared on their own as **heads**, or several at once with the **quick-enum operator `::=`**.
- **Types stay set-theoretic unions.** A plain `::` only names a type; it never introduces anything.
- **Patterns** use `.Name` to find a constructor through the scrutinee's type; bare names resolve through scope.

```text
// Heads: shared or overloaded constructors, declared once.
Ok
Ok (value: 'T)
Err (error: 'E)

// Plain `::` unions over existing things.
Result T E :: Ok T | Err E
Status E :: Ok | Err E
Fallible T E :: T | Err E

// The quick lane: introduce a type and its constructors in one line.
Shape ::=
    | Circle (radius: Float)
    | Rect (width: Float) (height: Float)

area s := case s of
    | .Circle r => 3.14159 * r * r
    | .Rect w h => w * h

// One function for every error type, because they share `Err`.
map_err (x: 'T | Err 'E) (f: 'E -> 'F) -> 'T | Err 'F =
    x with Err e => Err (f e)
```

## The binding principle

> **A definition binds exactly the names on its left-hand side.**

The rest of the language already follows it:
- `x := e`, `y: T = e` and `MAX :: 1024` bind `x`, `y` and `MAX`; `(a, b) := p` binds `a` and `b`.
- `@implicit` registers a name without creating one.
- `:>` creates fresh types but no names.
- Module members stay inside their module value.

Constructor heads follow it too, since the head is the left-hand side. `::=` is the single, visible exception: its operator says "this definition also binds the constructors on its right". Readers never have to work out whether a union quietly introduced something.

| Operator | Binds |
|---|---|
| `::` | A type name, nothing else. |
| `::=` | A type name plus the constructors listed on its right. |
| `:=` / `=` | A runtime value, inferred / checked. |

## Constructors

### Heads

A constructor is declared by its head alone: a PascalCase name and parameter patterns, with no body, because the constructor *is* its head. Heads appear at module level (files and module literals), where nothing else could be mistaken for them.

```text
/// A present value.
Some (value: 'T)
None
Ok
Ok (value: 'T)                   // a second head with a new arity adds a signature
Err (error: 'E)
Point x y                        // parameter types are optional: ('A, 'B) -> Point 'A 'B
```

- **Like functions:** `Some : 'T -> Some 'T`, so `xs |> map Some`, `Rect 2.0 _`, and `Some >> Ok` all work.
- **N-ary:** `Rect 2.0 3.0` is a 2-argument call; `Rect (2.0, 3.0)` is an arity error, as for any 2-argument function. The type is written the same way: `Rect Float Float`.
- **Overloaded by arity only:**
  - `Ok` and `Ok v` are different values, because a constructed value is identified by its constructor and arity.
  - Written alone, a constructor that has a nullary form is that value (`Ok`); one without a nullary form is the function (`map Some xs`). For `Ok`'s 1-argument function, use a hole: `map (Ok _)`.
  - Overloading by payload *type* would add nothing (`Num Int` plus `Num String` is just `Num (Int | String)`), so it isn't allowed.
- **Only the declaring module adds signatures,** so a constructor means the same thing everywhere.
- **Declarations, like anything else:** `///` docs, `@private`, `@deprecated`, `.@source` and `.@doc` all apply per constructor.

### The quick lane: `::=`

```text
Bool ::= True | False
Option T ::= Some T | None
Direction ::= North | South | East | West
Shape ::=
    | Circle (radius: Float)
    | Rect (width: Float) (height: Float)
```

- **Pure sugar:** `Shape ::= Circle Float | Rect Float Float` means "declare the heads `Circle` and `Rect`, then `Shape :: Circle Float | Rect Float Float`".
- **Every alternative is a new constructor,** with payloads written as types (`Circle Float`) or named parameters (`Circle (radius: Float)`). The type's parameters make its constructors generic.
- **No mixing:** `::=` only introduces. To combine with existing types, constructors or atoms, use a plain union: `AppError :: FileError | NetError | $timeout`.
- **Shadowing:** introducing a name that is already imported shadows it, and the shadowing lint warns.
- **A leading `|` is optional,** as in matches.

### Names and patterns

- **Flat in their module,** like Haskell: `foo.Bar`, `use "./foo.milo" { Bar }`, `use foo.*`. Two types in one module that mention `Bar` share the same constructor. That's how `Err` is shared by `Result`, `Status` and `Fallible`.
- **Pattern resolution:**
  - `.Name` resolves through the type at that position in the scrutinee, so matching on a `foo.Shape` needs no import (`| .Circle r =>`).
  - Bare `Name` and qualified `foo.Name` resolve through scope.
  - A PascalCase name is never a binder, and an unbound one is an error.
- **Expressions** use lexical or qualified names only, so an expected type never changes what a name means. This matches the local `=` rule.
- **Hiding constructors:** seal the module so the type is abstract (`Shape: Type`). Callers then go through the module's functions, which is the smart-constructor pattern.

## Atoms

Atoms are payload-free, undeclared, global labels: `$foo`'s identity is its spelling. Unions of atoms need no declaration.

- **Simple errors:** `Fallible String ($timeout | $offline)`, raised as `Err $timeout`.
- **Flags and one-off parameter unions:** `sort xs $descending`, `order: $asc | $desc`.
- **Vocabularies that become text:** CSS classes, token classes, severities, diagnostic codes, metadata values, event names, log levels, serialization keys.
- **Deliberately shared words:** `$get`, `$post` mean the same thing in every library.
- **Singleton markers mixed with values:** `width: $auto | Int`.
- **Type-level tags:** `Money $usd`, `Length $meters`.

**Guideline:** declare a constructor if you match on it across a codebase; use an atom if you pass it along.

**Unreachable branches are errors** (`$unreachableBranch`). A branch whose pattern can't match the subject's type is rejected, so `with Err $timout => …` against `$timeout | $offline` is caught. Only subjects of open types (`Any`, `Atom`) accept any atom.

## Lists without tags

```text
List T :: Nil | (T * List T)     // [1, 2] is (1, (2, Nil))
```

- **Why this works now:** `List` moved to `$cons` only because a tagged value used to be a tuple, so a list starting with `$err` looked like an error. With the tuple sugar gone, a pair is just a pair, and a list is a chain of pairs ending in `Nil`.
- **Sugar:** `[a, b]` and `[x, ..rest]` stand for nested pairs. Tuples stay flat, so `(1, 2, Nil)` is a 3-tuple, not a list.
- **`Nil` is a constructor,** so it can't collide with someone's `$nil`.
- **Unchanged:** `List` is still a named type function for higher-kinded matching and `Try`, and `Fallible (List T) E` is valid, since a pair is never an error.

## Set-theoretic semantics

Values gain one form, the **labelled value** `ℓ(v₁, …, vₙ)`.
- A label is either an atom, whose identity is its spelling (nullary only), or a constructor, whose identity is its declaration: module, name, and the evaluation that created it.
- Each label `ℓ` and arity `n` has an injection `ιℓⁿ : Vⁿ → V`, where V is the set of all values.
- The injections are one-to-one, and their images are disjoint from each other and from every other kind of value: tuples, primitives, modules, functions.

A constructor type is the image of its payload:

  `ℓ T₁ … Tₙ`  =  ιℓⁿ[ T₁ × … × Tₙ ]

So `Some Int` really is a type: the values `Some` builds from integers. `Some T | None` is literally a union of sets, and `x: Some Int` is a precise subtype of `Option Int`.

| Law (one argument; with more, the tuple rules apply) | Example |
|---|---|
| ι[A ∪ B] = ι[A] ∪ ι[B] | `Some Int \| Some String = Some (Int \| String)` |
| ι[A ∩ B] = ι[A] ∩ ι[B] | Intersections are exact. |
| ι[A ∖ B] = ι[A] ∖ ι[B] | `Option Int ∖ None = Some Int` |
| ι[A] ⊆ ι[B] ⟺ A ⊆ B | `Some Int <: Some Number` |
| ιℓ[A] ∩ ιₖ[B] = ∅ when ℓ ≠ k | `fs.NotFound` and `http.NotFound` never overlap. |

**Sum types are a special case of union types.** A union of fresh labels is exactly a disjoint sum: `Bool = 1 + 1`, and `Shape = Float + (Float × Float)`. Mixing in plain types gives Milo's overlapping unions (`Nullable T = T ∪ {None}`). Recursive types are least fixed points: `List T = μX. {Nil} ∪ (T × X)`.

A constructor is both a function and a type former: `Some : ∀T. T → Some T` returns its own image. Atoms and nullary constructors have the same shape (a singleton image) and differ only in where their identity comes from: spelling or declaration.

- **`None` fits every `Option T`** with no special rule.
- **The error set** is `$err | Err Any`.
- **`NonError T`** means `T & ($err | Err Any) = Void`.

## Standard constructors, and what they make possible

**One function for all error types:**

```text
map_err (x: 'T | Err 'E) (f: 'E -> 'F) -> 'T | Err 'F =
    x with Err e => Err (f e)
```

It works on `Fallible`, `Result` and `Status`, because they share `Err`.

**Generic constructors, restricted per type:**

```text
// tree.milo: a standard vocabulary for trees
Leaf
Node (left: 'L) (value: 'V) (right: 'R)

// elsewhere
IntTree :: tree.Leaf | tree.Node IntTree Int IntTree
Heap T :: tree.Leaf | tree.Node (Heap T) T (Heap T)
size (t: tree.Leaf | tree.Node Any Any Any) := …    // works on both
```

**Composition instead of modification:** `AppError :: FileError | NetError | $timeout`.

**Restriction and intersection are ordinary types:** `Option Int & Nullable Int = None`, and `Result Int E ∖ Err Any = Ok Int`.

**Standard vocabularies are modules:** `std.tree`, `std.outcome`, and so on, used with `use std.tree { Leaf, Node }`.

**Possible later:** a head's parameter list is a signature (like implicit parameters), which could give named construction (`Rect { width := 2.0; height := 3.0 }`) and field access on union values (`shape.width` when every variant has it).

## How it fits the rest of the language

**Wins**
1. **One fewer special rule.** The head-position tag rule and the `set_flag $true 3` hazard disappear: constructors are functions, so application, holes, pipes and arity apply unchanged.
2. **Typos become errors.** `with Err NotFoud =>` doesn't resolve, and unreachable atom branches are rejected. Partial `with` no longer has a silent-failure hole.
3. **No collisions between libraries.** Error unions stay lossless, and `Error` derivation for unions always works, because labels are disjoint by identity.
4. **Higher-kinded inference without annotations.** A constructor records which type it came from, so `Some 10 |> lift2 (+) (Some 20)` infers `Option`.
5. **Records through modules, n-ary payloads, smart constructors through `:>`, and per-variant docs and hovers,** which suits the live environment.
6. **The binding principle** becomes a stated rule of the language.

**Costs**
1. **Two ways to write a closed payload-free set** (`Direction ::= North | …` vs `$north | …`); the guideline above separates them.
2. **Capitalization becomes grammatical in patterns:** a PascalCase name is a constructor. Modules are snake_case and constants SCREAMING_SNAKE_CASE, so the position was free, but the README's "capitalization is stylistic" line changes.
3. **Constructors share the type namespace.** A constructor and a type can only share a name when they mean the same thing (`Box T ::= Box T`). For example, `Ord.compare` must return `Less | Equal | Greater`, because `Eq` is taken.
4. **Constructor identity** has to be covered by the generativity and live-reload rules, the same way abstract types are.
5. **Labels don't turn into text by themselves;** that's what atoms are for.

**Neutral:** implicits, spreads, signatures and exhaustiveness work as before. `Try` instances are still chosen by type name.

## What changes in `docs/` if accepted

- **§1:**
  - Add `::=` and the binding principle; constructor heads; arity overloading.
  - Remove the head-position tag rule; `.Name` patterns.
  - The "capitalization" note; holes over constructors.
- **§2:**
  - Labelled values and their laws; the tag-less `List`; constructor namespacing.
  - Atoms become payload-free.
  - Sealing hides constructors.
- **§3:**
  - `Ord.compare` returns `Less | Equal | Greater`.
  - Examples rewritten (`Err $readOnly`, …).
- **§4:**
  - Constructor and `.Name` patterns; `$unreachableBranch`; the error set is `$err | Err Any`.
  - New `Try` table: `Status` unwraps to `Ok`, `Result` strips `Ok`, `Option` strips `Some`.
  - `main` returns any subtype of `() | Ok | True | False | $err | Err Any`.
  - `Error` implementations as multi-clause definitions over constructors.
- **§5 and §6:** non-goals (`data` keyword, dotted declarations, atom payloads); the operator table gains `::=`.

## The website and example in this folder

| File | Change |
|---|---|
| `std/html.milo` | `Html ::= Element (tag: String) (attrs: Attrs) (children: List Html) \| Text String \| Raw String` |
| `std/milo.milo` | `Fact`, `LoadError`, `RunError` use `::=`. `TokenClass` and `Severity` stay atoms, because they become CSS classes |
| `std/trace.milo` | `Event ::= Probe Span Any \| Effect Span String \| …` |
| `site/lib/snippet.milo` | `Overlay ::= Types \| Implicits \| Propagation`; compiler facts matched with `.InferredType`, `.Resolved`, … without importing them |
| `site/content/tour/definitions.milo` | `Some`/`None`, `Shape ::=` with named parameters, `.Circle` patterns |
| `site/content/tour/errors.milo` | `FileError ::=`, `Err (FileNotFound p)`, `map_err` over a shared `Err`, simple atom errors, typo examples for constructors and atoms |
| `examples/vm_test.milo` | `Instr ::= Push Int \| Add \| Print`: the operand travels inside `Push` |

CSS classes (`$sidebar`, `$snippet`, …) stay atoms throughout.

## Open questions

1. **Is `::=` the operator?** It was my pick, after `::>` (which reads like sealing) and `::|`.
2. **`Bool` as constructors** `True | False`: recommended, not yet confirmed.
3. **Bare `$err`:** keep it as the minimal error next to `Err e`, or replace it with `Err ()`?
4. **`if`** currently accepts `Bool` and the payload-free status `Ok | $err`. Is that still wanted?
5. **Are bare heads readable enough,** or would grouped declarations read better?
