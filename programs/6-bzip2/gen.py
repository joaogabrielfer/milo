"""Writes data.milo: a text to pack, and the same text packed by bzip2, as words of four bytes."""

import bz2
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE = 20_000
text = b"".join(f.read_bytes() for f in sorted((HERE / "../../docs").glob("*.md")))[:SIZE]
packed = bz2.compress(text, 1)
(HERE / "out").mkdir(exist_ok=True)
(HERE / "out/text").write_bytes(text)
(HERE / "out/text.bz2").write_bytes(packed)


def words(data):
    data += b"\0" * (-len(data) % 4)
    w = [str(int.from_bytes(data[i : i + 4], "little")) for i in range(0, len(data), 4)]
    return "[\n" + "".join("    " + ", ".join(w[i : i + 8]) + ",\n" for i in range(0, len(w), 8)) + "]\n"


(HERE / "data.milo").write_text(f"size := {len(text)}\ntext := {words(text)}\npacked_size := {len(packed)}\npacked := {words(packed)}")
