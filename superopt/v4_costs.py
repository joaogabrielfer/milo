"""What functions cost as machine code made by Cranelift: `v4_costs.py <in.json> <out.json>`.

`in` is a harvest or a list of pairs; a pair gets the costs of both sides. `clif_ops` and
`native_bytes` are of the compiled code, and `cells` is how many places make a tuple, a module or a
constructor. `cranelift_ns` is the time of one call, where every argument is a number or a boolean:
the least of several runs, over the arguments that the program had, without the call itself.
"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

from merge import read, write
from v4lib import NoBranch, Trap, answer

TOOL = Path(__file__).resolve().parent / "target/release/milo-superopt"
MOST_ARGS = 8
C = """
#include <stdint.h>
#include <stdio.h>
#include <time.h>
#pragma GCC diagnostic ignored "-Wall"
typedef int64_t L;
static char room[1 << 16];
static uint64_t used;
void *cell(uint64_t n) { if (used + n > sizeof room) used = 0; void *p = room + used; used += n; return p; }
L ctors[2048];
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e9 + t.tv_nsec; }
__attribute__((noinline)) L nothing(L a) { __asm__(""); return a; }
typedef L (*F)(L, L, L, L, L, L, L, L);
static volatile L sink;
struct job { int id; F f; int n; const L *args; const L *want; };
static double once(F f, int n, const L *a, int rounds) {
    L s = 0;
    double t = now();
    for (int r = 0; r < rounds; r++) for (int i = 0; i < n; i++) { const L *x = a + i * 8; s += f(x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]); }
    t = now() - t;
    sink = s;
    return t / rounds / n;
}
static double least(F f, int n, const L *a) {
    double best = 1e18;
    for (int k = 0; k < 9; k++) { double t = once(f, n, a, 2400 / n); if (t < best) best = t; }
    return best;
}
"""
MAIN = """
int main(void) {
    for (int i = 0; i < 2048; i++) ctors[i] = i;
    for (unsigned k = 0; k < sizeof jobs / sizeof *jobs; k++) {
        const struct job *j = jobs + k;
        int right = 1;
        for (int i = 0; i < j->n; i++) { const L *x = j->args + i * 8; right &= j->f(x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]) == j->want[i]; }
        if (!right) { printf("%d wrong\\n", j->id); continue; }
        double empty = least((F)nothing, j->n, j->args), full = least(j->f, j->n, j->args);
        printf("%d %.2f\\n", j->id, full > empty ? full - empty : 0.0);
    }
}
"""


def literal(n):
    return "INT64_MIN" if n == -(1 << 63) else f"{int(n)}LL"


def job(f, samples):
    """The arguments and answers to time it with, or `None`."""
    if not samples or not 0 < len(f["params"]) <= MOST_ARGS or any(p["ty"] not in ("Int", "Bool") for p in f["params"]) or f["ret_ty"] not in ("Int", "Bool"):
        return None
    out = []
    for args, _ in samples:
        try:
            v = answer(f, args)
        except NoBranch:
            continue
        if v is not Trap:
            out.append(([*map(int, args), *[0] * (8 - len(args))], int(v)))
    return out or None


def costs(functions, samples):
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        (d / "in.json").write_text(json.dumps(functions))
        subprocess.run([TOOL, "--clif", d / "in.json", d / "out.json", "--object", d / "code.o"], check=True, stdout=subprocess.DEVNULL)
        out = json.loads((d / "out.json").read_text())
        jobs, code = [], [C]
        for i, (f, s, c) in enumerate(zip(functions, samples, out)):
            j = None if "error" in c else job(f, s)
            if j:
                code.append(f"L f{i}();\nstatic const L a{i}[] = {{{','.join(literal(x) for a, _ in j for x in a)}}}, w{i}[] = {{{','.join(literal(w) for _, w in j)}}};")
                jobs.append(f"{{{i}, (F)f{i}, {len(j)}, a{i}, w{i}}}")
        if jobs:
            code.append("static const struct job jobs[] = {" + ",\n".join(jobs) + "};" + MAIN)
            (d / "time.c").write_text("\n".join(code))
            subprocess.run(["gcc", "-std=gnu11", "-O1", "-w", "-o", d / "time", d / "time.c", d / "code.o"], check=True)
            for line in subprocess.run([d / "time"], capture_output=True, text=True, check=True).stdout.splitlines():
                i, ns = line.split()
                out[int(i)]["cranelift_ns" if ns != "wrong" else "wrong"] = float(ns) if ns != "wrong" else True
    return out


def main():
    entries = read(sys.argv[1])
    if entries and "milo_before" in entries[0]:
        both = costs([e[k] for e in entries for k in ("milo_before", "milo_after")], [e["samples"] for e in entries for _ in range(2)])
        for i, e in enumerate(entries):
            for k, c in (("before", both[2 * i]), ("after", both[2 * i + 1])):
                e.update({f"{name}_{k}": v for name, v in c.items()})
        all = both
    else:
        all = costs([e["milo_fn"] for e in entries], [e["samples"] for e in entries])
        for e, c in zip(entries, all):
            e.update(c)
    write(sys.argv[2], entries)
    print(f"{len(all)} functions, {sum('error' in c for c in all)} not compiled, {sum('cranelift_ns' in c for c in all)} timed, {sum('wrong' in c for c in all)} with another answer")


if __name__ == "__main__":
    main()
