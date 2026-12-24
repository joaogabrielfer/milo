# C programs in Milo

`llvm2milo.py` turns C, through LLVM IR, into Milo that can be read. It keeps the names, the loops and the `case`s of the C code, and it uses what C knows about its numbers.

| Program | C | Milo | Checks against |
|---|---|---|---|
| [`6-bzip2`](../6-bzip2) | 7,300 lines | 6,300 lines | The same bytes as bzip2, both ways |
| [`7-sqlite`](../7-sqlite) | 276,600 lines (with comments and parts that are left out) | 88,700 lines | The same rows as `sqlite3` |
| [`corpus`](./corpus) | 17 libraries and 80 programs of TheAlgorithms/C, of which 94 are right | 47,000 lines, and 64,000 more of what `-O2` makes of them | The same C code as WebAssembly |

This is a loop of bzip2, as it comes out:

```milo
bz2_hbAssignCodes (mem: Memory) (code: Int) (length2: Int) (minLen: Int) (maxLen: Int) (alphaSize: Int) -> Memory = (
    loop (mem: Memory) (n: Int) (vec: Int) -> Memory =
        if n <= maxLen then (
            loop2 (mem: Memory) (vec2: Int) (i: Int) -> Memory * Int =
                if i < alphaSize then (
                    (mem, vec3) := if load8 mem (length2 + i) == n then (
                        mem := store_int mem (code + 4 * i) vec2;
                        (mem, vec2 + 1)
                    ) else
                        (mem, vec2);
                    loop2 mem vec3 (i + 1)
                ) else
                    (mem, vec2);
            (mem, vec2) := loop2 mem vec 0;
            loop mem (n + 1) (word.wrap (vec2 * 2))
        ) else
            mem;
    loop mem minLen 0
)
```

- **SSA is already functional.** A loop is a local function with the variables that change, and it reads the others from around it. What an `if` or a loop works out for later is its value.
- **Memory** is a value, a tree of 32-bit words (`memory.milo`). Only the functions that read or write it have it as a parameter, and only those that write it give it back.
- **Numbers** are the real values. `word.wrap` and the rest of `word.milo` are only where the C code can wrap around, or reads the same bits with another sign.
- **Still not how a person would write it:** structs are addresses, arrays are memory, and a result comes as `(mem, value)`. Records and lists would need to know what the pointers mean.
- **Not translated:** `alloca` of any size, floats in memory, 128-bit numbers. A function with one of them becomes a `panic`.

An older translator went through WebAssembly. It gave 355,400 lines for SQLite, and that ran in 11.2 s where this one takes 4.9 s: names, structure and signs help the VM as well.

## Files
- `c2ll.sh` makes the LLVM IR of C files: `clear` stays close to the C code, `fast` is `-O2`.
- `llvm.py` reads it, and `llvm2milo.py` writes Milo.
- `memory.milo`, `word.milo` and `c.milo` have what C does with memory, with numbers, and in its library.
- `corpus/corpus.py <directory>` fetches the programs of the corpus, translates and runs them, and compares the results. `corpus/where.py` finds where a result first goes wrong.
- The LLVM IR of `6-bzip2` and `7-sqlite` is there (`.ll.gz`), so translating them again needs only Python.
