# `std`

The standard library, written in Milo. The language website ([`site/`](../site/README.md)) builds on it, but it is deliberately **general-purpose**: nothing in it exists only for the website. See [Roadmap, Phase 2 §7](../docs/05-roadmap.md#7-tooling-as-standard-libraries).

The compiler has the modules that [`std.milo`](./std.milo) lists inside it. The others are drafts. [`reference/09`](../reference/09-standard-library.md) says how to use them, and [`tests/programs/std.milo`](../tests/programs/std.milo) tests every function.

**To add a module,** write its file, list it in `std.milo` and in `crates/milo-syntax/src/std_files.rs`, and add tests and its row in the reference. A function that Milo can't express is declared with `@builtin` and written in `crates/milo-vm/src/library.rs`. It takes one argument, so one that needs more takes a tuple and has a wrapper in Milo.

```text
std/
├── std.milo              the root: `std.queue` is its `queue` member
├── prelude.milo          in scope in every file; the compiler has it inside
├── later/prelude.milo    drafts of what the prelude gets later
├── css.milo, html.milo, …
└── queue/
    ├── queue.milo        the public module: signature + sealed default via `module :> QueueSig`
    └── impl/             implementation files (internal privacy pending)
        ├── two_lists.milo
        └── banker.milo
```

A module is `name.milo`, or `name/name.milo` when it has implementation files (by convention in `impl/`).

| Module | What it is | Implemented by |
|---|---|---|
| [`std.milo`](./std.milo) | The root: one static `import` binding per module | Milo |
| [`prelude.milo`](./prelude.milo) | `Showable`, `Error`, `Eq`, `Ord`, `Hash` and their instances, `Sequence` and `Try`, `map_err`, `unreachable`. **Not a draft:** the compiler has it inside | Milo |
| [`later/prelude.milo`](./later/prelude.milo) | What the prelude gets later: standard constructors and types | Milo |
| [`list.milo`](./list.milo), [`string.milo`](./string.milo), [`int.milo`](./int.milo), [`float.milo`](./float.milo), [`option.milo`](./option.milo), [`range.milo`](./range.milo) | Functions on the types of the prelude. **Done** | Milo, and `@builtin` for text and `Float` |
| [`atom.milo`](./atom.milo) | `name`, the text of an atom. **Done** | `@builtin` |
| [`clock.milo`](./clock.milo) | Wall-clock time through the prelude's `Clock` (`now`, `fixed`). **Done**, without `ticking` (needs `Cell`) | Milo |
| [`css.milo`](./css.milo) | Tailwind-style utility styles as single-arity constructors, and stylesheet generation. **Done** | Milo |
| [`html.milo`](./html.milo) | HTML as plain data, plus rendering to text. **Done** | Milo |
| [`inspect.milo`](./inspect.milo) | Draft. `Inspect T`, how values are displayed by tools | Milo (default derived by the compiler) |
| [`io.milo`](./io.milo) | Writers and other handlers: `discard`, `tee`, `err_to_out`, `args_from`. **Done**, without the stateful handlers (need `Cell`) | Milo |
| [`log.milo`](./log.milo) | Messages with levels, through the prelude's `Logs`. **Done** | Milo |
| [`math.milo`](./math.milo) | Constants and functions on `Float` beyond `std.float`, and `gcd`, `lcm`, `pow_int` on `Int`. **Done** | Milo, and `@builtin` for `Float` |
| [`milo.milo`](./milo.milo) | Draft. The compiler as a library: load, check, query | Toolchain (`@builtin`) |
| [`queue/queue.milo`](./queue/queue.milo) | Persistent FIFO queues: a sealed default (`module :> QueueSig`) and a `banker` alternative. **Done** | Milo |
| [`random.milo`](./random.milo) | Random numbers through `Random` and `Entropy` (`int_in`, `system_random`, `one_of`, `shuffle`). **Done**, without `seeded` (needs `Cell`) | Milo |
| [`sequence.milo`](./sequence.milo) | Generic sequence functions (`fold`, `length`, `to_list`, `equal`, `unsnoc`). **Done** | Milo |
| [`trace.milo`](./trace.milo) | Draft. Dev-mode tracing: probes, provenance, evaluation steps | Toolchain (`@builtin`) |
| [`web.milo`](./web.milo) | Draft. Browser runtime for the WebAssembly target | Toolchain (`@builtin`) |

`@builtin` declarations have no body: the toolchain provides them on every target, including WebAssembly ([§1 built-in attributes](../docs/01-syntax-and-basics.md#built-in-attributes)).

Language features the drafts assume beyond Core v0:
- **Views (`@view`)** (Phase 2) in `milo.syntax` and `web.snapshot`.
- **`Cell`** (Phase 2) for event handlers and live state in `web.milo`.
- **Internal file visibility** (exploratory) in `queue/impl/*.milo`.
- Modules not drafted here: `std.fs`, and the parts of `std.io`, `std.clock` and `std.random` that keep state (`Cell`).
