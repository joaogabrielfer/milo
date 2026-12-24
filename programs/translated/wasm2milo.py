"""Translates a WebAssembly module (what it does with integers) to Milo: `python3 wasm2milo.py in.wasm out.milo`.

Each function becomes a graph of basic blocks. A block that several others jump to, or a loop, is a
Milo function of its own, whose arguments are the memory and the variables that it still needs, and
jumps are tail calls. Other blocks go inside the `if` that leads to them.
"""

import sys

from wasm import I32, LOADS, STORES, Module

WRAP = 1 << 32
HALF = 1 << 31


class E:
    """An expression without effects. `const` is its value if that is known, `bool` if it is a `Bool`."""

    def __init__(self, text, uses=frozenset(), const=None, bool=False, simple=False):
        self.text, self.uses, self.const, self.bool, self.simple = text, frozenset(uses), const, bool, simple

    def arg(self):
        return self.text if self.simple else f"({self.text})"


def num(n):
    n %= WRAP
    return E(str(n), const=n, simple=True)


def var(name):
    return E(name, {name}, simple=True)


def of(text, *es, bool=False):
    return E(text, frozenset().union(*[e.uses for e in es]), bool=bool)


def as_int(e):
    return of(f"if {e.text} then 1 else 0", e) if e.bool else e


def as_bool(e):
    return e if e.bool else of(f"{e.arg()} != 0", e, bool=True)


def signed(e):
    if e.const is not None:
        n = e.const - WRAP if e.const >= HALF else e.const
        return E(str(n) if n >= 0 else f"({n})", simple=True)
    return of(f"word.signed {e.arg()}", e)


SIGNED = {"lt": "<", "gt": ">", "le": "<=", "ge": ">="}
CALLS = {"and": "bit_and", "or": "bit_or", "xor": "bit_xor", "mul": "mul", "div_s": "div_s", "rem_s": "rem_s",
         "shl": "shl", "shr_u": "shr_u", "shr_s": "shr_s", "rotl": "rotl", "rotr": "rotr"}


def binary(op, a, b):
    if op in ("eq", "ne"):
        return of(f"{as_int(a).arg()} {'==' if op == 'eq' else '!='} {as_int(b).arg()}", a, b, bool=True)
    if op in ("and", "or") and a.bool and b.bool:
        return of(f"{a.arg()} {op} {b.arg()}", a, b, bool=True)
    a, b = as_int(a), as_int(b)
    if op[:2] in SIGNED and op[2:3] == "_":
        x, y = (signed(a), signed(b)) if op.endswith("_s") else (a, b)
        return of(f"{x.arg() if x.text.startswith("if") else x.text} {SIGNED[op[:2]]} {y.text}", a, b, bool=True)
    c = b.const
    if op in ("add", "mul", "and", "or", "xor") and c is None and a.const is not None:
        a, b, c = b, a, a.const
    if op == "add":
        return a if c == 0 else of(f"({a.arg()} + {b.arg()}) % {WRAP}", a, b)
    if op == "sub":
        return of(f"({a.arg()} - {b.arg()} + {WRAP}) % {WRAP}", a, b) if c is None else binary("add", a, num(-c))
    if op == "div_u":
        return of(f"{a.arg()} / {b.arg()}", a, b)
    if op == "rem_u":
        return of(f"{a.arg()} % {b.arg()}", a, b)
    if c is not None:
        if op == "mul" and c < HALF:
            return of(f"{a.arg()} * {c} % {WRAP}", a)
        if op == "shl":
            k = 1 << c % 32
            return of(f"{a.arg()} * {k} % {WRAP}", a) if k < HALF else of(f"{a.arg()} % 2 * {HALF}", a)
        if op == "shr_u":
            return of(f"{a.arg()} / {1 << c % 32}", a)
        if op == "and" and c & (c + 1) == 0:
            return of(f"{a.arg()} % {c + 1}", a)
        if op == "and" and (WRAP - c) & (WRAP - c - 1) == 0:
            return of(f"{a.arg()} - {a.arg()} % {WRAP - c}", a)
        if op == "xor" and c == WRAP - 1:
            return of(f"{c} - {a.arg()}", a)
    return of(f"word.{CALLS[op]} {a.arg()} {b.arg()}", a, b)


def number(n):
    """A constant with a sign."""
    n = (n + (1 << 63)) % (1 << 64) - (1 << 63)
    return E("word.least" if n == -(1 << 63) else str(n) if n >= 0 else f"({n})", const=n, simple=True)


def binary64(op, a, b):
    if op in ("eq", "ne"):
        return of(f"{as_int(a).arg()} {'==' if op == 'eq' else '!='} {as_int(b).arg()}", a, b, bool=True)
    a, b = as_int(a), as_int(b)
    if op[:2] in SIGNED and op[2:3] == "_":
        if op.endswith("_u"):
            a, b = (of(f"word.flip {x.arg()}", x) if x.const is None else number(x.const ^ -(1 << 63)) for x in (a, b))
        return of(f"{a.arg()} {SIGNED[op[:2]]} {b.arg()}", a, b, bool=True)
    c = b.const
    if op in ("add", "mul", "and", "or", "xor") and c is None and a.const is not None:
        a, b, c = b, a, a.const
    if c is not None:
        if op == "and" and c == WRAP - 1:
            return of(f"word.low {a.arg()}", a)
        if op == "and" and c > 0 and c & (c + 1) == 0 and c < WRAP:
            return of(f"word.low {a.arg()} % {c + 1}", a)
        if op == "div_s" and c not in (0, -1):
            return of(f"{a.arg()} / {b.arg()}", a)
        if op == "rem_s" and c not in (0, -1):
            return of(f"{a.arg()} % {b.arg()}", a)
    return of(f"word.{op}64 {a.arg()} {b.arg()}", a, b)


class Block:
    def __init__(self, n):
        self.n, self.code, self.end, self.loop = n, [], None, False
        self.preds, self.live = 0, set()

    def put(self, name, text, uses, effect=False):
        self.code.append((name, text, frozenset(uses), effect))

    def nexts(self):
        kind = self.end[0]
        return [self.end[1]] if kind == "jump" else list(self.end[2:4]) if kind == "if" else [*self.end[2], self.end[3]] if kind == "switch" else []


class Function:
    def __init__(self, m, index):
        self.m, self.index = m, index
        self.params, self.results = m.types[m.funcs[index]]
        self.extra, body = m.code[index]
        self.blocks, self.temps = [], 0
        self.cur, self.stack = self.new(), []
        out = self.new()
        self.labels = [(out, 0, len(self.results))]
        self.seq(body)
        if self.cur:
            self.branch(0)
        out.end = ("return", [f"s{i}" for i in range(len(self.results))])

    def new(self):
        self.blocks.append(Block(len(self.blocks)))
        return self.blocks[-1]

    def temp(self, e):
        self.temps += 1
        self.cur.put(f"t{self.temps}", e.text, e.uses)
        return var(f"t{self.temps}")

    def push(self, e):
        # Expressions that get too long are cut, so that the program stays readable.
        self.stack.append(self.temp(as_int(e)) if len(e.text) > 60 else e)

    def pop(self):
        return self.stack.pop()

    def save(self, name):
        """What is on the stack and uses `name` has to be worked out before `name` changes."""
        self.stack = [self.temp(as_int(e)) if name in e.uses else e for e in self.stack]

    def assign(self, name, e):
        if e.text != name:
            self.save(name)
            e = as_int(e)
            self.cur.put(name, e.text, e.uses)

    def spill(self, keep=0):
        """Puts the stack in variables, for the blocks that come next."""
        for i, e in enumerate(self.stack[: len(self.stack) - keep]):
            if e.text != f"s{i}" and e.const is None:
                self.assign(f"s{i}", e)
                self.stack[i] = var(f"s{i}")

    def give(self, base, count):
        """Moves the top `count` values to where a label at `base` wants them."""
        for k in range(count):
            e = self.stack[len(self.stack) - count + k]
            self.assign(f"s{base + k}", e)

    def branch(self, depth):
        block, base, count = self.labels[-1 - depth]
        self.give(base, count)
        self.cur.end = ("jump", block)
        self.cur = None

    def edge(self, depth):
        """A block that goes to a label, for a branch that is taken only sometimes."""
        block, base, count = self.labels[-1 - depth]
        if count == 0:
            return block
        cur, stack = self.cur, list(self.stack)
        side = self.cur = self.new()
        self.branch(depth)
        self.cur, self.stack = cur, stack
        return side

    def seq(self, code):
        for i in code:
            if self.cur is None:
                return
            getattr(self, "do_" + i[0])(*i[1:])

    def nested(self, result, body, loop):
        self.spill()
        base, stack = len(self.stack), list(self.stack)
        after = self.new()
        if loop:
            start = self.new()
            start.loop = True
            self.cur.end = ("jump", start)
            self.cur = start
            self.labels.append((start, base, 0))
        else:
            self.labels.append((after, base, len(result)))
        self.seq(body)
        if self.cur:
            self.give(base, len(result))
            self.cur.end = ("jump", after)
        self.labels.pop()
        self.cur = after
        self.stack = stack + [var(f"s{base + k}") for k in range(len(result))]

    def do_block(self, result, body):
        self.nested(result, body, False)

    def do_loop(self, result, body):
        self.nested(result, body, True)

    def do_if(self, result, yes, no):
        c = as_bool(self.pop())
        self.spill()
        base, stack = len(self.stack), list(self.stack)
        after, a, b = self.new(), self.new(), self.new()
        self.cur.end = ("if", c, a, b)
        self.labels.append((after, base, len(result)))
        for start, body in ((a, yes), (b, no)):
            self.cur, self.stack = start, list(stack)
            self.seq(body)
            if self.cur:
                self.give(base, len(result))
                self.cur.end = ("jump", after)
        self.labels.pop()
        self.cur, self.stack = after, stack + [var(f"s{base + k}") for k in range(len(result))]

    def do_unreachable(self):
        self.cur.end, self.cur = ("trap", "unreachable"), None

    def do_br(self, depth):
        self.branch(depth)

    def do_br_if(self, depth):
        c = as_bool(self.pop())
        self.spill()
        side = self.edge(depth)
        rest = self.new()
        self.cur.end = ("if", c, side, rest)
        self.cur = rest

    def do_br_table(self, depths, other):
        c = as_int(self.pop())
        self.spill()
        self.cur.end = ("switch", c, [self.edge(d) for d in depths], self.edge(other))
        self.cur = None

    def do_return(self):
        self.branch(len(self.labels) - 1)

    def called(self, text, uses, results):
        if results:
            self.temps += 1
            self.cur.put(f"(mem, t{self.temps})", text, uses, True)
            self.stack.append(var(f"t{self.temps}"))
        else:
            self.cur.put("mem", text, uses, True)

    def args(self, params):
        n = len(params)
        args = [as_int(e) for e in self.stack[len(self.stack) - n :]] if n else []
        del self.stack[len(self.stack) - n :]
        return "".join(" " + a.arg() for a in args), frozenset().union(*[a.uses for a in args])

    def do_call(self, i):
        params, results = self.m.types[self.m.funcs[i]]
        text, uses = self.args(params)
        self.called(f"f{i} mem{text}", uses, results)

    def do_call_indirect(self, t, _table):
        params, results = self.m.types[t]
        i = as_int(self.pop())
        text, uses = self.args(params)
        self.called(f"indirect{t} mem {i.arg()}{text}", uses | i.uses, results)

    def do_drop(self):
        self.pop()

    def do_select(self):
        c, b, a = as_bool(self.pop()), as_int(self.pop()), as_int(self.pop())
        self.push(of(f"if {c.text} then {a.text} else {b.text}", a, b, c))

    def do_get(self, i):
        self.stack.append(var(f"l{i}"))

    def do_set(self, i):
        self.assign(f"l{i}", self.pop())

    def do_tee(self, i):
        self.assign(f"l{i}", self.pop())
        self.stack.append(var(f"l{i}"))

    # The globals are at the first addresses, which C never uses.
    def do_gget(self, i):
        self.stack.append(self.temp(E(f"load32 mem {4 * i}")))

    def do_gset(self, i):
        e = as_int(self.pop())
        self.cur.put("mem", f"store32 mem {4 * i} {e.arg()}", e.uses, True)

    def address(self, e, offset):
        e = as_int(e)
        return num(e.const + offset).text if e.const is not None else f"({e.arg()} + {offset})" if offset else e.arg()

    def do_load(self, op, offset):
        size, sign, bits = LOADS[op]
        e = self.pop()
        x = self.temp(E(f"load{8 * size} mem {self.address(e, offset)}", e.uses))
        if sign:
            top = 1 << (8 * size - 1)
            more = f"+ {WRAP - 2 * top}" if bits == 32 else f"- {2 * top}"
            x = of(f"if {x.text} >= {top} then {x.text} {more} else {x.text}", x)
        self.stack.append(x)

    def do_store(self, op, offset):
        x, at = as_int(self.pop()), self.pop()
        if op in (0x3C, 0x3D, 0x3E):
            x = num(x.const) if x.const is not None else of(f"word.low {x.arg()}", x)
        self.cur.put("mem", f"store{8 * STORES[op]} mem {self.address(at, offset)} {x.arg()}", x.uses | at.uses, True)

    def do_const(self, n, type):
        self.stack.append(num(n) if type == I32 else number(n))

    def do_bad(self, op):
        self.cur.end, self.cur = ("trap", f"no floats: {op}"), None

    def do_op(self, type, op):
        if op == "wrap":
            e = as_int(self.pop())
            self.push(num(e.const) if e.const is not None else of(f"word.low {e.arg()}", e))
        elif op == "extend_u":
            self.push(as_int(self.pop()))
        elif op == "extend_s":
            e = self.pop()
            self.push(as_int(e) if e.bool else signed(e))
        elif op in ("clz", "ctz", "popcnt"):
            e = as_int(self.pop())
            self.push(of(f"word.{op}{'64' if type == 'i64' else ''} {e.arg()}", e))
        elif op == "eqz":
            e = self.pop()
            self.push(of(f"not {e.arg()}" if e.bool else f"{e.arg()} == 0", e, bool=True))
        else:
            b, a = self.pop(), self.pop()
            self.push(binary(op, a, b) if type == "i32" else binary64(op, a, b))

    # ---- Writing

    def analyse(self):
        seen, todo = {self.blocks[0].n}, [self.blocks[0]]
        while todo:
            for t in todo.pop().nexts():
                t.preds += 1
                if t.n not in seen:
                    seen.add(t.n)
                    todo.append(t)
        self.blocks = [b for b in self.blocks if b.n in seen]
        changed = True
        while changed:
            changed = False
            for b in reversed(self.blocks):
                live = set().union(*[t.live for t in b.nexts()]) if b.nexts() else set()
                if b.end[0] in ("if", "switch"):
                    live |= b.end[1].uses
                elif b.end[0] == "return":
                    live |= set(b.end[1])
                for name, _, uses, effect in reversed(b.code):
                    if effect or name in live:
                        live -= set(name.strip("()").split(", "))
                        live |= uses
                if live != b.live:
                    b.live, changed = live, True

    def own(self, b):
        return b.loop or b.preds > 1

    def go(self, b, depth):
        if self.own(b) or depth > 10:
            if b not in self.made:
                self.made.append(b)
            return None
        return b

    def jump(self, b, pad, depth):
        if self.go(b, depth):
            return self.lines(b, pad, depth)
        return [pad + f"f{self.index}_{b.n} mem" + "".join(" " + v for v in sorted(b.live))]

    def lines(self, b, pad, depth):
        live = set().union(*[t.live for t in b.nexts()]) if b.nexts() else set()
        end = b.end
        if end[0] in ("if", "switch"):
            live |= end[1].uses
        elif end[0] == "return":
            live |= set(end[1])
        kept = []
        for name, text, uses, effect in reversed(b.code):
            if effect or name in live:
                live -= set(name.strip("()").split(", "))
                live |= uses
                kept.append(f"{name} := {text};")
        kept.reverse()
        inner = pad + "    " if kept else pad
        out = [inner + k for k in kept]
        if end[0] == "jump":
            out += self.jump(end[1], inner, depth)
        elif end[0] == "if":
            out += [f"{inner}if {end[1].text} then", *self.jump(end[2], inner + "    ", depth + 1)]
            out += [f"{inner}else", *self.jump(end[3], inner + "    ", depth + 1)]
        elif end[0] == "switch":
            out.append(f"{inner}case {end[1].text} of")
            for i, t in enumerate(end[2]):
                out += [f"{inner}    | {i} =>", *self.jump(t, inner + "        ", 99)]
            out += [f"{inner}    | _ =>", *self.jump(end[3], inner + "        ", 99)]
            if not kept:
                out = [pad + "(", *["    " + o for o in out], pad + ")"]
        elif end[0] == "return":
            out.append(inner + (f"(mem, {end[1][0]})" if end[1] else "mem"))
        else:
            out.append(inner + f'panic "{end[1]}"')
        return [pad + "(", *out, pad + ")"] if kept else out

    def write(self):
        self.analyse()
        result = "Memory * Int" if self.results else "Memory"
        params = [f"l{i}" for i in range(len(self.params))]
        first = self.blocks[0]
        zeros = [f"    l{i} := 0;" for i in range(len(params), len(params) + len(self.extra)) if f"l{i}" in first.live]
        self.made = []
        # Only what C exports is for others: the type of a file has a limit on its size.
        out = ["@private", f"f{self.index} (mem: Memory)" + "".join(f" ({p}: Int)" for p in params) + f" -> {result} =", "    (", *["    " + z for z in zeros]]
        out += [*self.lines(first, "        ", 0), "    )", ""]
        done = 0
        while done < len(self.made):
            b = self.made[done]
            done += 1
            out += ["@private", f"f{self.index}_{b.n} (mem: Memory)" + "".join(f" ({v}: Int)" for v in sorted(b.live)) + f" -> {result} ="]
            out += [*self.lines(b, "    ", 0), ""]
        return out


def main():
    m = Module(open(sys.argv[1], "rb").read())
    out = ["// Translated from C by wasm2milo.py. Don't edit.", 'use "../translated/memory.milo".*', 'word := import "../translated/word.milo"', ""]
    for i in range(len(m.funcs)):
        out += Function(m, i).write()
    for t, (params, results) in enumerate(m.types):
        names = "".join(f" a{k}" for k in range(len(params)))
        out += ["@private", f"indirect{t} (mem: Memory) (f: Int)" + "".join(f" (a{k}: Int)" for k in range(len(params))) + f" -> {'Memory * Int' if results else 'Memory'} = case f of"]
        out += [f"    | {k} => f{f} mem{names}" for k, f in m.table.items() if m.funcs[f] == t]
        out += ['    | _ => panic "no function $(f)"', ""]
    words = {4 * i: v for i, v in enumerate(m.globals)}
    for at, data in m.data:
        assert at % 4 == 0
        data += b"\0" * (-len(data) % 4)
        words |= {at + k: int.from_bytes(data[k : k + 4], "little") for k in range(0, len(data), 4)}
    out += ["/// What the memory starts with: addresses and words.", "start := ["]
    out += [f"    ({at}, {v})," for at, v in words.items() if v]
    out += ["]", ""]
    out += [f"{name} := f{i}" for name, i in m.exports.items()]
    open(sys.argv[2], "w").write("\n".join(out) + "\n")


main()
