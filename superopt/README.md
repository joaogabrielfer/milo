# The superoptimizer, on Milo programs

`milo-superopt` finds the parts of a program that are only arithmetic on `Int` and `Bool`, looks for cheaper versions with egg and with the model of `isonet-jepa`, and puts back only what Z3 proved. It is opt-in, and lives outside of `crates/`, because it depends on a private repository.

```text
milo-superopt run <file> --superopt[=egg|hybrid]   run with what is proven already
milo-superopt optimize <file> [--no-model]         look for better code and prove it
milo-superopt bench <file> [--rounds n]            no-opt, egg + Z3 and hybrid, in time on the VM
milo-superopt report <file>                        the parts, and what changed
milo-superopt --dump-pure-ir <out.json> <file>…    run them, and write what to train on: see data/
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
| `2-json` | 41 | 0 / 0 | 412 | 413 | 412 |
| `3-chess` | 148 | 2 / 3 | 2755 | 2739 | 2731 |
| `4-inflate` | 59 | 0 / 0 | 5053 | 5040 | 5035 |
| `5-milo` | 24 | 0 / 0 | 171 | 172 | 171 |
| `6-bzip2` | 3882 | 1 / 1 | 6315 | 6269 | 6349 |

- **The model found versions of 8 parts where egg found none,** and one of them made a program do less work (in `3-chess`).
- **People and LLVM don't leave silly arithmetic behind.** bzip2 went through `clang -O2` before it became Milo.
- **The cost isn't in the arithmetic.** It is in calls, allocations and walks through trees, where this can't look.

## What would make it useful
1. **Facts about ranges.** Most of bzip2's parts are `(x + 8) % 4294967296`, and the `%` is only needed if `x` can be close to 2^32. With `x < 2^20` as an assumption, those would go away. The checker or the flow analysis could give such facts, and Z3 takes them as they are.
2. **A cost model of the VM,** where a `/` costs as much as a `+`, and a branch more than both.
3. **Parts with constructors and field reads,** so that it can remove an allocation instead of an addition.
