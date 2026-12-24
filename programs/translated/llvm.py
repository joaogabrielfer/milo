"""Reads the text form of LLVM IR: types, constants, globals and functions."""

import re
import struct

TOKEN = re.compile(r'c"(?:[^"\\]|\\\\|\\[0-9A-Fa-f]{2})*"|[%@]"[^"]*"|[%@][\w.$-]+|"[^"]*"|-?\d+\.\d+(?:e[+-]?\d+)?|0x[0-9A-Fa-f]+|-?\d+|[\w.]+|\.\.\.|\S')
FLAGS = {"nsw", "nuw", "exact", "disjoint", "nneg", "inbounds", "nusw", "samesign", "tail", "musttail", "notail", "volatile", "fast", "nnan", "ninf", "nsz", "arcp", "contract", "afn", "reassoc"}


class Unsupported(Exception):
    pass


class Ptr:
    pass


class Text:
    """What is left of some tokens."""

    def __init__(self, module, text):
        self.m, self.t, self.i = module, TOKEN.findall(text), 0

    def peek(self, k=0):
        return self.t[self.i + k] if self.i + k < len(self.t) else ""

    def next(self):
        self.i += 1
        return self.t[self.i - 1] if self.i <= len(self.t) else ""

    def eat(self, s):
        if self.peek() == s:
            self.i += 1
            return True
        return False

    def need(self, s):
        got = self.next()
        if got != s:
            raise Unsupported(f"expected {s}, found {got}")

    def skip_parens(self):
        self.need("(")
        depth = 1
        while depth:
            t = self.next()
            depth += (t == "(") - (t == ")")

    def type(self):
        t = self.next()
        if re.fullmatch(r"i\d+", t):
            ty = int(t[1:])
        elif t == "ptr":
            ty = "ptr"
            if self.eat("addrspace"):
                self.skip_parens()
        elif t in ("void", "float", "double", "half", "metadata", "label", "x86_fp80", "fp128"):
            ty = t
        elif t == "[":
            n = int(self.next())
            self.need("x")
            ty = ("array", n, self.type())
            self.need("]")
        elif t == "{" or t == "<" and self.peek() == "{":
            packed = t == "<"
            if packed:
                self.next()
            parts = []
            while not self.eat("}"):
                parts.append(self.type())
                self.eat(",")
            if packed:
                self.need(">")
            ty = ("struct", packed, parts)
        elif t[0] == "%":
            if t not in self.m.types:
                raise Unsupported(f"type {t}")
            ty = self.m.types[t]
        else:
            raise Unsupported(f"type {t}")
        return ty

    def attributes(self):
        while True:
            t = self.peek()
            if t in ("align", "dereferenceable", "dereferenceable_or_null", "captures", "byval", "sret", "range", "initializes", "nofpclass", "elementtype", "allocalign"):
                self.next()
                if self.peek() == "(":
                    self.skip_parens()
                else:
                    self.next()
            elif re.fullmatch(r"[a-z]\w*", t) and t not in ("null", "undef", "poison", "true", "false", "zeroinitializer", "getelementptr", "ptrtoint", "inttoptr", "splat", "blockaddress", "sub", "add", "trunc", "xor", "icmp", "bitcast", "void", "ptr", "float", "double", "c") and not re.fullmatch(r"i\d+", t):
                self.next()
            elif t[:1] == '"':
                self.next()
            else:
                return

    def value(self, ty):
        """("local", name), ("int", n), ("func", name) or ("many", …) for what fills several bytes."""
        t = self.next()
        if t[0] == "%":
            return ("local", t)
        if t[0] == "@":
            return ("int", self.m.address(t))
        if t in ("true", "false"):
            return ("int", int(t == "true"))
        if ty == "double":
            m = re.fullmatch(r"f?0x([0-9A-F]{1,16})", t)
            if m or re.fullmatch(r"-?\d+\.\d+(e[+-]?\d+)?", t):
                return ("float", struct.unpack("<d", int(m[1], 16).to_bytes(8, "little"))[0] if m else float(t))
            raise Unsupported(f"value {t}")
        if t in ("null", "undef", "poison"):
            return ("int", 0) if not isinstance(ty, tuple) else ("many", [])
        if t == "zeroinitializer":
            return ("many", []) if isinstance(ty, tuple) else ("int", 0)
        if re.fullmatch(r"-?\d+", t):
            return ("int", int(t))
        if t[:2] == 'c"':
            text, out = t[2:-1], bytearray()
            i = 0
            while i < len(text):
                if text[i : i + 2] == "\\\\":
                    out += b"\\"
                    i += 2
                elif text[i] == "\\":
                    out.append(int(text[i + 1 : i + 3], 16))
                    i += 3
                else:
                    out += text[i].encode()
                    i += 1
            return ("many", [(8, ("int", b)) for b in out])
        if t in ("[", "{") or t == "<" and self.peek() == "{":
            if t == "<":
                self.next()
            close, parts = {"[": "]", "{": "}", "<": "}"}[t], []
            while not self.eat(close):
                ty2 = self.type()
                parts.append((ty2, self.value(ty2)))
                self.eat(",")
            if t == "<":
                self.need(">")
            return ("many", parts)
        if t == "getelementptr":
            self.flags()
            self.need("(")
            source = self.type()
            self.need(",")
            at = self.typed()[1]
            path = []
            while self.eat(","):
                path.append(self.typed()[1])
            self.need(")")
            offset, terms = self.m.path(source, path)
            if at[0] != "int" or terms:
                raise Unsupported("constant address")
            return ("int", at[1] + offset)
        if t in ("ptrtoint", "inttoptr", "trunc", "bitcast"):
            self.need("(")
            v = self.typed()[1]
            self.need("to")
            self.type()
            self.need(")")
            return v
        if t in ("sub", "add", "xor"):
            self.flags()
            self.need("(")
            a = self.typed()[1][1]
            self.need(",")
            b = self.typed()[1][1]
            self.need(")")
            return ("int", a + b if t == "add" else a - b if t == "sub" else a ^ b)
        raise Unsupported(f"value {t}")

    def flags(self):
        out = set()
        while self.peek() in FLAGS or self.peek() == "inrange":
            if self.next() == "inrange":
                self.skip_parens()
            else:
                out.add(self.t[self.i - 1])
        return out

    def typed(self):
        ty = self.type()
        self.attributes()
        return ty, self.value(ty)


def align_of(ty):
    if ty in ("ptr", "float"):
        return 4
    if ty == "double":
        return 8
    if isinstance(ty, int):
        return min(8, max(1, (ty + 7) // 8 if ty in (1, 8, 16, 32, 64) else 8))
    if ty[0] == "array":
        return align_of(ty[2])
    return 1 if ty[1] else max([1, *map(align_of, ty[2])])


def up(n, a):
    return (n + a - 1) // a * a


def size_of(ty):
    if ty in ("ptr", "float"):
        return 4
    if ty == "double":
        return 8
    if isinstance(ty, int):
        return up((ty + 7) // 8, align_of(ty))
    if ty[0] == "array":
        return ty[1] * size_of(ty[2])
    return up(offsets(ty)[-1], align_of(ty))


def offsets(ty):
    """Where each part of a struct starts, and where the last one ends."""
    out, at = [], 0
    for t in ty[2]:
        at = at if ty[1] else up(at, align_of(t))
        out.append(at)
        at += size_of(t)
    return [*out, at]


class Block:
    def __init__(self, name):
        self.name, self.phis, self.code, self.term, self.next = name, [], [], None, []


class Function:
    def __init__(self, name, ret, params, internal):
        self.name, self.ret, self.params, self.internal, self.blocks, self.error = name, ret, params, internal, {}, None


class Module:
    def __init__(self, text):
        self.types, self.at, self.functions, self.data = {}, {}, {}, []
        lines = text.split("\n")
        waiting = [m.groups() for m in re.finditer(r"^(%\S+|%\"[^\"]*\") = type (.*)$", text, re.M)]
        while waiting:
            later = []
            for name, body in waiting:
                try:
                    self.types[name] = Text(self, body).type()
                except Unsupported:
                    later.append((name, body))
            if len(later) == len(waiting):
                break
            waiting = later
        self.numbers, self.temporary, self.stack = {}, 0, []
        names = re.findall(r"^(?:define|declare) [^@]*(@\"[^\"]*\"|@[\w.$-]+)\(", text, re.M)
        for i, n in enumerate(names):
            self.at[n] = self.numbers[n] = i + 1
        globals, top = [], 1024
        for line in lines:
            m = re.match(r'(@"[^"]*"|@[\w.$-]+) = (?:.*? )?(global|constant) (.*)$', line)
            if m:
                t = Text(self, m[3])
                try:
                    ty = t.type()
                    size = size_of(ty)
                    top = up(top, max(16 if size >= 16 else 1, align_of(ty)))
                    self.at[m[1]] = top
                    globals.append((m[1], top, ty, t))
                    top += size
                except Unsupported:
                    pass
        for name, at, ty, t in globals:
            try:
                if t.peek() and t.peek() != ",":
                    self.fill(at, ty, t.value(ty))
            except Unsupported:
                pass
        self.top = up(top, 16)
        i = 0
        while i < len(lines):
            if lines[i].startswith("define "):
                j = i
                while lines[j] != "}":
                    j += 1
                self.function(lines[i : j])
                i = j
            i += 1

    def address(self, name):
        if name not in self.at:
            raise Unsupported(f"no definition of {name}")
        return self.at[name]

    def fill(self, at, ty, v):
        if v[0] == "float":
            self.data.append((at, struct.pack("<d", v[1])))
            return
        if v[0] == "int":
            if v[1]:
                n = size_of(ty)
                self.data.append((at, (v[1] % (1 << 8 * n)).to_bytes(n, "little")))
            return
        where = offsets(ty) if ty[0] == "struct" else None
        for k, (t, x) in enumerate(v[1]):
            self.fill(at + (where[k] if where else k * size_of(t)), t, x)

    def path(self, ty, path):
        """The constant part of an address in `ty`, and what is multiplied: `(value, size)`."""
        offset, terms = 0, []
        for k, v in enumerate(path):
            if k == 0:
                size = size_of(ty)
            elif isinstance(ty, tuple) and ty[0] == "array":
                ty = ty[2]
                size = size_of(ty)
            elif isinstance(ty, tuple):
                offset += offsets(ty)[v[1]]
                ty = ty[2][v[1]]
                continue
            else:
                raise Unsupported("an address inside of a number")
            if v[0] == "int":
                offset += v[1] * size
            else:
                terms.append((v, size))
        return offset, terms

    def function(self, lines):
        head = lines[0]
        name = re.search(r'(@"[^"]*"|@[\w.$-]+)\(', head)
        f = Function(name[1], None, [], " internal " in head[: name.start()])
        self.functions[f.name] = f
        try:
            before = re.sub(r"^define\s+", "", head[: name.start()])
            words = [w for w in re.findall(r"i\d+|void|ptr|float|double|%[\w.]+|[\[{].*[\]}]", re.sub(r"\w+\([^)]*\)", "", before))]
            f.ret = Text(self, words[-1]).type()
            t = Text(self, head[name.end() :])
            while not t.eat(")"):
                if t.eat("..."):
                    # Where the rest of the arguments are.
                    f.params.append(("%rest", "ptr"))
                    continue
                ty = t.type()
                t.attributes()
                f.params.append((t.next(), ty))
                t.eat(",")
            self.body(f, lines[1:])
        except (Unsupported, RecursionError) as e:
            f.error = str(e)

    def body(self, f, lines):
        text = "\n".join(lines)
        text = re.sub(r"\[\n(.*?)\n\s*\]", lambda m: "[" + m[1].replace("\n", " ") + "]", text, flags=re.S)
        block, self.stack = None, []
        for line in text.split("\n"):
            line = re.sub(r"(, ![\w.]+ !(\d+|\{.*\}|DIExpression.*))+$", "", line.split(" ;")[0].rstrip())
            if not line or line.startswith(";") or line.lstrip().startswith("#dbg"):
                continue
            label = re.match(r'("[^"]*"|[\w.$-]+):', line)
            if label:
                block = f.blocks[label[1]] = Block(label[1])
                continue
            if block is None:
                block = f.blocks["entry"] = Block("entry")
            m = re.match(r'\s*(?:(%"[^"]*"|%[\w.$-]+) = )?(\w+)(.*)$', line)
            self.instruction(block, m[1], m[2], Text(self, m[3]))
        first = next(iter(f.blocks.values()))
        first.code[:0] = self.stack

    def instruction(self, b, to, op, t):
        def label():
            t.need("label")
            return t.next()[1:]

        if op in ("tail", "musttail", "notail"):
            op = t.next()
        flags = t.flags()
        if op == "phi":
            ty = t.type()
            t.eat("fast")
            ins = {}
            while t.eat("["):
                v = t.value(ty)
                t.need(",")
                ins[t.next()[1:]] = v
                t.need("]")
                t.eat(",")
            b.phis.append((to, ty, ins))
        elif op == "br":
            if t.peek() == "label":
                b.term = ("jump",)
                b.next = [label()]
            else:
                c = t.typed()[1]
                t.need(",")
                yes = label()
                t.need(",")
                b.next = [yes, label()]
                b.term = ("if", c)
                if b.next[0] == b.next[1]:
                    b.term, b.next = ("jump",), b.next[:1]
        elif op == "switch":
            ty, v = t.typed()
            t.need(",")
            b.next = [label()]
            t.need("[")
            cases = []
            while not t.eat("]"):
                cases.append(t.typed()[1][1])
                t.need(",")
                b.next.append(label())
            b.term = ("switch", ty, v, cases)
            if not cases:
                b.term = ("jump",)
        elif op == "ret":
            ty = t.type()
            b.term = ("ret", ty, None if ty == "void" else (t.attributes(), t.value(ty))[1])
        elif op == "unreachable":
            b.term = ("trap", "unreachable")
        elif op == "icmp":
            pred = t.next()
            if pred == "samesign":
                pred = t.next()
            ty, x = t.typed()
            t.need(",")
            b.code.append((to, 1, "icmp", flags, (pred, ty), [x, t.value(ty)]))
        elif op == "fcmp":
            pred = t.next()
            ty, x = t.typed()
            t.need(",")
            b.code.append((to, 1, op, flags, pred, [x, t.value(ty)]))
        elif op == "fneg":
            ty, x = t.typed()
            b.code.append((to, ty, op, flags, None, [x]))
        elif op in ("fadd", "fsub", "fmul", "fdiv", "add", "sub", "mul", "sdiv", "udiv", "srem", "urem", "shl", "lshr", "ashr", "and", "or", "xor"):
            ty, x = t.typed()
            t.need(",")
            b.code.append((to, ty, op, flags, None, [x, t.value(ty)]))
        elif op in ("zext", "sext", "trunc", "ptrtoint", "inttoptr", "bitcast", "freeze", "sitofp", "uitofp", "fptosi", "fptoui"):
            ty, x = t.typed()
            out = ty
            if t.eat("to"):
                out = t.type()
            b.code.append((to, out, op, flags, ty, [x]))
        elif op == "select":
            _, c = t.typed()
            t.need(",")
            ty, x = t.typed()
            t.need(",")
            b.code.append((to, ty, op, flags, None, [c, x, t.typed()[1]]))
        elif op == "getelementptr":
            source = t.type()
            t.need(",")
            at = t.typed()[1]
            path = []
            while t.eat(","):
                path.append(t.typed()[1])
            offset, terms = self.path(source, path)
            b.code.append((to, "ptr", op, flags, (offset, [s for _, s in terms]), [at, *[v for v, _ in terms]]))
        elif op == "load":
            t.eat("atomic")
            t.eat("volatile")
            ty = t.type()
            t.need(",")
            b.code.append((to, ty, op, flags, None, [t.typed()[1]]))
        elif op == "store":
            t.eat("atomic")
            t.eat("volatile")
            ty, x = t.typed()
            t.need(",")
            b.code.append((None, ty, op, flags, None, [x, t.typed()[1]]))
        elif op == "alloca":
            ty = t.type()
            count = 1
            if t.eat(",") and t.peek() != "align":
                count = t.typed()[1]
                if count[0] != "int":
                    raise Unsupported("a stack array of any size")
                count = count[1]
            b.code.append((to, "ptr", op, flags, size_of(ty) * count, []))
        elif op == "call":
            t.attributes()
            ty = t.type()
            rest = False
            if t.peek() == "(":
                rest = "..." in t.t[t.i : t.i + 2 + t.t[t.i :].index(")")]
                count, depth = 0, 0
                for x in t.t[t.i :]:
                    depth += (x in "([{") - (x in ")]}")
                    count += x == "," and depth == 1
                    if not depth:
                        break
                t.skip_parens()
            name = t.next()
            if name == "asm":
                # An empty one only keeps the compiler from knowing a value.
                while t.peek() in ("sideeffect", "alignstack"):
                    t.next()
                if t.next() != '""' or not t.next().startswith('"=r,0'):
                    raise Unsupported("asm")
                t.need("(")
                b.code.append((to, ty, "freeze", set(), ty, [t.typed()[1]]))
                return
            t.need("(")
            args = []
            while not t.eat(")"):
                a = t.type()
                if a == "metadata":
                    return
                t.attributes()
                args.append((a, t.value(a)))
                t.eat(",")
            if name.startswith("@llvm.va_start"):
                b.code.append((None, "ptr", "store", flags, None, [("local", "%rest"), args[0][1]]))
                return
            if name.startswith("@llvm.va_copy"):
                self.temporary += 1
                b.code.append((f"%rest{self.temporary}", "ptr", "load", flags, None, [args[1][1]]))
                b.code.append((None, "ptr", "store", flags, None, [("local", f"%rest{self.temporary}"), args[0][1]]))
                return
            if name.startswith("@llvm.ptrmask"):
                b.code.append((to, 32, "and", flags, None, [v for _, v in args]))
                return
            if rest:
                # The rest of the arguments go to memory, and the function gets their address.
                self.temporary += 1
                more, args, at, place = args[count:], args[:count], 0, f"%arguments{self.temporary}"
                where = []
                for a, v in more:
                    at = up(at, max(4, align_of(a)))
                    where.append(at)
                    at += size_of(a)
                self.stack.append((place, "ptr", "alloca", flags, max(at, 4), []))
                for k, (a, v) in zip(where, more):
                    self.temporary += 1
                    b.code.append((f"%to{self.temporary}", "ptr", "getelementptr", {"inbounds"}, (k, []), [("local", place)]))
                    b.code.append((None, a, "store", flags, None, [v, ("local", f"%to{self.temporary}")]))
                args.append(("ptr", ("local", place)))
            b.code.append((to, ty, op, flags, (name, [a for a, _ in args]), [v for _, v in args]))
        else:
            raise Unsupported(op)
