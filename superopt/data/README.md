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
