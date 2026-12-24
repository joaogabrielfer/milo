"""Measures what the benchmark page shows: `python3 programs/report/collect.py`. Run it on a quiet machine.

Writes times.json, fast.json and check.json here. With --superopt, superopt.json too (it takes minutes).
"""
import json, re, subprocess, sys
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


times, check, superopts, fasts = [], [], [], []
for spec in sorted(HERE.parent.glob("*/run.json")):
    where, s = spec.parent, json.loads(spec.read_text())
    program = NAME[where.name]
    for c in s.get("setup", []):
        subprocess.run(c, cwd=where, shell=True, check=True)
    ms, out, error = bench.run([str(bench.MILO), "run", s["milo"]], where, 5)
    assert error is None, error
    times.append({"program": program, "kind": "milo", "tool": "Milo", "ms": round(ms, 1), "slower": None})
    for tool, c in s.get("others", {}).items():
        same = s.get("same", True)
        if isinstance(c, dict):
            c, same = c["command"], c.get("same", True)
        other, printed, error = bench.run(c, where, 9)
        assert error is None, error
        assert not same or printed.split() == out.split(), (program, tool)
        times.append({"program": program, "kind": KIND.get(tool, "python"), "tool": tool, "ms": round(other, 1), "slower": round(ms / other, 1)})
    if (where / "fast.milo").exists():
        fast, printed, error = bench.run([str(bench.MILO), "run", "fast.milo"], where, 9)
        assert error is None, error
        near = [abs(float(a) - float(b)) < 1e-9 if "." in a else a == b for a, b in zip(printed.split(), out.split(), strict=True)]
        assert all(near), (program, printed, out)
        best = min((t for t in times if t["program"] == program and t["kind"] == "native"), key=lambda t: t["ms"])
        fasts.append({"program": program, "clear_ms": round(ms, 1), "fast_ms": round(fast, 1), "gain": round(ms / fast, 1),
                      "native": best["tool"], "native_ms": best["ms"], "slower": round(fast / best["ms"], 1)})
    ms, _, error = bench.run([str(bench.MILO), "check", s["milo"]], where, 5)
    assert error is None, error
    check.append({"program": program, "lines": lines(where / s["milo"], set()), "check_ms": round(ms, 1)})
    if "--superopt" in sys.argv and where.name[0] in "23456":
        superopts.append({"program": program, **superopt(where, s["milo"])})
        print(superopts[-1], flush=True)
    print(times[-1], check[-1], flush=True)
(HERE / "times.json").write_text(json.dumps(times, indent=1))
(HERE / "fast.json").write_text(json.dumps(fasts, indent=1))
(HERE / "check.json").write_text(json.dumps(check, indent=1))
if superopts:
    (HERE / "superopt.json").write_text(json.dumps(superopts, indent=1))
