# Experiment: bounded runtime type tests

**Status:** proposal (December 2026). Nothing in `docs/` changes until it is accepted. It decides how the M3 type checker compiles typed binders, plain type patterns and `is`.

Syntax is Core v0's.

## Summary

- **A runtime type test costs at most the size of its pattern, never the size of the value.** `(xs: List Int)` must not scan a million-element list.
- **The static type does the deep work.** A test only has to tell apart the members of the scrutinee's static type. If `x: List Int | String`, then `x is List Int` checks "list or string?", which is one tag, and the elements are already known to be `Int`.
- **When the static type can't do it, the test is rejected.** `x: List (Int | String)` tested against `List Int` would need a scan. The compiler reports `$deepTypeTest` and points to `all` or `filter_map`, which make the scan visible.
- **`List Any` is the "is it a list?" test.** Every list is a `List Any`, so the test checks only the head. No new syntax is needed.

## The problem

`docs/04` (Runtime Type Tests) says:

> Testing `List Int` checks every element.

That hides an O(n) loop inside a pattern that reads like a constant-time check. It does the same for any recursive type: `(t: Tree String)` walks a whole tree. Patterns are the last place a reader looks for a loop.

The compiler today goes the other way, and is unsound. It ignores type arguments entirely:

```text
label x := case x of
    | (xs: List Int) => "ints"
    | _ => "other"

label ["a", "b"]                  // "ints" today
Some "a" is Option Int            // True today
```

The M3 checker has to pick one of the two behaviours. This proposal is a third one, which is both sound and cheap.

## The rule

A runtime test of target type `T` on a scrutinee of static type `S`:

1. **Split `S` into its members** (the parts of its union, after expanding aliases such as `Nullable` and `Fallible`).
2. **Classify each member against `T`:**
   - *covered*: every value of the member is in `T` (`member <: T`);
   - *disjoint*: no value is (`member & T = Void`);
   - *partial*: some are, some aren't.
3. **Covered and disjoint members are decided by their tag.** That is one check per member: constructor, primitive type, atom, tuple arity, or list versus non-list.
4. **A partial member needs a check of what `T` spells out:** a literal, a constructor payload, a tuple element, a module field. That check is bounded by the size of `T`, so it is allowed. It is rejected only when it would **unfold a recursive type**, that is, check the type argument of `List`, `Tree`, or any type that contains itself.

So a test is accepted when its cost is bounded by the pattern. The static type is what makes most tests bounded.

### Examples

| Static type of `x` | Test | Verdict | What runs |
|---|---|---|---|
| `List Int \| String` | `x is List Int` | ok | list or not (one tag) |
| `Any` | `x is List Any` | ok | list or not |
| `Any` | `x is List Int` | **`$deepTypeTest`** | (would scan every element) |
| `List (Int \| String)` | `x is List Int` | **`$deepTypeTest`** | (would scan every element) |
| `Option (Int \| String)` | `x is Option Int` | ok | `None`, or `Some` with an `Int` tag on the payload |
| `Any` | `x is Option Int` | ok | same: `Option` is not recursive |
| `Any` | `x is Option (List Int)` | **`$deepTypeTest`** | (the payload is a recursive type) |
| `Int * Any` | `x is Int * String` | ok | the second element's tag |
| `Any` | `x is { port: Int }` | ok | a module with a `port` field holding an `Int` |
| `Number` | `x is Int` | ok | the `Int` tag |
| `Nullable Int` | `x is Int` | ok | not `None` |
| `List Int` | `x is List Int` | `$irrefutablePattern` | (already an error in `docs/04`) |

Patterns that spell out structure stay what they are today. `[(a: Int), (b: Int)]` checks a two-element list and its two elements. Its cost is the pattern's size, so the rule accepts it. Only *types* applied to recursive types can hide a loop.

### The diagnostic

```text
error[$deepTypeTest]: testing `List Int` would check every element at run time
  --> report.milo:4:7
  |
2 | summarize (values: List (Int | String)) := case values of
  |            ------ `values` is a `List (Int | String)`
4 |     | (xs: List Int) => total xs
  |       ^^^^^^^^^^^^^^ the elements could be `Int` or `String`
  |
  = help: test the elements where the loop is visible:
          `all values (\v => v is Int)`, or keep the `Int`s with
          `filter_map values (\ | (v: Int) => Some v | _ => None)`
  = note: a runtime type test checks only what its pattern spells out; checking a
          type argument of a recursive type (`List`, `Tree`, …) needs a loop
```

`all` answers the question but doesn't narrow `values`, because narrowing a list's element type through a predicate is occurrence typing, which the merge review put on the backlog. `filter_map` narrows by building a new list. Both are honest about the cost. (`docs/04` already uses `any` and `filter_map`; `all` is its obvious partner, and the std drafts define none of the three yet.)

## Why this rule

- **Cost is visible.** Matches and `is` are constant-time relative to the data. Loops live in `all`, `filter_map`, `for` and recursion, where readers look for them.
- **It's sound.** Unlike today's compiler, a test never says yes to a value outside its type.
- **The common case is free.** Most tests discriminate a union the program declared itself (`Fallible`, `Nullable`, `Int | String`, `List Int | Error`). Those need one tag check, whatever the type arguments are.
- **No new syntax.** `List Any` already means "any list". The rule is a check the type checker runs, not a new form.
- **Backends stay simple.** The VM, Cranelift and Wasm each emit a tag switch, and never a generated validation loop per type.
- **It matches the language's other choices.** The narrowing guidance already sends lists through `filter_map`. This proposal only stops patterns from offering a hidden alternative.

**The cost:** some tests that read naturally are rejected, such as `x is List Int` on an `Any` from JSON. That is deliberate. Validating untrusted data is a loop, and a decoder or `all` says so.

## What changes in `docs/` if accepted

- **`docs/04`, Runtime Type Tests:** replace "Testing `List Int` checks every element." with the rule. Roughly: "A test checks only what its pattern spells out, using the static type for the rest. If it would have to check a type argument of a recursive type (`List Int` on a `List (Int | String)` or on `Any`), the compiler reports `$deepTypeTest`; use `all` or `filter_map`. `List Any` tests for any list."
- **`docs/04`, `is` static checks:** add `$deepTypeTest` next to `$irrefutablePattern` and `$unreachableBranch`.
- **`docs/06`:** nothing; there is no new syntax.

## Implementation (M3)

- **The checker decides.** For each test it classifies the scrutinee's members, rejects tests that unfold a recursive type, and lowers the rest to a tag test that is exact *given the static type*.
- **`IrTypeTag` stays shallow.** It gains payload and element tags only where the rule allows them (`Option Int` from `Any` becomes `None | Some (Int tag)`).
- **The VM's list tag becomes O(1).** Today it walks the list to check that it ends in `Nil` (`as_proper_list`). With static types every list is proper, so checking `Cons`/`Nil` is enough.
- **Until M3 lands,** the compiler keeps today's unsound behaviour. Adding an interim rule without static types would reject valid tests, such as `List Int` on a `List Int | String`.

## Files

| File | What |
|---|---|
| `README.md` | This proposal |
| `examples/type_tests.milo` | Accepted and rejected tests, as `@expect` and `@expect_error` bindings |

## Open questions

1. **User-defined recursive types.** The rule finds recursion through the type definitions (`Tree T ::= Leaf | Node (Tree T) T (Tree T)`). Mutually recursive types count too. I see no case for an opt-out.
2. **Module types with recursive field types** (`{ children: List Node }`). The rule treats them like any other partial member: checking that the field is a list is fine, and checking its element type is rejected. I recommend that.
3. **Should `$deepTypeTest` be an error or a `$deny` lint?** I recommend a plain error. A lint would invite `@lints.deep_type_test = $allow` and bring back the hidden loop.
