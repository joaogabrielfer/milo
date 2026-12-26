# Training data from real programs

Made by `milo-superopt --dump-pure-ir programs.json <file>…`, which runs each program and watches every part that is only arithmetic.

**`programs.json`** is what `data-gen --milo-kernels` of `isonet-jepa` reads. Each entry has:

| Field | What it is |
|---|---|
| `core_tokens`, `type_tokens` | The code, for the model. `data-gen` skips entries without `core_tokens` and says nothing |
| `milo_fn`, `show` | The same as Milo IR, and to read |
| `runs` | How often it ran, in all the programs: how much a better version is worth |
| `samples` | Up to 32 different inputs that it really got, each with its answer at the end |
| `ranges` | The smallest and largest value of each argument that is a number |
| `programs`, `stage` | Where it is, and whether it is code before the passes, after them, or a piece of a larger part |

Equal code is there once. `samples` and `ranges` are of one place with that code, and are empty for code that didn't run.

**`programs.pairs.json`** has the same code before and after the compiler's own passes, with the same answers on 96 inputs. That isn't a proof: check it with Z3 before you train on it as equal. There are few, because the passes mostly inline and fold constants, and what they fold with knowledge from around it isn't equal on its own.

**`llvm.pairs.json`** has 2,765 pairs made by LLVM: `../llvm_pairs.py` turns each part into LLVM IR on 64-bit numbers that must not overflow, runs three sets of passes, and brings the result back. `proven` says whether Z3 proved the pair with `--trap-overflow` (2,206 of them). The others are not all wrong: some only stop on fewer inputs, and some are too hard for Z3.

**`../proven.jsonl`** has what the search found: for each part, the versions that Z3 proved with `--trap-overflow`, or none. The parts with none are useful too, as examples of code that nothing here improves.

## What it can and can't do
- **It is for weights, ranges and tests, not for volume.** The model learned from 2 million generated programs. This has the *distribution* of real code, which those lack.
- **`ranges` say what was seen, not what is possible.** They can suggest an assumption. Only a proof about the program allows using one.
- **More volume is cheap:** `programs/translated/corpus` fetches C programs and turns them into Milo, twice each: close to the C code, and as `-O2` leaves it. `../merge.py` puts harvests together. Now it is 4,770 different parts, 2,215 of them seen running, 214 million times.

# The wider data, for Milo-Core v4

`programs_v4.json.gz` and `pairs_v4.json.gz`. Unpack them with `gunzip -k`; git ignores the results. The files above are as they were.

**A part is now all code without effects:** also tuples, records, any constructor, `case` with guards, and `/` and `%`. Small functions are put in first. A tail call at the end is there too, as a constructor with the arguments of the call.

| Constructor | What it is |
|---|---|
| 0–10 | Those of the prelude: 2 is `Some`, 3 is `None` |
| from 100 | Those of the program: `ctors` has their names |
| 1000 | The part gives this value and ends |
| from 1001 | The part ends with this call |
| -1, only in `samples` | One that the code doesn't name |

The type `Opaque` is for what the code only moves (`"?"` in `samples`).

**`programs_v4.json`**, on top of `milo_fn`, `runs`, `programs`, `nodes` (its size) and `exits` (the names of the calls that it ends with):

| Field | What it is |
|---|---|
| `proven_ranges` | For each argument, `[low, high]` that hold for every run of its programs, or `null`. **This may be assumed** |
| `proven_parts` | The same for fields (`.name`) and parts of constructors (`ctor.index`) |
| `ranges` | What was seen. **This may not be assumed** |
| `samples` | `[arguments, answer]` |
| `stage` | A whole function, a part, or what is inside of a larger one |
| `clif_ops`, `native_bytes`, `cells` | Instructions of Cranelift after its own passes, bytes of x86-64, and places that allocate |
| `cranelift_ns` | One call, where all arguments are numbers or booleans and it ran. Under 1 ns it is mostly noise |
| `core_tokens`, `type_tokens`, `constants` | Only where the tokens of the model can say it. Each number of `constants` is one more argument |

**`pairs_v4.json`** has `milo_before` and `milo_after`, with the costs of each (`clif_ops_before`, `clif_ops_after`, …), and:

| Field | What it is |
|---|---|
| `proven` | Z3 proved that both stop for the same arguments and give the same for the others, **inside of `proven_ranges` and `proven_parts`**. `false` is what Z3 couldn't decide. What it found different isn't here |
| `by` | which passes of LLVM: `scalars` (none, only tuples as values), `combine`, `reassociate`, `values`, `ranges` (those that use the bounds), `o2`. All of them know `proven_ranges`. Or `c -O2` (the C program before and after `-O2`) |
| `before`, `after`, `type_tokens` | Tokens, only if the two are equal for **all** arguments. This is what `data-gen --pairs-json` takes |
| `bounded` | Tokens of those that are only equal inside of `param_bounds`. `data-gen` doesn't read it, and must not train on them as always equal |

- **“After” isn't always better.** `scalars` is often worse, and a pass can add instructions for Cranelift. Compare the costs.
- **The costs are of the part on its own.** In the VM and in `milo-native` a value also has a kind, and a cell has a count of its owners.
- **The C programs before and after `-O2` give only 5 pairs.** Nearly all others are the same code, take other arguments, or are different because of what is around them.

To make them again:

```text
milo-superopt --dump-v4 one.json <file>…     then merge.py for more than one
v4_pairs.py <in> <out>                       LLVM, tests and Z3
v4_costs.py <in> <out>                       Cranelift
v4_tokens.py <file>…                         tokens, in place
```

**`found_v4.jsonl.gz`** has what egg and the v4 model found, as tokens. **`rewrites_v4.json.gz`** has what is proven and costs less in Cranelift, with LLVM's versions, for `milo-superopt native`. **`unproven_v4.json`** has the 4 versions of the first set that our prover can't decide. (`v4lib.py` puts the sides of `*` and the like in one order, which settled 27 more.) The versions `by` `new` are from the model's second set. None has a known input with another answer.
