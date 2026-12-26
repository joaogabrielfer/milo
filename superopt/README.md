# The superoptimizer, on Milo programs

`milo-superopt` finds the parts of a program that are only arithmetic on `Int` and `Bool`, looks for cheaper versions with egg and with the model of `isonet-jepa`, and puts back only what Z3 proved. It is opt-in, and lives outside of `crates/`, because it depends on a private repository.

```text
milo-superopt run <file> --superopt[=egg|hybrid]   run with what is proven already
milo-superopt optimize <file> [--no-model]         look for better code and prove it
milo-superopt bench <file> [--rounds n]            no-opt, egg + Z3 and hybrid, in time on the VM
milo-superopt report <file>                        the parts, and what changed
milo-superopt --dump-pure-ir <out.json> <file>…    run them, and write what to train on: see data/
milo-superopt --pair <out.json> <before> <after>…  the functions that are different in other versions
milo-superopt --dump-v4 <out.json> <file>…         wider parts, with the ranges that are proven for them
milo-superopt --clif <in.json> <out.json>          what each costs as machine code of Cranelift
milo-superopt --tokens <in.json> <out.json>        functions as tokens of the model
milo-superopt --versions <in.json> <out.json>      what `proven.jsonl` has for a harvest, to measure it
```

`ISONET_JEPA` says where that repository is, when building and when running `optimize`. `proven.jsonl` has every result, so `run` and `bench` need neither the GPU nor Python.

## How a part is chosen
- **Calls are never inside.** A call can panic or never end, so treating it as an unknown function, as the integration document suggests, isn't sound: `f x - f x` isn't `0` if `f` stops the program.
- **Types are checked for the whole program** (`flow.rs`). `twice x := x + x` also takes floats, and a proof about 64-bit integers says nothing about them.
- **Every proof is with `--trap-overflow`:** both versions stop for the same inputs.
- **`x << 3` becomes `x * 8`,** with a proof of its own, because the VM has no shifts.
- **A new version has to do fewer operations** on 96 inputs, and have no more nodes.

## What it gives: nothing yet

Best of several runs on the VM, in ms. Differences under 1% are noise.

| Program | Parts | Improved by egg / hybrid | No-opt | egg + Z3 | Hybrid |
|---|---|---|---|---|---|
| JSON query | 32 | 0 / 0 | 465 | 470 | 469 |
| Chess search | 76 | 5 / 6 | 2951 | 2934 | 2943 |
| Inflate | 60 | 2 / 2 | 5178 | 5223 | 5188 |
| Milo in Milo | 24 | 0 / 0 | 165 | 168 | 167 |
| bzip2 | 1431 | 1 / 1 | 6924 | 6920 | 6944 |

“Hybrid” also has what LLVM found (`llvm_pairs.py`). LLVM gave another version for 1,873 parts, all proven, but in these five programs only 9 parts get a version with fewer operations. **So the search isn't what is missing.** The time goes to calls, memory, tuples and `case`, which are outside of the parts.

- **The model found versions of 8 parts where egg found none,** and one of them made a program do less work (in `3-chess`).
- **People and LLVM don't leave silly arithmetic behind.** The arithmetic of a C program is already what it needs.
- **The cost isn't in the arithmetic.** It is in calls, allocations and walks through trees, where this can't look.

## Wider parts, proven ranges and Cranelift
For the next model; see [data](data/README.md). `run` and `optimize` still use the parts above.

- **`ranges.rs` follows every value through the whole program,** and finds bounds that hold for all runs. The harvest checks each against what it saw: none was wrong. They are what Z3 may assume.
- **`v4.rs` takes all code without effects,** puts small functions in first, and writes a tail call as a constructor with the arguments of the call.
- **`clif.rs` compiles one part alone,** with `smin`, `smax`, `iabs`, `select`, `band`, `bor`, `bxor`, `ishl` and `sshr` for what Milo has no operation for. Programs get them only through `milo-superopt native`; `iabs` and `select` are written with the others there.
- **The first model at its best** (`max_perf`, with the two new heads), on the 400 parts that ran most: 21 get a version with fewer instructions of Cranelift, 16 of them from egg and 12 from the model. With LLVM's versions they are 35. It also likes to put one number in a vector of two and take it out again, which has no use here.
- **LLVM finds much more in the wider parts:** two of three where it proposes something get a version with fewer instructions of Cranelift, the median one with a quarter less.

## The v4 model, in programs as machine code
`optimize_v4.py` asks egg and the v4 model with the proven ranges, proves what they give again with our own meaning of the code, and keeps what costs less in Cranelift. `apply.rs` puts it into a program, and `milo-superopt native` times it. For `&`, `|`, `^`, shifts, `min` and `max` the IR has `Bits`, which no program can write.

Least of 7 runs, in ms, without compiling (26 December 2026). Every version prints the same. Differences under 1.5% are noise.

| Program | As it is | egg | egg + model | + LLVM | Places (model) |
|---|---|---|---|---|---|
| N-body | 99.0 | 99.9 | 100.0 | 99.9 | 0 |
| N-body, fast | 18.8 | 18.8 | 18.8 | 18.8 | 0 |
| JSON | 159.9 | 160.1 | 160.0 | 157.2 | 1 |
| JSON, fast | 133.0 | 132.7 | 132.0 | 131.8 | 2 |
| Chess | 1011.9 | 1011.0 | 1008.9 | 1017.2 | 6 |
| **Chess, fast** | 58.3 | 58.3 | **57.0** | 56.7 | 98 |
| Inflate | 2125.8 | 2128.2 | 2123.5 | 2118.7 | 3 |
| Inflate, fast | 525.9 | 532.7 | 524.1 | 526.2 | 2 |
| Milo in Milo | 69.2 | 69.4 | 69.0 | 70.4 | 0 |
| bzip2 | 3756.9 | 3755.9 | 3745.5 | 3752.2 | 134 |
| SQLite | 2030.2 | 2037.0 | 2049.2 | 2035.1 | 815 |

- **Steps of the model's runtime aren't time.** Four fifths of the steps that it saves are `x % 4 == 0` as `x & 3 == 0`, in `memory.load32`. Cranelift makes the same 24 bytes of both, without a division. The next model should learn from `clif_cycles` or a measured time.
- **Some versions are really cheaper:** `word.ctz64` goes from 9 cycles to 1, `memory.store64` from 4 to 1. They are too small a part of their programs to see.
- **Fast chess gains 2–4%,** which needed many runs to see: 1.8, 2.7 and 3.9% by the median in three times 101 rounds. egg alone gives about 0.6%.
- **The second set of the model adds nothing measurable** (`new`: 399 parts, 115 versions in these programs, all proven). It predicts 16% more cycles saved, and changes 17 more places in fast chess and 111 in SQLite. In three times 101 rounds, fast chess gains 2.6, 3.2 and 1.7% with it, and 2.4, 3.2 and 1.7% without. Clear chess, fast JSON, fast inflate, bzip2 and SQLite don't change.
- **LLVM's versions add nothing to that** (2.3, 2.5 and 3.9%).
- **Nor do parts that end with a call** (`+ calls`): 1,860 places change in SQLite and 199 in bzip2, and no program gets faster by more than noise. Only clear chess, with small functions put in first, gains about 2%, in all of three measurements.
- **Most cells that these save are never made.** They are the tuple of `case (xs, acc) of`, which `milo-vm`'s compiler takes apart already, and the calls themselves, which `clif.rs` counts as cells.
- **Small functions put into their callers first** (`in`) help nothing, and make fast chess 12% slower.
- The search did the 155 parts that ran most in the harvest, and the results that the model's own benchmark saved are there too. A run of the harvest stops after a time limit, so long programs count for less than they should.

```text
optimize_v4.py search data/programs_v4.json found.jsonl --most 400     needs the GPU; goes on where it stopped
optimize_v4.py choose data/programs_v4.json found.jsonl rewrites.json  add --llvm data/pairs_v4.json
milo-superopt native <file> --rewrites rewrites.json                   data/rewrites_v4.json.gz has those above
```

## What would make it useful
1. **Facts about ranges.** Most of bzip2's parts are `(x + 8) % 4294967296`, and the `%` is only needed if `x` can be close to 2^32. With `x < 2^20` as an assumption, those would go away. The checker or the flow analysis could give such facts, and Z3 takes them as they are.
2. **A cost model of the VM,** where a `/` costs as much as a `+`, and a branch more than both.
3. **Parts with constructors and field reads,** so that it can remove an allocation instead of an addition.
