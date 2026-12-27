# milo-types: design

The type checker. It infers and checks the types of a parsed file and reports type errors. A `TypeTable` gives the type of every expression and name.

## Where it runs

```text
parse → milo-hir (names) → milo-types (AST) → milo-hir (lowering to Core IR) → milo-vm
```

- **It checks the AST, not the Core IR.** The IR has no types: constructors keep only their arity, annotations and aliases are dropped, locals are slots, and `?`, pipes and holes are already desugared. The AST keeps all of that, and diagnostics can point at what the user wrote.
- **It runs only after names resolve.** The first run of `milo-hir` (`lower_file`) reports unbound names and arity errors, so the checker can assume every name resolves. Its own scope tracking is just enough to find types.
- **Lowering reads what the checker found.** What `?` and a loose statement do depends on their types, so `lower_checked` runs after the checker and takes its `Facts`, keyed by span. The program from the first run is thrown away. Later it can also skip the parts of a type test that the static type already settles (see [Runtime type tests](#runtime-type-tests-slice-33)).

## The algorithm: algebraic subtyping

Milo's type system is the one that MLstruct (Parreaux & Chau, OOPSLA 2022) infers: structural records with width subtyping, nominal tags (constructors), unions, intersections, and negation (`A \ B` is `A & ¬B`), with principal inference and no annotations. The checker follows its simpler core, **Simple-sub** (Parreaux, ICFP 2020), and adds differences as *filters* instead of MLstruct's full Boolean-algebra normal forms (see [Differences and narrowing](#differences-and-narrowing-slice-32)).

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
| `Nullable T :: T \| None` | alias, expanded where it's used, unless it [contains itself](#recursive-types) |
| `{ x: Int; port?: Int }` | a [module type](#modules-slice-41) |
| `A \| B`, `A & B` | union, intersection |
| `A \ B` | a filter: computed on known types, symbolic on variables |

Sums are nominal *shortcuts*, not separate types: `Option Int` and `Some Int | None` are the same set, and the solver expands a sum to its constructors when it meets a constructor or a union.

## Operators before implicits

The docs type `add x y := x + y` as `.{S: Add 'A 'B} -> ('A, 'B) -> S.R`. That is what a program gets when it names one of the signatures (see [Operators](#operators)). A program that doesn't has only built-in types to combine, and is checked without modules:

- **Arithmetic** (`+ - * / %`, unary `-`) puts both operands and the result in one *numeric variable*, bounded by `Number`.
- **Comparison** (`< <= > >=`) puts both operands in one *ordered variable*, bounded by `Int | Float | String`. The result is `Bool`.
- **`<>`** puts both operands and the result in one variable bounded by `String | List Any`.
- **`==` / `!=`** take any two values.
- **After solving,** each such variable (including the copies made at each call of a generic function) must have one kind of value flowing in. `1 + 2.0` is `$mixedOperands`, the same mistake the VM would hit at run time.

Both ways give the same results on concrete types.

## Unknown, for staged delivery

Constructs that the current slice doesn't type get the unknown type `?`. It is compatible with everything in both directions, so an unfinished checker never rejects a valid program. Each slice shrinks what is unknown.

| Slice | Adds | Still `?` after it |
|---|---|---|
| **3.1** | literals, functions, application and arity, lambdas, blocks, `if`, tuples, lists, constructors and sums, aliases, annotations, declarations, pipes, holes, composition, operators, patterns that bind | `with`, `?`/`?!`/`!!`/`??` results, `for` elements, narrowing in `else`, modules, fields, implicits |
| **3.2** | differences (`\`), narrowing (`case`, `with`, `is`, `else`), error operators, `for` elements | modules, fields, implicits |
| **3.3** | exhaustiveness and reachability, `$deepTypeTest` | modules, fields, implicits |
| **3.4** | `NonError`, `Try`, loose-statement propagation, `unused_value` | modules, fields, implicits |
| **3.5** | the `TypeTable` for the LSP and `std.milo`, `@expect_type` | modules (M4), implicits (M5) |
| **4.1** | module literals, fields, spreads, signatures, exactness, `=` and `:=`, recursive types | type members, module patterns, names from other files, implicits (M5) |
| **4.2** | module patterns, defaults, options left out of a call, patterns as definitions | type members, names from other files, implicits (M5) |
| **4.3** | types and constructors in modules, type members, `:>`, packed modules, types that take types | names from other files, implicits (M5) |
| **4.4** | programs of several files: `import`, `use`, `module` | implicits (M5) |

## Differences and narrowing (slice 3.2)

Every construct that tests a value asks the same two questions: which values pass, and which are left. `narrow.rs` answers both with one mechanism.

**Filters.** A *pattern set* is a type with no variables. It can be a complement (`Any \ Int`). `Filter(T, P)` is `T & P` (keep) or `T \ P` (drop).
- On a known type it is computed at once: `Option Int \ None` is `Some Int`.
- On a variable, a skolem or `Any` it stays symbolic, and is computed when a type flows into the variable. That is how `zero x := x with None => 0` gets `'A -> ('A \ None) | Int`.
- Its dual is an upper bound, `When(R, P)`: "what is left of you after the filter must be an `R`". So `Filter(x, P) <: R` and `x <: When(R, P)` are one constraint, and nothing has to be decided early.
- Nodes are interned and filters memoized. The solver's cache works on node identity, so this is what makes recursive functions terminate.

This is less than MLstruct's negation, which allows `¬A` anywhere. Milo only subtracts what a pattern can test, and patterns have no variables, so the solver never has to solve for a negated variable.

**Two approximations of a pattern.** A pattern can match more or less than any type says (`5`, `n if n > 0`):
- **From above** (what it *could* match) types the branch: `5` gives `Int`.
- **From below** (what it *always* matches) is taken away from the later branches: `5` and guarded patterns take nothing.

**Where filters come from:**

| Construct | Matched branch | Rest |
|---|---|---|
| `case` | scrutinee without earlier branches, kept to the pattern | must be empty (`$nonExhaustiveMatch`) |
| `with` | the same | joins the result |
| `if x is T` | `x & T` in `then` | `x \ T` in `else`; `not` swaps them; an `and` narrows nothing in `else` |
| `x ?` | the success part of `x` (see [Failures](#failures-slice-34)) | the failures join the enclosing block, or the function's result |
| `x ?!`, `x ?? d`, `x !!` | the same | the function's result; `d`; a panic |

**Decisions to keep in mind:**
- **`'T | Err 'E` routes by constructor.** When a union has a variable next to a constructor, a value of that constructor goes to the constructor member only, so `map_err` is `('A | Err 'B, 'B -> 'C) -> 'A | Err 'C`. A written `Fallible` makes this explicit: its success part can't be an `Err`.

## Walking the bounds

Constraining takes little time. What can take forever is reading a type back, since a few hundred variables have more paths between them than anyone can follow. Two rules keep it proportional to the number of variables:

- **Look into each variable once.** `Solver::flat_members` (for display) and `Closing` (for matches) remember what they have been through. Through a filter, a variable counts as seen if it was seen through some of the same filters. `Closing` also keeps the answers that don't depend on where it came from.
- **Write a type out only if someone reads it.** `CheckResult::bindings` does it on demand, so `check` and `run` don't pay for it.

`a_loop_through_many_helpers_is_checked_quickly` is the program that made this necessary.

## Compact types

`compact.rs`. Inference leaves a function with a graph of variables: one for each step of its body, and those of everything it calls. Each use copies that graph. So a type grew with all the code below it, and a chain of functions that each use the last one twice took exponential time. A file of 8,000 lines took 55 s, and takes 60 ms now.

**A definition keeps two types.** `Scheme::Poly` has the inferred one (`ty`), which displays, hovers and the definition's own checks use, and a smaller one (`compact`), which each use copies. The second says the same about everything that a use can see:

- **A place is a variable seen from one side.** Where a value goes in, only upper bounds matter, and where it comes out, only lower bounds. Each place becomes one variable with those bounds, written out through the variables in between. Places that say the same thing are one.
- **A variable that is on both sides links an input to an output,** and stays. Two that always come together are one (co-occurrence, as in [Fewer names](#fewer-names-slice-35)).
- **Operators stay where inputs can reach them,** with one bound for each kind of value that they already hold. That is all that `$mixedOperands` looks at. An operator that another one covers (the same inputs and more) goes.
- **An operand from an outer function** (`n` in `f n := (g := 2.0 * n; …)`) reaches a copy of the operator at its own level. The copy remembers which operator it is `inside`, since the other operands are only there. Each use of a generic local definition gives its outer operands such a copy (`tell_operand`): `f n := (g x := x * n; g 2.0)`.
- **A filter that nothing gets through goes.** After `y := x ?` there is no `Err` in `y`, so the `Err`s of `y` aren't part of the result. Without this, every `?` would add a variable to the type of the function, and to the types of all its callers.

**Known bounds come first,** before the variables. An argument that doesn't fit then stops at the call, and isn't reported again wherever the result goes.

**What can still grow is a type that really is that large,** with a different type in each part. In `f2 x := (f1 x) with Some y => f1 y`, `f2` takes an option of an option of what `f1` takes, and so on: the number of parts doubles at every step, and no smaller type says the same. A definition whose type has more than `MAX_PLACES` places is `$typeTooLarge` (a module gets `MEMBER_PLACES` more for each member, since a long file is no mistake), and its uses have an unknown type. The largest type in all the Milo code of this repository has 44.

**A node can be in many places.** If each function takes a pair of what the last one takes, the type has 2ⁿ parts but only *n* nodes. So a walk must not go through a node once for each place. A `TyNode` knows whether there is a variable, a skolem, a parameter, an abstract type or a `?` somewhere inside it (`Has`), and walks that look for one of them stop where there is none. The rest go through variables, which they visit once. What is shown of a type ends after `MAX_SHOWN` parts, with a `…`.

`types_stay_small_along_a_chain_of_calls` has the shapes that used to take forever.

## Exhaustiveness and reachability (slice 3.3)

`infer/coverage.rs`. A match is checked by subtracting, with the filters above: start from the scrutinee's type, take each row away, and look at what is left.

- **A row that meets nothing** of what is left is `$unreachableBranch`.
- **Something left at the end** is `$nonExhaustiveMatch`, and the leftover type is the example shown (`Some None`, `(Blue, Green)`).
- **Multi-clause functions** are one match on the tuple of their parameters. Lambda parameters, `for` binders and left-hand sides are matches with one row.

**Pattern sets are exact here.** Narrowing rounds `5` to `Int` or to nothing. Coverage uses `Lit` (an `Int` interval, a `String`, or a `Float`), so `0..=9` and `10..=20` really add up. `coarsen` turns an exact set into what narrowing uses. No binding ever gets a `Lit` type.

**It takes two steps,** because a match can come before anything is known about its scrutinee:

1. **Where the match is written** (`shape_match`), a scrutinee that is a parameter, or that has no known values yet, gets the type its patterns describe. A constructor stands for its whole sum, and a literal for its primitive. If the patterns are complete with a position left open (`Some x` and `_`), it stays open; otherwise it is closed. Types written in patterns are taken as they are.
2. **At the end of each group of mutually recursive bindings** (`check_matches`), before generalizing, the scrutinee's variables are replaced by the values that can reach them: lower bounds for ordinary variables, upper bounds for those that callers fill. A cycle becomes unknown, which is never reported. Then the rows are subtracted.

**Subtracting a product keeps the pieces disjoint:** `(A * B) \ (P * Q)` is `(A \ P) * B | (A & P) * (B \ Q)`. With overlapping pieces, a wide tuple would grow exponentially.

**Limits:**
- Bindings have no literal types, so `f (x: 1)` counts as a pattern that misses the other `Int`s.
- Ranges with constants as bounds (`0..<MAX_SIZE`) cover nothing until constants are evaluated. `std.int.MIN` and `MAX` come with modules (M4).

## Runtime type tests (slice 3.3)

`docs/04` (Runtime Type Tests) has the rule: a test's cost is bounded by its pattern. To test target `T` on a scrutinee of static type `S` (`check_test`, `scans`):

1. **Split `S` into its members** (the parts of its union, after expanding aliases and sums).
2. **Classify each member against `T`:** *covered* (`member <: T`), *disjoint* (`member & T = Void`), or *partial*.
3. **Covered and disjoint members** are told apart by one tag: constructor, primitive, atom, tuple arity, list or not.
4. **A partial member** needs a check of what `T` spells out. It is allowed unless it unfolds a recursive type, which is `$deepTypeTest`, or reaches a function type, which is `$untestableType`. Recursion is found through the type definitions, mutual recursion included. A payload with no type parameter is fixed by its constructor, so it needs no check.

`$deepTypeTest` is a plain error, not a lint: `$allow` would bring back the hidden loop.

A typed binder (`(f: Int -> Int)`) may name a part that can't be tested: the test accepts anything there, and the binder's type is enforced statically.

**At run time,** `milo-hir` turns the type into an `IrTypeTag` without looking at `S`. It checks payloads and tuple elements, and stops at recursive types: `Option Int` is `None | Some Int`, `Tree Int` is `Leaf | Node`, `List Int` is "a list". Stopping there is sound because step 4 has rejected every test where it would matter.

## Failures (slice 3.4)

`infer/failure.rs`. `?`, `?!`, `??` and `!!` split a value into its success and its failures. Which split applies is a `TryRow`, chosen from the shape of the operand's static type. The compiler derives it, as it derives `Eq`. The first row that fits wins:

| Row | The members of the type | Fails | Success |
|---|---|---|---|
| `Result` | all `Ok` or `Err`, with some `Ok` | `Err _` | the payload of `Ok` |
| `Fallible` | some can be an `Err`, or nothing can fail | `Err _` | the rest |
| `Option` | all `Some` or `None` | `None` | the payload of `Some` |
| `Nullable` | some `None` | `None` | the rest |

**One row per place.** The program is compiled once, so a place has one row, whatever flows through it later. A generic operand gets `Fallible`: only `Err` fails.

**The operand's type may not be known yet** (a parameter, or the result of a function still being inferred). Then the place waits:

1. `decide_failures(level)` runs at the end of each local definition and each group of recursive bindings, before generalizing. It picks the row from what has reached the operand so far.
2. `record_failures` runs when everything is solved, and works the row out again. If it changed, that is `$unclearFailure`, since the types were computed with the first one. Then it fills `Facts`.

**Types of the program** (`TryRow::Module`). A type in no row, all of whose parts are known, can have a `Try` (`split_by_module`):
- It is only looked for in a program that names `Try` (`File::names_try`), and where a module in scope may be for one of the parts (`may_split`). Otherwise the operator is useless, as before.
- The module is evidence at the operator, and `milo-hir` calls its `split`. The success is its `Value`, and its `Failure` goes where failures go.
- The requirement is never forwarded: how a type fails is known where the operator is written.
- The prelude has a module for each other row, for functions that ask for a `Try 'M`. They overlap, so `standard_try` picks one by the row of the type. An operator never uses them.

**Parameters that only a declaration types** (`get: (Option 'T, 'T) -> 'T`) have what the declaration says (`said`) as their parts.

**Loose statements.** `foo;` exits the enclosing block with the `Err` members of its static type:
- A generic type never exits, so generic code does the same at every instantiation.
- If the statement is always an error (or `Void`), the rest of the block adds nothing to the block's type.
- A `for` body is a loose statement too: the first error stops the loop, and joins the loop's type.
- What is left after the errors should be `()`. Otherwise it is `$unusedValue`.

**The success part of `Fallible`.** Writing `Fallible T E` requires `T` to exclude `Err`:
- A known type that overlaps is `$errorInSuccess`, reported where the alias is used.
- A flexible variable gets the upper bound `Any \ Err Any`, so each call checks it.
- A rigid variable is recorded in `Solver::non_errors`.

**Display.** Unions put type variables first and failures last (`'A | Int | Err $e`). Next to an `Err`, `'A \ Err Any` prints as `'A`.

**Limits:**
- `println` has the type `… -> () | Err ?`. Its error is unknown until `std` exists, so a block with a loose `println` shows `Err ?`.

## The type table (slice 3.5)

`table.rs`. Editors and `std.milo` need the type of any expression, not only of whole bindings. `TypeTable::at(offset)` gives the type of the smallest place around an offset, and `all()` gives every place.

**Writing is cheap, reading does the work.** While it infers, the checker only notes `(span, type)`. A type is rendered when somebody asks, after everything is solved. So a normal build pays almost nothing, and a hover renders one type.

**The type of an expression inside a function is not the type of a binding.** Rendered on its own, `f x` in `map` would be a bare variable, or a pile of bounds. Two things fix that:

- **The enclosing signature gives the names.** Each top-level binding is an `Owner`, and each local function a `Local`. The variables that their signatures name keep those names inside: in `map : (List 'A, 'A -> 'B) -> List 'B`, `f x` is `'B`. Outer functions name first, so a name means one thing at every depth.
- **The other variables are replaced by what is known about them** (`View`). For a value made inside the function, that is what flowed into it (lower bounds). For a value from a caller, nothing did, so it is what the function needs from it (upper bounds). `Owner::inputs` tells the two apart.

A parameter shows what it accepts (`x : 'A & Number`), like in the signature.

**One place, several notes.** Pipes and holes are checked as the call they stand for, so two notes can share a span. The later one wins: it is the outer expression, which is the one the user wrote.

**Limits:**
- An instantiated generic function shows its own type at the call (`map : (List 'A, …)`), not the types of this call.
- The variables of a declared local function are renamed where it is used (`same : 'B -> 'B`), so that they can't be confused with the ones around it.
- `for n in ns` over an unannotated parameter gives `n : ?`: the element's type depends on the source, and three kinds of source fit.

## Fewer names (slice 3.5)

`simplify.rs`. Inference makes more variables than a signature needs: `fold`'s accumulator, the result of its callback, and its own result are three variables that always travel together. **Two variables that occur in exactly the same places on one side get one name** (co-occurrence, Simple-sub §4.3). So `fold` is `(List 'A, 'B, ('B, 'A) -> 'B) -> 'B`.

This only affects display. The solver keeps its variables, and the round-trip test below makes sure that the shorter type means the same.

## Expected types (slice 3.5)

`infer/expect.rs`. `@expect_type = T` is compared after its group is solved, by `milo test` only. The attribute never constrains the binding.

Two types are the same if they are written alike up to the names of type variables, or if **each accepts the other**. Both directions are instances of the subtype check that calls use:

1. The inferred type, with fresh variables, fits `T` with rigid ones: the binding does all that `T` promises.
2. `T`, with fresh variables, fits the printed type with rigid ones: it promises no less.

If only the first holds, the result is `Narrower` ("fits it but says more"). If the printed type has a `?`, the answer is `Unknown`, and the test fails: a `?` fits everything, so a pass would mean nothing.

**The round trip is the test for everything above.** `printed_types_are_the_types` prints the type of every binding in the tracked programs, writes it back as an `@expect_type`, and runs the test. A type that is displayed wrong, simplified too far, or can't be written in Milo fails there.

## Names in types

A name that doesn't resolve in a type is `$unknownType`, and a wrong number of type arguments is `$arityMismatch`. Before slice 3.5 both silently became `?`, so a typo in an annotation turned checking off. One group still becomes `?` without an error: names of the prelude signature that aren't implemented yet (`PLANNED_TYPES`, such as `Files`).

## Modules (slice 4.1)

`infer/modules.rs`. A module type is `TyKind::Module(Record)`: the fields, and two flags.

- **`exact`:** the module has no other fields. Only a literal's type is exact. `S <: { port?: T }` needs `S` to mention `port` or to be exact. Otherwise a hidden `port` of another type could be read (`$hiddenField`).
- **`declared`:** somebody wrote this type. It decides who may define a member with `=`, and where a missing field is reported.

**Reading `m.x`** adds the upper bound `{ x: 'A }` to `m`, with a fresh `'A`. So `get_x m := m.x` is `{ x: 'A } -> 'A`. An optional field doesn't fit that bound (`$optionalField`).

**A literal is a small file.** Its members are inferred in strongly connected groups, with the same code as local functions. `milo-syntax`'s `free_names` finds who mentions whom, and it respects scopes, so a parameter with a member's name is no dependency. A value's own name means the outer one.

**A literal's members are not generalized in its type.** `{ id x := x }` is `{ id: 'A -> 'A }` with one `'A`. Binding the literal to a name generalizes all of it, and each use of the name copies it.

**A named signature quantifies each member.** In `Functor F :: { map: … }`, `'A` belongs to `map`, not to whoever mentions `Functor`. The member's type is `Forall(ids, T)`, with skolems inside:
- Checking a module against it uses the skolems as they are, so the member must work for every type.
- Reading it replaces them by fresh variables.

In a signature written in place (`f (m: { id: 'A -> 'A })`), the variables belong to the outermost declaration, like all others there. That keeps ordinary inferred types writable.

**Spreads copy what the static type shows.** `{ ..v }` finds what `v` can be (`Solver::sources`), and takes the fields of its type. For several modules, only the ones they all have. The run-time module may have more, so lowering gets the list from `Facts::modules`. An optional field is copied if it is there.

**`=` and `:=` are checked after the literal's type is known,** by whoever knows what it is for: the definition, or the call. That is the only place where the expected type of a literal is looked at. It never changes what is inferred.

**Limits:**
- A private member is dropped from the type, so reading one is reported as a missing field.

## Module patterns (slice 4.2)

`{ port: Int = 80; user?: String; tag }` accepts `{ port?: Int; user?: String; tag: 'A }` (`module_pat_ty`). That record is `declared`, so callers define its fields with `=`.

- **An inferred default gives its type to the field.** `{ n := a + 1 }` is an `Int` if that is all the default can be; a default that is still open (`[]`, a parameter) keeps its variables. `todo` says nothing, so the field gets a fresh variable.
- **`{ x: 'T = 0 }` is checked with `'T` pinned to a skolem,** in a trial that is rolled back. The same default is fine for a variable that it really shares (`(y: 'T) { x: 'T = y }`).
- **A pattern that has to match is a constraint.** For a definition or a parameter made of modules, tuples and binders (`is_structural`), `scrutinee <: accepted` must hold, and the innermost failure is reported at the field in the pattern (`check_structure`). Subtracting sets would only say that something is left.
- **In a match, only written types are tested at run time.** The set of `{ x }` is `{ x: Any }`. So two rules keep untested fields sound:
  - An inferred default checks the scrutinee statically (`has_inferred_default`).
  - When clauses describe a parameter together, `{ x } | { y }` becomes `{ x: A; y?: B } | { y: B; x?: A }` (`share_untested_fields`). Otherwise `{ y = 1; x = "s" }` would fit the second alternative and run the first clause. Alternatives that a field tells apart (`kind: $circle` and `kind: $square`, `told_apart`) don't share theirs.
- **`S <: { x?: Any }` needs neither a mention of `x` nor exactness:** whatever is hidden is an `Any`.
- **`$defaultNeverUsed`** is decided with the other coverage checks: every alternative of the scrutinee has the field, and not as an optional one.

**Unions of modules.** `u.x` needs no rule of its own: `A | B <: { x: 'R }` is one constraint for each of them, so `'R` gets the types of both. What makes it useful is around it:

- **Later branches see less.** A binder gets the types of `rest`, what earlier branches left, once the scrutinee is known (`flow_into_pattern`). So `| { kind: $circle } => … | { side } => side` doesn't ask a circle for its `side`.
- **A declared parameter that can be a module is known before its clauses** (`given_modules`). The clauses aren't asked for a shape of their own.
- **Diagnostics talk about all the modules** (`missing_in_some`), or only about the one that was meant: in `{ kind = $square; radius = 1 }`, `kind` fits one of them, so `side` is missing (`Solver::meant`). This runs only after an error, so it never changes what is accepted.
- **An `Any` from an untested field keeps the place of its pattern.** `untested_names` finds it there, for the help "`{ x }` doesn't test what `x` is".

**Leaving out options.** A call with one argument too few, and at least one, passes `{}` if every module that the last parameter must be has only optional fields (`takes_options`). `Facts::omitted` tells lowering. The key is the call with its callee, since both calls of `f >> g` have the same span. Inside its own definition, a function isn't inferred yet, so `recursive_type` looks at the shape of its last pattern.

**A definition with a pattern** (`pattern_def`) is a group of its own, with several names. It is never recursive: `milo-hir` rejects a value that needs itself.

**At run time,** defaults wait until the rest of the pattern has matched, because they can have effects. Only a range pattern makes them run earlier, if its bounds come after them.

**Limits:**
- The operator of a pattern as a module member isn't checked against the signature around it: `{ x; y } := p` always uses `:=`. The types are.
- A declaration on its own (`a: Int`) can't be followed by a pattern that defines `a`.

## Types in modules (slice 4.3)

**`milo-syntax`'s `lift.rs` runs before anything else** and moves the types and constructors that modules and blocks declare to the top of the file. `geo := { Shape ::= Dot }` gives an item `geo.Shape ::= geo.Dot`, and every `Shape` that means it is renamed. So a name means one type everywhere, and neither the checker nor the VM has scopes of types. The literal keeps a `ModuleMember::Type`, which becomes a member of its type (`Record::types`).

- **Names with a `~` are never shown whole:** `module.T~2` is the second `T` in a literal without a name, and `geo.Key~private` can't be reached by a path. `Names::show` cuts them (see [Several files](#several-files-slice-44)).
- **A constructor in a function is `$localConstructor`:** each call should make a new one, and there is only one after lifting.

**A path has two ways to be resolved.** If the text shows that `geo` is a module literal, lifting does it. Otherwise `type_member` looks at the type of `geo`, and `Facts::paths` tells lowering what it found. Such a type is needed while other types are still being read, so `register_types` leaves what it can't answer yet as a *pending* type, which `settle_pending` fills in. The definitions are ordered by what their types mention as well (`TypeReads`).

## Abstract types (slice 4.3)

`packages.rs` and `infer/packages.rs`. `{ State: Type; state: State }` is `Exists([id], { State :: Abstract(id); state: Abstract(id) })`: a module that hides a type. An `Abstract` is equal only to itself.

| Step | What happens |
|---|---|
| **Pack** | A module fits an `Exists` if it fits the body with its own types filled in (`instantiate_hidden`). |
| **Seal** | `m :> S` gives `m` the type `S`, whatever is known about the module. `m: S` gives it `S` with the module's types filled in. |
| **Open** | A name that gets a value of such a type (a definition, a parameter, a pattern) opens it: each hidden type becomes a new `Abstract`, shown as `m.State`. |

**A signature can say which type it is** (`R :: Int`, `Queue T :: List T`). Such a member hides nothing: `read_manifest` reads it after the ones it mentions, as a `TypeMember` whose `params` are skolems. A module's own `Queue` is compared with it for those parameters (`constrain_equal`).

**Opening happens at names,** because a type has to be the same one at every use. `m.State` in an annotation and `m.state` in an expression must agree. An expression without a name is opened at each use, so `(make ()).f (make ()).x` fails.

**Levels keep a hidden type inside the function that opened it,** the same way they do for type variables. An `Abstract` has the level of that function's body, and the body is one level below the parameters. When a type is copied to a lower level, `extrude` looks at what would get out:

- **A module that defines the type** is packed again. So `step w := { ..w; state := … }` returns a `Widget`.
- **An output** becomes `Any`.
- **An input** has nothing that could be given to it. It is recorded in `Packages::escaped`, and always reported (`$escapingType`).

**What flows into a variable is widened, and only that** (`widen_into`). A variable can outlive the module, so it can't have the module's types. In `get: T -> Value` against `get: 'T -> Value`, only `T` meets a variable, so `Value` stays and still matches the `Value` of the other fields.

**Several modules with one signature** are one kind of module: `[make 1, make 2]` and `if b then make 1 else make 2` are packed into one `Exists` (`one_package`).

**Lambdas are checked last.** In `map widgets (\w => w.render w.state)`, `w` has to be a `Widget` before the body is checked, or `w` is opened too late. So the other arguments go first, and `given_to` finds what the callee will pass (`infer_hinted_args`). The same is done for the members of a literal that has a signature (`infer_literal_as`): its types tell each member what its parameters are. A hint only adds a bound that the call would add anyway, so it changes the order and never the answer.

**All of this is off unless a signature in the file hides a type** (`File::hides_types`, set by lifting). The levels, the hints and the extra looks cost nothing in other programs, and their inferred types stay as they were.

**Types that take types.** `F: Type -> Type` is a member with parameters, and `Abstract` has arguments (`Queue 'T`). An alias with such a parameter is expanded with the constructor filled in (`with_constructors`), so `Functor List` never holds a type without its arguments. Variables for them (`'F`) are in [the next part](#types-that-take-types).

**Run-time tests** need types that `milo-hir` can read without the checker. `Facts::tests` has them for targets with types of their own (`x is { T :: Int; v: T }`).

**Limits:**
- A type of one parameter can't be used by another (`f (w: Widget) (s: w.State)`). That needs dependent function types for modules, which come with implicits (M5).
- The arguments of an abstract type are invariant, since nobody knows what it does with them.
- A `::=` type can't have a parameter that takes types (`$unsupportedKind`).
- A `::` type with such a parameter can't contain itself (`Node (P: Type -> Type) :: { next: P (Node P) }`), because it is always replaced by its right side. `find_recursive` reports a cycle made only of such types. One that passes through another recursive type is fine, since that one stays a name.

## Several files (slice 4.4)

**The checker sees one file.** The driver (`load.rs`) finds the files of a program, and `milo-syntax`'s `link.rs` makes one `File` of them before anything is resolved. Each definition gets the name of its file (`geometry~.area`), and each name that means it is replaced. So a call to another file is an ordinary call, types are the same type wherever they are used, and neither the checker, the lowering nor the VM knows about files.

| Written | Linked |
|---|---|
| `geo.area` after `use "./geometry.milo" as geo` | `geometry~.area` |
| `use geo { area as size }` | nothing: `size` stands for `geometry~.area` |
| `geo` on its own, or `import "./geometry.milo"` | a module literal with all that is public there |
| `use counter { new, Counter }`, for a value | `new := counter.new`, and `Counter` stands for `counter.Counter` |
| `module :> S = e` | a hidden definition, and one for each member: `push := ~module.push` |

- **`use` needs no types.** What it brings in has to be known from the text: a file, a literal, or a signature. That is why `use m.*` can be `$unknownMembers`.
- **Definitions keep their file** in their spans. Lint levels, what `milo dump types` lists and the order of initialization depend on it.
- **`^geo.Shape` starts at the top,** even where something else is called `geo`. A type is read in more places than the one that has it, so its first name can't depend on the scope.
- **`area~unbound`** is a name that means nothing in its file. Without the mark it could find a definition of the file that is run.

**Names are shown once, at the end.** Messages and types are made with the linked names. Then `Names::show` turns each into what the file of the diagnostic calls it: `geo.Shape`, or `Shape` after `use geo { Shape }`, or `Shape` inside `geometry.milo`. Nobody can write a `~`, so nothing from the source is taken for such a name. A message must never cut a name by itself, or the rest can't be translated.

## Implicits and effects (M5)

`docs/03` is the specification. This is how the compiler gets there. Slices 5.1 to 5.5 are done: `infer/implicits.rs` and `infer/operators.rs` here, and `implicits.rs` in `milo-hir`.

**Evidence is an ordinary argument.** The checker writes down, by position in the source, which modules each use is given (`Facts::evidence`), which parameters inference added to a function (`Facts::forwarded`), and which ones a lambda receives (`Facts::receives`). `milo-hir` turns those into parameters and arguments. The IR, its passes and the VM don't know about implicits, so inlining works on them as on anything else.

- **A definition takes everything at once:** `f.{a} x` is the call `f a x`, evidence first.
- **A value takes the evidence alone,** and gives a function of the rest: `(f a) x`. Whoever has the value only knows its type, not how it was defined. A definition used as a value is wrapped to fit.

**A type says what it needs.** `TyKind::Needs(members, T)` is a type whose uses have to be given a module for each member. A use instantiates it, takes it apart, and leaves a *requirement*: a signature, the place it is for, and the candidates in scope there.

**Requirements wait until their group is inferred,** like the failures of `?` (`decide_failures`), since the arguments may say later what `'T` is. Then each one is decided:

1. Candidates are tried from the innermost scope out, with `save`, `constrain` and `restore`. One that fits is the answer, and two in the same scope are `$ambiguousImplicit`.
2. A producer fits if its result does and its own requirements can be met. If one of those is the question that the producer is being tried for, the producer isn't tried again, and the search goes on outwards. That is how a handler wraps the one outside it. Questions that grow stop at `MAX_DEPTH`, and all of them at `MAX_TRIALS`.
3. If none fits and the type still depends on a parameter of an inferred function, the function takes it as a parameter of its own (*forwarding*), once for each group.
4. A producer that fits, with something missing, is used, and what is missing is decided as in 3.
5. Otherwise it is `$unresolvedImplicit`, with the chain of functions that forwarded it.

**A search must not decide a type that callers choose.** Before it, every parameter without a type, and every `'T`, gets a stand-in: a type that is nothing else (`assume_generic`). `restore` takes them away. The variables of the function itself are `frozen` during a search, so that trying a candidate can't bind them.

**`use` is decided while linking.** It adds a private `@implicit` definition for each implicit of the module (`link.rs`, `activate`), so the checker only sees candidates of one file. The same module by two ways is one candidate, by its path.

**Definitions with `@implicit` are inferred first,** with what they need (`implicits_first`), since a search has to know the types of the candidates.

**The prelude is a file around every file** (`std/prelude.milo`, embedded by `milo-syntax/src/prelude.rs`). Linking puts the items that a program uses before its own: the names that no file defines, and every implicit, since almost every program shows or compares something. Its values are called `~prelude.x`, and its implicits are the outermost `Scope`. Their types are written, so the search can use them before their bodies are inferred. Only the ones that it chose are inferred, with what they use (`infer_needed`). The others are in `Facts::unused`, and `milo-hir` leaves them out.

**The closest producer shadows, also when something is missing.** If only producers with something missing fit, the ones of the innermost scope that has any count, so a file's `show_list` comes before the prelude's.

**What is derived is Milo text.** `milo-syntax/src/derive.rs` writes a module for each `derive` after linking, from the declaration of the type, and it is checked as if it were in the file. An error inside it becomes `$cannotDerive` at the `deriving` (`about_source`). Only the instances of unions are made by the search (`search_cases`, `Evidence::Cases`), since a union has no declaration. A candidate that is derived only fits modules with exactly its fields.

**A requirement whose type is settled skips the stand-ins** (`is_settled`): nothing that a caller chooses reaches it. Without this, a derived enum took cubic time.

**Signatures that the prelude doesn't have yet** (`Files`) are listed in `Facts::planned`. Nothing is passed for them, and reading from one is an error.

| Slice | What | Needs |
|---|---|---|
| **5.1** (done) | `.{…}` in definitions, types and calls; `@implicit`, `implicit T = …`, `implicit e`; the search, in one file | |
| **5.2** (done) | Forwarding from `:=` definitions and lambdas; wrappers as values (`map xs show`) | 5.1 |
| **5.3** (done) | `use`, `use implicit`, `except implicit`; a prelude written in Milo, as the outermost scope | 5.1 |
| **5.4** (done) | Derivation; `==`, `<`, `show`, `println` and `$(…)` through `Eq`, `Ord` and `Showable`; result types that come from evidence (`S.R`); arithmetic and `<>`; definitions of operators | 5.2, 5.3 |
| **5.5** (done) | `Writes`, and the root with `Terminal`, `Reads`, `Args`, `Clock`, `Entropy` and `Panics`. `Files` needs linear types, and `Logs` belongs to `std` | 5.3 |
| **5.6** (done) | `Pure` | 5.5 |
| **5.7** (done) | `Sequence` in `for`, `Try` in `?`, and `Error` in `!!` and `main` | 5.4 |
| **5.8** (done) | `Functor 'F`: variables for types that take types | 5.2, 4.3 |

### Types that take types

`'F 'A` is `Applied(head, args)`, and its head is an ordinary variable (or a skolem). `families.rs` has the rules.

- **A head can only be equal to something:** another head, or a `Family`, which is a type by its name (`List`). So its bounds always go both ways, and copying, generalizing and undoing work as for any variable.
- **`List Int <: 'F 'A` says that `'F` is `List`,** and then it is `List Int <: List 'A`. A constructor goes by the `::=` type that declares it. A union without a name fits nothing: aliases like `Nullable` are expanded before the checker compares anything.
- **Nothing is replaced when a head becomes known.** Whoever reads a type asks `applied_now` (or `unfold`, which does), and gets `List Int`. A walk that looks at the kind of a type must do that first.
- **The arguments are invariant until the head is known,** since `'F` could be a type of functions. What is shown doesn't count that: `'F (Some 'A)` rather than `'F ('B | Some 'A)`.
- **Such a type isn't copied to another level.** Its variables move out instead (`lower_level`), because a copy would only be a bound on one side. `save` and `restore` cover levels for this.
- **A pattern can say which one it is.** `case pure 5 of | Some n => …` makes it an `Option`, if all the patterns are about one `::=` type. The `None` and `Err` that `??` drops say nothing.
- **A requirement only mentions the head** (`Functor 'F`), so the search, forwarding and stand-ins are the ones for any type.
- **The kind of a variable is how many types it is written with.** `written_family` keeps it in the variable's key (`F/1`).

### Operators

`a == b` is a use of a function that needs `Eq T`, with both sides going to `T`. So it leaves a requirement like any other, and functions forward it. What differs is `infer/operators.rs`:

- **A built-in type needs no module.** When the search reaches the prelude and `T` is made only of built-in types (`plain`), the answer is `Evidence::Native`: the runtime does what the prelude's instances would, and `milo-hir` leaves the operator as it is. That is only right if no instance of the file fits any part of the type (`is_overridden`). A test compares both ways for every type (`tests/programs/operators.milo`).
- **Types with no value in common** are `$neverEqual`, once both sides are settled. A union that shares one case is fine.
- **A parameter that meets an `Int`** in an arithmetic operator is an `Int` for the search (`met_number`), so `go n := if n == 0 then … else go (n - 1)` asks for nothing. Its type stays what it was.
- **An instance comes last inside its own definition** (`Candidate::body`). `show_int: Showable Int = { show x = "<$(x)>" }` shows `x` with the one that it wraps, and doesn't call itself forever. A recursive type still finds its own, because nothing else fits.
- **`f := \x => …` is a definition like `f x := …`** for forwarding (`Def::is_lambda`), except that its body doesn't see its name.
- **The type of a member comes from the signature** also when the literal is an argument, a branch of an `if` or the end of a block (`want`). Without it, `x` in `{ log x := println "$(x)" }` would need a `Showable` that nobody can pass.

**`S.R` is a type variable** with that name (`written_var`), and the module that is chosen decides it: type members are equal in both directions. A forwarded requirement brings its own copy of the variable to each use.

**Arithmetic looks for modules only where a program can have some** (`has_modules`, one answer for each operator): when it names the signature, or declares one with the same member and an `R`. Everything else keeps the numeric variables above, which cost less to check and give shorter types. With modules:

- **The prelude's instances are linked,** and an operator leaves `Add A B` with a fresh `R`. Built-in operands are still `Evidence::Native`.
- **What can't be forwarded falls back to built-in types** (`combine_as_built_in`): in a function with a written type, `x * x` on an open parameter means numbers, as it does in a program without modules. So naming `Add` in one file breaks no checked function in another.
- **`(*) a b := …` is a definition with the name `(*)`.** `lift.rs` turns the operators in its scope into calls, before anything looks for modules.
- **An operator as a value** (`(+)`) is a lambda. Its operands have empty spans, since evidence is found by span and the operator has the only one.

### Loops

`for x in s` needs a `Sequence S` whose `Item` is a variable, the type of `x` (`ask_to_walk`).

- **Lists, ranges and strings are walked by the runtime** (`walks`), like the built-in types of operators. When nothing else is around, no requirement is made.
- **A known source is decided at once** (`decide_last`), so the body knows its items. An unknown one waits, and `x` counts as an input until then: `x ?` can fail.
- **What a module says is waited for.** An `Eq 'A` whose `'A` comes from the `Item` of a module that isn't chosen yet is decided after it (`awaited`, `said_vars`).
- **A program that never names `Sequence`** can only loop over what the prelude has. It isn't checked as one whose signatures hide types (`File::names_sequence`), which costs more, and its mistakes are reported at the loop.
- **In the IR**, a loop with a module is a `Loop` with a state. `milo-opt` turns it into a `For` where the module is the prelude's, so a generic loop costs the same as one over a list.

### Messages of errors

`main`, tests and `!!` ask for the `Error` of what is in their `Err`s (`ask_for_message`). This is the one requirement that is **optional**: when nothing fits, or the type is generic, the evidence is native, which means that the runtime shows the value. It is never forwarded, and two that fit are still an error.

- In a union, a case without an `Error` gets `Evidence::Shown`, a module that shows the value, so the other cases keep their messages.
- `milo-hir` puts a function around `main` and each test (`with_message`), which turns an `Err e` into an `Err` of the text. The driver prints that. `main` itself stays, for whoever calls it.
- `milo-syntax` links the prelude's `Error` into programs with a `main`, a test or a `!!`.

### Effects

`println` needs a `Writes $out` next to its `Showable`, and `panic` and `!!` need a `Panics`. They are requirements like the others.

- **The root is a candidate that only some definitions see.** `~prelude.root` is a module of `Interacts` in the prelude, and it isn't in any scope. The search looks at it last, for `main` and tests (`Root::Everything`), and for `Panics` in values outside of functions (`Root::Stops`).
- **The prelude's writers wait for it** (`waits_for_the_root`). `terminal_out .{T: Terminal} -> Writes $out` fits anywhere, with its `Terminal` missing. A function would then forward `Terminal`, and no handler of `Writes $out` could get in between. So away from the root it doesn't fit, and the function forwards `Writes $out`. A producer that a file activates is used at once, and what it needs is forwarded.
- **At the root, the runtime does it** (`Evidence::Native`), unless something in scope could be another `Terminal`. Then the prelude's writers are used with that one.
- **`Reads`, `Args`, `Clock` and `Entropy` have no writers in between,** so a requirement for one is simply what the root is a module of. `milo-syntax` links the root into every program that names one of these signatures, or has a signature with a member of the same name.
- **The runtime gives `IoError` values itself** (`failed` in the VM), so `BrokenPipe` and `Other` have fixed numbers (`CTOR_BROKEN_PIPE`), like `Some`.
- **A function that was given the root's modules** gets the same instructions back when it is copied for them (`Native::Out`, `Native::Root` in `milo-opt`).

### Purity

`Pure T` is `T & Pure Any`, and `Pure Any` (`TyKind::Pure`) is a bound like any other. What is special is what a function captured, which no part of its type says. So each type has a second field next to where it comes from, `holds`:

| `Holds` | Meaning | For |
|---|---|---|
| `Unsaid` | Only its type is known, so it may carry effects | A parameter `f: A -> B` |
| `Promised` | It was written as `Pure` | `f: Pure (A -> B)` |
| `Only(captures)` | It is as pure as these: a name, where it is used, and its type | A definition or a lambda |

- **Captures are types,** so generalizing and instantiating copies them (`map_parts`, `extrude`, `freshen`, `compact`). That is all that `compose f g := \x => g (f x)` needs. They aren't in `parts`, which the walks over what a type means use. A capture that can't carry anything isn't recorded, so most functions have none.
- **A captured function is only what it holds** (`what_it_holds`). Its parameters and its result say nothing about purity, and with them each function would have the types of all the ones below it, copied at every use. A type without variables, abstract ones included, stays one shared node.
- **`constrain_purity` runs before the rest of `constrain`.** `T <: Pure Any` follows the captures, and a variable keeps the bound. The names that it went through become the trail of `MismatchKind::Impure`.
- **Two bits of each node** (`Has`) answer for most types that they are plain, without a walk. A type with a declaration asks `Solver::contents`: whether its values have a function in them, and which of its parameters.
- **`Frame` collects what a function uses** (`infer/purity.rs`), one for each function around the name. `geo.area` replaces `geo`. A function doesn't capture itself, and another one of its group is a variable until the group is done (`Together`).
- **An effect is a capture too.** A requirement gets a variable for each function around it (`Requirement::carried`). When the search decides where the module comes from, the functions inside that place get its type. The others take it as a parameter, or have it themselves.
- **An annotation doesn't erase what is known** (`Solver::keeping`): the declared type gets the `holds` of the inferred one. For sealed types it is `Packages::behind`.
- **`Pure 'T` that flows into a variable** isn't an upper bound of `'T`, since only the pure ones flow. `Solver::pure_into` has it, for the walks that ask what callers choose.
- **An error is where the value is used.** What it captures can be in another function, and that place gets the second label.

It costs 2–6% of the time to check a program.

## Recursive types

`infer/recursive.rs`. Most `::` types are replaced by their right side. One that contains itself (`Tree :: { kids: List Tree }`) can't be, so it stays a name: a `Sum` with a `body` instead of variants. `Solver::unfold` gives the body, with the arguments filled in.

- **Comparing assumes the answer.** `Tree <: Loose` unfolds both, and meets `Tree <: Loose` again inside. That one is taken as true, which is what equality of infinite trees means. `constrain` uses its cache for this, and `is_sub` a stack of open questions. Unfolding is memoized, so the inner question has the same nodes.
- **Filters stop at the same question** and answer "all of it". That is safe: it only loses precision.
- **Two types with the same name compare their arguments,** by variance. `set_variances` finds the variance of every named type with one fixpoint.
- **The types inside must repeat.** `T A :: { next: T (List A) }` would unfold forever (`$growingType`). A type made only of itself has no meaning (`$cyclicType`).
- **`Range` is such a name too,** though it isn't recursive, so that messages say `Range`.

## Diagnostics

| Code | When |
|---|---|
| `$typeMismatch` | `a <: b` fails. It reports the outer expected and found types, plus the innermost conflict when they differ. |
| `$arityMismatch` | A function is called, or a type is written, with the wrong number of arguments. |
| `$unknownType` | A type names something that doesn't exist, in the file or in a module. |
| `$notAFunction` | A non-function value is called. |
| `$nonExhaustiveMatch` | Something is left after every branch. It names the case (`Some None`). |
| `$unreachableBranch` | A branch or clause meets nothing, or an `is` test is always false. |
| `$irrefutablePattern` | An `is` test is always true. |
| `$deepTypeTest` | A type test would have to walk a recursive value. |
| `$untestableType` | A type test names a function type or a type variable. |
| `$errorInSuccess` | The success part of a `Fallible` can be an `Err`. |
| `$unclearFailure` | What `?` (or `?!`, `??`, `!!`) treats as a failure was decided before the type was known, and turned out different. |
| `$unusedValue` | Lint `unused_value`, reported by `milo-hir` from `Facts`: a statement drops a value other than `()`. |
| `$uselessTry` | Lint `useless_try`, likewise: the operand can't fail, and the program has no `Try` for it. |
| `$missingField` | A module lacks a field that is read, or a field or type that its signature needs. |
| `$optionalField` | A field that may be absent is used as if it were there. |
| `$hiddenField` | A module's type doesn't mention an optional field, so it could have one of another type. |
| `$notAModule` | A field is read from something else. |
| `$escapingType` | Something outside a function would have to be of a type that only the function knows. |
| `$notASignature` | The right side of `:>` isn't the type of a module. |
| `$notAKind` | What follows `T:` in a signature, or in a parameter, isn't `Type` or `Type -> Type`. |
| `$optionalType` | A type member has `?:`. |
| `$unsupportedKind` | A `::=` type has a parameter that takes types, or a `::` type with one contains itself. |
| `$localConstructor` | A constructor is declared in a function (reported by lifting). |
| `$unboundConstructor` | A module has no such constructor, or it is private. |
| `$defaultNeverUsed` | A pattern has a default, or `?:`, for a field that is always there. |
| `$ambiguousField` | Two spreads copy the same field. |
| `$unknownSpread` | Nothing says which fields a spread copies. |
| `$emptyIntersection` | Nothing is both sides of an `&`, or a field can't be. |
| `$wrongDefinitionOperator` | `=` without a declared type, or `:=` with one. |
| `$cyclicType`, `$growingType` | A recursive type that means nothing, or never repeats. |
| `$unresolvedImplicit` | No implicit gives what a function needs. It lists the functions that passed the requirement on. |
| `$ambiguousImplicit` | Two candidates in one scope fit, or nothing says which type is needed. |
| `$unknownImplicit` | `.{…}` gives something that isn't taken, or the same one twice. |
| `$mixedOperands` | An operator variable receives both `Int` and `Float` (or `String` and a list). |
