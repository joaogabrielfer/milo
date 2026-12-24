"""Reads the parts of a WebAssembly module that wasm2milo.py needs. Only integers, and no imports:
what works with floats becomes ("bad", opcode), which stops the program if it ever gets there."""

import struct

I32, I64 = 0x7F, 0x7E
LOADS = {0x28: (4, 0, 32), 0x29: (8, 0, 64), 0x2C: (1, 1, 32), 0x2D: (1, 0, 32), 0x2E: (2, 1, 32), 0x2F: (2, 0, 32),
         0x30: (1, 1, 64), 0x31: (1, 0, 64), 0x32: (2, 1, 64), 0x33: (2, 0, 64), 0x34: (4, 1, 64), 0x35: (4, 0, 64)}
STORES = {0x36: 4, 0x37: 8, 0x3A: 1, 0x3B: 2, 0x3C: 1, 0x3D: 2, 0x3E: 4}
_CMP = "eqz eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u".split()
_ARITH = "clz ctz popcnt add sub mul div_s div_u rem_s rem_u and or xor shl shr_s shr_u rotl rotr".split()
OPS = {0x45 + i: ("i32", n) for i, n in enumerate(_CMP)} | {0x50 + i: ("i64", n) for i, n in enumerate(_CMP)}
OPS |= {0x67 + i: ("i32", n) for i, n in enumerate(_ARITH)} | {0x79 + i: ("i64", n) for i, n in enumerate(_ARITH)}
OPS |= {0xA7: ("i32", "wrap"), 0xAC: ("i64", "extend_s"), 0xAD: ("i64", "extend_u")}


class Reader:
    def __init__(self, data, at=0):
        self.data, self.at = data, at

    def byte(self):
        self.at += 1
        return self.data[self.at - 1]

    def u(self):
        value = shift = 0
        while True:
            b = self.byte()
            value |= (b & 127) << shift
            shift += 7
            if b < 128:
                return value

    def s(self):
        value = shift = 0
        while True:
            b = self.byte()
            value |= (b & 127) << shift
            shift += 7
            if b < 128:
                return value - (1 << shift) if b & 64 else value

    def take(self, n):
        self.at += n
        return self.data[self.at - n : self.at]

    def vec(self, f):
        return [f() for _ in range(self.u())]


class Module:
    def __init__(self, data):
        r = Reader(data, 8)
        self.types, self.funcs, self.globals, self.exports, self.table, self.code, self.data = [], [], [], {}, {}, [], []
        while r.at < len(data):
            kind, size = r.byte(), r.u()
            s = Reader(r.take(size))
            if kind == 1:
                self.types = s.vec(lambda: (s.byte(), s.vec(s.byte), s.vec(s.byte))[1:])
            elif kind == 2:
                assert s.u() == 0, "imports"
            elif kind == 3:
                self.funcs = s.vec(s.u)
            elif kind == 6:
                self.globals = s.vec(lambda: (s.byte(), s.byte(), self.constant(s))[2])
            elif kind == 7:
                for _ in range(s.u()):
                    name = s.take(s.u()).decode()
                    what, i = s.byte(), s.u()
                    if what == 0:
                        self.exports[name] = i
            elif kind == 9:
                for _ in range(s.u()):
                    assert s.u() == 0
                    at = self.constant(s)
                    for k, f in enumerate(s.vec(s.u)):
                        self.table[at + k] = f
            elif kind == 10:
                for _ in range(s.u()):
                    b = Reader(s.take(s.u()))
                    locals_ = [t for n, t in b.vec(lambda: (b.u(), b.byte())) for _ in range(n)]
                    self.code.append((locals_, self.body(b)))
            elif kind == 11:
                for _ in range(s.u()):
                    assert s.u() == 0
                    at = self.constant(s)
                    self.data.append((at, s.take(s.u())))

    @staticmethod
    def constant(s):
        assert s.byte() in (0x41, 0x42)
        value = s.s()
        assert s.byte() == 0x0B
        return value

    def body(self, r):
        """The instructions as tuples, with blocks inside: ("block" | "loop", types, [...])."""

        def seq():
            out = []
            while True:
                op = r.byte()
                if op in (0x0B, 0x05):
                    return out, op
                if op in (0x02, 0x03, 0x04):
                    t = r.s()
                    assert t < 0
                    result = [] if t == -64 else [t & 127]
                    inner, end = seq()
                    if op == 0x04:
                        other = seq()[0] if end == 0x05 else []
                        out.append(("if", result, inner, other))
                    else:
                        out.append(("block" if op == 2 else "loop", result, inner))
                elif op == 0x00:
                    out.append(("unreachable",))
                elif op == 0x01:
                    pass
                elif op in (0x0C, 0x0D):
                    out.append(("br" if op == 0x0C else "br_if", r.u()))
                elif op == 0x0E:
                    out.append(("br_table", r.vec(r.u), r.u()))
                elif op == 0x0F:
                    out.append(("return",))
                elif op == 0x10:
                    out.append(("call", r.u()))
                elif op == 0x11:
                    out.append(("call_indirect", r.u(), r.u()))
                elif op == 0x1A:
                    out.append(("drop",))
                elif op == 0x1B:
                    out.append(("select",))
                elif 0x20 <= op <= 0x24:
                    out.append(({0x20: "get", 0x21: "set", 0x22: "tee", 0x23: "gget", 0x24: "gset"}[op], r.u()))
                elif op in LOADS or op in STORES:
                    r.u()
                    out.append(("load" if op in LOADS else "store", op, r.u()))
                elif op in (0x41, 0x42):
                    out.append(("const", r.s(), I32 if op == 0x41 else I64))
                elif op in OPS:
                    out.append(("op", *OPS[op]))
                else:
                    assert op < 0xC0, f"no translation for opcode {op:#x}"
                    r.at += {0x43: 4, 0x44: 8}.get(op, 0)
                    if op in (0x2A, 0x2B, 0x38, 0x39):
                        r.u(), r.u()
                    out.append(("bad", hex(op)))

        return seq()[0]
