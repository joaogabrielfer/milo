# Programs

Real programs in Milo, to test the language, the compiler and the superoptimizer on more than small benchmarks. They use little of M5: `Panics` where a result type is written, and `deriving Eq`. Nothing reads a file yet.

| Program | What it exercises | Compared with |
|---|---|---|
| [`1-nbody`](./1-nbody) | `Float`, modules updated in a loop | C |
| [`2-json`](./2-json) | Text, recursive types, maps | `jq`, Python |
| [`3-chess`](./3-chess) | Integers and branches, deep recursion | C |
| [`4-inflate`](./4-inflate) | Bits, arrays, big inputs | `gzip` |
| [`5-milo`](./5-milo) | A Milo compiler in Milo, which runs itself | `milo` |
| [`8-website`](./8-website) | The language website, ported from `site/` | — |
| [`6-bzip2`](./6-bzip2) | 6,300 lines [translated from C](./translated) | `bzip2` |
| [`7-sqlite`](./7-sqlite) | 88,700 lines translated from C: how the compiler scales | `sqlite3` |

## How they are laid out
- **`main.milo`** is the program. It prints its result, and nothing about time.
- **`gen.py`** writes `data.milo`, the input as a Milo value (a list of byte codes, usually). It isn't committed when it is big.
- **`run.json`** says how to check and time it: `{"setup": [cmd…], "milo": "main.milo", "others": {"name": cmd}}`. Commands run in the program's directory. The Milo program and the others have to print the same, unless `"same": false`.
- **[`std/`](./std)** is a temporary standard library.
- **`fast.milo`** does the same as `main.milo`, written only for speed: [`FAST.md`](./FAST.md).
- **[`vms/`](./vms)** has small programs in Lua, Python and JavaScript, to compare the VM with other interpreters.
- **[`report/`](./report)** measures everything and has the benchmark page.
- **[`IDIOMS.md`](./IDIOMS.md)** says how the programs should be written.

`python3 programs/bench.py [name…]` checks and times everything. Compiling and running are timed apart: on the VM with `milo run --time`, and as the whole process of what `milo build` makes, like the other tools.

**`text.gz`** is the text that inflate and bzip2 work on: `docs/` and `reference/` of one day, so times can be compared later.
