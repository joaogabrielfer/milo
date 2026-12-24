"""Writes data.milo: the files of a program as lists of character codes, each after what it imports.

`python3 gen.py <main file> [--in-itself]`, where `--in-itself` makes the compiler run itself, which runs the program.
"""

import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
files, paths = [], {}


def visit(path, name):
    path = path.resolve()
    paths.setdefault(path, set()).add(name)
    if any(path == f for f, _ in files):
        return
    text = path.read_text()
    for found in re.findall(r'^(?:use|\w+ := import) "(.+?)"', text, re.M):
        visit(path.parent / found, found)
    files.append((path, text))


def write(main):
    files.clear(), paths.clear()
    visit(main, "main")
    with open(HERE / "data.milo", "w") as out:
        out.write("files := [\n")
        for f, text in files:
            names = ", ".join(f'"{n}"' for n in sorted(paths[f]))
            codes = [c if c < 128 else 63 for c in text.encode("latin-1", "replace")]
            out.write(f"([{names}], [\n")
            for i in range(0, len(codes), 100):
                out.write(", ".join(map(str, codes[i : i + 100])) + ",\n")
            out.write("]),\n")
        out.write("]\n")


write(Path(sys.argv[1]))
if "--in-itself" in sys.argv:
    write(HERE / "main.milo")
