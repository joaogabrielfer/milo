> **Variant:** this copy follows the [constructors proposal](../README.md). Differences from the main version are listed there; everything else is identical.

# `std` drafts

Drafts of standard modules that the language website ([`site/`](../site/README.md)) builds on. They are deliberately **general-purpose**: every Milo program gets them, and nothing in them exists only for the website. See [Roadmap, Phase 2 §4](../docs/05-roadmap.md#4-tooling-as-standard-libraries).

```text
std/
├── std.milo              the root: `std.queue` is its `queue` member
├── prelude.milo          in scope in every file
├── css.milo, html.milo, …
└── queue/
    ├── queue.milo        the public module: signature + sealed default
    └── impl/             implementation files, marked @module.visibility = $internal
        ├── two_lists.milo
        └── banker.milo
```

A module is `name.milo`, or `name/name.milo` when it has implementation files (by convention in `impl/`; internal files are marked with an attribute, not by their folder).

| Module | What it is | Implemented by |
|---|---|---|
| [`std.milo`](./std.milo) | The root: one `import` binding per module | Milo |
| [`prelude.milo`](./prelude.milo) | Standard constructors and types, `Sequence`, `Try` and their instances | Milo |
| [`css.milo`](./css.milo) | Tailwind-style utility styles as typed data, and stylesheet generation | Milo |
| [`html.milo`](./html.milo) | HTML as plain data, plus rendering to text | Milo |
| [`inspect.milo`](./inspect.milo) | `Inspect T`, how values are displayed by tools | Milo (default derived by the compiler) |
| [`milo.milo`](./milo.milo) | The compiler as a library: load, check, query | Toolchain (`@builtin`) |
| [`queue/queue.milo`](./queue/queue.milo) | Persistent FIFO queues: a sealed default and a `banker` alternative | Milo |
| [`sequence.milo`](./sequence.milo) | Generic sequence functions; the `unsnoc` view on lists | Milo |
| [`trace.milo`](./trace.milo) | Dev-mode tracing: probes, provenance, evaluation steps | Toolchain (`@builtin`) |
| [`web.milo`](./web.milo) | Browser runtime for the WebAssembly target | Toolchain (`@builtin`) |

`@builtin` declarations have no body: the toolchain provides them on every target, including WebAssembly ([§1 built-in attributes](../docs/01-syntax-and-basics.md#built-in-attributes)).

Language features these drafts assume beyond Core v0:
- **Optional module fields** (`name?: T`, read as `Option T`; exploratory) in `html.milo`'s `Attrs`.
- **Views** (`@view`) and **`Sequence`**, from this experiment: `prelude.milo`, `sequence.milo`, `queue/`, `milo.syntax`, `web.snapshot`.
- **Top-level spreads** in files, to seal a file's own contents: `queue/queue.milo`.
- **`Cell`** (Phase 2) for event handlers and live state in `web.milo`.
- Basic modules not drafted here: `std.string`, `std.list`, `std.atom` (`name: Atom -> String`), `std.fs`.
