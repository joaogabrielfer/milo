"""Translates C to Milo through LLVM IR: `python3 llvm2milo.py in.ll out.milo [--words <module>] [--export name…]`.

LLVM IR is in SSA form, which is a functional program already: a block where paths meet is a local
function (or the result of an `if`), and what differs between the paths is its parameters. It also
has what C knows about its numbers: the names, the signs, and which operations can't overflow.

- A loop is a local function. It gets the variables that change, and reads the others from around it.
- What a loop or an `if` works out for later is its value, and the code goes on below it.
- Memory is a parameter and a result only of the functions that read or write it.
- A number is an `Int` with its real value where that is possible. `word.…` is there only where the
  C code can wrap around, or reads the same bits with another sign.
"""

import gzip
import re
import sys
from decimal import Decimal
from pathlib import Path

from llvm import Module, Unsupported, up

sys.setrecursionlimit(20000)
WORDS = {"case", "of", "if", "then", "else", "is", "as", "use", "import", "module", "for", "in", "and", "or", "not", "with", "except", "implicit", "using", "deriving", "do", "let", "where",
         "mem", "word", "panic", "todo", "show", "println", "eprintln", "start", "self", "True", "False", "copy", "fill", "length", "compare", "compare_text", "make", "find", "put", "unit", "type", "to", "map_err", "unreachable", "Memory"}
SIGNED = {8: "char", 16: "short", 32: "int"}
ATOM, CALL, MUL, ADD, CMP, NOT, AND, OR, IF = range(9)


class V:
    """A value: its text and what binds it, and the smallest and largest number that it can be. Only
    that number modulo 2^bits is what LLVM means, until `Writer.signed` or `unsigned` is asked."""

    # Another value that is 0 when this one is.
    zero = None

    def __init__(self, text, level=ATOM, lo=0, hi=0, reads=False, bool=False, const=False):
        self.text, self.level, self.lo, self.hi, self.reads, self.bool, self.const = text, level, lo, hi, reads, bool, const

    def at(self, level):
        return self.text if self.level <= level else f"({self.text})"


def number(n):
    return V(str(n) if n > -(1 << 63) else "word.least", ADD if -(1 << 63) < n < 0 else ATOM, n, n, const=True)


def of(text, level, lo, hi, *vs):
    return V(text, level, lo, hi, any(v.reads for v in vs))


def truth(text, level, *vs):
    return V(text, level, 0, 1, any(v.reads for v in vs), True)


def fraction(x):
    if x != x or x in (float("inf"), float("-inf")):
        raise Unsupported(str(x))
    text = format(Decimal(repr(x)), "f")
    return V(text if "." in text else text + ".0", ADD if text[0] == "-" else ATOM, const=True)


def bits(ty):
    if ty == "ptr":
        return 32
    if ty in (1, 8, 16, 32, 64):
        return ty
    raise Unsupported(f"i{ty}" if isinstance(ty, int) else ty if isinstance(ty, str) else "a struct as a value")


def typed(ty):
    return "Bool" if ty == 1 else "Float" if ty == "double" else "Int"


def passed(ty):
    """How a number is given back by a function, or given to one that isn't known: with a sign?"""
    return "s" if ty in (32, 64) else "u"


def quotient(a, b):
    return abs(a) // abs(b) * (1 if (a < 0) == (b < 0) else -1)


class Effects:
    """Which functions read or write memory."""

    def __init__(self, m):
        self.m = m
        self.reads, self.writes = {}, {}
        for n, f in m.functions.items():
            ops = [i for b in f.blocks.values() for i in b.code]
            stack = any(i[2] == "alloca" for i in ops)
            self.reads[n] = stack or any(i[2] in ("load", "store") for i in ops)
            self.writes[n] = stack or any(i[2] == "store" for i in ops)
            if f.error:
                self.reads[n] = self.writes[n] = False
        changed = True
        while changed:
            changed = False
            for n, f in m.functions.items():
                for b in f.blocks.values():
                    for i in b.code:
                        if i[2] == "call":
                            r, w = self.call(i[4][0])
                            if r and not self.reads[n] or w and not self.writes[n]:
                                self.reads[n], self.writes[n], changed = self.reads[n] or r or w, self.writes[n] or w, True

    def call(self, name):
        if name.startswith("@llvm."):
            if re.match(r"@llvm\.mem(cpy|move|set)", name):
                return True, True
            return False, False
        if name in self.m.functions:
            return self.reads[name], self.writes[name]
        if name[0] == "%":
            return True, True
        return LIBRARY.get(name, (None, False, False))[1:]


# What programs call without having it: the text, and whether it reads and writes.
LIBRARY = {
    "@memcpy": ("copy", True, True), "@memmove": ("copy", True, True), "@memset": ("fill", True, True), "@strlen": ("length", True, False),
    "@memcmp": ("compare", True, False), "@strcmp": ("compare_text", True, False), "@abort": (None, False, False),
}
IGNORED = ("@llvm.lifetime", "@llvm.assume", "@llvm.dbg", "@llvm.experimental.noalias", "@llvm.va_", "@llvm.stacksave", "@llvm.stackrestore", "@llvm.prefetch")


# What clang calls the results of operators.
PLAIN = {"arrayidx": "at", "arraydecay": "at", "add": "sum", "sub": "less", "inc": "next", "incdec": "after", "dec": "before", "cmp": "test", "tobool": "test", "lnot": "test", "cond": "x", "conv": "x",
         "shl": "x", "shr": "x", "and": "x", "or": "x", "xor": "x", "mul": "x", "div": "x", "rem": "x", "idxprom": "k", "add.ptr": "at", "spec.select": "x", "idx.ext": "k", "sub.ptr.sub": "size", "neg": "x", "land.ext": "both", "lor.ext": "either", "storemerge": "x", "retval": "result", "call": "result"}


class Names:
    def __init__(self, module):
        self.of, self.used = {}, set(WORDS)
        for n in module.functions:
            self.of[n] = self.fresh(n)

    def fresh(self, name, used=None):
        used = self.used if used is None else used
        name = PLAIN.get(re.sub(r"\d+(?=\.|$)|(\.(i|ptr))?$", "", name.lstrip("%")), name) if name[0] == "%" else name
        name = "%x" if re.fullmatch(r"%\d+", name) else name
        name = re.sub(r"(?<=[a-z_])\d\d+$", "", name) if name[0] == "%" else name
        name = re.sub(r"\W+", "_", re.sub(r"\.(addr|sroa|lcssa|not|ph|us|i|\d+)(?=\.|$)|\"", "", name.lstrip("@%"))).strip("_")
        name = re.sub(r"^[A-Z]+(?=[A-Z][a-z]|\d|_|$)|^[A-Z]", lambda m: m[0].lower(), name)
        name = "t" + name if not name or name[0].isdigit() else name
        name = name if name[0].islower() or name[0] == "_" else name.lower()
        base, k = name.rstrip("0123456789") or name, 2
        while name in used or name in self.used:
            name, k = f"{base}{k}", k + 1
        used.add(name)
        return name


class Writer:
    def __init__(self, m, f, effects, names, forms):
        self.m, self.f, self.effects, self.names, self.forms = m, f, effects, names, forms
        self.used = set()
        self.blocks = f.blocks
        self.graph()
        self.types = {p: ty for p, ty in f.params}
        self.where = {}
        for b in self.order:
            for to, ty, _ in b.phis:
                self.types[to], self.where[to] = ty, b.name
            for i in b.code:
                if i[0]:
                    self.types[i[0]], self.where[i[0]] = i[1], b.name
        self.count_uses()
        self.exact = self.exact_ones()
        self.vote()
        self.low_bounds()
        self.name = {}
        self.places = {i[0]: i[5][0][1] for b in self.order for i in b.code if i[2] == "load" and i[5][0][0] == "local" and not re.match(r"%(arrayidx|add\.ptr|arraydecay|incdec|\d)", i[5][0][1])}

    # ---- The graph of blocks

    def graph(self):
        first = next(iter(self.blocks))
        order, seen = [], set()

        def visit(n):
            stack = [(n, iter(self.blocks[n].next))]
            seen.add(n)
            while stack:
                n, rest = stack[-1]
                for t in rest:
                    if t not in seen:
                        seen.add(t)
                        stack.append((t, iter(self.blocks[t].next)))
                        break
                else:
                    order.append(n)
                    stack.pop()

        visit(first)
        order.reverse()
        self.first, self.rank = first, {n: i for i, n in enumerate(order)}
        self.order = [self.blocks[n] for n in order]
        self.preds = {n: [] for n in order}
        for b in self.order:
            for t in b.next:
                self.preds[t].append(b.name)
        self.idom = self.dominators(order, self.preds, self.rank)
        # The other way around, from the blocks that end the function. A panic isn't an end.
        ends = [b.name for b in self.order if b.term[0] == "ret"]
        preds = {n: [t for t in dict.fromkeys(self.blocks[n].next)] for n in order}
        back, seen = [], set()

        def visit_back(n):
            stack = [(n, iter(self.preds[n]))]
            seen.add(n)
            while stack:
                n, rest = stack[-1]
                for t in rest:
                    if t not in seen:
                        seen.add(t)
                        stack.append((t, iter(self.preds[t])))
                        break
                else:
                    back.append(n)
                    stack.pop()

        for e in ends:
            preds[e] = ["END"]
            if e not in seen:
                visit_back(e)
        back.append("END")
        back.reverse()
        rank = {n: i for i, n in enumerate(back)}
        self.ipdom = self.dominators(back, {n: [t for t in preds.get(n, []) if t in rank] for n in back}, rank)
        # Loops: a jump to a block that dominates where it comes from.
        self.loop = {}
        for b in self.order:
            for t in b.next:
                if self.dominates(t, b.name):
                    body = self.loop.setdefault(t, {t})
                    todo = [b.name]
                    while todo:
                        n = todo.pop()
                        if n not in body:
                            body.add(n)
                            todo += self.preds[n]
                elif self.rank[t] <= self.rank[b.name]:
                    raise Unsupported("a jump into a loop")
        self.reach_cache = {}

    @staticmethod
    def dominators(order, preds, rank):
        idom = {order[0]: order[0]}
        changed = True
        while changed:
            changed = False
            for n in order[1:]:
                new = None
                for p in preds[n]:
                    if p in idom:
                        a = p
                        if new is None:
                            new = p
                            continue
                        while a != new:
                            while rank[a] > rank[new]:
                                a = idom[a]
                            while rank[new] > rank[a]:
                                new = idom[new]
                if new is not None and idom.get(n) != new:
                    idom[n], changed = new, True
        return idom

    def dominates(self, a, b):
        while b != a:
            if b == self.first:
                return False
            b = self.idom[b]
        return True

    def reach(self, starts, stop):
        """The blocks from `starts` on, without passing `stop`."""
        key = (tuple(starts), stop)
        if key not in self.reach_cache:
            seen, todo = set(), [s for s in starts if s != stop]
            while todo:
                n = todo.pop()
                if n not in seen:
                    seen.add(n)
                    todo += [t for t in self.blocks[n].next if t != stop]
            self.reach_cache[key] = seen
        return self.reach_cache[key]

    # ---- What each value is

    def uses(self, b):
        """The locals that a block reads itself: `(name, instruction or None)`."""
        for i in b.code:
            for v in i[5]:
                if v[0] == "local":
                    yield v[1], i
            if i[2] == "call" and i[4][0][0] == "%":
                yield i[4][0], i
        if b.term[0] in ("if", "ret", "switch"):
            v = b.term[1] if b.term[0] == "if" else b.term[2]
            if v and v[0] == "local":
                yield v[1], b.term

    def count_uses(self):
        """How often each value is read, and from which blocks. A value for a phi is read by the
        block that jumps there."""
        self.count, self.readers = {}, {}
        for b in self.order:
            for n, _ in self.uses(b):
                self.count[n] = self.count.get(n, 0) + 1
                self.readers.setdefault(n, set()).add(b.name)
            for to, _, ins in b.phis:
                for p in self.preds[b.name]:
                    v = ins[p]
                    if v[0] == "local":
                        self.count[v[1]] = self.count.get(v[1], 0) + 1
                        self.readers.setdefault(v[1], set()).add(p)

    def exact_ones(self):
        """The values that something needs as real numbers, not only their low bits."""
        out = set()
        for b in self.order:
            for n, i in self.uses(b):
                if len(i) < 6 or i[2] not in ("add", "sub", "mul", "store", "trunc", "shl", "xor") or i[3] & {"nsw", "nuw"}:
                    out.add(n)
            for _, _, ins in b.phis:
                out |= {v[1] for v in ins.values() if v[0] == "local"}
        return out

    def vote(self):
        """Whether a parameter, a phi, or what comes from memory is kept with a sign."""
        signs = {}
        for b in self.order:
            for n, i in self.uses(b):
                if len(i) < 6:
                    continue
                op, flags = i[2], i[3]
                s = 0
                if op == "icmp":
                    s = 2 if i[4][0][0] == "s" else -2 if i[4][0][0] == "u" else 0
                    if any(v[0] == "int" and v[1] < 0 for v in i[5]):
                        s += 1
                elif op in ("sdiv", "srem", "ashr", "sext"):
                    s = 2
                elif op in ("add", "sub", "mul", "shl"):
                    s = 1 if "nsw" in flags else -1
                elif op in ("udiv", "urem", "lshr", "and", "or", "xor", "zext"):
                    s = -2
                elif op == "getelementptr":
                    s = 1
                signs[n] = signs.get(n, 0) + s
        for _ in range(2):
            for b in self.order:
                for to, _, ins in b.phis:
                    for v in ins.values():
                        if v[0] == "local":
                            signs[v[1]] = signs.get(v[1], 0) + (signs.get(to, 0) > 0) - (signs.get(to, 0) < 0)
                            signs[to] = signs.get(to, 0) + (signs[v[1]] > 0) - (signs[v[1]] < 0)
        self.form = {}
        for n, ty in self.types.items():
            self.form[n] = "u" if ty == "ptr" else "s" if ty == 64 else "s" if signs.get(n, 0) >= 0 and ty == 32 or signs.get(n, 0) > 0 else "u"

    def range(self, ty, form):
        if ty == "double":
            return 0, 0
        n = bits(ty)
        return (0, 1) if n == 1 else (0, (1 << n) - 1) if form == "u" else (-(1 << n - 1), (1 << n - 1) - 1)

    def low_bounds(self):
        """The phis that are never negative: all of them, until one gets something that can be."""
        self.lowest = {}
        for b in self.order:
            for to, ty, _ in b.phis:
                self.lowest[to] = max(0, self.range(ty, self.form[to])[0])
        changed = True
        while changed:
            changed = False
            known = {}
            for b in self.order:
                for to, ty, _ in b.phis:
                    known[to] = self.variable("x", to)
                for i in b.code:
                    if i[0]:
                        known[i[0]] = self.shape(i, known)
            for b in self.order:
                for to, ty, ins in b.phis:
                    low = self.range(ty, self.form[to])[0]
                    if self.lowest[to] > low and any(self.formed(self.get(ins[p], known), ty, self.form[to]).lo < 0 for p in self.preds[b.name]):
                        self.lowest[to], changed = low, True

    def shape(self, i, known):
        if i[2] in ("load", "call", "alloca"):
            return self.variable("x", i[0])
        v = self.compute(i, known)
        return V("x", ATOM, v.lo, v.hi, bool=v.bool)

    def variable(self, text, name):
        ty = self.types[name]
        lo, hi = self.range(ty, self.form[name])
        return V(text, ATOM, self.lowest.get(name, lo), hi, bool=ty == 1)

    # ---- Numbers

    def get(self, v, known):
        if v[0] == "int":
            return number(v[1])
        if v[0] == "float":
            return fraction(v[1])
        if v[0] == "local":
            if v[1] in known:
                return known[v[1]]
            if v[1] in self.types and v[1] not in self.where:
                return self.variable(self.name.get(v[1], "x") if hasattr(self, "name") else "x", v[1])
            # Defined in a block that is reached later in a loop.
            return self.variable("x", v[1])
        raise Unsupported("a value of several bytes")

    def signed(self, v, ty):
        n = bits(ty)
        if n == 1:
            return v
        half, whole = 1 << n - 1, 1 << n
        if v.const:
            return number((v.lo + half) % whole - half)
        if -half <= v.lo and v.hi < half:
            return v
        lo, hi = -half, half - 1
        if n == 64:
            raise Unsupported("a number outside of 64 bits")
        if n == 32:
            return of(f"word.{'signed' if v.lo >= 0 and v.hi < whole else 'wrap'} {v.at(ATOM)}", CALL, lo, hi, v)
        return of(f"word.signed{n} {v.at(ATOM)}", CALL, lo, hi, v)

    def unsigned(self, v, ty):
        n = bits(ty)
        if n == 1:
            return v
        whole = 1 << n
        if v.const:
            return number(v.lo % whole) if n < 64 else v
        if n == 64 or 0 <= v.lo and v.hi < whole:
            return v
        if v.lo >= 0:
            return of(f"{v.at(MUL)} % {whole}", MUL, 0, whole - 1, v)
        if n == 32:
            return of(f"word.{'unsigned' if v.lo >= -whole and v.hi < whole else 'low'} {v.at(ATOM)}", CALL, 0, whole - 1, v)
        return of(f"word.low {v.at(ATOM)} % {whole}", MUL, 0, whole - 1, v)

    def formed(self, v, ty, form):
        if ty == "double":
            return v
        return self.truth(v) if ty == 1 else self.signed(v, ty) if form == "s" else self.unsigned(v, ty)

    @staticmethod
    def truth(v):
        if v.bool:
            return v
        if v.const:
            return V("True" if v.lo % 2 else "False", ATOM, v.lo % 2, v.lo % 2, bool=True, const=True)
        return truth(f"{v.at(MUL)} % 2 != 0", CMP, v)

    @staticmethod
    def as_int(v):
        return V(f"if {v.text} then 1 else 0", IF, 0, 1, v.reads) if v.bool and not v.const else v

    def compute(self, i, known):
        to, ty, op, flags, extra, args = i
        a, *rest = [self.get(v, known) for v in args]
        b = rest[0] if rest else None
        if op == "icmp":
            return self.compare(*extra, a, b)
        if op == "fcmp":
            sign = {"oeq": "==", "une": "!=", "ogt": ">", "oge": ">=", "olt": "<", "ole": "<="}.get(extra)
            if not sign:
                raise Unsupported(f"fcmp {extra}")
            return truth(f"{a.at(ADD)} {sign} {b.at(ADD)}", CMP, a, b)
        if ty == "double" and op in ("fadd", "fsub", "fmul", "fdiv", "fneg"):
            if op == "fneg":
                return of(f"-{a.at(CALL)}", ADD, 0, 0, a)
            sign, level = {"fadd": ("+", ADD), "fsub": ("-", ADD), "fmul": ("*", MUL), "fdiv": ("/", MUL)}[op]
            return of(f"{a.at(level)} {sign} {b.at(level + (-1 if level > CALL else 0))}", level, 0, 0, a, b)
        if op in ("sitofp", "uitofp") and ty == "double":
            a = self.as_int(self.truth(a)) if extra == 1 else self.signed(a, extra) if op[0] == "s" or extra == 64 else self.unsigned(a, extra)
            if op[0] == "u" and a.lo < 0:
                raise Unsupported(op)
            return of(f"word.to_float {a.at(ATOM)}", CALL, 0, 0, a)
        if op in ("fptosi", "fptoui") and extra == "double":
            return of(f"word.to_int {a.at(ATOM)}", CALL, *self.range(ty, "s" if op == "fptosi" or ty == 64 else "u"), a)
        if op == "select":
            return self.select(ty, to, a, *rest)
        if op == "getelementptr":
            return self.element(flags, extra, a, rest)
        if op in ("ptrtoint", "inttoptr", "bitcast", "freeze"):
            bits(ty)
            return a if op == "freeze" else self.unsigned(a, extra) if bits(ty) != bits(extra) else a
        if op == "zext":
            bits(ty)
            return self.as_int(self.truth(a)) if extra == 1 else self.unsigned(a, extra)
        if op == "sext":
            bits(ty)
            return of(f"if {self.truth(a).text} then -1 else 0", IF, -1, 0, a) if extra == 1 else self.signed(a, extra)
        if op == "trunc":
            bits(extra)
            return self.truth(a) if ty == 1 else a
        if bits(ty) == 1:
            a, b = self.truth(a), self.truth(b)
            if op == "and":
                return truth(f"{a.at(AND)} and {b.at(AND)}", AND, a, b)
            if op == "or":
                return truth(f"{a.at(OR)} or {b.at(OR)}", OR, a, b)
            if op in ("xor", "add", "sub"):
                return truth(f"not {a.at(CALL)}", NOT, a) if b.const and b.lo else truth(f"{a.at(ADD)} != {b.at(ADD)}", CMP, a, b)
            raise Unsupported(f"{op} on i1")
        return self.arithmetic(op, flags, ty, self.as_int(a), self.as_int(b))

    def compare(self, pred, ty, a, b):
        sign = {"eq": "==", "ne": "!=", "gt": ">", "ge": ">=", "lt": "<", "le": "<="}[pred[-2:]]
        if ty == 1:
            a, b = self.truth(a), self.truth(b)
            if b.const:
                return a if (pred == "eq") == bool(b.lo) else truth(f"not {a.at(CALL)}", NOT, a)
        elif pred in ("eq", "ne") and b.const and b.lo == 0 and a.zero:
            a = a.zero
        elif pred in ("eq", "ne"):
            # The form that needs the least work.
            tries = [(self.signed(a, ty), self.signed(b, ty)), (self.unsigned(a, ty), self.unsigned(b, ty))]
            a, b = min(tries, key=lambda t: len(t[0].text) + len(t[1].text))
        elif pred[0] == "s" or bits(ty) == 64:
            a, b = self.signed(a, ty), self.signed(b, ty)
            if pred[0] == "u" and (a.lo < 0 or b.lo < 0):
                a, b = (number(v.lo ^ -(1 << 63)) if v.const else of(f"word.flip {v.at(ATOM)}", CALL, -(1 << 63), (1 << 63) - 1, v) for v in (a, b))
        else:
            a, b = self.unsigned(a, ty), self.unsigned(b, ty)
        return truth(f"{a.at(ADD)} {sign} {b.at(ADD)}", CMP, a, b)

    def select(self, ty, to, c, a, b):
        c = self.truth(c)
        if ty == 1:
            a, b = self.truth(a), self.truth(b)
            if b.const and not b.lo:
                return truth(f"{c.at(AND)} and {a.at(AND)}", AND, c, a)
            if a.const and a.lo:
                return truth(f"{c.at(OR)} or {b.at(OR)}", OR, c, b)
            return truth(f"if {c.text} then {a.text} else {b.text}", IF, c, a, b)
        a, b = self.formed(self.as_int(a), ty, self.form[to]), self.formed(self.as_int(b), ty, self.form[to])
        return of(f"if {c.text} then {a.text} else {b.text}", IF, min(a.lo, b.lo), max(a.hi, b.hi), c, a, b)

    def element(self, flags, extra, a, terms):
        offset, sizes = extra
        a = self.unsigned(a, "ptr")
        text, lo, hi, vs = [a.at(ADD)] if not a.const else [], a.lo, a.hi, [a]
        if a.const:
            offset += a.lo
        for v, size in zip(terms, sizes):
            v = self.signed(self.as_int(v), 32) if v.lo < -(1 << 31) or v.hi >= 1 << 31 else self.as_int(v)
            text.append(v.at(MUL if v.text[0] == "-" else ADD) if size == 1 else f"{size} * {v.at(CALL)}")
            lo, hi, vs = lo + min(0, v.lo * size), hi + v.hi * size, [*vs, v]
        if not text:
            return number(offset)
        text = " + ".join(text)
        if offset and a.const:
            text = f"{offset} + {text}"
        elif offset:
            text += f" + {offset}" if offset > 0 else f" - {-offset}"
            lo, hi = lo + offset, hi + offset
        level = ADD if " " in text else ATOM
        if len(text.split(" ")) == 1:
            level = a.level if vs[-1] is a else ATOM
        if flags & {"inbounds", "nuw", "nusw"}:
            lo, hi = 0, (1 << 32) - 1
        return of(text, level, lo, hi, *vs)

    def arithmetic(self, op, flags, ty, a, b):
        n = bits(ty)
        half, whole = 1 << n - 1, 1 << n
        c = b.lo if b.const else None
        if op == "shl" and c is not None:
            if not 0 <= c < min(n, 62):
                raise Unsupported("a shift by too much")
            op, b, c = "mul", number(1 << c), 1 << c
        if op == "or" and "disjoint" in flags:
            op, flags = "add", flags | {"nuw"}
        if op in ("add", "sub", "mul"):
            if c is not None and c >= half and n < 64:
                c -= whole
                b = number(c)
            if op == "sub" and a.const and a.lo == 0:
                pass
            if op == "add" and c is not None and c < 0:
                op, b, c = "sub", number(-c), -c
                flags = flags - {"nuw"}
            safe = None
            if "nsw" in flags:
                a, b, safe = self.signed(a, ty), self.signed(b, ty), (-half, half - 1)
                if "nuw" in flags and a.lo >= 0 and b.lo >= 0:
                    safe = (0, half - 1)
            elif "nuw" in flags and n < 64:
                a, b, safe = self.unsigned(a, ty), self.unsigned(b, ty), (0, whole - 1)
            else:
                # Numbers that weren't brought back yet can't grow without end.
                big = 1 << 40 if op == "mul" else 1 << 60
                if n < 64 and max(abs(a.lo), abs(a.hi), 1) * (max(abs(b.lo), abs(b.hi), 1) if op == "mul" else 1) > big:
                    a = self.unsigned(a, ty)
                if n < 64 and op != "mul" and max(abs(b.lo), abs(b.hi)) > big:
                    b = self.unsigned(b, ty)
            if op == "mul":
                ends = [x * y for x in (a.lo, a.hi) for y in (b.lo, b.hi)]
                lo, hi = min(ends), max(ends)
                text, level = f"{a.at(MUL)} * {b.at(CALL)}", MUL
            elif op == "add":
                lo, hi, text, level = a.lo + b.lo, a.hi + b.hi, f"{a.at(ADD)} + {b.at(MUL if b.text[0] == '-' else ADD)}", ADD
            else:
                lo, hi = a.lo - b.hi, a.hi - b.lo
                text, level = (f"-{b.at(CALL)}" if a.const and a.lo == 0 else f"{a.at(ADD)} - {b.at(MUL)}"), ADD
            if safe:
                lo, hi = max(lo, safe[0]), min(hi, safe[1])
            if lo < -(1 << 63) or hi >= 1 << 63 or lo > hi:
                if n == 64:
                    return of(f"word.{op}64 {a.at(ATOM)} {b.at(ATOM)}", CALL, -half, half - 1, a, b)
                a, b = self.unsigned(a, ty), self.unsigned(b, ty)
                return of(f"word.mul {a.at(ATOM)} {b.at(ATOM)}", CALL, 0, whole - 1, a, b)
            return of(text, level, lo, hi, a, b)
        if op in ("sdiv", "srem"):
            a, b = self.signed(a, ty), self.signed(b, ty)
            if n < 64 or c not in (None, -1) or a.lo > -half:
                if op == "sdiv":
                    ends = [quotient(x, c) for x in (a.lo, a.hi)] if c else [-max(-a.lo, a.hi), max(-a.lo, a.hi)]
                    return of(f"{a.at(MUL)} / {b.at(CALL)}", MUL, min(ends), max(ends), a, b)
                most = max(abs(b.lo), abs(b.hi)) - 1
                return of(f"{a.at(MUL)} % {b.at(CALL)}", MUL, max(a.lo, -most) if a.lo < 0 else 0, min(max(a.hi, 0), most), a, b)
            return of(f"word.{'div_s' if op == 'sdiv' else 'rem_s'}64 {a.at(ATOM)} {b.at(ATOM)}", CALL, -half, half - 1, a, b)
        if op == "ashr":
            a = self.signed(a, ty)
            if c is None:
                b = self.unsigned(b, ty)
                return of(f"word.shift_down {a.at(ATOM)} {b.at(ATOM)}", CALL, a.lo if a.lo < 0 else 0, max(a.hi, 0), a, b)
            if c == 0:
                return a
            if a.lo >= 0 or "exact" in flags and c < 63:
                return of(f"{a.at(MUL)} / {1 << c}", MUL, quotient(a.lo, 1 << c), quotient(a.hi, 1 << c), a)
            return of(f"word.shift_down {a.at(ATOM)} {c}", CALL, a.lo >> c, a.hi >> c, a)
        if op == "shl":
            if n == 64:
                return of(f"word.shl64 {a.at(ATOM)} {b.at(ATOM)}", CALL, -half, half - 1, a, b)
            a, b = self.unsigned(a, ty), self.unsigned(b, ty)
            return of(f"word.shl {a.at(ATOM)} {b.at(ATOM)}", CALL, 0, (1 << 32) - 1, a, b)
        a, b = self.unsigned(a, ty), self.unsigned(b, ty)
        c = b.lo if b.const else None
        if n == 64 and (a.lo < 0 or b.lo < 0):
            if op == "and" and (m := next((x for x in ((a, c), (b, a.lo if a.const else None)) if x[1] is not None and 0 < x[1] < 1 << 32 and x[1] & (x[1] + 1) == 0), None)):
                v, c = m
                return of(f"word.low {v.at(ATOM)}" + (f" % {c + 1}" if c + 1 < 1 << 32 else ""), MUL if c + 1 < 1 << 32 else CALL, 0, c, v)
            if op == "xor" and c == -1:
                return of(f"-1 - {a.at(MUL)}", ADD, -1 - a.hi, -1 - a.lo, a)
            name = {"udiv": "div_u", "urem": "rem_u", "lshr": "shr_u"}.get(op, op)
            lo, hi = (0, half - 1) if op == "lshr" and c else (-half, half - 1)
            if op == "and" and (a.lo >= 0 or b.lo >= 0):
                lo, hi = 0, min(v.hi for v in (a, b) if v.lo >= 0)
            return of(f"word.{name}64 {a.at(ATOM)} {b.at(ATOM)}", CALL, lo, hi, a, b)
        if op == "udiv":
            return of(f"{a.at(MUL)} / {b.at(CALL)}", MUL, 0, a.hi // max(b.lo, 1), a, b)
        if op == "urem":
            return of(f"{a.at(MUL)} % {b.at(CALL)}", MUL, 0, min(a.hi, max(b.hi - 1, 0)), a, b)
        if op == "lshr":
            if c is not None:
                return a if c == 0 else of(f"{a.at(MUL)} / {1 << c}", MUL, 0, a.hi >> c, a) if c < 63 else number(0)
            return of(f"word.shr_u {a.at(ATOM)} {b.at(ATOM)}" if n < 64 else f"word.shr_u64 {a.at(ATOM)} {b.at(ATOM)}", CALL, 0, a.hi, a, b)
        if a.const and not b.const:
            a, b, c = b, a, a.lo
        most = (1 << max(a.hi, b.hi).bit_length()) - 1
        wide = "64" if max(a.hi, b.hi) >= 1 << 32 else ""
        if op == "and":
            if c is not None:
                if c & (c + 1) == 0:
                    return a if a.hi <= c else of(f"{a.at(MUL)} % {c + 1}", MUL, 0, c, a)
                low = c & -c
                if (c // low) & (c // low + 1) == 0:
                    # Bits from the middle.
                    some = f"{a.at(MUL)} / {low}" if low > 1 else a.at(MUL)
                    if c + low <= a.hi:
                        some += f" % {c // low + 1}"
                    v = of(f"{some} * {low}", MUL, 0, min(a.hi, c), a)
                    v.zero = of(some, MUL, 0, c // low, a)
                    return v
            return of(f"word.bit_and {a.at(ATOM)} {b.at(ATOM)}" if not wide else f"word.and64 {a.at(ATOM)} {b.at(ATOM)}", CALL, 0, min(a.hi, b.hi), a, b)
        if op == "xor" and c is not None and c == whole - 1:
            return of(f"{c} - {a.at(MUL)}", ADD, 0, c, a)
        return of(f"word.bit_{op} {a.at(ATOM)} {b.at(ATOM)}" if not wide else f"word.{op}64 {a.at(ATOM)} {b.at(ATOM)}", CALL, 0, most, a, b)

    # ---- Writing

    def type_of(self, n):
        return typed(self.types[n])

    def call_name(self, n):
        """A new name for a value. Two values can share one if no code sees both."""
        title = n
        if re.fullmatch(r"%\d+", n):
            # What comes from memory is called like the place.
            title = self.places.get(n, n)
        self.name[n] = self.names.fresh(title, self.used)
        return self.name[n]

    def bind(self, out, name, v, known):
        if name in self.exact:
            v = self.formed(v, self.types[name], self.form[name])
        if (v.level == ATOM or v.const) and not v.reads:
            known[name] = v
            return
        text = self.call_name(name)
        out.append(f"{text} := {v.text};")
        known[name] = V(text, ATOM, v.lo, v.hi, bool=v.bool)

    def statements(self, b, known):
        """The code of a block without its end. What is read once, in the same block, goes where it
        is read, if nothing changes the memory in between."""
        out, waiting = [], {}

        def settle(keep):
            for n in [n for n, v in waiting.items() if v.reads and n not in keep]:
                self.bind(out, n, waiting.pop(n), known)

        for i in b.code:
            to, ty, op = i[:3]
            for v in i[5]:
                if v[0] == "local" and v[1] in waiting:
                    known[v[1]] = waiting.pop(v[1])
            effect = op == "store" or op == "call" and self.effects.call(i[4][0])[1]
            if op == "alloca":
                if self.count.get(to):
                    text = f"frame + {i[4]}" if i[4] else "frame"
                    known[to] = V(self.call_name(to), ATOM, 0, (1 << 32) - 1)
                    out.append(f"{self.name[to]} := {text};")
                continue
            if op == "call" and i[4][0].startswith(IGNORED):
                continue
            if to and not effect and not self.count.get(to):
                if op != "call" or self.effects.call(i[4][0]) is not None:
                    continue
            if effect:
                settle(())
            v = self.load(i, known) if op == "load" else self.store(i, known) if op == "store" else self.call(i, known) if op == "call" else self.compute(i, known)
            if effect:
                if op == "call" and i[4][0] in ("@memcpy", "@memmove", "@memset"):
                    # The library gives back where the bytes are.
                    out.append(f"mem := {v.text};")
                    if to and self.count.get(to):
                        known[to] = self.get(i[5][0], known)
                elif op == "store" or not to or not self.count.get(to):
                    out.append(f"{'(mem, _)' if op == 'call' and to else 'mem'} := {v.text};")
                else:
                    out.append(f"(mem, {self.call_name(to)}) := {v.text};")
                    known[to] = V(self.name[to], ATOM, v.lo, v.hi, bool=ty == 1)
                continue
            if not to:
                if v is not None:
                    out.append(f"_ := {v.text};" if ty != "void" else v.text + ";")
                continue
            local = self.readers.get(to, set()) == {b.name} and self.count[to] == 1
            if (v.level == ATOM or v.const) and not v.reads:
                known[to] = v
            elif local and len(v.text) < 60:
                waiting[to] = v
                known[to] = v
            else:
                self.bind(out, to, v, known)
        return out

    def load(self, i, known):
        ty, at = i[1], self.unsigned(self.get(i[5][0], known), "ptr")
        n = bits(ty)
        if n == 1:
            return truth(f"load8 mem {at.at(ATOM)} != 0", CMP, V("", reads=True))
        if n == 64:
            return V(f"load64 mem {at.at(ATOM)}", CALL, -(1 << 63), (1 << 63) - 1, True)
        v = V(f"load{n} mem {at.at(ATOM)}", CALL, 0, (1 << n) - 1, True)
        if self.form[i[0]] == "s":
            return V(f"load_{SIGNED[n]} mem {at.at(ATOM)}", CALL, -(1 << n - 1), (1 << n - 1) - 1, True)
        return v

    def store(self, i, known):
        ty = i[1]
        n = max(8, bits(ty))
        x = self.as_int(self.get(i[5][0], known))
        if -(1 << n - 1) <= x.lo < 0 and x.hi < 1 << n - 1 and n < 64 and not x.const:
            return V(f"store_{SIGNED[n]} mem {self.unsigned(self.get(i[5][1], known), 'ptr').at(ATOM)} {x.at(ATOM)}", CALL)
        return V(f"store{n} mem {self.unsigned(self.get(i[5][1], known), 'ptr').at(ATOM)} {self.unsigned(x, n).at(ATOM)}", CALL)

    def call(self, i, known):
        to, ty, _, _, (name, types), args = i
        if to and self.count.get(to) and ty != "double":
            bits(ty)
        args = [self.get(v, known) for v in args]
        if name.startswith("@llvm."):
            return self.intrinsic(name, ty, types, args)
        if name[0] == "%":
            key = (ty, tuple(types))
            args = [self.formed(a if t == 1 else self.as_int(a), t, passed(t)) for a, t in zip(args, types)]
            self.names.indirect.add(key)
            pointer = self.unsigned(self.get(("local", name), known), "ptr")
            return V(" ".join([indirect_name(key), "mem", pointer.at(ATOM), *[a.at(ATOM) for a in args]]), CALL, *(self.range(ty, passed(ty)) if ty != "void" else (0, 0)), reads=True, bool=ty == 1)
        reads, writes = self.effects.call(name)
        if name in self.m.functions:
            f = self.m.functions[name]
            text = self.names.of[name]
            if f.error is None and len(args) == len(f.params):
                args = [self.formed(self.as_int(a) if t != 1 else a, t, self.forms[name][k]) for k, (a, (_, t)) in enumerate(zip(args, f.params))]
            else:
                text, args, reads = None, [], False
        else:
            text = LIBRARY.get(name, (None,))[0]
            args = [self.unsigned(a, t) for a, t in zip(args, types)]
        if text is None:
            v = V(f'unreachable "no {name[1:]}"', CALL, reads=True, bool=ty == 1)
        else:
            v = V(" ".join([text, *(["mem"] if reads else []), *[a.at(ATOM) for a in args]]) + ("" if reads or args else " ()"), CALL, reads=reads, bool=ty == 1)
        if ty != "void" and to and self.count.get(to):
            v.lo, v.hi = self.range(ty, passed(ty))
            if name in LIBRARY and text:
                v.lo, v.hi = -(1 << 31), (1 << 32) - 1
        return v

    def intrinsic(self, name, ty, types, args):
        op = name.split(".")[1]
        if op in ("memcpy", "memmove", "memset"):
            to, x, n = self.unsigned(args[0], "ptr"), self.unsigned(args[1], types[1]), self.unsigned(args[2], types[2])
            return V(f"{'fill' if op == 'memset' else 'copy'} mem {to.at(ATOM)} {x.at(ATOM)} {n.at(ATOM)}", CALL)
        if op == "is" and ".constant." in name:
            return V("False", ATOM, 0, 0, bool=True, const=True)
        if op == "expect":
            return args[0]
        if op in ("trap", "ubsantrap", "debugtrap"):
            return V('unreachable "trap"', CALL, reads=True)
        n = bits(ty)
        if op in ("smax", "smin", "umax", "umin"):
            a, b = (self.signed(v, ty) if op[0] == "s" or n == 64 else self.unsigned(v, ty) for v in args)
            if op[0] == "u" and n == 64 and (a.lo < 0 or b.lo < 0):
                return of(f"word.{op}64 {a.at(ATOM)} {b.at(ATOM)}", CALL, -(1 << 63), (1 << 63) - 1, a, b)
            pick = max if op.endswith("max") else min
            return of(f"word.{op[1:]} {a.at(ATOM)} {b.at(ATOM)}", CALL, pick(a.lo, b.lo), pick(a.hi, b.hi), a, b)
        if op == "abs":
            a = self.signed(args[0], ty)
            return of(f"word.abs {a.at(ATOM)}", CALL, 0, 1 << n - 1, a) if n < 64 else of(f"word.abs {a.at(ATOM)}", CALL, 0, (1 << 63) - 1, a)
        if op in ("fshl", "fshr") and args[2].const and n <= 32:
            # The bits of two numbers next to each other.
            k = args[2].lo % n
            k = k if op == "fshl" else n - k
            a, b, high, low = self.unsigned(args[0], ty), self.unsigned(args[1], ty), 1 << k, 1 << n - k
            if k % n == 0:
                return a if op == "fshl" else b
            return of(f"{a.at(MUL)} % {low} * {high} + {b.at(MUL)} / {low}", ADD, 0, (1 << n) - 1, a, b)
        if op in ("fshl", "fshr") and args[0].text == args[1].text and n == 64 and args[2].const:
            a, k = args[0], args[2].lo % 64
            return of(f"word.rotl64 {a.at(ATOM)} {k if op == 'fshl' else (64 - k) % 64}", CALL, -(1 << 63), (1 << 63) - 1, a)
        if op in ("fshl", "fshr") and args[0].text == args[1].text and n in (32, 64):
            a, k = self.unsigned(args[0], ty), self.unsigned(args[2], ty)
            if op == "fshr" and n == 64:
                raise Unsupported(name)
            return of(f"word.rot{op[-1]}{'64' if n == 64 else ''} {a.at(ATOM)} {k.at(ATOM)}", CALL, *((0, (1 << 32) - 1) if n == 32 else (-(1 << 63), (1 << 63) - 1)), a, k)
        if op == "ctlz" and n in (32, 64) or op == "cttz" and n in (32, 64) or op == "ctpop" and n in (32, 64):
            a = self.unsigned(args[0], ty)
            return of(f"word.{ {'ctlz': 'clz', 'cttz': 'ctz', 'ctpop': 'popcnt'}[op] }{'64' if n == 64 else ''} {a.at(ATOM)}", CALL, 0, n, a)
        if op == "bitreverse" and n == 8:
            a = self.unsigned(args[0], ty)
            return of(f"word.reverse8 {a.at(ATOM)}", CALL, 0, 255, a)
        if op == "bswap" and n == 16:
            a = self.unsigned(args[0], ty)
            return of(f"{a.at(MUL)} % 256 * 256 + {a.at(MUL)} / 256", ADD, 0, 65535, a)
        if op == "bswap" and n == 64:
            return of(f"word.swap64 {args[0].at(ATOM)}", CALL, -(1 << 63), (1 << 63) - 1, args[0])
        if op == "bswap" and n == 32:
            a = self.unsigned(args[0], ty)
            return of(f"word.swap {a.at(ATOM)}", CALL, 0, (1 << 32) - 1, a)
        if op in ("usub", "uadd") and name.split(".")[2] == "sat" and n == 32:
            a, b = self.unsigned(args[0], ty), self.unsigned(args[1], ty)
            return of(f"word.max 0 ({a.at(ADD)} - {b.at(MUL)})" if op == "usub" else f"word.min {(1 << 32) - 1} ({a.at(ADD)} + {b.at(MUL)})", CALL, 0, (1 << 32) - 1, a, b)
        raise Unsupported(name)

    # ---- Blocks as expressions. A goal is what they end with: `None` for the end of the function, or
    # the block where they meet and what it needs to know: `(block, values, memory)`.

    def touches(self, blocks):
        reads = writes = False
        for n in blocks:
            for i in self.blocks[n].code:
                if i[2] == "store":
                    reads = writes = True
                elif i[2] == "load":
                    reads = True
                elif i[2] == "call" and not i[4][0].startswith(IGNORED):
                    r, w = self.effects.call(i[4][0])
                    reads, writes = reads or r or w, writes or w
        return reads, writes

    def goal(self, start, at, blocks):
        """To go to `at` from `blocks`."""
        inner = [n for n in self.types if self.where.get(n) in blocks and self.readers.get(n, set()) - blocks]
        phis = [to for to, _, _ in self.blocks[at].phis if self.count.get(to)]
        # What is the same on all ways, and known before them, isn't a result.
        fixed = {}
        for to, _, ins in self.blocks[at].phis:
            values = {ins[p] for p in self.preds[at] if p in blocks or p == start}
            if to in phis and len(values) == 1:
                v = values.pop()
                if v[0] == "int" or v[0] == "local" and self.where.get(v[1]) not in blocks:
                    fixed[to] = v
        return (at, tuple(n for n in phis if n not in fixed), tuple(inner), self.touches(blocks)[1], fixed)

    def goal_type(self, goal):
        if goal is None:
            parts = (["Memory"] if self.effects.writes[self.f.name] else []) + ([] if self.f.ret == "void" else [typed(self.f.ret)])
        else:
            parts = (["Memory"] if goal[3] else []) + [self.type_of(n) for n in goal[1] + goal[2]]
        return " * ".join(parts) if parts else "()"

    def edge(self, a, b, known):
        """The values that `b` gets from `a`."""
        out = {}
        for to, ty, ins in self.blocks[b].phis:
            if self.count.get(to):
                v = self.get(ins[a], known)
                out[to] = self.formed(v if ty == 1 else self.as_int(v), ty, self.form[to])
        return out

    def finish(self, a, goal, known):
        values = self.edge(a, goal[0], known)
        parts = (["mem"] if goal[3] else []) + [values[n].text for n in goal[1]] + [self.formed(known[n], self.types[n], self.form[n]).text for n in goal[2]]
        return "()" if not parts else parts[0] if len(parts) == 1 else f"({', '.join(parts)})"

    def meeting(self, name, goal, blocks_from):
        """Where all the ways from a block meet again, if the code can go on from there."""
        at = self.ipdom.get(name, "END")
        inside = self.loop.get(name) if blocks_from == "loop" else None
        while inside and at != "END" and at in inside:
            at = self.ipdom.get(at, "END")
        if at == "END" or goal and at == goal[0] or not self.dominates(name, at) or at == name:
            return None
        starts = [name] if blocks_from == "loop" else self.blocks[name].next
        blocks = self.reach(starts, at)
        if not all(self.dominates(name, n) for n in blocks) or name in blocks and blocks_from != "loop":
            return None
        return at, blocks

    def go(self, name, goal, known, functions):
        """The lines of the expression that starts at a block."""
        used = set(self.used)
        lines = self.block(name, goal, known, functions)
        self.used = used
        if len(lines) > 1 and lines[-2].startswith(f"{lines[-1]} := ") and lines[-2][-1] == ";":
            lines[-2:] = [lines[-2][len(lines[-1]) + 4 : -1]]
        return lines

    def block(self, name, goal, known, functions):
        b = self.blocks[name]
        known = dict(known)
        out = self.statements(b, known)
        term = b.term
        if term[0] == "ret":
            value = None if term[1] == "void" else self.formed(self.get(term[2], known) if term[1] == 1 else self.as_int(self.get(term[2], known)), term[1], passed(term[1]))
            values = [value.text] if value else []
            if self.effects.writes[self.f.name]:
                if self.frame:
                    if value and value.reads:
                        out.append(f"value := {values[0]};")
                        values = ["value"]
                    values.insert(0, f"store32 mem 4 (frame + {self.frame})")
                else:
                    values.insert(0, "mem")
            return [*out, "()" if not values else values[0] if len(values) == 1 else f"({', '.join(values)})"]
        if term[0] == "trap":
            return [*out, f'unreachable "{term[1]}"']
        if term[0] == "jump":
            return [*out, *self.jump(name, b.next[0], goal, known, functions)]
        met = self.meeting(name, goal, "branch")
        if met:
            at, blocks = met
            inner = self.goal(name, at, blocks)
            return self.after(out, inner, lambda: self.branches(name, inner, known, functions), goal, known, functions)
        return [*out, *self.branches(name, goal, known, functions)]

    def after(self, out, inner, lines, goal, known, functions):
        """What the ways to a block give it, and the code from there on."""
        out, at = list(out), inner[0]
        known = dict(known)
        for to, v in inner[4].items():
            ty = self.types[to]
            v = self.get(v, known)
            known[to] = self.formed(v if ty == 1 else self.as_int(v), ty, self.form[to])
        lines = lines() if inner[1] or inner[2] or inner[3] else None
        left, first = self.bound(inner, lines, known) if lines else ("", [])
        if at in self.loop:
            values = {to: known[to] for to, _, _ in self.blocks[at].phis if self.count.get(to)}
            rest = self.enter(at, values, goal, known, functions)
        else:
            rest = self.go(at, goal, known, functions)
        return [*out, *lines] if lines and rest == [left] else [*out, *first, *rest]

    def bound(self, goal, lines, known):
        """`x := …;` with the lines of an expression."""
        names = [self.call_name(n) for n in goal[1] + goal[2]]
        for n in goal[1] + goal[2]:
            known[n] = self.variable(self.name[n], n)
        names = (["mem"] if goal[3] else []) + names
        left = names[0] if len(names) == 1 else f"({', '.join(names)})"
        if len(lines) == 1:
            return left, [f"{left} := {lines[0]};"]
        if lines[0].startswith("if ") and self.single(lines):
            return left, [f"{left} := {lines[0]}", *lines[1:-1], lines[-1] + ";"]
        return left, [f"{left} := (", *["    " + s for s in lines], ");"]

    def branches(self, name, goal, known, functions):
        b = self.blocks[name]
        functions = dict(functions)
        out = []
        # Where only some of the ways meet: a function that they call. The last ones first, since the
        # others can go there.
        shared = [n for n in self.rank if self.idom[n] == name and n != name and len(self.preds[n]) > 1 and (goal is None or n != goal[0]) and not (n in self.loop and sum(not self.dominates(n, p) for p in self.preds[n]) == 1)]
        reachable = self.reach(b.next, goal[0] if goal else None)
        for n in sorted((n for n in shared if n in reachable), key=self.rank.get, reverse=True):
            out += self.function(n, goal, known, functions)
        if b.term[0] == "if":
            c = self.truth(self.get(b.term[1], known))
            yes, no = (self.jump(name, t, goal, known, functions) for t in b.next)
            if len(yes) == 1 and len(no) == 1 and len(yes[0]) + len(no[0]) + len(c.text) < 70 and not no[0].startswith("if "):
                return [*out, f"if {c.text} then {yes[0]} else {no[0]}"]
            return [*out, *self.conditional(c.text, yes, no)]
        _, ty, v, cases = b.term
        v = self.get(v, known)
        v = self.formed(v, ty, "s" if v.lo < 0 and v.hi < 1 << bits(ty) - 1 or any((c + (1 << bits(ty) - 1)) % (1 << bits(ty)) - (1 << bits(ty) - 1) < 0 for c in cases) or bits(ty) == 64 else "u")
        groups = {}
        for c, t in zip(cases, b.next[1:]):
            c = c if v.lo < 0 or bits(ty) == 64 else c % (1 << bits(ty))
            c = (c + (1 << bits(ty) - 1)) % (1 << bits(ty)) - (1 << bits(ty) - 1) if v.lo < 0 else c
            groups.setdefault(t, []).append(c)
        out.append(f"case {v.text} of")
        for t, cs in groups.items():
            if t != b.next[0]:
                least = -(1 << 63)
                pattern = " | ".join(str(c) for c in sorted(cs) if c != least)
                if least in cs and pattern:
                    raise Unsupported("the smallest number with others in a switch")
                out += self.arm(pattern or "x if x == word.least", self.jump(name, t, goal, known, functions))
        return [*out, *self.arm("_", self.jump(name, b.next[0], goal, known, functions))]

    @staticmethod
    def arm(pattern, lines):
        if len(lines) == 1:
            return [f"    | {pattern} => {lines[0]}"]
        return [f"    | {pattern} => (", *["        " + s for s in lines], "    )"]

    @staticmethod
    def conditional(c, yes, no):
        block = lambda lines: len(lines) > 1 or lines[0].startswith("if ")
        out = [f"if {c} then (", *["    " + s for s in yes]] if block(yes) else [f"if {c} then", "    " + yes[0]]
        close = ") " if block(yes) else ""
        if no[0].startswith("if ") and Writer.single(no):
            return [*out, f"{close}else {no[0]}", *no[1:]]
        return [*out, f"{close}else (", *["    " + s for s in no], ")"] if block(no) else [*out, f"{close}else", "    " + no[0]]

    @staticmethod
    def single(lines):
        """Whether the lines are one `if`, with nothing after it."""
        return all(s[0] in " )" or s.startswith("else") for s in lines[1:])

    def jump(self, a, b, goal, known, functions):
        if goal and b == goal[0]:
            return [self.finish(a, goal, known)]
        return self.enter(b, self.edge(a, b, known), goal, known, functions)

    def enter(self, b, values, goal, known, functions):
        """To a block, with the values of its phis."""
        if b in functions:
            text, memory, phis = functions[b]
            args = (["mem"] if memory else []) + [values[n].at(ATOM) for n in phis]
            return [" ".join([text, *(args or ["()"])])]
        if b in self.loop:
            met = self.meeting(b, goal, "loop")
            functions = dict(functions)
            if met:
                inner = self.goal(b, *met)
                here = dict(functions)
                out = self.function(b, inner, known, here) if inner[1] or inner[2] or inner[3] else []
                return self.after(out, inner, lambda: self.enter(b, values, inner, known, here), goal, known, functions)
            out = self.function(b, goal, known, functions)
            return [*out, *self.enter(b, values, goal, known, functions)]
        return self.go(b, goal, {**known, **values}, functions)

    def function(self, b, goal, known, functions):
        """A local function for a block that is reached in several ways."""
        blocks = self.reach([b], goal[0] if goal else None)
        memory = self.touches(blocks)[0] or (goal[3] if goal else self.effects.writes[self.f.name])
        phis = [to for to, _, _ in self.blocks[b].phis if self.count.get(to)]
        text = self.names.fresh("loop" if b in self.loop else re.sub(r"\d+$", "", re.sub(r"\W+", "_", b)) or "next", self.used)
        functions[b] = (text, memory, phis)
        inner, used = dict(known), set(self.used)
        for n in phis:
            inner[n] = self.variable(self.call_name(n), n)
        params = (["(mem: Memory)"] if memory else []) + [f"({self.name[n]}: {self.type_of(n)})" for n in phis]
        lines = self.go(b, goal, inner, functions)
        self.used = used
        return self.definition(text, params, self.goal_type(goal), lines, ";")

    @staticmethod
    def definition(name, params, result, lines, end=""):
        head = f"{name} {' '.join(params or ['()'])} -> {result} ="
        if len(lines) == 1 and len(head) + len(lines[0]) < 105:
            return [f"{head} {lines[0]}{end}"]
        if lines[0].startswith("if ") and Writer.single(lines) or len(lines) == 1:
            return [head, *["    " + s for s in lines[:-1]], "    " + lines[-1] + end]
        return [f"{head} (", *["    " + s for s in lines], f"){end}"]

    def write(self):
        f = self.f
        params = ["(mem: Memory)"] if self.effects.reads[f.name] else []
        for k, (p, ty) in enumerate(f.params):
            params.append(f"({self.call_name(p)}: {typed(ty)})")
        known = {p: self.variable(self.name[p], p) for p, _ in f.params}
        self.frame, at = 0, 0
        for b in self.order:
            for k, i in enumerate(b.code):
                if i[2] == "alloca":
                    b.code[k] = (*i[:4], at, i[5])
                    at = up(at + i[4], 16)
        self.frame = at
        if self.first in self.loop:
            raise Unsupported("a loop at the start")
        lines = self.go(self.first, None, known, {})
        if self.frame:
            lines = [f"frame := load32 mem 4 - {self.frame};", "mem := store32 mem 4 frame;", *lines]
        return self.definition(self.names.of[f.name], params, self.goal_type(None), lines)


def indirect_name(key):
    ty, types = key
    short = lambda t: "p" if t == "ptr" else f"i{t}" if isinstance(t, int) else "v" if t == "void" else "d"
    return "call_" + short(ty) + "_" + "".join(map(short, types))


def module(text):
    """What a program has of the C library itself is left out for the one in `c.milo`."""
    m = Module(text)
    for n in LIBRARY:
        m.functions.pop(n, None)
    return m


def translate(text, words="../translated", export=None):
    m = module(text)
    effects, names = Effects(m), Names(m)
    names.indirect = set()
    forms, writers = {}, {}
    # The form of each parameter comes first, since callers need it. What can't be translated is
    # known only at the end, so a function that turns out bad starts all over.
    while True:
        bad = False
        for n, f in m.functions.items():
            if f.error is None:
                try:
                    if any(ty not in (1, 8, 16, 32, 64, "ptr", "double") for _, ty in f.params) or f.ret not in ("void", 1, 8, 16, 32, 64, "ptr", "double"):
                        raise Unsupported("a number or a struct that Milo doesn't have")
                    w = Writer(m, f, effects, names, forms)
                    writers[n], forms[n] = w, [w.form[p] for p, _ in f.params]
                except (Unsupported, KeyError, IndexError) as e:
                    f.error, bad = str(e) or type(e).__name__, True
        out = []
        for n, f in m.functions.items():
            if f.error is not None:
                continue
            try:
                names.used_here = set()
                lines = writers[n].write()
                if len(lines) > 6000:
                    raise Unsupported("too long")
                public = export is None and not f.internal or export is not None and n[1:] in export
                out += [*([] if public else ["@private"]), *lines, ""]
            except (Unsupported, KeyError, IndexError, RecursionError) as e:
                f.error, bad = f"{type(e).__name__}: {e}", True
        if not bad:
            break
        for f in m.functions.values():
            for b in f.blocks.values():
                pass
        # The frames were put into the code, so it is read again.
        errors = {n: f.error for n, f in m.functions.items() if f.error is not None}
        m = module(text)
        for n, e in errors.items():
            m.functions[n].error = e
        effects, names = Effects(m), Names(m)
        names.indirect = set()
        writers, forms = {}, {}
    if names.indirect:
        for key in sorted(names.indirect, key=str):
            ty, types = key
            params = [f"(a{k}: {typed(t)})" for k, t in enumerate(types)]
            lines = ["case target of"]
            for n, f in m.functions.items():
                if f.error is None and f.ret == ty and [t for _, t in f.params] == list(types) and used_as_value(text, n):
                    args = []
                    for k, t in enumerate(types):
                        given = passed(t)
                        args.append(f"a{k}" if forms[n][k] == given or t in (1, 64, "double") else f"(word.unsigned a{k})" if t == 32 else f"(word.signed{t} a{k})")
                    body = " ".join([names.of[n], *(["mem"] if effects.reads[n] else []), *args]) + ("" if args or effects.reads[n] else " ()")
                    if not effects.writes[n]:
                        body = "mem" if ty == "void" else f"(mem, {body})"
                    lines.append(f"    | {m.numbers[n]} => {body}")
            lines.append('    | _ => unreachable "no function $(target)"')
            result = "Memory" if ty == "void" else f"Memory * {typed(ty)}"
            out += ["@private", *Writer.definition(indirect_name(key), ["(mem: Memory)", "(target: Int)", *params], result, lines), ""]
    head = ["// Translated from C by llvm2milo.py. Don't edit.", f'use "{words}/memory.milo".*', f'use "{words}/c.milo".*', f'word := import "{words}/word.milo"', ""]
    data = {4: m.top + (1 << 16)}
    raw = {}
    for at, some in m.data:
        for k, x in enumerate(some):
            raw[at + k] = x
    for at, x in raw.items():
        data[at - at % 4] = data.get(at - at % 4, 0) + (x << 8 * (at % 4))
    out += ["/// What the memory starts with: addresses and words. The second is where the stack starts.", "start_words: List (Int * Int) = ["]
    row = []
    for at, w in sorted(data.items()):
        if w:
            row.append(f"({at}, {w}),")
            if len(row) == 6:
                out.append("    " + " ".join(row))
                row = []
    out += ["    " + " ".join(row)] if row else []
    out += ["]", ""]
    return "\n".join(head + out), m


def without_jumps_into_loops(text, other):
    """The functions with a jump into a loop come from another version of the module, where LLVM
    has put those jumps in order (and has turned each `switch` into comparisons)."""
    find = lambda text: {m[1]: m for m in re.finditer(r"^define [^@]*(@[\w.$-]+)\(.*?^}", text, re.M | re.S)}
    m, better, out, at = module(text), find(other), [], 0
    effects, names = Effects(m), Names(m)
    for name, found in find(text).items():
        f = m.functions.get(name)
        if f and f.error is None and name in better:
            try:
                Writer(m, f, effects, names, {})
            except Unsupported as e:
                if str(e) == "a jump into a loop":
                    out += [text[at : found.start()], better[name][0]]
                    at = found.end()
            except (KeyError, IndexError):
                pass
    return "".join([*out, text[at:]])


def used_as_value(text, name):
    return re.search(re.escape(name) + r"(?![\w.$(-])", text) is not None


def main():
    args = sys.argv[1:]
    export = args[args.index("--export") + 1 :] if "--export" in args else None
    words = args[args.index("--words") + 1] if "--words" in args else "../translated"
    read = lambda p: gzip.decompress(p.read_bytes()).decode() if p.suffix == ".gz" else p.read_text()
    text, other = read(Path(args[0])), Path(re.sub(r"(\.gz)?$", r".reducible\1", args[0], count=1))
    text, m = translate(without_jumps_into_loops(text, read(other)) if other.exists() else text, words, export)
    Path(args[1]).write_text(text)
    bad = {n: f.error for n, f in m.functions.items() if f.error is not None}
    print(f"{len(m.functions) - len(bad)} of {len(m.functions)} functions in {args[1]}")
    for n, e in list(bad.items())[:12]:
        print(f"  not {n[1:]}: {e}")


if __name__ == "__main__":
    main()
