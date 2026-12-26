"""Measures what the benchmark page shows: `python3 programs/report/collect.py`. Run it on a quiet machine.

Writes times.json, steps.json, fast.json and check.json here. The times of Milo programs are without compiling them, which
steps.json has: on the VM as `milo run --time` says, and the whole process of what `milo build` makes. With --superopt, superopt.json too (it takes minutes).
"""
import json, os, re, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import bench

KIND = {"C (gcc -O2)": "native", "jq": "native", "gzip -dc": "native", "gzip -6": "native", "sqlite3": "native",
        "bzip2, 1 way each": "native", "the Rust compiler and VM": "native"}
NAME = {"1-nbody": "N-body", "2-json": "JSON query", "3-chess": "Chess search", "4-inflate": "Inflate", "5-milo": "Milo in Milo",
        "6-bzip2": "bzip2", "7-sqlite": "SQLite", "8-website": "Website"}


def lines(file, seen):
    file = file.resolve()
    if file in seen or not file.exists():
        return 0
    seen.add(file)
    text = file.read_text()
    found = re.findall(r'(?:import|use) "([^"]+)"', text)
    return text.count("\n") + sum(lines(file.parent / f, seen) for f in found)


def superopt(where, main):
    r = subprocess.run([str(bench.SUPEROPT), "bench", main, "--rounds", "9"], cwd=where, capture_output=True, text=True)
    rows = re.findall(r"^(?:no-opt|egg \+ Z3|hybrid) +([\d.]+) ms.*?(\d+) better", r.stdout, re.M)
    assert len(rows) == 3, r.stdout + r.stderr
    (none, _), (egg, e), (hybrid, h) = rows
    return {"regions": int(re.search(r"(\d+) regions", r.stdout)[1]), "egg_better": int(e), "hybrid_better": int(h),
            "none_ms": float(none), "egg_ms": float(egg), "hybrid_ms": float(hybrid)}


def near(a, b):
    return all(x == y or abs(float(x) - float(y)) < 1e-9 for x, y in zip(a.split(), b.split(), strict=True))


def quiet():
    """Waits until few other things run: they make every time longer."""
    while os.getloadavg()[0] > 5:
        time.sleep(15)


def rounded(t):
    return {k: round(v, 2) for k, v in t.items()}


times, all_steps, check, superopts, fasts = [], [], [], [], []
for spec in sorted(HERE.parent.glob("*/run.json")):
    where, s = spec.parent, json.loads(spec.read_text())
    program = NAME[where.name]
    for c in s.get("setup", []):
        subprocess.run(c, cwd=where, shell=True, check=True)
    _, out, error = bench.run([str(bench.MILO), "run", s["milo"]], where, 1)
    assert error is None, error
    quiet()
    t = bench.steps(s["milo"], where, out)
    all_steps.append({"program": program, **rounded(t)})
    for kind, tool, ms in ("vm", "Milo, VM", t["run_vm"]), ("machine", "Milo, built", t["built"]):
        times.append({"program": program, "kind": kind, "tool": tool, "ms": round(ms, 1), "vm_times": None, "native_times": None})
    for tool, c in s.get("others", {}).items():
        same = s.get("same", True)
        if isinstance(c, dict):
            c, same = c["command"], c.get("same", True)
        other, printed, error = bench.run(c, where, 9)
        assert error is None, error
        assert not same or printed.split() == out.split(), (program, tool)
        times.append({"program": program, "kind": KIND.get(tool, "python"), "tool": tool, "ms": round(other, 1),
                      "vm_times": round(t["run_vm"] / other, 1), "native_times": round(t["built"] / other, 1)})
    if (where / "fast.milo").exists():
        _, printed, error = bench.run([str(bench.MILO), "run", "fast.milo"], where, 1)
        assert error is None and near(printed, out), (program, error, printed, out)
        quiet()
        f = bench.steps("fast.milo", where, printed)
        best = min((t for t in times if t["program"] == program and t["kind"] in ("native", "python")), key=lambda t: t["ms"])
        fasts.append({"program": program, "clear_vm": round(t["run_vm"], 1), "fast_vm": round(f["run_vm"], 1), "clear_native": round(t["built"], 1),
                      "fast_native": round(f["built"], 1), "tool": best["tool"], "tool_ms": best["ms"], "slower": round(f["built"] / best["ms"], 1)})
    check.append({"program": program, "lines": lines(where / s["milo"], set()), "check_ms": round(t["check"], 1)})
    quiet()
    if "--superopt" in sys.argv and where.name[0] in "23456":
        superopts.append({"program": program, **superopt(where, s["milo"])})
        print(superopts[-1], flush=True)
    print(all_steps[-1], flush=True)
for name, rows in ("times", times), ("steps", all_steps), ("fast", fasts), ("check", check), ("superopt", superopts):
    if rows:
        (HERE / f"{name}.json").write_text(json.dumps(rows, indent=1))
