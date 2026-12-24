"""Puts harvests together: `merge.py <out.json> <harvest.json>…`. Equal code becomes one entry, with
how often it ran in all of them."""

import json
import sys
from pathlib import Path

entries = {}
for path in sys.argv[2:]:
    for e in json.loads(Path(path).read_text()):
        key = tuple(e["core_tokens"])
        had = entries.get(key)
        if had is None:
            entries[key] = e
            continue
        # The code goes with its samples.
        best = e if had["runs"] == 0 and e["runs"] else had
        entries[key] = {**best, "runs": had["runs"] + e["runs"], "programs": sorted({*had["programs"], *e["programs"]})}
all = sorted(entries.values(), key=lambda e: -e["runs"])
Path(sys.argv[1]).write_text("[\n" + ",\n".join(json.dumps(e, separators=(",", ":")) for e in all) + "\n]\n")
print(f"{len(all)} entries, {sum(e['runs'] > 0 for e in all)} of them ran, {sum(e['runs'] for e in all):,} times")
