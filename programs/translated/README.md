# C programs in Milo

`wasm2milo.py` turns C, through WebAssembly, into Milo. **This isn't how anybody would write Milo.** It gives real programs that are bigger than what a person writes for a test, with thousands of functions and lots of integer arithmetic.

| Program | C | Milo | Checks against |
|---|---|---|---|
| [`6-bzip2`](../6-bzip2) | 7,300 lines | 19,700 lines | The same bytes as bzip2, both ways |
| [`7-sqlite`](../7-sqlite) | 276,600 lines (with comments and parts that are left out) | 355,400 lines | The same rows as `sqlite3` |

- **Control flow:** a loop, or a block that several others jump to, is a function of its own. Its parameters are the memory and the variables that are still needed, and jumps are tail calls.
- **Memory** is a value, a tree of 32-bit words (`memory.milo`). Stores are in place, because nobody else has the old memory.
- **Numbers:** `word.milo` has what C's unsigned and 64-bit numbers do on top of `Int`, which stops at an overflow.
- **Floats** aren't translated. SQLite is compiled with `SQLITE_OMIT_FLOATING_POINT`.
- **The `.wasm` files are committed.** `build.sh` in each program makes them again from the C code, with `zig cc`.
