"""What main.milo prints, by Python's bz2 (which is the C library)."""

import bz2
from pathlib import Path

out = Path(__file__).resolve().parent / "out"


def report(name, data):
    total = 0
    for b in data:
        total = (total * 31 + b) % 1000000007
    print(name, len(data), total)


report("pack", bz2.compress((out / "text").read_bytes(), 1))
report("unpack", bz2.decompress((out / "text.bz2").read_bytes()))
