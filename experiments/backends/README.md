# Experiment: HVM2 and HVM4 as Milo backends

**Status:** a measurement, not a proposal. It was made before Milo had a compiler, so each program was translated by hand into every target. It stays because the backend choice (VM, Cranelift, Wasm) isn't settled.

## The programs

Each program is written in Milo first (`milo/`, using the constructors-experiment syntax). Each one stays inside the subset HVM can run: no `Float`, no effects, no `Cell`.

| Program | What it tests | Files |
|---|---|---|
| `tree_sum` | Build a binary tree of depth 22, then sum its leaves. Ordinary code whose two recursive calls are independent, which is HVM2's parallelism case. | `milo/`, `hvm4/`, `bend/`, `baseline/` (OCaml, Rust) |
| `fusion` | Booleans encoded as functions, with `flip` applied 2^n times. This is HVM's optimal-sharing case. | `milo/`, `hvm4/`, `bend/`, `baseline/fusion.ml` |
| `synth` | Fill a hole from three examples by trying every expression up to depth 3 (1,566,453 candidates). This is HVM4's superposition case. | `milo/`, `hvm4/`, `baseline/` |

## Results

These are single runs on a 12-thread x86 machine with 15 GB of RAM and an RTX 3050. Times are wall-clock and include process startup.

| | tree_sum (d=22) | fusion (n=24) | synth (d=3, all 288 answers) |
|---|---|---|---|
| OCaml native (`ocamlopt`) | 0.24 s | 0.83 s | 0.10 s |
| OCaml bytecode (`ocamlrun`, a stand-in for "own VM") | 0.41 s | 0.95 s | 0.49 s |
| Rust native | 0.27 s | — | 0.13 s |
| Rust → Wasm, run in Node (V8) | 0.20 s run, 0.36 s total | — | 0.14 s |
| HVM2 via Bend, C runtime, 12 threads | 1.35 s | 561 interactions, ~0 s | not ported |
| HVM2 via Bend, C runtime, pinned to 1 core | 5.9 s | — | — |
| HVM2 via Bend, Rust interpreter | 7.1 s | 586 interactions | — |
| HVM2, CUDA runtime | hangs, even on the 561-interaction program | hangs | — |
| HVM4 (C, one thread) | 3.9 s, 2.4 GB heap | 392 interactions, 0.11 s | 0.67 s (first 20 answers: 0.02 s) |

**How `fusion` scales:**
- On HVM4, n = 64 took 1,032 interactions, n = 1000 took 16,008, and n = 100,000 took 1.6 M. The cost grows linearly in n, while the work it stands for is 2^n applications.
- In OCaml native, n = 28 took 93 s, mostly in the kernel: `twice` isn't tail recursive, so the stack grows 2^n frames deep.

## What it shows

- **Ordinary code is slower on HVM.**
  - HVM4 is about 16× slower than OCaml native on `tree_sum`.
  - On one core, HVM2 is about 25× slower. Twelve threads bring it back to about 5.6× slower than a single native core.
  - HVM4 has no garbage collector, so `tree_sum` needed 2.4 GB of heap.
- **HVM2's parallelism is real but doesn't pay off at this scale.** Its speedup from 12 threads (4.4×) doesn't cover its per-core cost. The GPU runtime, which is where HVM2's claims live, didn't run on this card.
- **Optimal sharing wins exponentially, but only for code written in λ-encoded style.** A Milo programmer would use `Bool` and `case`, and a compiler can't turn that into this style for them.
- **Superposition makes search cheap to write, not fast.** Plain enumeration in OCaml is about 7× faster than HVM4 here. What HVM4 does give is nondeterministic choice (`choose` and `solutions` in `milo/synth.milo`) as a runtime primitive. A conventional backend needs multi-shot continuations or a list monad for that, and Milo's planned effects are one-shot.
- **Wasm outside the browser ran as fast as native code** on these allocation-heavy programs. Two caveats apply:
  - Rust reached Wasm through LLVM's optimizer first.
  - These programs use Wasm's linear memory, with no garbage collector involved.

## Reproducing

```
clang -O2 -o hvm4 src/hvm.c                      # in a clone of HigherOrderCO/HVM4
hvm4 hvm4/tree_sum.hvm -s
cargo install hvm bend-lang                      # hvm 2.0.22, bend-lang 0.2.38
bend run-c bend/tree_sum.bend -s
ocamlopt -O3 baseline/tree_sum.ml -o t && ./t 22
cd baseline/rust && cargo build --release && cargo build --release --target wasm32-wasip1
node run_wasm.mjs target/wasm32-wasip1/release/tree_sum.wasm 22
```

Bend numbers are 24-bit, so its `tree_sum` result (14680064) is the 32-bit result reduced modulo 2^24.

## Later: other unusual backends

These are thought experiments, not proposals.

### Vine (interaction nets, https://vine.dev)

Vine compiles to Ivy nets, which run on the IVM, a parallel interaction-combinator runtime. Its unusual feature is the **inverse**:
- `~T` is an *expectation* of a `T`.
- `let ~x: N32;` declares a variable whose writes flow **backwards**: "writing to a variable affects accesses on earlier lines".

The docs' example subtracts a list's minimum from every element in a single loop. It uses `~min` inside the loop and assigns it after the loop. Code that uses `~min` simply waits for it, because an interaction net is a dataflow graph.

How this could relate to Milo:
- **Placing a value that doesn't exist yet into a data structure is safe in a strict language.** This is "data with holes", or destination passing, and it is what OCaml's `[@tail_mod_cons]` does internally. A Milo compiler could do it automatically to build `[f x, ..map rest f]` without growing the stack. With the planned linear types, a write-once `Dest T` could even become a library type.
- **Computing with a value that doesn't exist yet needs laziness or a dataflow runtime.** Milo's rule that value bindings never see themselves forbids exactly this kind of knot-tying. It is Bird's 1984 "repmin" circular program.
- **`todo` holes on a net runtime:** a hole could be a dangling wire. Evaluation would continue everywhere that doesn't need the hole, and filling it in would complete the net, with no pause or resume and no re-running. A conventional backend can only approximate this by evaluating lazily around holes.

#### What a Milo shaped by the IVM would look like

These are design notes, not measurements. The syntax is hypothetical.

**What carries over for free:**
- Pure code parallelizes by itself. The two calls in `sum l + sum r` share nothing, so they reduce at the same time.
- Implicits, sealing, views and metadata are all resolved at compile time.

**What the IVM would push to the surface:**
- **Usage kinds become the cost model.** In a net, every wire is used exactly once. Copying a value needs a fork, and discarding one needs an eraser; Vine's `Fork` and `Drop` traits expose this. The roadmap's `Type`, `AffineType` and `LinearType` map onto it directly. The difference is that a second use of a `Type` value is no longer free: it is a lazy copy.
- **`Cell` becomes a reference, as a pair of wires.** One wire carries the value now and the other is a space for the value later, as with Vine's `&x`. An "update" just reconnects wires, so mutation stays pure and is never shared. This is a better fit for "immutable by default, mutation through explicit handles" than real mutable memory.
- **Effects become wiring.** A one-shot continuation is just a wire that is used once, so the roadmap's one-shot algebraic effects map naturally onto nets. Multi-shot effects would need forking a continuation, which is the hard case. IO is a linear capability, threaded through the program like Vine's `&io`.
- **Holes in two forms:** `~T` expectations ("data with holes", the one-pass `sub_min`), and `todo` as a dangling wire.

**Where it falls down:**
1. **There is no sharing, only copying.** On a GC'd runtime, `{ ..base; x := 1 }` and `[x, ..xs]` share `base` and `xs` by pointer, and using either one again costs nothing. In a net, using a value twice forks it, and both copies get duplicated piece by piece as they are traversed. Persistent data structures, which Milo's immutable style relies on, lose their main advantage. Milo-on-IVM would pull code towards linear updates through references, which works against the language's default style.
2. **Speed per core.** Vine's own sample statistics show about 63 M interactions per second on one core, and every arithmetic operation and every match is at least one interaction. Expect sequential code to be one or more orders of magnitude slower than native, as HVM was in the measurements above. Parallelism only pays off for wide, balanced work.
3. **Numbers:** only `N32`, `I32` and `F32`. Milo's `Int` and `Float` would need to be boxed or emulated.
4. **Order:** reduction has no defined order, so which `panic` or `!!` fires first is only defined if failures go through the IO wire too.
5. **Debugging:** there is no call stack. Provenance, stepping and `std.trace` would all have to be rebuilt in terms of the net.
6. **Copying lambdas:** fan-based duplication has the same family of label problems as HVM. I haven't checked how Vine deals with them.
7. **Maturity:** "experimental".

**What runs well:** pure code; linear and affine values, plus copyable values that are rarely copied; 32-bit numbers; IO as a capability; one-shot effects.

**What doesn't:** heavily shared persistent structures, `Float` as `f64` or `Int` as 64-bit, multi-shot effects, and code whose correctness depends on the order failures happen in.
