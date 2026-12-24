# Should Milo compile itself?

**Not yet. Yes later, in parts, and starting with the lexer.** Measured with the compiler in this directory, on the same machine.

| | Rust | Milo on the VM | |
|---|---|---|---|
| Lexing and parsing 52 KB of Milo | 6 ms | 39 ms | 6.5 times |
| of which lexing | | 27 ms | |
| Running 10 queens | 98 ms | 4.9 s (closures in Milo, on the VM) | 50 times |
| The compiler on itself, then a small program | 2 ms (the program alone) | 256 ms | |

The parser here is simpler than the one in Rust: it has no recovery from errors, and keeps no positions in the tree. So the real difference is bigger than 6.5 times.

## What it would give us

- **`std.milo`.** The live website and the tools need the compiler as a library that Milo programs call. If it is in Milo, it runs wherever Milo runs, and its types are Milo types.
- **A demanding program that we use every day.** Writing these programs found two walks that made checking a big file quadratic, a bug in type differences, and code that takes the checker exponential time without annotations. No small benchmark showed them.
- **It is good at this.** The parser is 440 lines, and constructors, patterns and lists fit it better than Rust does.

## What it would cost now

- **Two compilers, while the language still changes.** Every change of M5 and M6 would be made twice, or the new compiler would stay behind.
- **A slower compiler.** Most of the time is in the checker, which works with hash maps, interning and mutable tables. Milo has none of them.
- **The base would still be in Rust:** the VM, the memory, and the native backend.

## When

1. **After M5 and M6,** when the language is quiet and programs can read files.
2. **After `Bytes`, `Array` and a hash map** as builtins. Lexing is 70% of the time of the front end here, because text is a `List Int`.
3. **After the native backend.** I expect it to close most of the 6.5 times. That is a guess, to be measured with this directory.

The order I would take: the lexer first (the website already colours its code with this one), then the parser and the formatter for `std.milo`, and the checker last, if at all. The Rust compiler stays as the one that builds the others, and as the reference in tests: both have to give the same tree for the whole corpus.
