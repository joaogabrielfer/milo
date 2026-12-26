"""Puts harvests together: `merge.py <out.json> <harvest.json>…`. Equal code becomes one entry, with
how often it ran in all of them. Works for both schemas. With `.gz` at the end it is packed."""

import gzip
import json
import sys
from pathlib import Path


def key(e):
    if "core_tokens" in e:
        return tuple(e["core_tokens"])
    f = e["milo_fn"]
    return json.dumps([[p["ty"] for p in f["params"]], f["body"]], sort_keys=True)


def text(entries):
    return "[\n" + ",\n".join(json.dumps(e, separators=(",", ":")) for e in entries) + "\n]\n"


def write(path, entries):
    if str(path).endswith(".gz"):
        # Without the time, so that the same data is the same file.
        Path(path).write_bytes(gzip.compress(text(entries).encode(), 9, mtime=0))
    else:
        Path(path).write_text(text(entries))


def read(path):
    data = Path(path).read_bytes()
    return json.loads(gzip.decompress(data) if str(path).endswith(".gz") else data)


def main():
    entries = {}
    for path in sys.argv[2:]:
        for e in read(path):
            k = key(e)
            had = entries.get(k)
            if had is None:
                entries[k] = e
                continue
            # The code goes with its samples and its bounds: they are of one place.
            best = e if had["runs"] == 0 and e["runs"] else had
            entries[k] = {**best, "runs": had["runs"] + e["runs"], "programs": sorted({*had["programs"], *e["programs"]})}
    all = sorted(entries.values(), key=lambda e: -e["runs"])
    write(sys.argv[1], all)
    print(f"{len(all)} entries, {sum(e['runs'] > 0 for e in all)} of them ran, {sum(e['runs'] for e in all):,} times")


if __name__ == "__main__":
    main()
