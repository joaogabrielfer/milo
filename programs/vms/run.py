"""Milo's VM against other interpreters, on the same small programs: `python3 programs/vms/run.py`.

Writes ../report/vms.json. JITs are off: LuaJIT with -joff, and Node with --jitless. The time of the others
is of the whole process without that of an empty program (`start_ms`), and Milo's is without compiling.
"""
import json, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import bench

ROOT = HERE.parents[1]
MILO = {"calls": "bench/programs/calls.milo", "loops": "bench/programs/loops.milo", "queens": "bench/programs/queens.milo",
        "tree_updates": "bench/programs/tree_updates.milo", "nbody": "programs/1-nbody/fast.milo"}
NAME = {"calls": "Calls", "loops": "Loops", "queens": "10 queens", "tree_updates": "Tree updates", "nbody": "N-body"}
OTHERS = {"Lua": (["lua"], "lua"), "LuaJIT, interpreter": (["luajit", "-joff"], "lua"), "Python": (["python3"], "py"), "Node, no JIT": (["node", "--jitless", "--stack-size=30000"], "js")}


def same(a, b):
    try:
        return all(abs(float(x) - float(y)) < 1e-8 for x, y in zip(a.split(), b.split(), strict=True))
    except ValueError:
        return a.split() == b.split()


empty = {}
for vm, (command, ext) in OTHERS.items():
    f = HERE / f"empty.{ext}"
    f.write_text("-- nothing" if ext == "lua" else "\n")
    empty[vm] = bench.run([*command, str(f)], HERE, 9)[0]
    f.unlink()
rows = []
for name, milo in MILO.items():
    _, expected, error = bench.run([str(bench.MILO), "run", milo], ROOT, 1)
    assert error is None, error
    t = bench.steps(milo, ROOT, expected, 9)
    ms, native = t["run_vm"], t["built"]
    rows.append({"program": NAME[name], "vm": "Milo", "ms": round(ms, 1), "start_ms": None, "against_milo": None, "against_native": None})
    rows.append({"program": NAME[name], "vm": "Milo, built", "ms": round(native, 1), "start_ms": None, "against_milo": round(native / ms, 2), "against_native": None})
    for vm, (command, ext) in OTHERS.items():
        other, out, error = bench.run([*command, f"{name}.{ext}"], HERE, 9)
        assert error is None and same(out, expected), (name, vm, error, out, expected)
        other -= empty[vm]
        rows.append({"program": NAME[name], "vm": vm, "ms": round(other, 1), "start_ms": round(empty[vm], 1), "against_milo": round(other / ms, 2), "against_native": round(other / native, 2)})
    print(*rows[-6:], sep="\n")
(HERE.parent / "report" / "vms.json").write_text(json.dumps(rows, indent=1))
