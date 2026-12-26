"""Real optimizations of real code, proven: `v4_pairs.py <harvest.json> <out.json> [--jobs n]`.

Each function of a harvest (`milo-superopt --dump-v4`) becomes LLVM IR. An `Int` is an `i64` that
must not overflow, with its proven bounds as a `range`. Tuples, modules and constructors that the
code makes and reads itself are taken apart into values. What leaves goes to a function that LLVM
knows nothing about, so it is still made. Then LLVM improves it, the result becomes a `milo_fn`
again, it is tried on what the program really had and on made-up arguments, and Z3 proves it with
the same bounds.
"""

import argparse
import copy
import json
import os
import random
import re
import subprocess
import tempfile
import zlib
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from v4lib import HIGH, LOW, NoBranch, Trap, answer, prove, some

COMBINE = "instcombine<no-verify-fixpoint>"
PASSES = {
    "scalars": None,
    "o2": "default<O2>",
    "combine": f"{COMBINE},simplifycfg,early-cse,{COMBINE}",
    "reassociate": "reassociate,early-cse,instsimplify,simplifycfg",
    "ranges": f"correlated-propagation,constraint-elimination,sccp,jump-threading,simplifycfg,{COMBINE},early-cse",
    "values": f"gvn,simplifycfg,sink,{COMBINE},simplifycfg",
}
COMPARE = {"Eq": "eq", "Ne": "ne", "Lt": "slt", "Le": "sle", "Gt": "sgt", "Ge": "sge"}
BACK = {v: k for k, v in COMPARE.items()}
ARITHMETIC = {"Add": "add nsw", "Sub": "sub nsw", "Mul": "mul nsw", "Div": "sdiv", "Rem": "srem"}
MOST = 256


class No(Exception):
    pass


# ---- To LLVM


class S:
    """One value: `i64`, `i1`, or `ptr` for what is only moved."""

    def __init__(self, ty, v):
        self.ty, self.v = ty, v


class Parts:
    """A tuple or a module in parts. `whole` is the thing itself, if it is there already."""

    def __init__(self, parts, record=False, whole=None):
        self.parts, self.record, self.whole = parts, record, whole


class Sum:
    """A value of several constructors: which one, and the parts for each."""

    def __init__(self, tag, slots, whole=None):
        self.tag, self.slots, self.whole = tag, slots, whole


def poison(x):
    if isinstance(x, S):
        return S(x.ty, "poison")
    if isinstance(x, Parts):
        return Parts({k: poison(v) for k, v in x.parts.items()}, x.record)
    return Sum("poison", {c: [poison(v) for v in vs] for c, vs in x.slots.items()})


class Lower:
    def __init__(self, entry, name):
        f = entry["milo_fn"]
        self.name = name
        self.lines, self.n, self.block = [], 0, "entry"
        # What each argument is: an expression, or what it means for a value with constructors.
        self.args, self.sums, self.sinks, self.makers = [], [], [], []
        self.bounds = {n: (a, b) for n, a, b in entry["proven_parts"]}
        self.params = []
        at = {}
        for p, r in zip(f["params"], entry["proven_ranges"]):
            at[p["slot"]] = self.param(p["ty"], {"Local": p["slot"]}, r)
        self.tail(f["body"], at)
        self.text = f"define void @{name}({', '.join(self.params)}) nounwind {{\nentry:\n" + "\n".join(self.lines) + "\n}\n"

    def declarations(self):
        for k, (types, _) in enumerate(self.sinks):
            yield f"declare void @{self.name}.s{k}({', '.join(types)}) nounwind willreturn"
        for k, (types, _) in enumerate(self.makers):
            yield f"declare ptr @{self.name}.m{k}({', '.join(types)}) nounwind willreturn memory(none)"

    def arg(self, ty, what, bounds=None):
        k = len(self.args)
        self.args.append(what)
        extra = ""
        if ty == "i64" and bounds and bounds[0] < bounds[1]:
            high = bounds[1] + 1 if bounds[1] < HIGH else LOW
            extra = f" range(i64 {bounds[0]}, {high})"
        self.params.append(f"{ty}{extra} %a{k}")
        return S(ty, f"%a{k}")

    def param(self, t, what, bounds=None, depth=0):
        if t == "Int":
            return self.arg("i64", what, bounds)
        if t == "Bool":
            return self.arg("i1", what)
        whole = self.arg("ptr", what)
        if t == "Opaque" or depth > 3:
            return whole
        (k, x), = t.items()
        if k == "Tuple":
            return Parts({i: self.param(u, {"TupleGet": {"tuple": what, "index": i}}, None, depth + 1) for i, u in enumerate(x)}, whole=whole.v)
        if k == "Record":
            return Parts({n: self.param(u, {"GetField": {"record": what, "name": n}}, self.bounds.get(f".{n}"), depth + 1) for n, u in x}, True, whole.v)
        me = len(self.sums)
        self.sums.append((what, {c: len(ts) for c, ts in x}))
        tag = self.arg("i64", {"tag": me})
        slots = {c: [self.param(u, {"part": [me, c, i]}, self.bounds.get(f"{c}.{i}"), depth + 1) for i, u in enumerate(ts)] for c, ts in x}
        return Sum(tag.v, slots, whole.v)

    def new(self, code, ty):
        self.n += 1
        if self.n > 4000:
            raise No("too long")
        self.lines.append(f"  %v{self.n} = {code}")
        return S(ty, f"%v{self.n}")

    def label(self):
        self.n += 1
        return f"b{self.n}"

    def start(self, label):
        self.lines.append(f"{label}:")
        self.block = label

    def scalar(self, x):
        """What goes into a call: anything in parts is made."""
        if isinstance(x, S):
            return x
        if x.whole:
            return S("ptr", x.whole)
        if isinstance(x, Sum):
            if not re.fullmatch(r"-?\d+", x.tag):
                # Made in each of the places where it could come from.
                done, ends = self.label(), []
                for c, vs in x.slots.items():
                    yes, no = self.label(), self.label()
                    t = self.new(f"icmp eq i64 {x.tag}, {c}", "i1")
                    self.lines.append(f"  br i1 {t.v}, label %{yes}, label %{no}")
                    self.start(yes)
                    v = self.scalar(Sum(str(c), {c: vs}))
                    ends.append(f"[ {v.v}, %{self.block} ]")
                    self.lines.append(f"  br label %{done}")
                    self.start(no)
                self.lines.append("  unreachable")
                self.start(done)
                return self.new(f"phi ptr {', '.join(ends)}", "ptr")
        types, template, values = self.template(x)
        m = [types, template]
        if m not in self.makers:
            self.makers.append(m)
        return self.new(f"call ptr @{self.name}.m{self.makers.index(m)}({', '.join(f'{v.ty} {v.v}' for v in values)})", "ptr")

    def template(self, x):
        if isinstance(x, S):
            return [x.ty], {"hole": 0}, [x]
        if isinstance(x, Parts):
            values = [self.scalar(v) for v in x.parts.values()]
            holes = [{"hole": i} for i in range(len(values))]
            out = {"MakeRecord": [[n, h] for n, h in zip(x.parts, holes)]} if x.record else {"Tuple": holes}
        else:
            c = int(x.tag)
            values = [self.scalar(v) for v in x.slots.get(c, [])]
            out = {"MakeCtor": {"ctor_id": c, "args": [{"hole": i} for i in range(len(values))], "none_inner_ty": None}}
        return [v.ty for v in values], out, values

    def give(self, x):
        """The result."""
        if not isinstance(x, S) and x.whole:
            x = S("ptr", x.whole)
        if isinstance(x, Sum) and not re.fullmatch(r"-?\d+", x.tag):
            for c, vs in x.slots.items():
                yes, no = self.label(), self.label()
                t = self.new(f"icmp eq i64 {x.tag}, {c}", "i1")
                self.lines.append(f"  br i1 {t.v}, label %{yes}, label %{no}")
                self.start(yes)
                self.give(Sum(str(c), {c: vs}))
                self.start(no)
            self.lines.append("  unreachable")
            return
        types, template, values = self.template(x)
        s = [types, template]
        if s not in self.sinks:
            self.sinks.append(s)
        self.lines.append(f"  call void @{self.name}.s{self.sinks.index(s)}({', '.join(f'{v.ty} {v.v}' for v in values)})")
        self.lines.append("  ret void")

    def tail(self, e, at):
        (k, x), = e.items()
        if k == "If":
            c = self.expr(x["cond"], at)
            yes, no = self.label(), self.label()
            self.lines.append(f"  br i1 {c.v}, label %{yes}, label %{no}")
            for l, arm in ((yes, "then_branch"), (no, "else_branch")):
                self.start(l)
                self.tail(x[arm], dict(at))
        elif k == "Block":
            for s in x["stmts"]:
                at[s["StoreLocal"]["slot"]] = self.expr(s["StoreLocal"]["value"], at)
            self.tail(x["result"], at)
        elif k == "Case":
            self.case(x, at, lambda e, at: self.tail(e, at))
        else:
            self.give(self.expr(e, at))

    def case(self, x, at, arm):
        v = self.expr(x["scrutinee"], at)
        for b in x["branches"]:
            other, here = self.label(), dict(at)
            if self.test(b["pat"], v, here, other) is False:
                continue
            if b["guard"] is not None:
                c = self.expr(b["guard"], here)
                self.need(c.v, other)
            arm(b["body"], here)
            self.start(other)
        self.lines.append("  unreachable")

    def need(self, c, other):
        next = self.label()
        self.lines.append(f"  br i1 {c}, label %{next}, label %{other}")
        self.start(next)

    def test(self, p, v, at, other):
        """`False` if it can't fit, before anything was written."""
        if p == "Wild":
            return
        (k, x), = p.items()
        if k == "Bind":
            at[x] = v
        elif k == "Int":
            self.need(self.new(f"icmp eq i64 {v.v}, {x}", "i1").v, other)
        elif k == "Bool":
            self.need(v.v if x else self.new(f"xor i1 {v.v}, true", "i1").v, other)
        elif k == "Range":
            self.need(self.new(f"icmp sge i64 {v.v}, {x[0]}", "i1").v, other)
            self.need(self.new(f"icmp sle i64 {v.v}, {x[1]}", "i1").v, other)
        elif k == "As":
            at[x["slot"]] = v
            return self.test(x["pat"], v, at, other)
        elif k == "Tuple":
            if x and not isinstance(v, Parts):
                raise No("not in parts")
            for i, q in enumerate(x):
                if self.test(q, v.parts[i], at, other) is False:
                    raise No("a part that never fits")
        elif k == "Ctor":
            if not isinstance(v, Sum):
                raise No("not in parts")
            c = x["ctor_id"]
            if c not in v.slots or v.tag.lstrip("-").isdigit() and int(v.tag) != c:
                return False
            if v.tag != str(c):
                self.need(self.new(f"icmp eq i64 {v.tag}, {c}", "i1").v, other)
            for q, w in zip(x["args"], v.slots[c]):
                if self.test(q, w, at, other) is False:
                    raise No("a part that never fits")
        elif k == "Or":
            yes = self.label()
            for q in x:
                more = self.label()
                if self.test(q, v, at, more) is False:
                    continue
                self.lines.append(f"  br label %{yes}")
                self.start(more)
            self.lines.append(f"  br label %{other}")
            self.start(yes)
        else:
            raise No(k)

    def join(self, ends):
        """The value where several places meet: `(block, value)` for each."""
        first = next((v for _, v in ends if not isinstance(v, S)), ends[0][1])
        if isinstance(first, S):
            if len({v.ty for _, v in ends}) > 1:
                raise No("other types")
            return self.new(f"phi {first.ty} " + ", ".join(f"[ {v.v}, %{b} ]" for b, v in ends), first.ty)
        if any(type(v) is not type(first) for _, v in ends):
            # One of them is only moved, so all of them have to be things already.
            if all(isinstance(v, S) or v.whole for _, v in ends):
                return self.join([(b, v if isinstance(v, S) else S("ptr", v.whole)) for b, v in ends])
            raise No("other types")
        whole = None
        if all(v.whole for _, v in ends):
            whole = self.join([(b, S("ptr", v.whole)) for b, v in ends]).v
        if isinstance(first, Parts):
            if any(v.parts.keys() != first.parts.keys() for _, v in ends):
                raise No("other parts")
            return Parts({k: self.join([(b, v.parts[k]) for b, v in ends]) for k in first.parts}, first.record, whole)
        tag = self.join([(b, S("i64", v.tag)) for b, v in ends]).v
        slots = {}
        for c in {c: 0 for _, v in ends for c in v.slots}:
            some = next(v.slots[c] for _, v in ends if c in v.slots)
            slots[c] = [self.join([(b, v.slots[c][i] if c in v.slots else poison(some[i])) for b, v in ends]) for i in range(len(some))]
        return Sum(tag, slots, whole)

    def expr(self, e, at):
        (k, x), = e.items()
        if k == "Int":
            return S("i64", str(x))
        if k == "Bool":
            return S("i1", str(x).lower())
        if k == "Local":
            return at[x]
        if k == "Unary":
            v = self.expr(x["expr"], at)
            return self.new(f"sub nsw i64 0, {v.v}", "i64") if x["op"] == "Neg" else self.new(f"xor i1 {v.v}, true", "i1")
        if k == "Binary":
            a, b = self.expr(x["lhs"], at), self.expr(x["rhs"], at)
            if x["op"] in COMPARE:
                return self.new(f"icmp {COMPARE[x['op']]} {a.ty} {a.v}, {b.v}", "i1")
            return self.new(f"{ARITHMETIC[x['op']]} i64 {a.v}, {b.v}", "i64")
        if k == "Tuple":
            return Parts({i: self.expr(y, at) for i, y in enumerate(x)})
        if k == "MakeRecord":
            return Parts({n: self.expr(y, at) for n, y in x}, True)
        if k == "MakeCtor":
            return Sum(str(x["ctor_id"]), {x["ctor_id"]: [self.expr(y, at) for y in x["args"]]})
        if k in ("TupleGet", "GetField"):
            v = self.expr(x["tuple" if k == "TupleGet" else "record"], at)
            if not isinstance(v, Parts):
                raise No("not in parts")
            return v.parts[x["index" if k == "TupleGet" else "name"]]
        if k == "Block":
            for s in x["stmts"]:
                at[s["StoreLocal"]["slot"]] = self.expr(s["StoreLocal"]["value"], at)
            return self.expr(x["result"], at)
        end, ends = self.label(), []

        def arm(e, at):
            v = self.expr(e, at)
            ends.append((self.block, v))
            self.lines.append(f"  br label %{end}")

        if k == "If":
            c = self.expr(x["cond"], at)
            yes, no = self.label(), self.label()
            self.lines.append(f"  br i1 {c.v}, label %{yes}, label %{no}")
            for l, a in ((yes, "then_branch"), (no, "else_branch")):
                self.start(l)
                arm(x[a], dict(at))
        elif k == "Case":
            self.case(x, at, arm)
        else:
            raise No(k)
        self.start(end)
        return self.join(ends)


# ---- And back


NAME = r"%[\w.]+"
VALUE = rf"(?:{NAME}|-?\d+|true|false|poison|undef|null)"
WORDS = re.compile(r"\b(nsw|nuw|exact|disjoint|nneg|samesign|noundef|tail|range\([^)]*\)|nonnull|local_unnamed_addr)\s+")


def local(s):
    return {"Local": s}


def both(c, a, b):
    return {"If": {"cond": c, "then_branch": a, "else_branch": b}}


def op(name, a, b):
    return {"Binary": {"op": name, "lhs": a, "rhs": b}}


NEVER = {"never": 0}


class Raise:
    """A `milo_fn` body from a function without loops. `shifts`: `x << 3` stays, instead of `x * 8`."""

    def __init__(self, low, text, shifts):
        self.low, self.shifts = low, shifts
        self.blocks, self.order = {}, []
        label = None
        for line in text.splitlines():
            line = line.split(";")[0].rstrip()
            if m := re.fullmatch(r"([\w.]+):", line):
                label = m[1]
                self.blocks[label] = []
                self.order.append(label)
            elif line.strip():
                if label is None:
                    label = "entry"
                    self.blocks[label] = []
                    self.order.append(label)
                if self.blocks[label] and self.blocks[label][-1].startswith("switch") and "]" not in self.blocks[label][-1]:
                    self.blocks[label][-1] += " " + line.strip()
                else:
                    self.blocks[label].append(line.strip())
        self.next = 2000
        self.size = 0
        self.after = {}
        self.body = tidy(self.go(self.order[0], None, {}, {}, None))

    def slot(self):
        self.next += 1
        return self.next

    def value(self, v, env, known):
        if v in env:
            return env[v]
        if m := re.fullmatch(r"%a(\d+)", v):
            return self.meaning(self.low.args[int(m[1])], known)
        if v in ("true", "false"):
            return {"Bool": v == "true"}
        if v in ("poison", "undef"):
            return {"poison": 0}
        if re.fullmatch(r"-?\d+", v):
            return {"Int": int(v)}
        raise No(f"value {v}")

    def meaning(self, what, known):
        """An argument: the parts of a constructor are there where that constructor is known."""
        (k, x), = what.items()
        if k == "part":
            me, c, i = x
            if me not in known or known[me][0] != c:
                raise No("a part of what it may not be")
            return local(known[me][1][i])
        if k == "tag":
            raise No("a number for a constructor")
        if k == "TupleGet":
            return {k: {**x, "tuple": self.meaning(x["tuple"], known)}}
        if k == "GetField":
            return {k: {**x, "record": self.meaning(x["record"], known)}}
        return what

    def tag(self, v):
        m = re.fullmatch(r"%a(\d+)", v)
        what = self.low.args[int(m[1])] if m else {}
        return what.get("tag")

    def targets(self, label):
        return re.findall(r"label %([\w.]+)", self.blocks[label][-1])

    def reach(self, label):
        if label not in self.after:
            out = {label}
            for t in self.targets(label):
                out |= self.reach(t)
            self.after[label] = out
        return self.after[label]

    def meet(self, label):
        """The first block that every way from here goes through."""
        ts = self.targets(label)
        # Every end has to be behind it.
        ends = [b for b in self.reach(label) if self.blocks[b][-1].startswith("ret")]
        for b in sorted(set.intersection(*(self.reach(t) for t in ts)), key=lambda b: -len(self.reach(b))):
            seen, todo = set(), list(ts)
            while todo:
                t = todo.pop()
                if t != b and t not in seen:
                    seen.add(t)
                    todo += self.targets(t)
            if not any(e in seen for e in ends):
                return b
        return None

    def phis(self, label):
        for i in self.blocks[label]:
            if m := re.fullmatch(rf"({NAME}) = phi \w+ (.*)", i):
                yield m[1], dict((b, v) for v, b in re.findall(rf"\[ ({VALUE}), %([\w.]+) \]", m[2]))

    def go(self, label, before, env, known, stop):
        """What happens from here. `stop` is `(block, phi)`: the value that `phi` has there."""
        if stop and label == stop[0]:
            return self.value(dict(self.phis(label))[stop[1]][before], env, known)
        env = dict(env)
        env.update({n: self.value(ways[before], env, known) for n, ways in self.phis(label)})
        lets = []
        out = None
        for i in self.blocks[label]:
            self.size += 1
            if self.size > 1500:
                raise No("too long")
            if " = phi " in i:
                continue
            if m := re.fullmatch(rf"({NAME}) = (.*)", i):
                try:
                    e = self.instruction(m[2], env, known)
                except No as no:
                    # It may only be used where it is known what it is.
                    env[m[1]] = {"no": str(no)}
                    continue
                if next(iter(e)) not in ("Int", "Bool", "Local"):
                    s = self.slot()
                    lets.append({"StoreLocal": {"slot": s, "value": e}})
                    e = local(s)
                env[m[1]] = e
            elif m := re.fullmatch(r"(?:tail )?call void @\w+\.s(\d+)\((.*)\)(?: #\d+)?", i):
                values = [self.value(a.split()[-1], env, known) for a in m[2].split(", ") if a]
                out = fill(self.low.sinks[int(m[1])][1], values)
            elif i == "ret void":
                if out is None:
                    raise No("no result")
            elif i == "unreachable":
                out = NEVER
            elif i.startswith("call void @llvm.assume"):
                pass
            elif out is not None and i.startswith("br label"):
                pass  # to a `ret` that several share
            elif m := re.match(r"br label %([\w.]+)", i):
                out = self.go(m[1], label, env, known, stop)
            elif i.startswith(("br i1", "switch")):
                out = self.choose(label, i, env, known, stop, lets)
            else:
                raise No(i[:60])
        return {"Block": {"stmts": lets, "result": out}} if lets else out

    def choose(self, label, i, env, known, stop, lets):
        meet = self.meet(label)
        # Code after the place where they meet is there once, with a name for each value that
        # depends on the way. If it is short, each way has its own instead.
        if meet and not (stop and meet == stop[0]) and (len(self.blocks[meet]) > 3 or not self.blocks[meet][-1].startswith("ret")):
            here = dict(env)
            for n, _ in self.phis(meet):
                s = self.slot()
                lets.append({"StoreLocal": {"slot": s, "value": self.ways(label, i, env, known, (meet, n))}})
                here[n] = local(s)
            fake = "\0"
            env2 = {**env, **here}
            old = self.blocks[meet]
            # Its phis have their values already.
            self.blocks[meet] = [x for x in old if " = phi " not in x]
            try:
                return self.go(meet, fake, env2, known, stop)
            finally:
                self.blocks[meet] = old
        return self.ways(label, i, env, known, stop)

    def ways(self, label, i, env, known, stop):
        if m := re.match(rf"br i1 ({VALUE}), label %([\w.]+), label %([\w.]+)", i):
            c, yes, no = m.groups()
            d = next((x for b in self.blocks.values() for x in b if x.startswith(f"{c} = ")), "") if c[0] == "%" else ""
            t = re.fullmatch(rf"{NAME} = icmp (?:samesign )?(eq|ne) i64 (%a\d+), (-?\d+)", d)
            if t and self.tag(t[2]) is not None:
                if t[1] == "ne":
                    yes, no = no, yes
                return self.case(self.tag(t[2]), [(int(t[3]), yes)], no, label, env, known, stop)
            c = self.value(c, env, known)
            if "no" in c:
                raise No(c["no"])
            a, b = self.go(yes, label, env, known, stop), self.go(no, label, env, known, stop)
            return b if a == NEVER else a if b == NEVER else both(c, a, b)
        m = re.match(rf"switch i\d+ ({VALUE}), label %([\w.]+) \[(.*)\]", i)
        if not m:
            raise No(i[:60])
        ways = [(int(n), b) for n, b in re.findall(r"i\d+ (-?\d+), label %([\w.]+)", m[3])]
        me = self.tag(m[1])
        if me is not None:
            return self.case(me, ways, m[2], label, env, known, stop)
        v = self.value(m[1], env, known)
        if "no" in v:
            raise No(v["no"])
        branches = [{"pat": {"Int": n}, "guard": None, "body": self.go(b, label, env, known, stop)} for n, b in ways]
        rest = self.go(m[2], label, env, known, stop)
        branches = [b for b in branches if b["body"] != NEVER]
        if rest != NEVER:
            branches.append({"pat": "Wild", "guard": None, "body": rest})
        elif branches:
            branches[-1]["pat"] = "Wild"
        return {"Case": {"scrutinee": v, "branches": branches}} if branches else NEVER

    def case(self, me, ways, other, label, env, known, stop):
        what, arity = self.low.sums[me]
        if me in known:
            b = next((b for c, b in ways if c == known[me][0]), other)
            return self.go(b, label, env, known, stop)
        x, branches = self.meaning(what, known), []
        for c, b in ways:
            if c not in arity:
                continue
            slots = [self.slot() for _ in range(arity[c])]
            body = self.go(b, label, env, {**known, me: (c, slots)}, stop)
            if body != NEVER:
                branches.append({"pat": {"Ctor": {"ctor_id": c, "args": [{"Bind": s} for s in slots]}}, "guard": None, "body": body})
        rest = [c for c in arity if c not in [c for c, _ in ways]]
        if len(rest) == 1:
            slots = [self.slot() for _ in range(arity[rest[0]])]
            inside = {**known, me: (rest[0], slots)}
        else:
            inside = known
        body = self.go(other, label, env, inside, stop)
        if body != NEVER:
            pat = {"Ctor": {"ctor_id": rest[0], "args": [{"Bind": s} for s in slots]}} if len(rest) == 1 and uses(body, set(slots)) else "Wild"
            branches.append({"pat": pat, "guard": None, "body": body})
        return {"Case": {"scrutinee": x, "branches": branches}} if branches else NEVER

    def instruction(self, i, env, known):
        nsw = "nsw" in i.split()
        i = WORDS.sub("", i)

        def v(x):
            e = self.value(x, env, known)
            if "no" in e:
                raise No(e["no"])
            return e

        if m := re.fullmatch(rf"(\w+) (i64|i1) ({VALUE}), ({VALUE})", i):
            name, ty, a, b = m[1], m[2], v(m[3]), v(m[4])
            n = b.get("Int")
            if ty == "i1":
                if name == "xor" and b == {"Bool": True}:
                    return {"Unary": {"op": "Not", "expr": a}}
                if name in ("and", "or", "xor"):
                    return both(a, b, {"Bool": False}) if name == "and" else both(a, {"Bool": True}, b) if name == "or" else op("Ne", a, b)
                raise No(name)
            if name == "sub" and a == {"Int": 0}:
                return {"Unary": {"op": "Neg", "expr": b}}
            if name == "add" and n is not None and LOW < n < 0:
                return op("Sub", a, {"Int": -n})
            if name == "shl" and n is not None and nsw and not self.shifts and n < 63:
                return op("Mul", a, {"Int": 1 << n})
            names = {"add": "Add", "sub": "Sub", "mul": "Mul", "sdiv": "Div", "srem": "Rem", "udiv": "Div", "urem": "Rem", "and": "BitAnd", "or": "BitOr", "xor": "BitXor", "shl": "Shl", "ashr": "Shr", "lshr": "Shr"}
            if name not in names:
                raise No(name)
            return op(names[name], a, b)
        if m := re.fullmatch(rf"icmp (\w+) (i64|i1|ptr) ({VALUE}), ({VALUE})", i):
            c = m[1]
            if (me := self.tag(m[3])) is not None and c in ("eq", "ne") and re.fullmatch(r"-?\d+", m[4]):
                yes, (what, arity) = {"Bool": c == "eq"}, self.low.sums[me]
                if me in known:
                    return {"Bool": (known[me][0] == int(m[4])) == (c == "eq")}
                pat = {"Ctor": {"ctor_id": int(m[4]), "args": ["Wild"] * arity.get(int(m[4]), 0)}}
                return {"Case": {"scrutinee": self.meaning(what, known), "branches": [{"pat": pat, "guard": None, "body": yes}, {"pat": "Wild", "guard": None, "body": {"Bool": c != "eq"}}]}}
            a, b = v(m[3]), v(m[4])
            if m[2] == "ptr":
                raise No("the same thing")
            if c in BACK:
                return op(BACK[c], a, b)
            n = b.get("Int")
            if n is None or n < 0:
                raise No("without a sign")
            low = op("Ge", a, {"Int": 0})
            if c in ("ult", "ule"):
                return both(low, op("Lt" if c == "ult" else "Le", a, b), {"Bool": False})
            return both(low, op("Gt" if c == "ugt" else "Ge", a, b), {"Bool": True})
        if m := re.fullmatch(rf"select i1 ({VALUE}), (\w+) ({VALUE}), \w+ ({VALUE})", i):
            c, a, b = v(m[1]), v(m[3]), v(m[4])
            simple = all(next(iter(x)) in ("Int", "Local") for x in (a, b))
            return {"Select": {"cond": c, "then_branch": a, "else_branch": b}} if self.shifts and simple else both(c, a, b)
        if m := re.fullmatch(rf"zext i1 ({VALUE}) to i64", i):
            return both(v(m[1]), {"Int": 1}, {"Int": 0})
        if m := re.fullmatch(rf"sext i1 ({VALUE}) to i64", i):
            return both(v(m[1]), {"Int": -1}, {"Int": 0})
        if m := re.fullmatch(rf"trunc i64 ({VALUE}) to i1", i):
            return op("Ne", op("BitAnd", v(m[1]), {"Int": 1}), {"Int": 0})
        if m := re.fullmatch(rf"freeze \w+ ({VALUE})", i):
            return v(m[1])
        if m := re.fullmatch(rf"call (?:range\(.*?\) )?i64 @llvm\.(smin|smax|umin|umax|abs)\.i64\(i64 ({VALUE}), \w+ ({VALUE})\)(?: #\d+)?", i):
            return {"Unary": {"op": "Abs", "expr": v(m[2])}} if m[1] == "abs" else op("Min" if m[1][1:] == "min" else "Max", v(m[2]), v(m[3]))
        if m := re.fullmatch(r"call ptr @\w+\.m(\d+)\((.*)\)(?: #\d+)?", i):
            return fill(self.low.makers[int(m[1])][1], [v(a.split()[-1]) for a in m[2].split(", ") if a])
        raise No(i[:60])


def fill(t, values):
    if isinstance(t, dict):
        if "hole" in t:
            v = values[t["hole"]]
            if "no" in v:
                raise No(v["no"])
            return v
        return {k: fill(x, values) for k, x in t.items()}
    return [fill(x, values) for x in t] if isinstance(t, list) else t


def walk(e):
    yield e
    if isinstance(e, dict):
        for x in e.values():
            yield from walk(x)
    elif isinstance(e, list):
        for x in e:
            yield from walk(x)


def uses(e, slots):
    return any(isinstance(x, dict) and len(x) == 1 and x.get("Local") in slots for x in walk(e) if isinstance(x, dict) and "Local" in x)


def tidy(e):
    """Without names that nothing uses, or only one place does."""
    for x in walk(e):
        if isinstance(x, dict) and ("never" in x or "poison" in x or "no" in x):
            raise No("a value that isn't there")
    while True:
        count = Counter(x["Local"] for x in walk(e) if isinstance(x, dict) and "Local" in x)
        put, changed = {}, False

        def go(e):
            nonlocal changed
            if isinstance(e, list):
                return [go(x) for x in e]
            if not isinstance(e, dict):
                return e
            if "Local" in e:
                return put.get(e["Local"], e)
            if "Bind" in e:
                return e if count[e["Bind"]] else "Wild"
            if "Block" in e:
                stmts = []
                for s in e["Block"]["stmts"]:
                    s = s["StoreLocal"]
                    n, v = count[s["slot"]], go(s["value"])
                    if n <= 1 or next(iter(v)) in ("Int", "Bool", "Local"):
                        put[s["slot"]] = v
                        changed = True
                    else:
                        stmts.append({"StoreLocal": {"slot": s["slot"], "value": v}})
                r = go(e["Block"]["result"])
                if "Block" in r and stmts:
                    r = r["Block"]
                    return {"Block": {"stmts": stmts + r["stmts"], "result": r["result"]}}
                return {"Block": {"stmts": stmts, "result": r}} if stmts else r
            return {k: go(x) for k, x in e.items()}

        e = go(e)
        if not changed:
            return e


def numbered(f):
    """The same with names from 1000 on, in order: to compare two of them."""
    names = {p["slot"]: p["slot"] for p in f["params"]}

    def go(e):
        if isinstance(e, list):
            return [go(x) for x in e]
        if not isinstance(e, dict):
            return e
        out = {}
        for k, x in e.items():
            if k in ("Local", "Bind", "slot") and isinstance(x, int):
                out[k] = names.setdefault(x, 1000 + len(names) - len(f["params"]))
            else:
                out[k] = go(x)
        return out

    return go(f["body"])


def same_code(body):
    return json.dumps(body, sort_keys=True)


def nodes(e):
    return sum(isinstance(x, dict) and len(x) == 1 and next(iter(x))[0].isupper() for x in walk(e))


# ---- All of it


def same(a, b):
    """The parts that weren't looked at are `?`."""
    if a == "?" or b == "?":
        return True
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    return a == b


def arguments(entry, r):
    out = [a for a, _ in entry["samples"][:12]]
    # Parts of arguments with bounds would need to be inside of them too.
    if not entry["proven_parts"]:
        out += [[some(p["ty"], r, i % 3 == 0, b) for p, b in zip(entry["milo_fn"]["params"], entry["proven_ranges"])] for i in range(48)]
    return out


def tried(entry, after, r):
    f = entry["milo_fn"]
    exact = True
    for args in arguments(entry, r):
        try:
            a = answer(f, args)
        except NoBranch:
            continue
        try:
            b = answer(after, args)
        except NoBranch:
            return "different"
        if a is Trap and b is not Trap:
            exact = False
        elif a is not Trap and (b is Trap or not same(a, b)):
            return "different"
    return "same" if exact else "stops less"


def check(entry, body, r):
    after = {**entry["milo_fn"], "body": body}
    try:
        t = tried(entry, after, r)
    except (KeyError, TypeError, IndexError, AttributeError) as e:
        return after, "different"
    return after, prove(entry["milo_fn"], after, entry["proven_ranges"], entry["proven_parts"]) if t == "same" else t


def chunk(job):
    entries, first = job
    count, out, lows, text, declared = Counter(), [], {}, [], []
    for i, e in enumerate(entries):
        try:
            low = Lower(e, f"f{i}")
        except (No, KeyError, RecursionError) as no:
            count[f"not in LLVM: {no if isinstance(no, No) else type(no).__name__}"] += 1
            continue
        lows[i] = low
        text.append(low.text)
        declared += low.declarations()
    count["in LLVM"] += len(lows)
    had = {i: {same_code(tidied(e))} for i, e in enumerate(entries) if i in lows}
    r = random.Random(first)
    with tempfile.TemporaryDirectory() as d:
        before = Path(d) / "before.ll"
        before.write_text("\n".join(text + declared))
        for name, passes in PASSES.items():
            p = subprocess.run(["opt", "-S", "-vectorize-slp=false", "-vectorize-loops=false", "-passes=" + (passes or "verify"), before], capture_output=True, text=True, timeout=600)
            if p.returncode:
                count[f"{name}: {p.stderr[:200]}"] += 1
                continue
            for m in re.finditer(r"^define [^\n]*@f(\d+)\([^\n]*\{\n(.*?)^\}", p.stdout, re.M | re.S):
                i = int(m[1])
                for shifts in (False, True):
                    try:
                        body = Raise(lows[i], m[2], shifts).body
                    except (No, RecursionError) as no:
                        if not shifts:
                            count[f"not back: {re.sub(r'%[a-z0-9.]+|-?[0-9]+', '_', str(no))}"] += 1
                        break
                    f = {**entries[i]["milo_fn"], "body": body}
                    key = same_code(numbered(f))
                    if key in had[i]:
                        continue
                    had[i].add(key)
                    if nodes(body) > 2 * MOST:
                        count["too long"] += 1
                        continue
                    after, how = check(entries[i], body, r)
                    count[how] += 1
                    count[f"{name}: {how}"] += 1
                    if how in ("proven", "unknown"):
                        out.append((first + i, name, {**after, "body": numbered(f)}, how == "proven"))
    return out, count


def tidied(e):
    f = e["milo_fn"]
    try:
        return numbered({**f, "body": tidy(copy.deepcopy(f["body"]))})
    except No:
        return numbered(f)


def pair(entry, after, by, proven):
    ran = {k: entry[k] for k in ("ctors", "proven_ranges", "proven_parts", "ranges", "samples", "runs", "programs")}
    return {"milo_before": entry["milo_fn"], "milo_after": after, "by": by, "proven": proven, **ran}


def main():
    a = argparse.ArgumentParser()
    a.add_argument("harvest")
    a.add_argument("out")
    a.add_argument("--jobs", type=int, default=6)
    a.add_argument("--most", type=int)
    a = a.parse_args()
    entries = json.loads(Path(a.harvest).read_text())[: a.most]
    # Long and short ones together, so that all parts take as long.
    jobs = [(entries[i : i + 100], i) for i in range(0, len(entries), 100)]
    pairs, count = [], Counter()
    with ProcessPoolExecutor(a.jobs) as pool:
        for k, (out, c) in enumerate(pool.map(chunk, jobs)):
            count += c
            pairs += [pair(entries[i], after, by, proven) for i, by, after, proven in out]
            print(f"\r{k + 1}/{len(jobs)}: {len(pairs)} pairs, {sum(p['proven'] for p in pairs)} proven", end="", flush=True)
    print()
    for k, n in count.most_common(40):
        print(f"{n:7} {k}")
    Path(a.out).write_text("[\n" + ",\n".join(json.dumps(p, separators=(",", ":")) for p in pairs) + "\n]\n")


if __name__ == "__main__":
    os.nice(15)
    main()
