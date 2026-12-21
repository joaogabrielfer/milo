# milo-types: design

The M3 type checker. It infers and checks the types of a parsed file and reports type errors. A `TypeTable` gives the inferred type of each binding.

## Where it runs

```text
parse → milo-hir (names, lowering to Core IR) → milo-types (AST) → milo-vm
```

- **It checks the AST, not the Core IR.** The IR has no types: constructors keep only their arity, annotations and aliases are dropped, locals are slots, and `?`, pipes and holes are already desugared. The AST keeps all of that, and diagnostics can point at what the user wrote.
- **It runs only after lowering succeeds.** `milo-hir` already reports unbound names and arity errors, so the checker can assume every name resolves. Its own scope tracking is just enough to find types.
- **Later,** lowering will read the `TypeTable` (for example, to compile type tests exactly; see [Runtime type tests](#runtime-type-tests-slice-33)). Then the order becomes parse → check → lower.

## The algorithm: algebraic subtyping

Milo's type system is the one that MLstruct (Parreaux & Chau, OOPSLA 2022) infers: structural records with width subtyping, nominal tags (constructors), unions, intersections, and negation (`A \ B` is `A & ¬B`), with principal inference and no annotations. The checker follows its simpler core, **Simple-sub** (Parreaux, ICFP 2020), and adds MLstruct's Boolean-algebra normal forms in slice 3.2.

- **Type variables carry bounds.** A variable has a list of lower bounds (what flows in) and upper bounds (what it flows into). `constrain(a, b)` records `a <: b` and propagates through bounds.
- **Let-polymorphism by levels.** Each `:=` binding is inferred one level deeper and generalized. Instantiation copies the variables above the binding's level.
- **Recursive and mutually recursive functions need no annotations.** Top-level bindings are grouped into strongly connected components and inferred together, as the docs' unannotated `is_even`/`is_odd` require.
- **Checked definitions use rigid variables.** In `id: 'A -> 'A` then `id x = x + 1`, `'A` is a skolem that only subtypes itself, so the body is rejected.
- **Provenance.** Every type node carries the span that introduced it, so a mismatch can say both "found here" and "expected because of this".

## Types

| Milo | Checker |
|---|---|
| `Int`, `Float`, `String`, `Atom`, `()`, `Range` | primitives; `Int <: Number`, `Float <: Number` |
| `$foo` | singleton atom, `<: Atom` |
| `Any`, `Void` | top and bottom |
| `(A, B) -> R` | n-ary function; arity must match exactly (no currying) |
| `A * B` | flat tuple |
| `Some Int`, `Circle Float` | constructor type, covariant in its payload |
| `Option Int`, `Shape`, `Bool`, `List T` | a `::=` sum: the union of its constructors, by name |
| `Nullable T :: T \| None` | alias, expanded where it's used |
| `A \| B`, `A & B` | union, intersection |

Sums are nominal *shortcuts*, not separate types: `Option Int` and `Some Int | None` are the same set, and the solver expands a sum to its constructors when it meets a constructor or a union.

## Operators before implicits

The docs type `add x y := x + y` as `.{S: Add 'A 'B} -> ('A, 'B) -> S.R`. That needs implicits (M5). Until then:

- **Arithmetic** (`+ - * / %`, unary `-`) puts both operands and the result in one *numeric variable*, bounded by `Number`.
- **Comparison** (`< <= > >=`) puts both operands in one *ordered variable*, bounded by `Int | Float | String`. The result is `Bool`.
- **`<>`** puts both operands and the result in one variable bounded by `String | List Any`.
- **`==` / `!=`** take any two values.
- **After solving,** each such variable (including the copies made at each call of a generic function) must have one kind of value flowing in. `1 + 2.0` is `$mixedOperands`, the same mistake the VM would hit at run time.

M5 replaces these variables with real `Add`, `Ord` and `Concat` implicits, and keeps the same results on concrete types.

## Unknown, for staged delivery

Constructs that the current slice doesn't type get the unknown type `?`. It is compatible with everything in both directions, so an unfinished checker never rejects a valid program. Each slice shrinks what is unknown.

| Slice | Adds | Still `?` after it |
|---|---|---|
| **3.1** | literals, functions, application and arity, lambdas, blocks, `if`, tuples, lists, constructors and sums, aliases, annotations, declarations, pipes, holes, composition, operators, patterns that bind | `with`, `?`/`?!`/`!!`/`??` results, `for` elements, narrowing in `else`, modules, fields, implicits |
| **3.2** | Boolean-algebra normal forms, `\`, narrowing (`case`, `with`, `is`, `else`), error operators | modules, fields, implicits |
| **3.3** | exhaustiveness and reachability, `$deepTypeTest` | modules, fields, implicits |
| **3.4** | `NonError`, `Try`, loose-statement propagation, `unused_value` | modules, fields, implicits |
| **3.5** | the `TypeTable` for the LSP and `std.milo`, `@expect_type` | modules (M4), implicits (M5) |

## Runtime type tests (slice 3.3)

`docs/04` (Runtime Type Tests) has the rule: a test's cost is bounded by its pattern. To test target `T` on a scrutinee of static type `S`:

1. **Split `S` into its members** (the parts of its union, after expanding aliases and sums).
2. **Classify each member against `T`:** *covered* (`member <: T`), *disjoint* (`member & T = Void`), or *partial*.
3. **Covered and disjoint members** are told apart by one tag: constructor, primitive, atom, tuple arity, list or not.
4. **A partial member** needs a check of what `T` spells out. It is allowed unless it unfolds a recursive type, which is `$deepTypeTest`. Recursion is found through the type definitions, mutual recursion included, and a module field's type follows the same rule.

`$deepTypeTest` is a plain error, not a lint: `$allow` would bring back the hidden loop.

Lowering then changes in two places:
- **`IrTypeTag` stays shallow.** It gains payload and element tags only where step 4 allows them (`Option Int` from `Any` is `None | Some (Int tag)`).
- **The VM's list tag becomes O(1).** Today it walks the list to check that it ends in `Nil` (`as_proper_list`). With static types every list is proper.

**Until then the VM ignores type arguments in tests,** so `["a"]` matches `(xs: List Int)`. That is unsound and is fixed by this slice.

## Diagnostics

| Code | When |
|---|---|
| `$typeMismatch` | `a <: b` fails. It reports the outer expected and found types, plus the innermost conflict when they differ. |
| `$arityMismatch` | A function is called with the wrong number of arguments. |
| `$notAFunction` | A non-function value is called. |
| `$mixedOperands` | An operator variable receives both `Int` and `Float` (or `String` and a list). |
