# Direction: milOS (Capability Microkernel + Live Image)

**Status:** long-term North Star / design record (post-Phase 2). Not a Core v0 language proposal; nothing in `docs/` depends on it. Noted on the [roadmap](../../docs/05-roadmap.md#long-term-north-star-milos) (approved 2026-12-21).
- **Start with [`plan.html`](./plan.html)** (open it in a browser): the illustrated plan, with the hard problems, feasibility, and the hosted version for Linux.
- **One use of Milo, not its focus.** The language gets a feature only if ordinary programs want it too, and no compiler milestone waits for milOS.
- **Memory:** [`memory.md`](./memory.md) proposes how the kernel and Milo's own memory design fit together (waiting for review).
- Examples use **Core v0 syntax** from [`docs/`](../../docs/README.md), plus Phase 2 `LinearType`, `Cell`, `Drop`, and hypothetical `std.os` Door primitives.

## Summary

Milo's core primitives—first-class modules, `:>` opaque sealing, effects as capabilities, `LinearType` + `Drop`, `Inspectable`, `std.milo` as a library, and signature-checked live reload—map directly onto a **capability microkernel with Solaris-style Doors and a Common Lisp–style live userspace image**.

The target is **not** a mainstream Windows/Linux desktop replacement (GPU/Wi-Fi drivers and porting browsers are hundred-engineer-year sinks). It is a realistic two-stage North Star:
1. **Stage 1 (hosted on Linux/macOS, post-Phase 2):** run the entire live environment, Milo shell, declarative `.milo` config, typed IPC services, and hot reload in userspace on top of a host OS—zero hardware drivers, daily-drivable immediately.
2. **Stage 2 (bare-metal microkernel in QEMU / VirtIO + select hardware):** a ~10k LOC Rust microkernel (Mezzano / Hubris / Oberon scale) swapping in directly behind `Interacts`.

---

## 1. Architecture: Tiny Microkernel + Live Userspace Image

To get the Common Lisp / Smalltalk live-image experience without Symbolics Genera's single-unprotected-address-space fragility, the OS splits cleanly into two halves:

- **The Microkernel (tiny, static, native binary):** handles only hardware MMU address spaces, capability tables (CSpaces), **Doors** (fast synchronous cross-process IPC + capability transfer), async completion rings (`io_uring`-style), hardware interrupt/MMIO forwarding, and Copy-on-Write image checkpointing.
- **The Live System Image (userspace, compiled Milo):** drivers (`nvme`, `nic`, `gpu`, `hid`), filesystem, network stack, window compositor, typed service registry, shell/REPL, `std.milo` compiler, and apps. Every service lives behind a typed Door, so crashes isolate cleanly and services hot-reload without rebooting.

### Kernel objects (6 total, referenced only by unforgeable `CapId`)

| Kernel object | Role | Rights |
|---|---|---|
| **`Domain`** | Isolated address space (page table + CSpace + fault supervisor Door) | `Inspect`, `Spawn`, `SwapImage`, `Revoke` |
| **`Door`** | Synchronous cross-domain entry point (target `Domain`, entry IP, kernel-protected 64-bit **badge**) | `Call`, `Mint`, `Grant` |
| **`Frame`** | Physical memory page(s) (4 KB / 2 MB) for heaps or zero-copy linear IPC | `Read`, `Write`, `Exec`, `Move` |
| **`Ring`** | Shared-memory async submission/completion ring (`io_uring`-style) | `Submit`, `Complete` |
| **`Irq` / `Mmio`** | Hardware interrupt line or device register range (granted *only* to drivers) | `Wait`, `Ack`, `Map` |
| **`Budget`** | Scheduling quantum + monotonic timer (seL4 MCS–style CPU capability) | `Read`, `Donate`, `Split` |

[`memory.md`](./memory.md) proposes replacing `Frame` with `Memory` (pages you own) and `Region` (pages in use, at one fixed address), so that Milo programs can pass structures without encoding them.

### Syscall surface (7 total)

1. **`door_call(door, regs[6], caps[4], deadline)`:** saves caller registers, switches address space (using PCID/ASID to keep TLB warm), passes up to 6 words in registers + up to 4 capabilities, loads the unforgeable `badge`, and runs the server on the caller's `Budget` (no scheduler bounce). Returns `Err $timeout` on deadline expiry.
2. **`door_reply_wait(reply_cap, regs[6], caps[4])`:** replies to caller and parks for the next Door call in one kernel transition (L4/seL4 fast path).
3. **`cap_op(Mint | Move | Drop | Revoke, …)`:** attenuate/badge a Door (`Mint`), linearly transfer (`Move`), release (`Drop`—notifies server with `$peerDropped` when last ref dies or process crashes), or recursively invalidate all derived capabilities (`Revoke`—instant kill switch).
4. **`mem_map` / `mem_unmap`:** map/unmap a `Frame`; moving a `Frame` over a Door atomically unmaps from sender and maps into receiver (**zero-copy linear page transfer**).
5. **`ring_enter(ring, to_submit, min_complete)`:** flush batched async I/O and park fiber until completions arrive.
6. **`domain_op(Create | SwapImage | Suspend | Inspect, …)`:** spawn domains, or atomically swap code pages and Door entry tables while preserving heap/`Cell` pages for live reload.
7. **`checkpoint(store_cap)`:** pause domains at clean fiber yield points, mark dirty pages Copy-on-Write (EROS-style), and flush the delta + CSpace graph to disk.

### Canonical Door ABI & hybrid isolation
- **Wire ABI:** primitives, atoms, tags, and `CapId`s travel in CPU registers; composite values sit in a linear `Frame` using pointer-free offset encoding (Cap'n Proto / rkyv style). Every Door carries its signature plus a hash of it. Equal hashes are the fast path; a hash can't show subtyping, so otherwise `std.milo` compares the full signatures.
- **Hybrid isolation:** untrusted binaries, C FFI, and drivers run in hardware MMU domains; verified Milo binaries can optionally run in lightweight software-isolated domains (Singularity/Midori style) with zero TLB flush on Door calls.
- **Userspace fibers:** every domain runs an M:N fiber scheduler over `ring_enter` and Doors, avoiding `async`/`await` coloring.

---

## 2. Userspace Design Principles

### Standardized opaque units (`Duration`, `ByteSize`)
OS APIs never accept bare `Int` for time or memory sizes. Units are **opaque `:>` types built with plain functions (`seconds 5`, `ms 500`, `mib 64`), not raw constructors**:
- Raw constructors (`Seconds 5` vs `Milliseconds 5000`) would break structural `Eq` (`Seconds 5 != Milliseconds 5000`), leak representation, and add tag overhead.
- Opaque `:>` modules normalize into a single unboxed canonical `Int` (nanoseconds for `Duration`, bytes for `ByteSize`), so `seconds 5 == ms 5000` is `True` in O(1) and `sleep 5000` is a compile error.
- Phase 2 `@view` can still offer structured decomposition (e.g. `HMS h m s`) when matching is wanted. See [`std/time.milo`](./std/time.milo).

### Fully declarative system configuration
Like NixOS / GNU Guix, the OS state (installed Doors, services, capability grants, network rules, keybindings) lives in `.milo` files (`system.milo`) compiled into atomic generations.
- Imperative-looking shell commands (`pkg.install "ripgrep"`, `net.allow_host docs_srv "api.milo.dev"`) edit a structured, machine-editable manifest (`manifest.milo`) via `std.milo` spans (avoiding fragile AST round-tripping through arbitrary user control flow in `system.milo`), type-check the change, and hot-swap only the affected Doors.

### Milo as the shell, external programs as typed Doors
Installed programs register as typed Door modules in the OS `Registry`, invoked in the Milo shell like ordinary modules:

```text
// Status-returning commands need no `?` (loose propagation / REPL error display):
git.commit { message = "add units"; all = True }
npm.run "dev" { watch = True }

// Structured return values pipe directly into Milo functions:
rg.search "Showable" "./docs" |> filter (\m => m.line < 50)

// Use `?` only when unwrapping a Fallible value into a binding:
docs := registry.lookup.{DocsControl} "docs.control" ?
docs.stats ()
```

- **String-quoting ergonomics:** keep `.milo` syntax strictly quoted (never add fragile Bash barewords to the core language). Solve shell friction with atoms/option modules (`$main`, `{ all = True }`) and smart REPL Tab-completion that auto-inserts quoted paths.

### Interactive recovery—at runtime and compile time
- **Runtime restarts (dev mode):** hitting `todo`, `panic`, or `!!` in a supervised Door pauses the fiber instead of killing the domain, opening a live inspector to supply a value, edit & hot-reload the function, and retry the frame.
- **Compile-error recovery:** because `std.milo` is incremental, a compile error in one declaration can jump directly to `err.span` for an inline fix and resume building—or in dev mode lower the broken expression into a typed error hole (Hazel style), running the rest of the program and pausing only if execution reaches that hole.

---

## 3. Comparison & Honest Drawbacks

- **Lineage:** borrows CSpace, badges, `ReplyRecv`, and MCS budgets from **seL4**; synchronous cross-domain calls from **Solaris Doors** and **QNX**; linear zero-copy IPC from **Singularity / Midori**; typed services from **Fuchsia** and **Plan 9**; COW image checkpoints from **EROS / KeyKOS**; declarative generations from **NixOS / Guix**; and live interactive recovery from **Symbolics Genera / Mezzano / Hazel**.
- **Drawbacks to keep in mind:**
  - **POSIX compatibility cliff:** legacy Linux/npm apps require a compatibility shim or microVM behind a Door.
  - **Hardware driver burden:** only practical at VirtIO + select hardware scale unless a large community forms.
  - **Live state migration:** hot-swapping code with a compatible signature is automatic, but changing internal `Cell` layouts still needs explicit migration code.
  - **Checkpointing large ephemeral buffers:** streaming video/DB caches need explicit non-checkpointed memory regions so COW snapshots don't thrash storage.

---

## 4. Hosted milOS: the Linux app (epilogue of `plan.html`)

The version worth building first: a daily environment on Linux that mixes Neovim, Emacs, desktop apps and milOS.

- **Server and clients (from [Rex](https://www.superlogical.com/rex)):** a server owns sessions, windows attach to it. Read Rex's program status protocol. A block shows a *value*; a terminal is one kind of value.
- **Neovim is embedded, not ported:** run the user's own `nvim --embed` with their own `init.lua`. Neovim keeps its own splits inside one block; a small plugin joins focus, sending code, and opening files. Hand-written terminal and REPL management moves to milOS.
- **Agents are programs with grants:** one worktree and one host per task, connected through the Agent Client Protocol. Its permission requests are cooperative, so the Linux sandbox still enforces the limits.
- **T3 Code is shown in a block, not ported.** A small agent block of our own comes later.
- **Order:** REPL that shows values, session server, Neovim block, drawn inspector, agents, typed programs. The first step needs M5. Only the Neovim block is worth prototyping earlier.

## Files

| File | What |
|---|---|
| `README.md` | This design record |
| `plan.html` | The illustrated plan: self-contained page with a demonstration shell, feasibility, and the Linux app |
| `memory.md` | How the kernel's memory and `experiments/memory` fit together, and what that would ask of Milo |
| `std/time.milo` | Opaque `Duration` (`seconds`, `ms`, `ns`) and `ByteSize` (`kib`, `mib`, `gib`) examples |
| `examples/live_notes.milo` | End-to-end sandboxed plugin server using Doors, linear `Page` IPC, `Duration`/`ByteSize`, capability wrapping, and live REPL hot-reload |

## What changed in `docs/`

- **`docs/05-roadmap.md`:** a short *Long-Term North Star: milOS* section after *Direction: Docs as a Program and a Live Environment*. Nothing else in `docs/` changes.
