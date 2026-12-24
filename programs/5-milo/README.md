# A Milo compiler in Milo

`lexer.milo` → `parser.milo` → `compile.milo`, which turns the tree into Milo functions
`(globals, environment) -> value`. A tail call is one there too, so loops run in constant space.

- **It runs itself.** `run.json` measures the compiler, on the VM, compiling its own 1,300 lines and running that copy, which compiles and runs `samples/small.milo`.
- **What it knows:** functions with clauses, constructors, lists, tuples, blocks, `case` with guards, `is`, lambdas, text with `$( … )`, records, `|>`, `with`, holes, `import` and `use` of a whole file.
- **What it doesn't:** types (it skips them, so use `milo check` for that), functions as members of a module, `for`, ranges, error operators, sealing.
- **Constructor names are global,** so two files can't both have a `Some` with other parts.

`python3 gen.py samples/queens.milo` and `milo run main.milo` run another program.
