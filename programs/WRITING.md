# Writing these programs: what to know

Read `docs/06-reference.md`, `docs/01-syntax-and-basics.md`, `reference/02`–`05` and `reference/07-files.md` first, then `programs/std/*.milo` and `programs/1-nbody/` as examples. `AGENTS.md` ("Milo basics agents get wrong") too.

**Commands** (from the repository; the binaries are built, don't rebuild or edit anything in `crates/`, `superopt/`, `docs/`):

```sh
(ulimit -v 6000000; timeout 60 target/release/milo check f.milo 2>&1 | head -60)
(ulimit -v 6000000; timeout 60 target/release/milo test f.milo 2>&1 | head -60)
(ulimit -v 6000000; timeout 60 target/release/milo run f.milo 2>&1 | head -60)
```

Always limit memory and time, and always cut the output: one wrong definition can print hundreds of errors.

**What there is:** `Int` (64 bits, stops on overflow), `Float`, `Bool`, `String` (`<>`, `==`, `<`, `$(…)`), lists, tuples, constructors, modules, `case`, `if`, closures, `println`, `show`, `panic`.

**What there isn't:** mutable variables, arrays (use `std/array.milo`), hash maps (`std/map.milo`), bit operators (`std/bits.milo`), reading files or arguments (use a generated `data.milo`), indexing a `String`, float functions such as `sqrt`, a way to get from a character to its code. Text is a list of `Int` codes; `std/text.milo` goes back to `String`. `for` has no result, so loops that compute something are tail-recursive functions.

**What costs time:**
- Annotate the parameters and results of recursive functions with structured types: `f (t: Tree) (n: Int) -> Tree = …` (`=`, not `:=`, once there is a `->`). Without annotations, the type checker can take exponential time on functions that build trees. It also gives better code.
- Calls of known functions are cheap (about 5 ns), tail calls are loops, closures cost more.
- A list, constructor, tuple or module that nobody else holds is updated in place, so pass the state along and don't keep the old one. `Array.set` is then cheap (some 50 ns).
- `case` on constructors is a jump table; on integers it is a chain of tests. Put the common ones first, or use an array.
- `a <> b` on strings grows `a` in place if nobody else holds it. On lists it copies `a`: build lists backwards and reverse them.

**Rules**
- `x := e` infers, `f (x: Int) -> Int = e` checks. `{ x := 1 }` where nothing says the type, `{ x = 1 }` where a declared type does.
- Functions take all arguments at once: `f a b`, and `(f a) b` is something else.
- Blocks are `( a := 1; b := 2; a + b )`, with `;` between statements.
- A result that isn't used has to be thrown away with `_ := …`.
- Don't work around a compiler bug silently: write it, with a small program that shows it, in `FINDINGS.md` in your directory.

**Style:** short functions with clear names, a comment only where the code can't say it, `@expect` tests next to what they test.
