# Derivation: One Mechanism

**Status:** being revised. On 2026-12-24 the maintainer decided that derivation should be **explicit**, and this text still describes the automatic one: a search that finds nothing derives. So the derivation part of [`docs.diff`](./docs.diff) is not in `docs/`. Its rules about implicits in general are. The design runs on today's compiler with everything passed by hand ([`by_hand.milo`](./examples/by_hand.milo), 7 checks). Syntax is Core v0's.

## Summary

- **The problem:** the docs mention derivation in four places, each with rules of its own, and leave out the hard cases.
- **The proposal:** the compiler does one thing. When a search finds nothing, it **describes the type** as ordinary packed modules. The author of the signature writes, once, what to do with a description.
- **`Eq`, `Ord`, `Hash`, `Showable`, `Error`, and later `Inspect` and `Quotable`, stop being special.** Each says which shapes it can derive. `Error` works for unions only because its author wrote only that part.
- **Libraries get the same power,** with no macros: `use std.json` is enough to encode any plain type.
- **Three rules change on the way:** modules lose their derived `Ord`, `Showable` gains derivation, and `==` between types that never overlap becomes an error.

## Today

| Where | What it says | What it leaves open |
|---|---|---|
| `docs/03`, Equality | `Eq`, `Ord` and `Hash` are derived for plain types | Which order modules and constructors have; recursion; hand-written parts |
| `docs/04`, Errors | `Error` is derived for unions, by looking at the value | Why only unions |
| `docs/05`, `std/inspect.milo` | `Inspect` is derived, "like `Eq`" | How it differs from `Showable` |
| `experiments/comptime` | `Quotable` is derived, "like `Eq`" | The same |
| `docs/04`, `main` | An error without a message shows "the default rendering" | What that is |

## The rule

**A requirement `S T` is derived when nothing else provides it.** So derivation is the outermost scope, outside the prelude:

1. The ordinary search runs first ([`docs/03`](../../docs/03-implicits.md#resolution-rules)). Anything it finds wins, and derived evidence never makes a search ambiguous.
2. If it finds nothing, `T` is known, and a `Derivable S` is in scope, the compiler describes `T` and calls it.
3. **Each part goes through the whole search again.** So a hand-written `Eq Name` is used inside `(Name, Int)` and `List Name`.
4. **A type that contains itself is fine.** If the search meets `S T` again while deriving it, that part refers to the evidence being built.
5. **A type variable is asked from the caller.** `Eq (List 'A)` needs an `Eq 'A`, which is declared or forwarded as usual. Nothing else in a derivation is forwarded: a function-typed field is an error here, not a parameter of every caller.

## Shapes

A type can be derived if it is built from these. Each one either has an order that somebody wrote, or it doesn't:

| | The order was written | There is no order |
|---|---|---|
| **All of its parts** | `product`: constructors, tuples, atoms, `()` | `fields`: modules |
| **One of its cases** | `variants`: constructors of one `::=` | `union`: any other union |

```text
Derivable (S: Type -> Type) :: Pure {
    product?: Product S 'T -> S 'T
    fields?: Fields S 'T -> S 'T
    variants?: Cases S 'T -> S 'T           // without it, `union` is used
    union?: Cases S 'T -> S 'T
}

Product (S: Type -> Type) T :: { name: String | None; parts: List (Part S T) }
Fields (S: Type -> Type) T :: { parts: List (Part S T) }
Cases (S: Type -> Type) T :: { cases: List (Case S T) }

Part (S: Type -> Type) T :: {
    Value: Type                             // hidden, but `get` and `has` agree on it
    name: String
    get: T -> Value
    has: () -> S Value                      // a function, so that a type can contain itself
}
Case (S: Type -> Type) T :: { Value: Type; take: T -> Option Value; has: () -> S Value }
```

Numbers and strings aren't shapes: their evidence is written in the prelude. So is that of `List`, as loops, because a derived `eq` would use stack for every element.

**Whoever writes a signature writes its derivation, as ordinary code:**

```text
@implicit
derive_eq: Derivable Eq = {
    product s = { eq a b := same_parts s.parts a b }
    fields s = { eq a b := same_parts s.parts a b }
    union s = { eq a b := same_case s.cases a b }
}

same_parts (parts: List (Part Eq 'T)) (a: 'T) (b: 'T) -> Bool = case parts of
    | [] => True
    | [p, ..rest] => (p.has ()).eq (p.get a) (p.get b) and same_parts rest a b
```

**What it leaves out can't be derived,** which replaces the special cases:

| Signature | `product` | `fields` | `variants` | `union` |
|---|---|---|---|---|
| `Eq`, `Hash` | yes | yes | as `union` | yes |
| `Ord` | yes | **no** | yes | **no** |
| `Showable`, `Inspect`, `Quotable` | yes | yes | as `union` | yes |
| `Error` | **no** | **no** | as `union` | yes |

## What changes for each signature

### `Ord` needs an order that somebody wrote

`docs/03` derives `Ord` for modules. But field order isn't part of a module's type, so the only choice left is the alphabet:

```text
Date :: { year: Int; month: Int; day: Int }
{ year = 2025; month = 1; day = 9 } < { year = 2024; month = 1; day = 10 }   // True: `day` comes first
```

That is wrong without a warning. So modules, and unions from several places, have no derived `Ord`. Write it, or compare a tuple:

```text
implicit Ord Date = std.ord.by (\(d: Date) => (d.year, d.month, d.day))
```

- **Constructors of one `::=` are ordered as written:** `Priority ::= Low | Mid Int | Urgent` gives `Low < Mid 1`. `docs/03` doesn't say this today.
- **Atoms have none either.** By name, `$high < $low` is `True`. `docs/03` allows that today.

### `Showable` is derived

`docs/03` doesn't say. Without it, `println point` needs an implementation for every type, and types without a name (`Int | $auto`) are awkward to write one for. `main`, `@expect` and the REPL need a default anyway. This is that default, and it looks like source code: `Some (Mid (-1))`, `{ host = "db"; port = 80 }`.

Strings are the catch. `show "db"` is `db`, but inside a value it should have quotes. So `Showable` gets one optional field, which only numbers, strings and constructors need:

```text
Place :: $item | $argument                  // between commas, or after a constructor
Showable T :: Pure { show: T -> String; inside?: (T, Place) -> String }
```

`Inspect` stays: it returns HTML for tools, while `Showable` returns text.

### `Error` stays for unions only

`docs/04` keeps its meaning: `ReadError | $timeout` is derived from the two messages. A single constructor is not, because an error message should be written by a person. `main` then falls back to `Showable`.

### `Hash` and `Ord` agree with `Eq`

If `Eq Name` is hand-written, a derived `Hash Name` could give equal names different hashes, and a map would lose entries. So when a signature includes another derivable one (`Hash T :: Eq T & …`), and that one is hand-written for `T`, derivation refuses.

## Sealed types

An abstract type has no shape outside its module, so nothing is derived for it. Its signature exports what it wants to share, and `summon` fills it in:

```text
Clock :: { Time: Type; @implicit eq_time: Eq Time; at: (Int, Int) -> Time }

clock :> Clock = {
    Time :: Int
    eq_time = summon                        // whatever the search finds here
    at hours minutes = hours * 60 + minutes
}
```

`summon` is an ordinary definition: `summon .{S: 'S} -> 'S = S`.

## When it can't

One code, `$cannotDerive`, which names the path to the part that fails:

```text
error[$cannotDerive]: `Handler` has no `Eq`
  |     a == b
  |       ^^ needs an `Eq Handler`
  = note: its field `run` is a `() -> ()`, and functions can't be compared
```

| Reason | Example |
|---|---|
| A part has no evidence | A function, a `Cell`, an `Any` |
| The signature leaves the shape out | `Ord` of a module |
| The type is sealed | `show clock_time` |
| Cases overlap, or can't be told apart at run time | `{ a: Int } \| { a: Int; b: Int }` |
| It would disagree with a hand-written one | `Hash Name` next to `Eq Name` |
| The type never ends | `Nest T ::= Nest (Nest (List T))` |

## Two dangers

**A forgotten `use` is silent.** If `names.milo` has an `Eq Name`, and a file imports `Name` without activating it, `==` would quietly use the derived one. Lexical scope is the point of implicits, so the search shouldn't change. But the compiler knows where `Name` was declared, so it can warn (`derived_instead`): "`names` has an `Eq Name` that isn't active here". A type that must never be compared by its parts should be sealed.

**Unions hide mistakes.** `port == "80"` has the type `Int | String` on both sides, which now has a derived `Eq`, so it would compile and always be `False`. When the types of the two sides have nothing in common, that should be an error (`$neverEqual`). The checker can already tell, because `is` does the same test.

## In the compiler

- **When:** in M5, right after the search. Steps 1–5 are the last case of the same function.
- **Speed:** the prelude's own signatures need a fast path. On the VM, a million comparisons of a `Server` take 1.8 s through descriptions and 0.2 s with the built-in `==`. When every part is derived or primitive, the compiler can emit the direct comparison, which gives the same answer.
- **`==` changes in one way:** it compares the fields that the type shows. Today it also sees hidden ones.
- **Already fixed while testing this:** generic packed modules lost their hidden type, and matching on a tuple guessed the types of parts that were known.

## What this doesn't do

- **Build values.** A decoder (`FromJson`) has to make a `T` from its parts, and the type of a function that does so depends on each part. That stays with [`experiments/comptime`](../comptime/README.md), which generates code instead.
- **Replace comptime derivation.** `std.derive.showable Person` there also works for shapes that a program computes. The two can share `Derivable`.

## Alternatives

| | Why not |
|---|---|
| **A closed list in the compiler** | The same work in the search, and five sets of rules to specify. Libraries would wait for macros. |
| **Macros** (`experiments/comptime`) | Much larger, and far away. `==` can't wait for it. |
| **Writing `derive Eq` for each type** | Structural types often have no name to write it for. |

## What changes in `docs/` if accepted

- **§3:** a new section, "Derivation", with the rule, the shapes and `Derivable`. The first bullet of "Equality, Ordering, and Hashing" becomes a link to it, without `Ord` for modules and atoms. `Showable` gets `inside?`. `summon`. "Recursive derivation" in the resolution rules is renamed to "Recursive search".
- **§4:** "Errors From Several Sources" links to it. `main`'s fallback is the value's `Showable`.
- **§5:** `Inspect` links to it.
- **Diagnostics:** `$cannotDerive`, `$neverEqual`, and the lint `derived_instead`.
- **`std/`:** `inspect.milo` gets its `Derivable Inspect`; `experiments/comptime` mentions `Quotable`.

## Files

| File | What |
|---|---|
| [`examples/by_hand.milo`](./examples/by_hand.milo) | The design on today's compiler: `Eq`, `Ord`, `Showable`, `Error` and a library's `Json`, over a module, a tuple, a recursive tree, an ordered `::=` and a union. Run it with `milo test`. |
| [`examples/derivation.milo`](./examples/derivation.milo) | How programs look with it. It parses; it needs M5 to run. |

## Decisions

- **`Derivable` stays inside `std`** until `Json` and `Inspect` have used it, because it is hard to change later.
- **Atoms lose `<`,** for the same reason as modules. A `SortedSet` of atoms needs an `Ord`.
- **`derived_instead` is a warning,** on by default.
- **`$neverEqual` is part of this,** since it is only needed because unions get a derived `Eq`.
