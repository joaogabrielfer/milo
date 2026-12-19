# tree-sitter-milo

Tree-sitter grammar, external layout/comment scanner, and editor queries (`highlights.scm`, `locals.scm`, `indents.scm`) for **Milo (Core v0)**.

## Features

- Full Core v0 grammar: definitions (`:=` / `=`), declarations, constructors (`::=` and standalone heads), modules, signatures, sealing (`:>`), option modules (`?:`, defaults, `=name` puns, `..` spreads), implicits (`.{ ... }`, `implicit T = ...`), `case`/`with`/`is`, ranges, `for`, blocks, pipes, holes, string interpolation (`$(...)`), and attributes (`@doc`, `@module.doc`, `///`).
- External C scanner (`src/scanner.c`) supporting:
  - Nestable block comments (`/* outer /* inner */ still comment */`).
  - Layout-aware item/member separation at file top level and inside `{ ... }` / `.{ ... }` (keeping `(...)` blocks explicit-`;` and layout-free).
- Editor queries in `queries/`:
  - `queries/highlights.scm` — syntax highlighting
  - `queries/locals.scm` — local scopes and references
  - `queries/indents.scm` — auto-indentation

## Highlighting conventions

The captures follow nvim-treesitter's names, so any colour scheme works. When two patterns capture the same node, the later one wins (Neovim and the `tree-sitter` CLI agree on this).

| What | Capture | Example |
|---|---|---|
| Called function | `@function.call` | `is_odd 1000`, `10 \|> transform`, `parse >> validate`, `std.list.fold xs` |
| Function definition | `@function` | `double x := …`, `area: Shape -> Float` |
| Value binding | `@variable` | `odd := is_odd 1000` |
| Parameter | `@variable.parameter` | `double x`, `\x => …`, `.{S: Showable 'T}`, `{ port := 80 }` |
| Module member | `@property` / `@function.method` | `{ port := 80; push q x := … }` |
| Module | `@module`, `@module.builtin` | `std.list`, `lib := import "…"`, `geo.Circle` |
| Constructor | `@constructor` | `Circle r`, `None`, `map Some xs` |
| Type | `@type`, `@type.builtin`, `@type.definition` | `Shape`, `Int`, `Shape ::= …` |
| String text | `@string` | Only the text: code inside `$( … )` keeps its own highlighting |
| Error operators | `@keyword.exception` | `?`, `?!`, `!!`, `todo` |

Highlighting is syntactic, so a function passed as a value (`map _ area`) reads as a variable. The language server will colour those through semantic tokens.

## Usage

```bash
cd editors/tree-sitter-milo
tree-sitter generate
tree-sitter test        # parse corpus (test/corpus) + highlight assertions (test/highlight)
tree-sitter parse ../../examples/fizzbuzz.milo
```

## Editor Setup

- **Helix**: Add a `[[language]]` entry for `milo` (`file-types = ["milo"]`) pointing its grammar source at `editors/tree-sitter-milo`, and link `queries/*.scm` into `~/.config/helix/runtime/queries/milo/`.
- **Neovim (`nvim-treesitter`)**: Register a custom parser pointing at `editors/tree-sitter-milo` (`files = { "src/parser.c", "src/scanner.c" }`) and copy `queries/*.scm` into `queries/milo/`.
- **Zed**: Bundle as a local language extension referencing `editors/tree-sitter-milo` and `queries/highlights.scm`.
