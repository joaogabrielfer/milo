"""Writes data.milo: what the compiler says about each example, as `.@meta` will in Milo itself."""

import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
MILO = str(HERE.parents[1] / "target/release/milo")


def milo(*args):
    return subprocess.run([MILO, *args], capture_output=True, text=True, cwd=HERE / "content")


def codes(text):
    return "[" + ", ".join(str(ord(c)) if ord(c) < 128 else "63" for c in text) + "]"


out = []
for file in sorted((HERE / "content").glob("*_examples.milo")):
    page = file.stem.removesuffix("_examples")
    types = dict(re.findall(r"^(\w+) : (.*)$", milo("dump", "types", file.name).stdout, re.M))
    out.append(f"{page} := {{")
    # What belongs together has no empty line in it.
    for part in file.read_text().strip().split("\n\n"):
        lines = part.split("\n")
        source = "\n".join(l for l in lines if not l.startswith("@"))
        name = re.search(r"^(\w+)", re.sub(r"^///.*\n", "", source, flags=re.M))[1]
        if " := import" in source or source.startswith("use "):
            continue
        error = ""
        if "@expect_error" in part:
            with tempfile.NamedTemporaryFile("w", suffix=".milo", dir=HERE / "content") as t:
                t.write(file.read_text().replace(part, source))
                t.flush()
                error = milo("check", t.name).stderr.split("\n")[0]
                assert error.startswith("error"), (name, error)
        expect = re.search(r"@expect = (.*)", part)
        fields = {"source": source, "ty": types.get(name, ""), "error": error, "expect": expect[1] if expect else ""}
        name = name.lower()
        out.append(f"    {name} := {{ " + "; ".join(f"{k} := {codes(v)}" for k, v in fields.items()) + " }")
    out.append("}")
(HERE / "data.milo").write_text("\n".join(out) + "\n")

if "--write" in sys.argv:
    pages = subprocess.run([MILO, "run", "main.milo"], capture_output=True, text=True, cwd=HERE, check=True).stdout
    for page in pages.split("=== ")[1:]:
        path, html = page.split("\n", 1)
        (HERE / "out" / path).parent.mkdir(parents=True, exist_ok=True)
        (HERE / "out" / path).write_text(html)
    (HERE / "out/style.css").write_text((HERE / "../../site/style.css").read_text() + ".string { color: var(--implicit); }\n.number { color: var(--atom); }\n")
