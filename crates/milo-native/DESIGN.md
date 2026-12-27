# The native backend

`milo run --native` and `milo test --native` turn a program into machine code when they start, with [Cranelift](https://cranelift.dev), and run that. `milo build` does it once, and saves the result as an executable. A program does the same as on the VM: what it prints, its errors, the order of evaluation, and tail calls that take no stack.

## From the bytecode, not from the IR

The input is the VM's bytecode (`milo_vm::code::Chunk`). `compile.rs` there has already decided what matters for speed: how patterns are tested, where a value is read for the last time (`Src::TAKE`), and which cells are used again. Machine code gets all of it, and the two backends can't disagree about it.

| File | What |
|---|---|
| `kinds.rs` | What each register can hold, for the whole program |
| `emit.rs` | Bytecode to Cranelift's IR |
| `parallel.rs` | Functions in several threads |
| `image.rs` | A compiled program without addresses, and how it is saved |
| `loader.rs` | Loads machine code into executable memory and patches holes |
| `runtime.rs` | Rust functions that machine code calls |
| `layout.rs` | How values are in memory |

## Values and who owns them

- **A value is two words:** the kind and a tag, a name or a `Bool` in the first, and a number or a pointer in the second. A register of the VM is two variables of Cranelift, which keeps them in registers of the machine when it can.
- **Ownership is the VM's.** Writing to a register frees what is there, `Src::TAKE` moves a value out, and a function frees the rest when it returns. A shared value has a count of owners at its pointer, which is that of Rust's `Rc`.
- **A register that `kinds.rs` knows to be empty** after a shared value left it has 0 in its variables. Otherwise two paths that meet could free something twice.

## What a register can hold

`kinds.rs` follows values through all functions until nothing changes. An `Int` that is always an `Int` needs no test before `+`, and no test to free it. A function that something else can call, because it is used as a value, may get anything. It finds what the program does, not what its types say, so there is nothing to trust: a kind that isn't known is tested, and one that is wrong is the VM's error.

## Calls

- **A function takes** how many calls wait, its captures, and two words for each argument. It returns two words. `CallConv::Tail` makes tail calls jumps; a function that calls itself last jumps to its start.
- **The recursion limit is the VM's** (`MOST_CALLS`), with the same error. The code also looks at the stack pointer before a call that isn't a tail call, so a program never overflows the stack. In a thread with a small stack the limit is lower.
- **An error is a result.** The function that finds it stores it in `Runtime` and returns the kind `STOPPED`; every caller returns that too. What the calls had isn't freed then: the program is over.

## What isn't machine code

Integers, floats, comparisons, patterns, calls, fields, and freeing or copying values are. So are taking a constructor or tuple apart and filling its cell again, up to 8 parts (`MOST_INLINE`); with more, the code for each part costs more than it gives. The rest calls `runtime.rs`, which uses the VM's own functions: allocation, strings, `show`, comparing structures, `for`, builtins, and every error message.

## Compile time

Cranelift takes longer than everything before it. Functions are made in up to 8 threads. One with more than 5,000 instructions uses Cranelift's quick register allocator, because the good one takes more than twice as long for twice as much. For all functions, the quick one makes loops up to twice as slow.

`MILO_CLIF=1` prints the IR and the machine code of each function.

## `milo build`

- **Machine code has holes for addresses.** `emit.rs` writes an `Address` (a constant, a field, a function of `runtime.rs`, …) and Cranelift says where it goes. `Native::start` fills them in when the program starts. `run --native` does the same, so there is one way to do it.
- **The executable is a copy of `milo-runtime`** (a thin stub with only `loader.rs`, `runtime.rs`, and the VM's value helpers—no compiler or Cranelift) with the saved program at the end (`milo-cli/src/executable.rs`). If `milo-runtime` isn't next to `milo` or its ABI fingerprint doesn't match, it falls back to `milo` itself. Nothing has to be linked and no C compiler is needed. The format only has to fit the `milo` that is in the same file.
- **Constructors and names are numbers in the code.** The saved program has their list, and loading gives them the same numbers. That is why it has to come first in its thread.
- **It compiles every function well,** also the long ones, and uses only instructions that every processor of the same kind has.

## `unsafe`

This crate is the only one that has it. Three things have to hold:

1. **The layout.** `Value` is `repr(u32)`. What the standard library decides (where an `Rc` has its count, where a `Box<[T]>` has its pointer) is looked at once per run, in `layout::check`. If that changes, Milo stops with a message.
2. **Ownership,** as above. `tests/memory.rs` counts what is left after a program.
3. **Threads only read the program** while they make code. Values have `Rc`, which can't be shared if someone clones or drops it. Machine code runs only in the thread that made it.

## Later

- **`for` over a range** calls `runtime.rs` for each step.
- **Allocation** calls Rust, which calls the system's allocator.
- **Types from the checker** would remove tests that `kinds.rs` can't, for example for what comes out of a list.
- **Compile a function when it is first called,** for `run --native` of large programs that use little of their code.
