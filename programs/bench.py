"""Checks and times the programs: `python3 programs/bench.py [--no-superopt] [name…]`."""

import json
import os
import re
import resource
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
MILO = HERE.parent / "target/release/milo"
SUPEROPT = HERE.parent / "superopt/target/release/milo-superopt"


def limited():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def busy():
    """How many cores work, over a moment."""
    def ticks():
        n = [int(x) for x in Path("/proc/stat").read_text().split("\n", 1)[0].split()[1:]]
        return sum(n[:3]) + sum(n[5:8]), sum(n[:8])
    (a, all_a), _, (b, all_b) = ticks(), time.sleep(0.15), ticks()
    return (b - a) / max(1, all_b - all_a) * os.cpu_count()


def quiet():
    """Waits until few other things run: they make every time longer."""
    while busy() > 2.5:
        time.sleep(1)


def run(command, where, rounds):
    best, out = float("inf"), None
    i, most = 0, rounds
    while i < most:
        i += 1
        if rounds > 1:
            quiet()
        start = time.perf_counter()
        r = subprocess.run(command, cwd=where, shell=isinstance(command, str), capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=600, preexec_fn=limited)
        best = min(best, time.perf_counter() - start)
        out = r.stdout
        if r.returncode:
            return best, None, r.stderr[-400:]
        if best > 5:
            break
        if rounds > 1 and i == 1:
            # What takes a few ms needs more tries: anything else that runs doubles its time.
            most = max(rounds, min(80, int(1 / best)))
    return best * 1e3, out, None


def stages(file, where, rounds, *flags):
    """What `milo run --time` says about each stage, in ms: the least of several rounds."""
    best, start = {}, time.perf_counter()
    for _ in range(rounds):
        quiet()
        r = subprocess.run([str(MILO), "run", "--time", *flags, file], cwd=where, capture_output=True, text=True, stdin=subprocess.DEVNULL, preexec_fn=limited)
        assert r.returncode == 0, r.stderr[-400:]
        for name, ms in re.findall(r"^(?:= )?([a-z ]+?) +([\d.]+) ms$", r.stderr, re.M):
            best[name] = min(best.get(name, float("inf")), float(ms))
        if time.perf_counter() - start > 40:
            break
    return best


def steps(file, where, expected, rounds=5):
    """Compiling and running apart, in ms. `built` is the whole process of what `milo build` made."""
    vm, native = stages(file, where, rounds), stages(file, where, rounds, "--native")
    with tempfile.TemporaryDirectory() as d:
        r = subprocess.run([str(MILO), "build", file, "-o", f"{d}/program"], cwd=where, capture_output=True, text=True)
        assert r.returncode == 0, r.stderr[-400:]
        built, out, error = run([f"{d}/program"], where, rounds)
    assert error is None and out == expected, (file, "prints something else when it is built", error)
    return {"check": vm["compile"] - vm["optimize"] - vm["bytecode"], "optimize": vm["optimize"], "bytecode": vm["bytecode"], "machine": native["machine code"],
            "run_vm": vm["run"], "run_native": native["run"], "built": built, "compile_vm": vm["compile"], "compile_native": native["compile"]}


def main():
    names = [a for a in sys.argv[1:] if not a.startswith("--")]
    for spec in sorted(HERE.glob("*/run.json")):
        where = spec.parent
        if names and not any(n in where.name for n in names):
            continue
        s = json.loads(spec.read_text())
        print(f"\n{where.name}")
        for c in s.get("setup", []):
            subprocess.run(c, cwd=where, shell=True, check=True)
        _, expected, error = run([str(MILO), "run", s["milo"]], where, 1)
        if error is not None:
            print(f"  FAILED: {error}")
            continue
        t = steps(s["milo"], where, expected)
        for name, key, backend in ("on the VM", "run_vm", "vm"), ("built", "built", "native"):
            print(f"  {name:22} {t[key]:10.1f} ms  and {t['compile_' + backend]:.1f} ms to compile")
        for name, c in s.get("others", {}).items():
            same = s.get("same", True)
            if isinstance(c, dict):
                c, same = c["command"], c.get("same", True)
            ms, out, error = run(c, where, 5)
            if error is not None:
                print(f"  {name:22} FAILED: {error}")
                continue
            note = f"the VM takes {t['run_vm'] / ms:.1f}x, machine code {t['built'] / ms:.1f}x"
            if same and out.split() != expected.split():
                note += "  PRINTS SOMETHING ELSE"
            print(f"  {name:22} {ms:10.1f} ms  {note}")
        if "--no-superopt" not in sys.argv:
            r = subprocess.run([str(SUPEROPT), "bench", s["milo"], "--rounds", "5"], cwd=where, capture_output=True, text=True)
            print("  on the VM alone:")
            print(re.sub("^", "    ", (r.stdout + r.stderr).rstrip(), flags=re.M))


if __name__ == "__main__":
    main()
