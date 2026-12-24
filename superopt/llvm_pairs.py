"""What LLVM makes of the arithmetic of Milo programs: `llvm_pairs.py <harvest.json> <directory>`.

Each function of a harvest (`milo-superopt --dump-pure-ir`) becomes LLVM IR with 64-bit numbers that
must not overflow, which is what an `Int` is. LLVM improves it, and `llvm2milo.py` makes Milo of both
versions. `milo-superopt --pair before.milo after.milo … <out.json>` compares and tokenizes them.
"""

import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "programs/translated"))
from llvm2milo import translate

PASSES = {
    "o2": "default<O2>",
    "combine": "instcombine<no-verify-fixpoint>,simplifycfg,early-cse,instcombine<no-verify-fixpoint>",
    "reassociate": "reassociate,early-cse,instsimplify,simplifycfg",
}
COMPARE = {"Eq": "eq", "Ne": "ne", "Lt": "slt", "Le": "sle", "Gt": "sgt", "Ge": "sge"}


class No(Exception):
    pass


class Code:
    def __init__(self, f):
        self.lines, self.n, self.block, self.slots = [], 0, "entry", {}
        for k, p in enumerate(f["params"]):
            if p["ty"] not in ("Int", "Bool"):
                raise No
            self.slots[p["slot"]] = (f"%a{k}", "i64" if p["ty"] == "Int" else "i1")
        params = ", ".join(f"{t} %a{k}" for k, (_, t) in enumerate(self.slots.values()))
        v, t = self.expr(f["body"])
        self.text = f"({params}) {{\nentry:\n" + "\n".join(self.lines) + f"\n  ret {t} {v}\n}}\n"
        self.type = t

    def new(self, code, ty):
        self.n += 1
        self.lines.append(f"  %v{self.n} = {code}")
        return f"%v{self.n}", ty

    def expr(self, e):
        (kind, x), = e.items()
        if kind == "Int":
            return str(x), "i64"
        if kind == "Bool":
            return str(x).lower(), "i1"
        if kind == "Local":
            return self.slots[x]
        if kind == "Unary":
            v, t = self.expr(x["expr"])
            return self.new(f"sub nsw i64 0, {v}", t) if x["op"] == "Neg" else self.new(f"xor i1 {v}, true", t)
        if kind == "OpaqueCall":
            op, by = x["callee"].split("#")
            return self.new(f"{ {'div': 'sdiv', 'rem': 'srem'}[op] } i64 {self.expr(x['arg'])[0]}, {by}", "i64")
        if kind == "Block":
            for s in x["stmts"]:
                self.slots[s["StoreLocal"]["slot"]] = self.expr(s["StoreLocal"]["value"])
            return self.expr(x["result"])
        if kind == "If":
            return self.choose(self.expr(x["cond"])[0], lambda: self.expr(x["then_branch"]), lambda: self.expr(x["else_branch"]))
        if kind == "Binary":
            op, a = x["op"], self.expr(x["lhs"])
            if op == "And":
                return self.choose(a[0], lambda: self.expr(x["rhs"]), lambda: ("false", "i1"))
            if op == "Or":
                return self.choose(a[0], lambda: ("true", "i1"), lambda: self.expr(x["rhs"]))
            b = self.expr(x["rhs"])
            if op in COMPARE:
                return self.new(f"icmp {COMPARE[op]} {a[1]} {a[0]}, {b[0]}", "i1")
            if op in ("Add", "Sub", "Mul"):
                return self.new(f"{op.lower()} nsw i64 {a[0]}, {b[0]}", "i64")
        raise No

    def choose(self, c, yes, no):
        self.n += 1
        n = self.n
        self.lines.append(f"  br i1 {c}, label %yes{n}, label %no{n}")
        ends = []
        for name, arm in (("yes", yes), ("no", no)):
            self.block = f"{name}{n}"
            self.lines.append(f"{self.block}:")
            v, t = arm()
            ends.append(f"[ {v}, %{self.block} ]")
            self.lines.append(f"  br label %end{n}")
        self.block = f"end{n}"
        self.lines.append(f"{self.block}:")
        return self.new(f"phi {t} {', '.join(ends)}", t)


def main():
    out = Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    code, had = [], set()
    for e in json.loads(Path(sys.argv[1]).read_text()):
        try:
            c = Code(e["milo_fn"])
        except (No, KeyError):
            continue
        if c.text not in had and c.lines:
            had.add(c.text)
            code.append(f"define {c.type} @f{len(had)}{c.text}")
    (out / "before.ll").write_text("\n".join(code))
    print(f"{len(code)} functions")
    for name, passes in [("before", None), *PASSES.items()]:
        file = out / f"{name}.ll"
        if passes:
            subprocess.run(["opt", "-S", "-passes=" + passes, "-o", file, out / "before.ll"], check=True)
        text, m = translate(file.read_text(), "./")
        (out / f"{name}.milo").write_text(text + "\nmain () := ()\n")
        print(name, sum(f.error is not None for f in m.functions.values()), "not translated")
    for f in ("memory.milo", "word.milo", "c.milo"):
        (out / f).write_text((HERE.parent / "programs/translated" / f).read_text())


if __name__ == "__main__":
    main()
