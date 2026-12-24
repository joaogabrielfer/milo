# milOS and Milo's Memory

**Status:** proposal (2026-12-24), waiting for review. It builds on [`experiments/memory`](../memory/README.md) and changes nothing there or in `docs/`. If accepted, it replaces `Frame` in the [kernel objects](./README.md#kernel-objects-6-total-referenced-only-by-unforgeable-capid).

## Milo comes first

**milOS is one use of Milo, not its purpose.** Three rules keep it that way:

1. **The language gets a feature only if ordinary programs want it too:** games, parsers, servers, the website. "The kernel needs it" isn't a reason by itself.
2. **milOS adapts to Milo.** If this file and `experiments/memory` disagree, `experiments/memory` wins, and milOS copies bytes or checks at run time instead.
3. **Nothing here is scheduled.** The compiler's order stays as it is: M5, then reuse in place, linear types, and `std.memory`. No step waits for milOS.

[What this would ask of Milo](#what-this-would-ask-of-milo) applies the first rule to each idea.

## Summary

- **Both designs say the same thing.** In `experiments/memory`, a pointer says *where* and a linear value says *you may*. In a kernel, the address is the "where" and the capability is the "may".
- **The language checks each value, and the kernel checks each page.** An arena is where the two meet.
- **So the kernel hands arenas around.** Moving one to another program is passing a linear value. Freezing one is removing the right to write.

## Kernel side

`Frame` becomes two linear things, and `mem_map` / `mem_unmap` become operations on them:

```text
Regions :: {
    Memory: LinearType          // pages you own and haven't used; also your limit
    Region: LinearType          // pages in use, at one fixed address
    Frozen: Type                // a region that nobody can write to again

    split: (Memory, ByteSize) -> Fallible (Memory * Memory) Memory
    map: Memory -> Region
    unmap: Region -> Memory
    freeze: Region -> Frozen
}
```

A `Region` can grow, and moves as one object however many pages it has. `Blocks` from `std.memory` is written on top of this, so programs never see it:

| In Milo | In the kernel |
|---|---|
| Pass a `Heap` to another program | Unmap the region here, map it there |
| `freeze` | Remove write access, then allow sharing |
| `limited system_blocks` | Hand over a smaller `Memory` |
| `try_alloc` gives an `Err` | The program has used up its `Memory` |
| A panic runs no drops | The kernel takes back everything the program owned |

Three rules:

1. **The kernel never allocates for you.** Creating a domain or a Door uses `Memory` that the caller supplies, as in [seL4](https://docs.sel4.systems/Tutorials/untyped).
2. **A region has the same address in every program,** and only the rights differ. A `Ptr` stays valid after a move, so a tree can cross without being serialized. [Opal](https://homes.cs.washington.edu/~levy/opal.pdf) had one address space with separate protection.
3. **The kernel never takes memory from a running program.** It can only stop the whole program. Otherwise "you may" would be false. `Revoke` still works on Doors, where a call can answer with an `Err`.

## What programs gain

- **Sending structures, not bytes.** A `Parcel` is an arena with a pointer to its root, sealed like `Queue` in [`arena_types.milo`](../memory/examples/arena_types.milo):

  ```text
  Parcel T :: {
      Heap: LinearType
      Ptr: Type -> Type
      heap: Heap
      root: Ptr T
      …                        // the operations of `Arena`
  }

  Renderer :: {
      render: Parcel Markdown -> Fallible (Parcel Html) ($badMarkdown | $timeout)
  }
  ```

- **Updating in place across programs.** A region that was moved has one owner, so the receiver may change it. A shell pipeline can pass one piece of memory through every stage.
- **Safe device access.** Giving a buffer to the disk consumes it, and completion hands it back. Touching it in between is a type error.
- **No garbage collector for the whole system.** Each program counts its own values. The kernel counts frozen regions, each as a whole.
- **Special memory is another `Blocks`.** `secret_blocks` is never written to disk, and checkpoints skip `scratch_blocks`. That answers the README's drawback about large short-lived buffers.
- **Maybe no hardware boundary between Milo programs.** [RedLeaf](https://pdos.csail.mit.edu/6.828/2024/readings/redleaf.pdf), written in Rust, measured 124 cycles for a call between isolated programs, and 834 for seL4 on the same machine. [Singularity](https://www.read.seas.harvard.edu/~kohler/class/aosref/hunt07singularity.pdf) measured up to 37.7% slowdown from hardware isolation, on a web server test that it calls a possible worst case. The compiler would have to be trusted completely, so start with hardware isolation. The types are the same either way.

## What this would ask of Milo

The first rule, applied. Anything in the upper table would be proposed in `experiments/memory`, on its own merits, when `std.memory` gets built.

| Useful without milOS | Who else wants it | Without it, milOS |
|---|---|---|
| **Text and lists inside an arena.** Cells have a fixed size, and `Array` is linear, so an arena can't hold one. | Parsers, compilers, games: anything that builds a tree with text in it | Can move flat data only |
| **An arena that you can hand over.** `with_arena` keeps it inside one function. | Structures that own their memory, like `Queue`; moving work to a thread or a web worker | Copies |
| **Knowing which types hold no managed values, closures or `Cell`s.** An arena can hold managed values, and those point into the sender's own memory. RedLeaf calls the safe ones "exchangeable types". [Derivation](../derivation/README.md) could provide it. | Threads, web workers, saving to a file | Checks or copies when sending |
| **Exact layout** (`U8` to `U64`, packed fields), already named in `experiments/memory` | File formats, C libraries, graphics | Can't have drivers in Milo |

| Only for milOS, so it stays out of the language and `std` | Where it lives |
|---|---|
| `Memory`, `Region`, and fixed addresses | `std.os`, below `Blocks` |
| `Parcel` | `std.os`: a signature, no new syntax |
| `secret_blocks`, `scratch_blocks`, memory for devices | `std.os`: values of type `Blocks` |
| Who is charged for shared memory | The kernel |
| Running without hardware isolation | A choice when a program is installed |

**Two open questions in `experiments/memory`** look the same from here, and need nothing extra:

- **Freezing memory from a limited allocator:** copy, as it recommends. Only for sharing *between* programs, the kernel charges every holder the full size. Then nobody is stranded when another lets go.
- **Surviving a panic:** only by restarting the whole program, as it recommends. The kernel then recovers what the missing drops didn't.

## Where it breaks down

- **Types stop at code you don't trust.** A C program can write any address into a region. Such programs exchange plain bytes, and the receiver checks them.
- **Moving pages isn't free.** Every core that used the old mapping has to be told. For small messages, copying wins.
- **A region is at least one page,** so many tiny ones waste memory.
- **A timeout still loses the region.** The signature can say so, and a call that never started can hand it back, as `try_box` does.
- **One address everywhere** makes addresses easier to guess, and means nothing on another machine or in a file. Those need offsets.

## Trying it

- **The kernel stays in Rust.** Drivers and the memory service would be the first Milo programs without `Collects`.
- **Sharing can be tried on Linux.** A [sealed `memfd`](https://man7.org/linux/man-pages/man2/F_ADD_SEALS.2const.html) works like `freeze`, and Linux refuses the seal while a writable shared mapping exists. Moving relies on the sender letting go.
- **None of it is worth starting** before `std.memory` exists and has been used by ordinary programs.

## Open questions

1. **Fixed addresses or offsets?** Offsets also work in files and on other machines, but every access costs an addition. I'd use fixed addresses, and offsets only for files and the network.
2. **How does a type with pointers inside it name its arena?** `Html` would need the pointer type as a parameter, as `Player` does in `arena_types.milo`. That is fine for a few types and tiring for many.
3. **From what size is moving cheaper than copying?** Measure it, and let the Door decide.
