"""Where the Milo of a program first differs from the C code: `where.py <directory> <name>`."""
import sys
from pathlib import Path

import corpus

root, name = Path(sys.argv[1]).resolve(), sys.argv[2]
if name in corpus.PROGRAMS:
    flags, files = corpus.files_of(root, name)
else:
    f = dict(corpus.algorithms(root))[name]
    flags, files = corpus.algorithm(f)


def same(n):
    r = corpus.one(root, name, [*flags, f"-DFIRST_NOTES={n}"], files)
    return r["clear"]["ok"]


low, high = 0, 1
while high < 1 << 20 and same(high):
    low, high = high, high * 2
while high - low > 1:
    mid = (low + high) // 2
    low, high = (mid, high) if same(mid) else (low, mid)
print(f"note {high} is the first that differs")
