# The website, on the compiler before M5

[`site/`](../../site) and the parts of `std/html.milo` and `std/css.milo` that it needs, ported to what the compiler runs today. `python3 gen.py --write` makes the pages in `out/`.

**What had to change:**

| In `site/` and `std/` | Here | Until |
|---|---|---|
| `examples.x.@meta` | `gen.py` asks the compiler for the source, type and error of each example | `.@source`, `.@diagnostics` |
| `milo.tokens` | The lexer of [`5-milo`](../5-milo), so the colours come from Milo too | `std.milo` |
| Atoms as CSS classes (`class = $card`) | `String`s | `std.atom.name` |
| `render` escapes text | Text goes in as it is, and only code is escaped, from character codes | Strings that can be taken apart |
| `fs.write` | The program prints the pages, and `gen.py` cuts them | M5 |

**What the drafts get wrong,** whatever the milestone:
- `attrs.css ?? []` isn't allowed on an optional field (`$optionalField`). A pattern takes it out: `render_attrs { class?: String; css: List Style = [] } := …`.
- `{ ..u; prefixes := … }` needs `=` where the type is known, and the lambda `\u => { ..u; … }` has to say what `u` is.
- `Base :: Style \ (On Any Any | At Any Any)` should work, and doesn't: the checker keeps `On`. This is a bug in the checker.
