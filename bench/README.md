# Benchmarks

How long Milo takes to compile programs, and to run them. They aren't part of `cargo test`.

```text
cargo run --release -p milo-bench                 # everything, next to the baseline
cargo run --release -p milo-bench compile         # only the names that contain `compile`
cargo run --release -p milo-bench -- --save       # and make this the new baseline
```

- **`programs/`** has one small program for each thing that the VM does: calls, tail loops, lists, constructors, `case`, closures, modules, strings, floats, `for`, errors, and updates in place. The first lines say what a program is about and what it prints, and the benchmark checks that.
- **`run` is the VM, and `native` is machine code** (`milo run --native`). For `compile/…`, `native` is what it takes to make machine code, which the total leaves out.
- **`compile/unit.milo`** is a piece of a program. Copies of it make files of 2,000 and 8,000 lines, where each part uses the one before. Twice the lines should take twice the time.
- **`baseline.tsv`** has the times in microseconds. Save it again after a change that makes something faster, in the same commit.

**For one program,** `milo run --time` (with `--native` or not) prints each stage. To time only the run, `milo build` it first and time the executable.

**Each program runs in a process of its own,** with a limit of 4 GB and two minutes. One that goes wrong is a line in the table, and the machine survives.

**The numbers are the best of several runs,** because other work on the machine only ever makes a run slower. A difference under 10% is noise. When a result matters, measure it again, and compare builds on the same machine at the same time.
