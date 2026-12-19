> **Variant:** this copy follows the [constructors proposal](../README.md). Differences from the main version are listed there; everything else is identical.

# The Milo website

The language website (reference, tour, and API docs) is a Milo program. It does three jobs at once:

1. **Website:** pages are `std.html` values, rendered to static HTML by `main.milo`.
2. **Test suite:** every example on every page is a real declaration. Building the site type-checks all of them, and `milo test site/` checks every `@expect` and `@expect_error`. The docs can't drift from the language, and the reference doubles as the conformance suite.
3. **Live environment:** `live.milo` compiles the same pages to WebAssembly. In the browser they become a Common Lisp-style environment, where the program is in front of you: code re-checks and re-runs as you edit, values appear inline, and the page can show the code that built it.

## Ground rule: only general features

The site must be implementable in Milo using features **every** Milo program gets. When the site needs something that doesn't exist, it becomes a language or toolchain feature, specified in [`docs/`](../docs/README.md) and drafted in [`std/`](../std/README.md), never a special case for the website.

| The site needs… | General feature | Specified in | Status |
|---|---|---|---|
| To show a declaration's code | `.@source`, `.@span`, `.@meta` | [§1 metadata](../docs/01-syntax-and-basics.md#compiler-provided-fields) | Core v0 |
| To show real compiler errors | `@expect_error`, `.@diagnostics` | [§1 metadata](../docs/01-syntax-and-basics.md#built-in-attributes) | Core v0 |
| To test examples | `@expect`, `@test`, `milo test` | [§1 metadata](../docs/01-syntax-and-basics.md#built-in-attributes) | Core v0 |
| To hide setup code | `@hidden` | [§1 metadata](../docs/01-syntax-and-basics.md#built-in-attributes) | Core v0 |
| HTML | `std.html` | [std/html.milo](../std/html.milo) | Phase 2 |
| Attribute literals like `{ class := $x }` | Optional module fields (`name?: T`) | [§5 exploratory](../docs/05-roadmap.md#exploratory--future-research) | Exploratory |
| Highlighting, hovers, overlays | `std.milo` (compiler as a library) | [std/milo.milo](../std/milo.milo) | Phase 2 |
| Running in the browser | WebAssembly target, `std.web` | [std/web.milo](../std/web.milo) | Phase 2 |
| Inline values, steps, click-to-source | `std.trace` (dev-mode tracing) | [std/trace.milo](../std/trace.milo) | Phase 2 |
| Utility styling | `std.css`, the `css` attribute | [std/css.milo](../std/css.milo) | Phase 2 |
| Custom value views | `Inspect T` | [std/inspect.milo](../std/inspect.milo) | Phase 2 |
| Editable snippets, UI state | `Cell` | [§5 Phase 2](../docs/05-roadmap.md#1-explicit-local-mutation-cell-and-slot) | Phase 2 |
| Exercises | `todo` holes that pause and resume | [§5 Phase 2](../docs/05-roadmap.md#3-interactive-development-todo-stdrepl-live-reload) | Phase 2 (v0 candidate) |
| Re-running only what changed | Live reload by dependency, stable abstract types | [§5 Phase 2](../docs/05-roadmap.md#3-interactive-development-todo-stdrepl-live-reload) | Phase 2 |
| Knowing what is safe to re-run | Algebraic effects | [§5 exploratory](../docs/05-roadmap.md#exploratory--future-research) | Exploratory |

## Layout

```text
site/
├── main.milo              static build: renders every page to out/
├── live.milo              live mode: same pages, compiled to WebAssembly
├── pages.milo             every page, in navigation order
├── style.css
├── lib/
│   ├── layout.milo        Page type, navigation, document shell
│   ├── snippet.milo       declaration → highlighted code, hover cards, overlays, diagnostics
│   └── exercise.milo      todo-based exercises checked by a hidden solution's @expect
└── content/
    ├── index.milo
    └── tour/
        ├── definitions.milo
        ├── errors.milo
        └── views.milo
```

Each content file has the same shape: an `examples` module holding the code the page shows, and a `page: Page` that arranges prose and snippets.

```text
examples := {
    @expect = [2, 4, 6]
    doubled := [1, 2, 3] |> map (_ * 2)
}

page: Page = {
    …
    body = [
        p {} "Hover over any name to see its type:",
        snippet examples.doubled.@meta,
    ]
}
```

## How a snippet is rendered

```text
examples.doubled.@meta ──► snippet ──► milo.load (the page's own file, cached)
   source, span,              │
   diagnostics                ├─► milo.tokens  ──► <span class="function">map</span> …
                              ├─► milo.hover   ──► hover card: type, docs, implicit resolutions
                              ├─► milo.facts   ──► overlays: inferred types, implicits, propagation
                              └─► .@diagnostics ─► the compiler's real message (for @expect_error)
```

Bindings excluded by `@expect_error` have no value but keep their metadata, so `examples.z.@meta` works even though `examples.z` doesn't exist at runtime.

## Stages

Each stage only uses features from the table above. Stages 1–2 work as a static site; stages 3+ run in the browser.

| Stage | What the reader gets | Needs |
|---|---|---|
| 1. Static site | Pages, highlighted snippets, real error messages; the build is the test suite | metadata, `std.html`, `std.milo.tokens`, optional fields |
| 2. Revealing the compiler | Hover cards (types, docs, resolved implicits); overlays for inferred types, implicit elaboration, and error propagation; a "show elaborated" toggle | `std.milo` hover/facts/elaborate |
| 3. Live pages | Pages mounted in the browser; alt-click any element to see the Milo code that built it | WebAssembly target, `std.web`, `std.trace.origin` |
| 4. Editable snippets | Edit any example: it re-checks and re-runs, values show inline, `probe` shows intermediate values, diffs against the original, shareable links | `Cell`, `milo.edit`, `milo.run`, `std.trace` |
| 5. Exercises | Holes that pause on `todo`, show the expected type and eligible implicits, and grade with `@expect` | `todo` |
| 6. Seeing execution | Step-by-step evaluation, error trails (which `?` an error passed through), effect timeline, type-driven widgets (dropdowns for atom unions, sliders for numbers) | `std.trace` steps/events, `Inspect` |
| 7. Sessions | Hot reload that keeps `Cell` state; saving and sharing a workspace | live reload, serializable values |

## The engine

The compiler and toolchain will be written in **Rust**, but none of that code exists yet. These are the pieces the site relies on, all of them general:

- **An incremental, query-based compiler** shared by the CLI, the language server, and `std.milo`, so one engine answers every hover, wherever it's asked.
- **A development-mode interpreter** that records provenance and evaluation traces for `std.trace`, and pauses on `todo`.
- **A WebAssembly build of the toolchain itself**, so any Milo program running in a browser can load and check Milo code.

## Open questions

- `p { class := $text }`: the local definition rule makes attribute literals use `:=`. It might be worth an exception for module literal arguments ([§5 open questions](../docs/05-roadmap.md#open-design-questions)).
- Optional fields: is `name?: T` (read as `Option T`) the right syntax, or should fields have default values?
- Should `todo` move into Core v0, since exercises are the most direct way to teach the language?
- CSS: `style.css` holds the base styles and code highlighting; navigation and headings use `std.css` utilities. Should the rest move to utilities too?
