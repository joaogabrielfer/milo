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

## Usage

```bash
cd editors/tree-sitter-milo
tree-sitter generate
tree-sitter test
tree-sitter parse ../../examples/fizzbuzz.milo
```

## Editor Setup

- **Helix**: Add a `[[language]]` entry for `milo` (`file-types = ["milo"]`) pointing its grammar source at `editors/tree-sitter-milo`, and link `queries/*.scm` into `~/.config/helix/runtime/queries/milo/`.
- **Neovim (`nvim-treesitter`)**: Register a custom parser pointing at `editors/tree-sitter-milo` (`files = { "src/parser.c", "src/scanner.c" }`) and copy `queries/*.scm` into `queries/milo/`.
- **Zed**: Bundle as a local language extension referencing `editors/tree-sitter-milo` and `queries/highlights.scm`.
