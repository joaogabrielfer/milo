# Experiment: constructors

**Status:** proposal. Nothing in `docs/` changes until it is accepted. This folder holds the design (constructors, plus **views** and module conventions with a typed `std.css`, added in later rounds), its theory, an analysis against the rest of the language, and a full translation of the website (`site/`, `std/`) and the stack-machine example (`examples/`).

## Summary

- **Atoms lose their payloads.** `$tag payload` goes away, and so does the head-position rule it needed. Atoms and unions of atoms stay for simple things: simple errors, flags, open vocabularies.
- **Constructors** are PascalCase, behave like functions, are n-ary, and can be overloaded by arity. They are declared on their own as **heads**, or several at once with the **quick-enum operator `::=`**.
- **Types stay set-theoretic unions.** A plain `::` only names a type; it never introduces anything.
- **Patterns** use `.Name` to find a constructor through the scrutinee's type; bare names resolve through scope.
- **Views** (`@view`) are functions into constructors that work as patterns. Abstract types stay matchable, one type can have several views (a point in Cartesian or polar coordinates), and `Sequence` and `Try` become ordinary signatures with view members.
- **Modules:** a file can seal its own contents with a top-level spread (`..(import "./impl/two_lists.milo" :> QueueSig)`), std has a root `std.milo` and a `prelude.milo`, and implementation files are marked internal.
- **`std.css`:** Tailwind-style utilities as constructors, used through a `css` attribute.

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
- **Repeating a name with a different arity** declares one constructor with two arities, like writing two heads (`Bg Hue Int | Bg Plain` in `std.css`).

### Names and patterns

- **Flat in their module,** like Haskell: `foo.Bar`, `use "./foo.milo" { Bar }`, `use foo.*`. Two types in one module that mention `Bar` share the same constructor. That's how `Err` is shared by `Result`, `Status` and `Fallible`.
- **Pattern resolution:**
  - `.Name` resolves through the type at that position in the scrutinee, so matching on a `foo.Shape` needs no import (`| .Circle r =>`).
  - Bare `Name` and qualified `foo.Name` resolve through scope.
  - A PascalCase name is never a binder, and an unbound one is an error.
- **Expressions** use lexical or qualified names only, so an expected type never changes what a name means. This matches the local `=` rule.
- **Hiding constructors:** seal the module so the type is abstract (`Shape: Type`). Callers then go through the module's functions, which is the smart-constructor pattern. Exporting [views](#views) keeps the type matchable.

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

## Views

Constructors build data. A **view** goes the other way: it is a function from any type into constructors, marked `@view`. The constructors in its result then work as patterns on its argument. Any value can be taken apart like data, including values of abstract types.

```text
// One opaque point, two ways to look at it.
Cartesian (x: Float) (y: Float)
Polar (r: Float) (theta: Float)

point :> {
    Point: Type
    from: (Cartesian Float Float | Polar Float Float) -> Point
    @view cartesian: Point -> Cartesian Float Float
    @view polar: Point -> Polar Float Float
} = {
    Point :: { x: Float; y: Float }          // the representation; nobody outside sees it

    from (.Cartesian x y) = { x := x; y := y }
    from (.Polar r theta) = { x := r * cos theta; y := r * sin theta }

    cartesian p = Cartesian p.x p.y
    polar p = Polar (sqrt (p.x * p.x + p.y * p.y)) (atan2 p.y p.x)
}

distance: (point.Point, point.Point) -> Float
distance (.Cartesian x1 y1) (.Cartesian x2 y2) = sqrt ((x2 - x1) * (x2 - x1) + (y2 - y1) * (y2 - y1))

rotate: (point.Point, Float) -> point.Point
rotate (.Polar r theta) angle = point.from (Polar r (theta + angle))
```

Building and taking apart are symmetric: `from` turns constructors into a `Point`, and the views turn a `Point` back into constructors. The representation can switch to polar without changing a single caller.

### Declaring a view

- **`@view` on a one-parameter function,** a signature member, or a `@builtin` declaration. Its result type must be a union of constructor types; a named one such as `Html` counts.
- **In a signature,** `@view` makes the member a view for everyone who sees the module through that signature. The implementation doesn't repeat the attribute.
- **A view is still a function:** `point.polar p` returns a `Polar` value.
- **Heads stay generic.** A head never names the container it's used with, so `Cons (head: 'T) (rest: 'S)` serves lists, queues, and ranges alike. The view's type instantiates it (`Queue 'T -> Nil | Cons 'T (Queue 'T)`). Inside a sealed module `rest` is the representation, and outside it's the abstract type. A constructor is a label, so it never sees the representation.

### What the result type decides

| Result | Matching through it |
|---|---|
| One constructor (`Polar Float Float`) | Irrefutable: allowed in parameters, lambdas, `for`, and bindings (`.Polar r _ := p`) |
| Several (`Nil \| Cons 'T 'S`) | `case … of` must cover them all |
| Includes a "no" case (`Digits Int \| None`) | The same rule: the "no" case is one more constructor to cover |

Exhaustiveness is checked against the view's result type, so there is no separate kind of "partial view". Irrefutability can only be expressed because each constructor has its own type (`Polar Float Float` is a type, not just a branch of one).

### Resolution: the position rule

At each position in a match, the constructors used across all branches choose where they come from. The candidates are tried in tiers. The first tier with a candidate that includes every constructor at that position is used, and it must have exactly one such candidate:

1. **The scrutinee type's own constructors.** This is the existing `.Name` rule.
2. **The type's own views.** For a sealed type, these are the `@view` members of the signature that sealed it; otherwise, the views declared in the same module as the type. They travel with the type, just as `.Name` does.
3. **Views of implicit signatures** that resolve for the type. This is how `.Cons` works on anything with a `Sequence`, concrete or generic.
4. **View functions brought into scope with `use`.**

If no tier has a candidate, or a tier has two, that's an error. One position never mixes sources. To pick a view explicitly, call it: `case unsnoc xs of`.

| Branches on a `List` | Source |
|---|---|
| `.Nil`, `(x, rest)` | List's own constructors |
| `.Nil`, `_` | List's own constructors |
| `.Nil`, `.Cons x rest` | the prelude `Sequence (List T)` (tier 3) |
| `.Nil`, `.Snoc init x` | `std.sequence.unsnoc`, once imported (tier 4) |

A sealed queue has both a view declared next to it (`queue.uncons`) and a `Sequence` instance that reuses the same function. Tier 2 settles that case without an ambiguity error.

### Uniqueness

- **At a use site, yes.** The position rule demands exactly one candidate, and ambiguity is an error, as with implicits.
- **Globally, no coherence is needed.** `SortedSet` stores its `ord` because data built under one ordering breaks under another. A view only reads, so nothing stored depends on which view did the reading.
- **The home view is canonical.** Another view with the same constructors elsewhere doesn't replace it implicitly; it has to be called explicitly.
- **Vocabulary guideline:** shared constructors (`Nil`/`Cons`, `Ok`/`Err`) suit one canonical view per type. Ad-hoc views, such as parsers and classifiers, should declare their own constructors (`Digits n`), or callers will keep hitting ambiguity errors.

### Behaviour

- **Evaluation:** a view runs at most once per scrutinee position per match, and the result is shared across branches.
- **No narrowing:** the scrutinee keeps its type; the bindings take theirs from the view's result.
- **`as`** binds the scrutinee (the `Point`), not the view's intermediate value.
- **`with`** can't subtract from a type through a view, so values that pass through keep their original type.
- **Eager fields:** a view computes its whole result, so `unsnoc` builds `init` even under `_`. Purity (deferred, below) would let the compiler skip unused fields.
- **Evolving a result type** breaks exhaustive matches, exactly as with data. A view that is expected to grow ends with a catch-all constructor (`std.milo`'s `Other`).
- **Totality** is the function's own: a view that loops or panics with `!!` makes the match do the same.
- **Constructors are untouched:** views never add signatures to a constructor, so "a constructor means the same thing everywhere" still holds.
- **Sealing** now hides a representation without taking pattern matching away.

### Views in signatures: `Sequence`

`Sequence` ([`std/prelude.milo`](./std/prelude.milo)) replaces `Iterator`, and its generic functions live in [`std/sequence.milo`](./std/sequence.milo). `Iterator.next` was already a hand-written view, returning `Option (Item * Source)`.

```text
Cons (head: 'T) (rest: 'S)                // in the prelude next to Nil, shared with List

Sequence S :: {
    Item: Type
    @view uncons: S -> Nil | Cons Item S
}

length .{Q: Sequence 'S} (xs: 'S) -> Int = case xs of
    | .Nil => 0
    | .Cons _ rest => 1 + length rest
```

- **`for`** is a loop over this match.
- **Prelude instances:** `List`, `Range`, and `String` (one grapheme at a time).
- **Sealed types join with one implicit:** `queue_sequence: Sequence (Queue 'T) = { Item :: 'T; uncons = uncons }` in `std/queue/queue.milo`.
- **`Sequence` doesn't promise finiteness.** `length` on an infinite stream never returns; a `Finite` marker could come later.

### `Try` as a view

```text
Try T :: {
    Value: Type                  // what a success unwraps to
    Failure: Type                // what propagates
    @view split: T -> Continue Value | Break Failure
}
// `x ?` is `case split x of | .Continue v => v | .Break f => (leave the block with f)`
```

- **The old result** `$ok Ok | $fail Failure` used atom payloads, which this proposal removes, so it had to change anyway.
- **`split` has its own constructors,** `Continue` and `Break`, as the vocabulary guideline asks of single-purpose views. An earlier draft reused `Ok`/`Err`: a `Result` then split into `Err (Err e)`, and `Option` would have propagated `Err None` instead of `None`.
- **`Failure` is what leaves the block, unchanged:** `Err 'E` for `Result`, `Fallible` and `Status`, and `None` for `Option`.
- **The associated types are renamed** `Value` and `Failure`, because `Ok` is now a constructor and constructors share the type namespace.
- **Prelude instances** are drafted in [`std/prelude.milo`](./std/prelude.milo).

### Views in the standard library

- **`std.milo`:** syntax nodes stay `@builtin Node` and opaque. `@view syntax: Node -> Syntax` lets tools match `.Apply f args`, `.Lambda params body` and so on, and the compiler can still change how it stores syntax. `Other children` keeps tools compiling when syntax is added.
- **`std.web`:** `@view snapshot: DomNode -> Html` reads what's on screen back as `Html`, so tests can match the live page with the constructors that built it.
- **`std.inspect`:** an abstract type with exactly one view declared next to it is displayed through that view by default (a queue shows as its items).

### Data and codata (possible later)

Milo already has both halves:

| | Data | Codata |
|---|---|---|
| Defined by | constructors | observations (fields) |
| Milo form | heads, `::=` | signatures |
| Built by | `Cons x xs` | module literals |
| Taken apart by | `case … of` | projection `s.head` |
| Completeness | exhaustive match | signature conformance |

Views are the bridge from codata and abstract types to data. The missing piece is infinite codata: modules are strict, so `{ head := n; tail := nats_from (n + 1) }` never finishes. **Copatterns** would define a value by its observations, computing each field when it is projected:

```text
Stream T :: { head: T; tail: Stream T }

(nats_from n).head := n
(nats_from n).tail := nats_from (n + 1)
```

The left-hand side is the observation, in the same spirit as LHS patterns. The clauses must cover the signature, and this would be Milo's only laziness, visible at the definition. It waits on the purity decision.

### Purity (deferred)

Views run while matching, and copattern fields would run when projected. If either had effects, the order of matching and projection would become observable. Requiring them to be pure is the likely answer (possibly checked by inferring purity from effectful `@builtin`s), but that decision is deferred.

## Modules and the standard library

These conventions don't depend on constructors, but the std drafts here use them, so they are written down here.

### Sealing a file: top-level spreads

A file is a module literal without the braces. Module literals allow `..base`, so a file's top level does too. A file can therefore seal its own contents without adding a level of nesting:

```text
// std/queue/queue.milo
QueueSig :: {
    Queue: Type -> Type
    empty: Queue 'T
    push: (Queue 'T, 'T) -> Queue 'T
    @view uncons: Queue 'T -> Nil | Cons 'T (Queue 'T)
}

..(import "./impl/two_lists.milo" :> QueueSig)
```

- **The paths are right:** `std.queue.Queue` and `std.queue.push`, the same shape as `std.list.List`. Writing `queue :> QueueSig = { … }` inside `queue.milo` would give `std.queue.queue.Queue`.
- **One type for the whole program:** the file is loaded once, so it is sealed once.
- **Types survive the spread,** because spreads keep the identity of type members.
- **Everything in one file also works:** `..({ Queue T :: …; push q x = … } :> QueueSig)`. `=` already works inside it, because the definition rule allows it in an immediately ascribed module literal.
- **This fills a gap in the docs:** the visibility section says "seal the module with `:>`", but never says how a file is sealed.

### Signatures and implementations are many-to-many

**Many implementations, one signature.** Each seal is its own type, which is correct, because each one has a different representation:

```text
..(import "./impl/two_lists.milo" :> QueueSig)           // std.queue.Queue
banker :> QueueSig = import "./impl/banker.milo"         // std.queue.banker.Queue
```

**One implementation, several faces.** The faces can be transparent or sealed, and each can show a different subset:

```text
deque := import "./impl/deque.milo"                      // a hypothetical deque: push, push_front, uncons, unsnoc
queue :> QueueSig = deque                                 // first in, first out
stack :> StackSig = { ..deque; Stack T :: deque.Deque T; push = deque.push_front }
debug: QueueSig = deque                                   // transparent: debug.Queue T is the record
```

**Sharing a type between faces.** By default each seal is a different type. To share one, pin it with refinement, as `Iterator & { Item :: Int }` does in the docs:

```text
reader :> ReadQueue & { Queue :: queue.Queue } = queue    // fewer operations, same Queue
```

**Views are the other way of seeing the same data.** They give different shapes of the same values with no new type (Cartesian and polar, or a queue matched as a list). Signatures give different interfaces. A sealed type's views are the `@view` members of the signature that sealed it, so they travel with the type through spreads and `use`.

### Layout

```text
std/
├── std.milo              the root: one `import` binding per module
├── prelude.milo          in scope in every file, outside it
├── css.milo, html.milo, …
└── queue/
    ├── queue.milo        the public module: signature + sealed default
    └── impl/
        ├── two_lists.milo
        └── banker.milo
```

- **A module** is `name.milo`, or `name/name.milo` when it has implementation files (by convention in `name/impl/`; the folder name means nothing to the compiler).
- **The root binds each module.** `use "./queue/queue.milo"` is sugar for `queue := import "./queue/queue.milo"` plus activating its implicits. Whether that binding is a member of the file is open (open question 14), so the root spells it out: `queue := import "./queue/queue.milo"` makes `std.queue`, and `name :> Sig = import …` gives a module a signature at the root if its own file doesn't seal itself.
- **`import` bindings are static aliases.** `std.css` resolves straight to `css.milo`, so modules inside std can use each other through `std.x` without depending on the root file. Import cycles are checked between the files actually reached.
- **Implementation files are internal by attribute,** not by folder: `@module.visibility = $internal` is a placeholder until the privacy design. The requirement it stands for: callers can pick an implementation under a seal, but never see its representation:

  ```text
  my_queue :> std.queue.QueueSig = import (std_root "./queue/impl/banker.milo")
  ```

  Import paths are resolved statically, so `std_root` has to be known to the compiler. A path prefix (`import "std:queue/impl/banker.milo"`) is the alternative (open question 12).

### Naming

| Kind | Example | Convention |
|---|---|---|
| Type-centred module | `std.queue.Queue`, `std.list.List` | the principal type is named after its module, never `T` (the docs' `counter.T` becomes `counter.Counter`) |
| Module signature | `QueueSig` | `…Sig`, because the type already has the name `Queue` |
| Capability signature | `Sequence`, `Showable` | a noun or adjective |
| Vocabulary module | `std.sequence { Snoc }` | constructors meant to be shared |

### `use` with the module and its members

The docs' `use` table gains one row, and the existing row gets a precise meaning:

| Form | Effect |
|---|---|
| `use foo.bar { f, g as h }` | Bind only the selected members (`bar` itself is not bound), activate implicits |
| `use foo.bar { self, f }` | Bind `bar` and `f`, activate implicits |

```text
use std.queue { self, Queue }

drain: Queue 'T -> List 'T             // the type, unqualified
q := queue.empty |> queue.push _ 1     // functions stay qualified
```

`self` here is a contextual word inside `use` lists. It has nothing to do with receivers, which Milo still doesn't have (open question 13).

## Styling: `std.css`

Tailwind-style utilities as typed data ([`std/css.milo`](./std/css.milo)). Utilities are constructors and a `css` attribute takes a list of them:

```text
use std.html.*
use std.css.*

button := [PadX 4, PadY 2, Rounded $md, Bg $blue 500, Fg $white, On $hover [Bg $blue 600]]

top_bar := nav { css := [Flex, Gap 4, Pad 4, At $md [Gap 8]] } [
    a { href := "/tour"; css := button <> [On $focus [Ring 2]] } "Tour",
]
// <nav class="flex gap-4 p-4 md:gap-8">
// <a class="px-4 py-2 rounded-md bg-blue-500 text-white hover:bg-blue-600 focus:ring-2">
```

- **Constructors for utilities, atoms for scales and variants.** The renderer matches on utilities; scales and variants become text (`$md` → `md:`). This follows the experiment's guideline.
- **`@apply` is list concatenation,** with no feature needed.
- **Conflicts are resolved by type:** in `card <> [Pad 2]`, the later `Pad` wins (`std.css.normalize`). Tailwind needs tailwind-merge for this, because its classes are strings.
- **No source scanning.** The page is a value: `std.html.document` collects the styles in its body and emits only those rules, with media rules after the rules they override.
- **The table is one function.** `info` holds each utility's class name, property and value, so adding a utility is one clause.
- **Two arities in `::=`:** `Bg Hue Int | Bg Plain` declares one constructor with two arities, like writing two heads. `::=` alternatives may repeat a name with a different arity.
- **The vocabulary is chosen around clashes.** Constructors are flat in their module, so `std.css` avoids `std.html`'s `Text` and `Raw`; hence `FontSize`, `Fg` and `Decl`.
- **Limitation:** shades are plain `Int`, so `Bg $blue 437` type-checks. Integer literal types would fix that.
- **Live environment:** hovering a style can show its CSS, and `Pad Int` can be a slider (stage 6 of the site).

The site uses it for navigation links (`site/lib/layout.milo`) and the landing heading. `style.css` keeps the base styles and code highlighting.

## How it fits the rest of the language

**Wins**
1. **One fewer special rule.** The head-position tag rule and the `set_flag $true 3` hazard disappear: constructors are functions, so application, holes, pipes and arity apply unchanged.
2. **Typos become errors.** `with Err NotFoud =>` doesn't resolve, and unreachable atom branches are rejected. Partial `with` no longer has a silent-failure hole.
3. **No collisions between libraries.** Error unions stay lossless, and `Error` derivation for unions always works, because labels are disjoint by identity.
4. **Higher-kinded inference without annotations.** A constructor records which type it came from, so `Some 10 |> lift2 (+) (Some 20)` infers `Option`.
5. **Records through modules, n-ary payloads, smart constructors through `:>`, and per-variant docs and hovers,** which suits the live environment.
6. **The binding principle** becomes a stated rule of the language.
7. **Abstract types stay matchable** through views, and one representation can offer several (Cartesian and polar).
8. **Two protocols become ordinary views:** `Iterator.next` (now `Sequence.uncons`) and `Try.split`. `for` and `?` are matches.
9. **Tools match on stable views,** not on internals: compiler syntax (`std.milo`) and the live page (`std.web`). This suits the live environment.
10. **Files seal themselves** with a top-level spread, filling a gap in the docs, and signatures and implementations combine freely.
11. **Styling is typed data** (`std.css`): typo-proof, composable with `<>`, and conflicts are resolved by type.

**Costs**
1. **Two ways to write a closed payload-free set** (`Direction ::= North | …` vs `$north | …`); the guideline above separates them.
2. **Capitalization becomes grammatical in patterns:** a PascalCase name is a constructor. Modules are snake_case and constants SCREAMING_SNAKE_CASE, so the position was free, but the README's "capitalization is stylistic" line changes.
3. **Constructors share the type namespace.** A constructor and a type can only share a name when they mean the same thing (`Box T ::= Box T`). For example, `Ord.compare` must return `Less | Equal | Greater`, because `Eq` is taken.
4. **Constructor identity** has to be covered by the generativity and live-reload rules, the same way abstract types are.
5. **Labels don't turn into text by themselves;** that's what atoms are for.
6. **Pattern resolution grows** the tiered position rule.
7. **Matching can run user code** (views), so purity eventually matters, and view results are computed eagerly.
8. **Internal files** are a new kind of import restriction (`@module.visibility = $internal`, pending the privacy design).

**Neutral:** implicits, spreads, signatures and exhaustiveness work as before. `Try` instances are still chosen by type name; only the shape of `split` changes.

## What changes in `docs/` if accepted

- **§1:**
  - Add `::=` and the binding principle; constructor heads; arity overloading.
  - Remove the head-position tag rule; `.Name` patterns.
  - The "capitalization" note; holes over constructors.
  - `@view` among the built-in attributes; `for` iterates a `Sequence`.
- **§2:**
  - Labelled values and their laws; the tag-less `List`; constructor namespacing.
  - Atoms become payload-free.
  - Sealing hides constructors; views keep sealed types matchable.
  - The prelude's `Iterator` becomes `Sequence` (with `Cons`).
  - Top-level spreads in files; sealing a file; many-to-many signatures and implementations.
  - `std` as a root file (`std.milo`) plus `prelude.milo`; `import` bindings as static aliases; internal files (`@module.visibility = $internal`, pending privacy).
  - Principal types named after their module: `counter.T` becomes `counter.Counter`.
  - The `use` table: `{ f }` binds only the members; `{ self, f }` also binds the module.
- **§3:**
  - `Ord.compare` returns `Less | Equal | Greater`.
  - Examples rewritten (`Err $readOnly`, …).
- **§4:**
  - Constructor and `.Name` patterns; `$unreachableBranch`; the error set is `$err | Err Any`.
  - Patterns through views and the position rule.
  - `Try` becomes `{ Value; Failure; @view split: T -> Continue Value | Break Failure }`.
  - New `Try` table: `Status` unwraps to `Ok`, `Result` strips `Ok`, `Option` strips `Some`.
  - `main` returns any subtype of `() | Ok | True | False | $err | Err Any`.
  - `Error` implementations as multi-clause definitions over constructors.
- **§5 and §6:** non-goals (`data` keyword, dotted declarations, atom payloads); the operator table gains `::=`; copatterns and view purity join the exploratory list; `std.css` joins Phase 2's tooling libraries.

## The website and example in this folder

| File | Change |
|---|---|
| `std/std.milo` (new) | The root: one `import` binding per module |
| `std/prelude.milo` (new) | Standard constructors and types, `Cons`, `Sequence` and its instances, `Try` with `Continue`/`Break` and its instances |
| `std/queue/queue.milo`, `std/queue/impl/` (new) | `QueueSig`, the two-list default sealed by a top-level spread, `banker` as an alternative, the `Sequence` instance |
| `std/css.milo` (new) | Utility styles: `Style ::=`, flattening, `normalize`, `sheet`, the `info` table |
| `std/html.milo` | `Html ::= Element (tag: String) (attrs: Attrs) (children: List Html) \| Text String \| Raw String`. The `css` attribute; `styles_of`; `document` emits the page's utility styles |
| `std/milo.milo` | `Fact`, `LoadError`, `RunError` use `::=`. `TokenClass` and `Severity` stay atoms, because they become CSS classes. Opaque `Node` with `Syntax ::= Apply … \| Other …` and `@view syntax`, plus `node_at` and `span_of` |
| `std/sequence.milo` (new) | Generic `fold`, `length`, `to_list`, `equal`; `Snoc` and the `unsnoc` view |
| `std/web.milo` | `Element` renamed `DomNode` (it clashed with `Html`'s `Element` constructor); `@view snapshot: DomNode -> Html` |
| `std/inspect.milo` | Abstract types are displayed through their home view by default |
| `std/trace.milo` | `Event ::= Probe Span Any \| Effect Span String \| …` |
| `site/lib/snippet.milo` | `Overlay ::= Types \| Implicits \| Propagation`; compiler facts matched with `.InferredType`, `.Resolved`, … without importing them |
| `site/content/tour/definitions.milo` | `Some`/`None`, `Shape ::=` with named parameters, `.Circle` patterns |
| `site/content/tour/errors.milo` | `FileError ::=`, `Err (FileNotFound p)`, `map_err` over a shared `Err`, simple atom errors, typo examples for constructors and atoms |
| `site/content/tour/views.milo` (new) | Tour chapter 3: the point with two views, the sealed queue, `Sequence` and `length`, `last` through `unsnoc` |
| `site/pages.milo`, `site/README.md` | The views page added to navigation and the layout tree; `std.css` in the features table |
| `site/lib/layout.milo`, `site/content/index.milo`, `site/style.css` | Navigation links and the landing heading use `std.css`; the stylesheet's current-link rule is gone |
| `site/lib/snippet.milo` | A stray comma before the first doc comment removed |
| `examples/vm_test.milo` | `Instr ::= Push Int \| Add \| Print`: the operand travels inside `Push` |

CSS classes (`$sidebar`, `$snippet`, …) stay atoms throughout.

## Open questions

1. **Is `::=` the operator?** It was my pick, after `::>` (which reads like sealing) and `::|`.
2. **`Bool` as constructors** `True | False`: recommended, not yet confirmed.
3. **Bare `$err`:** keep it as the minimal error next to `Err e`, or replace it with `Err ()`?
4. **`if`** currently accepts `Bool` and the payload-free status `Ok | $err`. Is that still wanted?
5. **Are bare heads readable enough,** or would grouped declarations read better?
6. **`@view` as the marker:** an attribute, like `@implicit`, rather than new syntax.
7. **`Sequence`, or keep the name `Iterator`?**
8. **Purity** of views (and of copattern clauses): deferred.
9. **Copatterns:** worth adopting once purity is settled?
10. **Should the rest of the site's `style.css` move to utilities?**
11. **Internal files:** what exactly `@module.visibility = $internal` allows (who may import, and whether only under a seal) belongs to the privacy design.
12. **`std_root "…"` or a path prefix** (`"std:queue/impl/banker.milo"`)? Import paths must be static, so a function only works if the compiler knows it.
13. **`self` in `use` lists:** fine as a contextual word, or does it clash with the "no `self`" principle?
14. **Is a `use` binding a member of the file?** If `use "./foo.milo"` is literally `foo := import "./foo.milo"`, every file re-exports what it uses. If it is lexical, re-exporting needs an explicit `foo := import …`.
