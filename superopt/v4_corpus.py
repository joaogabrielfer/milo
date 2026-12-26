"""Pairs from the two translations of a C program: `v4_corpus.py <out.json> <clear.json> <fast.json> …`.

The first is close to the C code and the second is what `-O2` made of it. A function that is one
region in both, with the same name, is a pair, if it does the same for what the program had and for
made-up arguments, and Z3 can prove it.
"""

import json
import os
import random
import sys
from collections import Counter
from concurrent.futures import ProcessPoolExecutor

from merge import read, write
from v4_pairs import No, check, numbered, pair, tidy


def renamed(e, slots, ctors):
    if isinstance(e, list):
        return [renamed(x, slots, ctors) for x in e]
    if not isinstance(e, dict):
        return e
    out = {}
    for k, x in e.items():
        if k == "Local":
            out[k] = slots.get(x, x)
        elif k == "ctor_id":
            out[k] = ctors[x]
        else:
            out[k] = renamed(x, slots, ctors)
    return out


def of(files):
    out, count, r = [], Counter(), random.Random(1)
    before, after = ({}, {})
    for file, to in zip(files, (before, after)):
        for e in read(file):
            if e["stage"] == "a function":
                to.setdefault(e["milo_fn"]["name"], []).append(e)
    for name in before.keys() & after.keys():
        for a in before[name]:
            for b in after[name]:
                f, g = a["milo_fn"], b["milo_fn"]
                at = {p["name"]: p for p in f["params"]}
                if any(p["name"] not in at or at[p["name"]]["ty"] != p["ty"] for p in g["params"]):
                    count["other arguments"] += 1
                    continue
                numbers = {(n, k): c for c, n, k in a["ctors"]}
                try:
                    ctors = {c: numbers.get((n, k), c if c <= 1000 else None) for c, n, k in b["ctors"]} | {1000: 1000}
                    body = renamed(g["body"], {p["slot"]: at[p["name"]]["slot"] for p in g["params"]}, ctors)
                    body = tidy(body)
                    if numbered({**f, "body": body}) == numbered({**f, "body": tidy(f["body"])}):
                        count["the same code"] += 1
                        continue
                    whole, how = check(a, body, r)
                except (No, KeyError):
                    how = "not comparable"
                count[how] += 1
                if how in ("proven", "unknown"):
                    out.append(pair(a, {**whole, "body": numbered(whole)}, "c -O2", how == "proven"))
    return out, count


def main():
    files = sys.argv[2:]
    pairs, count = [], Counter()
    with ProcessPoolExecutor(6) as pool:
        for out, c in pool.map(of, zip(files[::2], files[1::2])):
            pairs += out
            count += c
    print(dict(count))
    write(sys.argv[1], pairs)


if __name__ == "__main__":
    os.nice(15)
    main()
