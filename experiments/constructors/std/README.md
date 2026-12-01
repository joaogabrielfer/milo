> **Variant:** this copy follows the [constructors proposal](../README.md). Differences from the main version are listed there; everything else is identical.

# `std` drafts

Drafts of standard modules that the language website ([`site/`](../site/README.md)) builds on. They are deliberately **general-purpose**: every Milo program gets them, and nothing in them exists only for the website. See [Roadmap, Phase 2 §4](../docs/05-roadmap.md#4-tooling-as-standard-libraries).

| Module | What it is | Implemented by |
|---|---|---|
| [`html.milo`](./html.milo) | HTML as plain data, plus rendering to text | Milo |
| [`inspect.milo`](./inspect.milo) | `Inspect T`, how values are displayed by tools | Milo (default derived by the compiler) |
| [`milo.milo`](./milo.milo) | The compiler as a library: load, check, query | Toolchain (`@builtin`) |
| [`trace.milo`](./trace.milo) | Dev-mode tracing: probes, provenance, evaluation steps | Toolchain (`@builtin`) |
| [`web.milo`](./web.milo) | Browser runtime for the WebAssembly target | Toolchain (`@builtin`) |

`@builtin` declarations have no body: the toolchain provides them on every target, including WebAssembly ([§1 built-in attributes](../docs/01-syntax-and-basics.md#built-in-attributes)).

Language features these drafts assume beyond Core v0:
- **Optional module fields** (`name?: T`, read as `Option T`; exploratory) in `html.milo`'s `Attrs`.
- **`Cell`** (Phase 2) for event handlers and live state in `web.milo`.
- Basic modules not drafted here: `std.string`, `std.list`, `std.atom` (`name: Atom -> String`), `std.fs`.
