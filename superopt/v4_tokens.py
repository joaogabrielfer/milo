"""Adds the tokens of the model where it can express the code: `v4_tokens.py <file.json> …`, in place.

A harvest gets `core_tokens` and `type_tokens`. A pair gets `before`, `after` and `type_tokens`, which
is what `data-gen --pairs-json` takes as always equal. That is only true if the proof holds without
the bounds, and for any other number in place of those that the vocabulary doesn't have. The others
get `bounded` instead: the same with the bounds that they need. Both have a last argument for each
number that isn't in the vocabulary (`constants`).
"""

import json
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from merge import read, write
from v4lib import prove

TOOL = Path(__file__).resolve().parent / "target/release/milo-superopt"


class No(Exception):
    pass


def type_of(t):
    if t in ("Int", "Bool"):
        return t
    if t == "Opaque":
        raise No
    (k, x), = t.items()
    if k == "Tuple" and len(x) == 2:
        return {"Pair": [type_of(x[0]), type_of(x[1])]}
    if k == "Adt":
        ts = [ts for c, ts in x if c == 2]
        if len(ts) == 1 and all(c in (2, 3) for c, _ in x):
            return {"Option": type_of(ts[0][0])}
    raise No


class Core:
    """The same with only what the first version of `MiloFn` has."""

    def __init__(self):
        self.next = 4000

    def slot(self):
        self.next += 1
        return self.next

    def go(self, e):
        (k, x), = e.items()
        go = self.go
        match k:
            case "Int" | "Bool" | "Local": return e
            case "Unary": return {k: {"op": x["op"], "expr": go(x["expr"])}}
            case "Binary": return {k: {"op": x["op"], "lhs": go(x["lhs"]), "rhs": go(x["rhs"])}}
            case "If" | "Select": return {"If": {n: go(x[n]) for n in ("cond", "then_branch", "else_branch")}}
            case "Tuple" if len(x) == 2: return {k: [go(y) for y in x]}
            case "TupleGet": return {k: {"tuple": go(x["tuple"]), "index": x["index"]}}
            case "MakeCtor" if x["ctor_id"] in (2, 3): return {k: {**x, "args": [go(y) for y in x["args"]]}}
            case "Block": return {k: {"stmts": [{"StoreLocal": {"slot": s["StoreLocal"]["slot"], "value": go(s["StoreLocal"]["value"])}} for s in x["stmts"]], "result": go(x["result"])}}
            case "Case": return self.case(go(x["scrutinee"]), x["branches"])
        raise No

    def case(self, v, branches):
        if any(b["guard"] for b in branches):
            raise No
        pats = [b["pat"] for b in branches]
        if any(isinstance(p, dict) and "Ctor" in p for p in pats):
            for p in pats:
                if p != "Wild" and not ("Ctor" in p and p["Ctor"]["ctor_id"] in (2, 3) and all(a == "Wild" or "Bind" in a for a in p["Ctor"]["args"])):
                    raise No
            return {"Case": {"scrutinee": v, "branches": [{"pat": b["pat"], "body": self.go(b["body"])} for b in branches]}}
        # Numbers and booleans are `if`s, one after the other.
        s = self.slot()

        def test(p):
            (k, x), = p.items()
            if k == "Int":
                return {"Binary": {"op": "Eq", "lhs": {"Local": s}, "rhs": {"Int": x}}}
            if k == "Bool":
                return {"Local": s} if x else {"Unary": {"op": "Not", "expr": {"Local": s}}}
            if k == "Range":
                return {"If": {"cond": {"Binary": {"op": "Ge", "lhs": {"Local": s}, "rhs": {"Int": x[0]}}}, "then_branch": {"Binary": {"op": "Le", "lhs": {"Local": s}, "rhs": {"Int": x[1]}}}, "else_branch": {"Bool": False}}}
            if k == "Or":
                out = test(x[-1])
                for q in reversed(x[:-1]):
                    out = {"If": {"cond": test(q), "then_branch": {"Bool": True}, "else_branch": out}}
                return out
            raise No

        out = None
        for b in reversed(branches):
            body = self.go(b["body"])
            # The last one always fits when the others don't.
            out = body if out is None or b["pat"] == "Wild" else {"If": {"cond": test(b["pat"]), "then_branch": body, "else_branch": out}}
        return {"Block": {"stmts": [{"StoreLocal": {"slot": s, "value": v}}], "result": out}}


def core(f):
    return {"name": f["name"], "is_pure": True, "params": [{**p, "ty": type_of(p["ty"])} for p in f["params"]], "ret_ty": type_of(f["ret_ty"]), "body": Core().go(f["body"])}


def tool(lists):
    with tempfile.TemporaryDirectory() as d:
        (Path(d) / "in.json").write_text(json.dumps(lists))
        subprocess.run([TOOL, "--tokens", f"{d}/in.json", f"{d}/out.json"], check=True, stdout=subprocess.DEVNULL)
        return json.loads((Path(d) / "out.json").read_text())


def always(job):
    """Whether two are equal for all arguments, and all other numbers for `constants`."""
    f, g, constants = job
    free = {c: 5000 + i for i, c in enumerate(constants)}

    def go(e):
        if isinstance(e, list):
            return [go(x) for x in e]
        if not isinstance(e, dict):
            return e
        if len(e) == 1 and e.get("Int") in free and isinstance(e["Int"], int):
            return {"Local": free[e["Int"]]}
        return {k: go(x) for k, x in e.items()}

    params = f["params"] + [{"slot": s, "name": "", "ty": "Int"} for s in free.values()]
    f, g = [{**x, "params": params, "body": go(x["body"])} for x in (f, g)]
    return prove(f, g, [None] * len(params), []) == "proven"


def add(entries, pairs):
    lists, at = [], []
    for i, e in enumerate(entries):
        try:
            lists.append([core(f) for f in ((e["milo_before"], e["milo_after"]) if pairs else (e["milo_fn"],))])
            at.append(i)
        except No:
            pass
    found = [(entries[i], l, t) for i, l, t in zip(at, lists, tool(lists)) if t]
    if not pairs:
        for e, _, t in found:
            e["core_tokens"], e["type_tokens"], e["constants"] = t["tokens"][0], t["type_tokens"], t["constants"]
        return len(found), 0
    found = [(e, l, t) for e, l, t in found if t["tokens"][0] != t["tokens"][1]]
    with ProcessPoolExecutor(10) as pool:
        whole = list(pool.map(always, [(*l, t["constants"]) for _, l, t in found], chunksize=50))
    for (e, _, t), always_true in zip(found, whole):
        both = {"before": t["tokens"][0], "after": t["tokens"][1], "type_tokens": t["type_tokens"], "constants": t["constants"]}
        if always_true:
            e.update(both, proven=True)
        else:
            e["bounded"] = {**both, "param_bounds": e["proven_ranges"] + [[c, c] for c in t["constants"]]}
    return len(found), sum(whole)


def main():
    for file in sys.argv[1:]:
        entries = read(file)
        n, always_true = add(entries, "milo_before" in entries[0])
        write(file, entries)
        print(f"{file}: {len(entries)}, {n} with tokens" + (f", {always_true} of them equal without any bounds" if always_true else ""))


if __name__ == "__main__":
    os.nice(15)
    main()
