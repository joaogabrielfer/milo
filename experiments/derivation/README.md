# Derivation

**Status:** the design is decided (2026-12-24): derivation is **explicit**. `docs/` hasn't changed yet: its diff ([`docs.diff`](./docs.diff), applied with `git apply`) needs approval. After that it is built in M5. An earlier version derived whenever a search found nothing; git history has it.

## Summary

- **`deriving Eq, Ord` after a type** is short for `implicit Eq T = derive`. Nothing is derived without asking.
- **`derive` is a built-in value of the prelude,** not a keyword. When typed macros exist ([`experiments/comptime`](../comptime/README.md)), it becomes one, and programs don't change.
- **The compiler knows four signatures** at first: `Eq`, `Ord`, `Hash` and `Showable`. [Opening it](#later-deriving-any-signature) to libraries comes later.
- **Tuples, atoms and unions don't ask,** because they have no declaration to put `deriving` on.
- **`Ord` and `Hash` stop including `Eq`.**

The rules are in [`docs.diff`](./docs.diff). This page has the reasons.

## Why explicit

- **A forgotten `use` is an error.** Deriving in silence would compare a `Name` by its parts when its module has another `Eq`. That needed a lint (`derived_instead`), which is gone.
- **`Ord` works for modules.** Field order isn't part of a module's type, but `deriving` is written next to the fields, so there is an order that somebody wrote.
- **The cost:** `==` and `println` on your own types need a `deriving`. `@expect` doesn't, because it compares values directly. The same goes for the message of `main`'s `Err e`.

## Why `Hash` has a member `equality`

`Hash T :: Eq T & …` says that a hash belongs to an equality. But then a `Hash Name` also fits `Eq Name`, so a type with both an `Eq` and a `Hash` is always `$ambiguousImplicit`. Leaving `Eq` out loses the law: a map could get an `Eq` that ignores case, and a `Hash` that doesn't.

As a member, the `Eq` is still there, and a `Hash` no longer fits where an `Eq` is needed. `Ord` needs neither, since `compare` says when two values are equal.

## Why a derived instance needs exactly its fields

Implicits match by structure, and a `Point3` is a `Point` with one more field. So `Eq Point` fits `Point3` too. With today's compiler:

- **Only `Point` has an `Eq`:** two `Point3` that differ in `z` are equal.
- **Both have one:** every `==` on a `Point3` is ambiguous.

With hand-written instances this is rare. With `deriving` on most types, it would be common. A derived instance is made from a list of fields, so it only fits modules with that list.

## Later: deriving any signature

The compiler would describe a type as ordinary packed modules, and the author of a signature would write, once, what to do with a description. It runs on today's compiler with everything passed by hand ([`by_hand.milo`](./examples/by_hand.milo), 7 checks).

A type is described by its shape:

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

- **What the author leaves out can't be derived.**
- **Why it isn't first:** on the VM, a million comparisons of a `Server` take 1.8 s through descriptions and 0.2 s with the built-in `==`. It is also hard to change once libraries use it.
- **It can't build values.** A decoder (`FromJson`) has to make a `T` from its parts. That stays with `experiments/comptime`, which generates code.

## Files

| File | What |
|---|---|
| [`docs.diff`](./docs.diff) | What changes in `docs/` |
| [`examples/derivation.milo`](./examples/derivation.milo) | How programs look with it. `deriving` doesn't parse yet. |
| [`examples/by_hand.milo`](./examples/by_hand.milo) | Descriptions of types, and what is written with them, on today's compiler. Run it with `milo test`. |
