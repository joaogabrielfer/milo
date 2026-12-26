"""The meaning of `milo_fn` in the wider schema of `programs_v4.json`: run it, and prove two equal.

A value is an `int`, a `bool`, a list for a tuple, a dict for a module, `{"ctor": n, "args": […]}`
for a constructor (-1: one that the code doesn't name), or a string for what is only moved.
"""

import random

import z3

LOW, HIGH = -(1 << 63), (1 << 63) - 1


class Trap(Exception):
    pass


class NoBranch(Exception):
    pass


def number(n):
    if not LOW <= n <= HIGH:
        raise Trap
    return n


def wrap(n):
    return (n - LOW) % (1 << 64) + LOW


def binary(op, a, b):
    match op:
        case "Add": return number(a + b)
        case "Sub": return number(a - b)
        case "Mul": return number(a * b)
        case "Div" | "Rem":
            if b == 0:
                raise Trap
            q = abs(a) // abs(b) * (1 if (a < 0) == (b < 0) else -1)
            number(q)
            return q if op == "Div" else a - q * b
        case "Eq": return a == b
        case "Ne": return a != b
        case "Lt": return a < b
        case "Le": return a <= b
        case "Gt": return a > b
        case "Ge": return a >= b
        case "Min": return min(a, b)
        case "Max": return max(a, b)
        case "BitAnd": return a & b
        case "BitOr": return a | b
        case "BitXor": return a ^ b
        case "Shl": return wrap(a << (b & 63))
        case "Shr": return a >> (b & 63)
    raise NotImplementedError(op)


def fits(p, v, at):
    if p == "Wild":
        return True
    (k, x), = p.items()
    match k:
        case "Bind":
            at[x] = v
            return True
        case "Int" | "Bool": return v == x
        case "Range": return x[0] <= v <= x[1]
        case "As":
            at[x["slot"]] = v
            return fits(x["pat"], v, at)
        case "Tuple": return all(fits(p, w, at) for p, w in zip(x, v))
        case "Ctor": return v["ctor"] == x["ctor_id"] and all(fits(p, w, at) for p, w in zip(x["args"], v["args"]))
        case "Or": return any(fits(p, v, at) for p in x)
    raise NotImplementedError(k)


def run(e, at):
    (k, x), = e.items()
    match k:
        case "Int" | "Bool": return x
        case "Local": return at[x]
        case "Unary":
            v = run(x["expr"], at)
            return not v if x["op"] == "Not" else number(-v) if x["op"] == "Neg" else number(abs(v))
        case "Binary": return binary(x["op"], run(x["lhs"], at), run(x["rhs"], at))
        case "If": return run(x["then_branch"] if run(x["cond"], at) else x["else_branch"], at)
        case "Select":
            a, b = run(x["then_branch"], at), run(x["else_branch"], at)
            return a if run(x["cond"], at) else b
        case "Tuple": return [run(y, at) for y in x]
        case "TupleGet": return run(x["tuple"], at)[x["index"]]
        case "MakeRecord": return {n: run(y, at) for n, y in x}
        case "GetField": return run(x["record"], at)[x["name"]]
        case "MakeCtor": return {"ctor": x["ctor_id"], "args": [run(y, at) for y in x["args"]]}
        case "Block":
            for s in x["stmts"]:
                at[s["StoreLocal"]["slot"]] = run(s["StoreLocal"]["value"], at)
            return run(x["result"], at)
        case "Case":
            v = run(x["scrutinee"], at)
            for b in x["branches"]:
                if fits(b["pat"], v, at) and (b["guard"] is None or run(b["guard"], at)):
                    return run(b["body"], at)
            raise NoBranch
    raise NotImplementedError(k)


def answer(f, args):
    """The value, or `Trap`."""
    try:
        return run(f["body"], {p["slot"]: v for p, v in zip(f["params"], args)})
    except Trap:
        return Trap


EDGES = [0, 1, -1, 2, 7, -17, 64, 255, 1000, HIGH, LOW, 1 << 40, 1 << 31, (1 << 32) - 1]


def some(t, r, wild, bounds=None):
    """A value of a type, inside of its bounds."""
    if t == "Int":
        low, high = bounds or (LOW, HIGH)
        n = r.choice(EDGES + [low, high]) if wild else r.randint(-100, 100) if r.random() < 0.7 else r.randint(-(1 << 33), 1 << 33)
        return n if low <= n <= high else r.randint(low, min(high, low + (1 << 20)) if r.random() < 0.5 else high)
    if t == "Bool":
        return r.random() < 0.5
    if t == "Opaque":
        return f"?{r.randint(0, 5)}"
    (k, x), = t.items()
    if k == "Tuple":
        return [some(u, r, wild) for u in x]
    if k == "Record":
        return {n: some(u, r, wild) for n, u in x}
    c, ts = r.choice(x)
    return {"ctor": c, "args": [some(u, r, wild) for u in ts]}


# ---- Proofs


class Unknown(Exception):
    pass


class Adt:
    def __init__(self, tag, parts):
        self.tag, self.parts = tag, parts


class Rec(dict):
    pass


W = z3.BitVecSort(64)


def bv(n):
    return z3.BitVecVal(n, 64)


class Symbols:
    """The arguments of both versions, and what is known about them. `parts` has the bounds of
    fields (`.name`) and of parts of constructors (`ctor.index`)."""

    def __init__(self, params, ranges, parts):
        self.known, self.n, self.parts = [], 0, {n: (a, b) for n, a, b in parts}
        self.args = [self.make(p["ty"], r) for p, r in zip(params, ranges)]

    def make(self, t, r=None):
        self.n += 1
        if t == "Int":
            v = z3.BitVec(f"x{self.n}", 64)
            if r:
                self.known += [v >= r[0], v <= r[1]]
            return v
        if t == "Bool":
            return z3.Bool(f"x{self.n}")
        if t == "Opaque":
            return ("opaque", z3.BitVec(f"x{self.n}", 64))
        (k, x), = t.items()
        if k in ("Tuple", "Pair"):
            return [self.make(u) for u in x]
        if k == "Option":
            tag = z3.BitVec(f"x{self.n}", 64)
            self.known.append(z3.Or(tag == 2, tag == 3))
            return Adt(tag, {2: [self.make(x)], 3: []})
        if k == "Record":
            return Rec({n: self.make(u, self.parts.get(f".{n}")) for n, u in x})
        tag = z3.BitVec(f"x{self.n}", 64)
        self.known.append(z3.Or([tag == -1, *(tag == c for c, _ in x)]))
        return Adt(tag, {c: [self.make(u, self.parts.get(f"{c}.{i}")) for i, u in enumerate(ts)] for c, ts in x})


def pick(c, a, b):
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [pick(c, x, y) for x, y in zip(a, b)]
    if isinstance(a, Rec) and isinstance(b, Rec):
        if a.keys() != b.keys():
            raise Unknown("other fields")
        return Rec({n: pick(c, a[n], b[n]) for n in a})
    if isinstance(a, Adt) and isinstance(b, Adt):
        parts = {k: [pick(c, x, y) for x, y in zip(a.parts[k], b.parts[k])] if k in a.parts and k in b.parts else a.parts.get(k, b.parts.get(k)) for k in a.parts | b.parts}
        return Adt(z3.If(c, a.tag, b.tag), parts)
    if isinstance(a, tuple) and isinstance(b, tuple):
        return ("opaque", z3.If(c, a[1], b[1]))
    if z3.is_expr(a) and z3.is_expr(b) and a.sort() == b.sort():
        return z3.If(c, a, b)
    raise Unknown("other types")


def equal(a, b):
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return z3.And([equal(x, y) for x, y in zip(a, b)])
    if isinstance(a, Rec) and isinstance(b, Rec) and a.keys() == b.keys():
        return z3.And([equal(a[n], b[n]) for n in a])
    if isinstance(a, Adt) and isinstance(b, Adt):
        same = [z3.Implies(a.tag == k, z3.And([equal(x, y) for x, y in zip(a.parts[k], b.parts[k])])) for k in a.parts if k in b.parts]
        return z3.And(a.tag == b.tag, *same)
    if isinstance(a, tuple) and isinstance(b, tuple):
        return a[1] == b[1]
    if z3.is_expr(a) and z3.is_expr(b) and a.sort() == b.sort():
        return a == b
    raise Unknown("other types")


NO, YES = z3.BoolVal(False), z3.BoolVal(True)


COMMUTES = {"Add", "Mul", "Eq", "Ne", "Min", "Max", "BitAnd", "BitOr", "BitXor"}


class Meaning:
    """The value of an expression, when it stops, and when no branch fits."""

    def __init__(self):
        self.size = 0

    def ev(self, e, at):
        self.size += 1
        if self.size > 3000:
            raise Unknown("too long")
        (k, x), = e.items()
        ev = self.ev
        match k:
            case "Int": return bv(x), NO, NO
            case "Bool": return z3.BoolVal(x), NO, NO
            case "Local": return at[x], NO, NO
            case "Unary":
                v, t, n = ev(x["expr"], at)
                if x["op"] == "Not":
                    return z3.Not(v), t, n
                if x["op"] == "Neg":
                    return -v, z3.Or(t, v == LOW), n
                return z3.If(v < 0, -v, v), z3.Or(t, v == LOW), n
            case "Binary":
                (a, t, n), (b, u, m) = ev(x["lhs"], at), ev(x["rhs"], at)
                v, o = self.binary(x["op"], a, b)
                return v, z3.Or(t, u, o), z3.Or(n, m)
            case "If" | "Select":
                (c, t, n), (a, u, m), (b, w, o) = ev(x["cond"], at), ev(x["then_branch"], dict(at)), ev(x["else_branch"], dict(at))
                return pick(c, a, b), z3.Or(t, z3.If(c, u, w) if k == "If" else z3.Or(u, w)), z3.Or(n, z3.If(c, m, o))
            case "Tuple":
                vs = [ev(y, at) for y in x]
                return [v[0] for v in vs], z3.Or([v[1] for v in vs]), z3.Or([v[2] for v in vs])
            case "MakeRecord":
                vs = [(n, ev(y, at)) for n, y in x]
                return Rec({n: v[0] for n, v in vs}), z3.Or([v[1] for _, v in vs]), z3.Or([v[2] for _, v in vs])
            case "MakeCtor":
                vs = [ev(y, at) for y in x["args"]]
                return Adt(bv(x["ctor_id"]), {x["ctor_id"]: [v[0] for v in vs]}), z3.Or([v[1] for v in vs]), z3.Or([v[2] for v in vs])
            case "TupleGet":
                v, t, n = ev(x["tuple"], at)
                return v[x["index"]], t, n
            case "GetField":
                v, t, n = ev(x["record"], at)
                return v[x["name"]], t, n
            case "Block":
                ts, ns = [], []
                for s in x["stmts"]:
                    v, t, n = ev(s["StoreLocal"]["value"], at)
                    at[s["StoreLocal"]["slot"]] = v
                    ts.append(t)
                    ns.append(n)
                v, t, n = ev(x["result"], at)
                return v, z3.Or([*ts, t]), z3.Or([*ns, n])
            case "Case":
                v, t, n = ev(x["scrutinee"], at)
                out = None
                for b in reversed(x["branches"]):
                    here = dict(at)
                    c = self.fits(b["pat"], v, here)
                    if c is None:  # it can't be that constructor
                        continue
                    gt = gn = NO
                    if b["guard"] is not None:
                        g, gt, gn = ev(b["guard"], here)
                    else:
                        g = YES
                    w, u, m = ev(b["body"], here)
                    if out is None:
                        out = (w, z3.And(c, z3.Or(gt, z3.And(g, u))), z3.If(c, z3.Or(gn, z3.If(g, m, YES)), YES))
                    else:
                        o = out
                        out = (pick(z3.And(c, g), w, o[0]), z3.If(c, z3.Or(gt, z3.If(g, u, o[1])), o[1]), z3.If(c, z3.Or(gn, z3.If(g, m, o[2])), o[2]))
                if out is None:
                    raise Unknown("no branch")
                return out[0], z3.Or(t, out[1]), z3.Or(n, out[2])
        raise Unknown(k)

    def binary(self, op, a, b):
        # The same order on both sides: Z3 can take very long to see that `a * b` is `b * a`.
        if op in COMMUTES and a.get_id() > b.get_id():
            a, b = b, a
        match op:
            case "Add": return a + b, z3.Not(z3.And(z3.BVAddNoOverflow(a, b, True), z3.BVAddNoUnderflow(a, b)))
            case "Sub": return a - b, z3.Not(z3.And(z3.BVSubNoOverflow(a, b), z3.BVSubNoUnderflow(a, b, True)))
            case "Mul": return a * b, z3.Not(z3.And(z3.BVMulNoOverflow(a, b, True), z3.BVMulNoUnderflow(a, b)))
            case "Div": return a / b, z3.Or(b == 0, z3.And(a == LOW, b == -1))
            case "Rem": return z3.SRem(a, b), z3.Or(b == 0, z3.And(a == LOW, b == -1))
            case "Eq": return a == b, NO
            case "Ne": return a != b, NO
            case "Lt": return a < b, NO
            case "Le": return a <= b, NO
            case "Gt": return a > b, NO
            case "Ge": return a >= b, NO
            case "Min": return z3.If(a < b, a, b), NO
            case "Max": return z3.If(a > b, a, b), NO
            case "BitAnd": return (z3.And(a, b) if z3.is_bool(a) else a & b), NO
            case "BitOr": return (z3.Or(a, b) if z3.is_bool(a) else a | b), NO
            case "BitXor": return (z3.Xor(a, b) if z3.is_bool(a) else a ^ b), NO
            case "Shl": return a << (b & 63), NO
            case "Shr": return a >> (b & 63), NO
        raise Unknown(op)

    def fits(self, p, v, at):
        """When it fits, or `None` if it never can."""
        if p == "Wild":
            return YES
        (k, x), = p.items()
        match k:
            case "Bind":
                at[x] = v
                return YES
            case "Int": return v == x
            case "Bool": return v == z3.BoolVal(x)
            case "Range": return z3.And(v >= x[0], v <= x[1])
            case "As":
                at[x["slot"]] = v
                return self.fits(x["pat"], v, at)
            case "Tuple": cs = [self.fits(p, w, at) for p, w in zip(x, v)]
            case "Ctor":
                if x["ctor_id"] not in v.parts:
                    return None
                cs = [v.tag == x["ctor_id"], *(self.fits(p, w, at) for p, w in zip(x["args"], v.parts[x["ctor_id"]]))]
            case "Or":
                cs = [c for p in x if (c := self.fits(p, v, at)) is not None]
                return z3.Or(cs) if cs else None
            case _: raise Unknown(k)
        return None if any(c is None for c in cs) else z3.And(cs)


def prove(f, g, ranges, parts, ms=2000):
    """`"proven"`: for all arguments inside of the bounds they stop for the same ones and give the
    same for the others. `"different"`, or `"unknown"`."""
    try:
        s = Symbols(f["params"], ranges, parts)
        at = {p["slot"]: v for p, v in zip(f["params"], s.args)}
        (a, t, n), (b, u, m) = Meaning().ev(f["body"], dict(at)), Meaning().ev(g["body"], dict(at))
        solver = z3.Solver()
        solver.set("timeout", ms)
        # The checker made sure that a branch fits in the first.
        solver.add(*s.known, z3.Not(n))
        solver.add(z3.Not(z3.And(z3.Not(m), t == u, z3.Or(t, equal(a, b)))))
        r = solver.check()
        return "proven" if r == z3.unsat else "different" if r == z3.sat else "unknown"
    except (Unknown, z3.Z3Exception, KeyError, IndexError, TypeError, AttributeError) as e:
        return "unknown"
