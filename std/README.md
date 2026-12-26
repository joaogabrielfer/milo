# `std` drafts

Drafts of standard modules that the language website ([`site/`](../site/README.md)) builds on. They are deliberately **general-purpose**: every Milo program gets them, and nothing in them exists only for the website. See [Roadmap, Phase 2 §7](../docs/05-roadmap.md#7-tooling-as-standard-libraries).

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
| [`css.milo`](./css.milo) | Tailwind-style utility styles as single-arity constructors, and stylesheet generation | Milo |
| [`html.milo`](./html.milo) | HTML as plain data, plus rendering to text | Milo |
| [`inspect.milo`](./inspect.milo) | `Inspect T`, how values are displayed by tools | Milo (default derived by the compiler) |
| [`milo.milo`](./milo.milo) | The compiler as a library: load, check, query | Toolchain (`@builtin`) |
| [`queue/queue.milo`](./queue/queue.milo) | Persistent FIFO queues: a sealed default (`module :> QueueSig`) and a `banker` alternative | Milo |
| [`sequence.milo`](./sequence.milo) | Generic sequence functions (`fold`, `length`, `to_list`, `equal`, `unsnoc`) | Milo |
| [`trace.milo`](./trace.milo) | Dev-mode tracing: probes, provenance, evaluation steps | Toolchain (`@builtin`) |
| [`web.milo`](./web.milo) | Browser runtime for the WebAssembly target | Toolchain (`@builtin`) |

`@builtin` declarations have no body: the toolchain provides them on every target, including WebAssembly ([§1 built-in attributes](../docs/01-syntax-and-basics.md#built-in-attributes)).

Language features these Phase 2 drafts assume beyond Core v0:
- **Views (`@view`)** (Phase 2) in `milo.syntax` and `web.snapshot`.
- **`Cell`** (Phase 2) for event handlers and live state in `web.milo`.
- **Internal file visibility** (exploratory) in `queue/impl/*.milo`.
- Basic modules not drafted here: `std.list`, `std.string`, `std.int`, `std.float`, `std.atom` (`name: Atom -> String`), `std.option`, and the Phase 2 effect libraries (`std.io`, `std.fs`, `std.log`, `std.clock`, `std.random`).
