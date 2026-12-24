"""Checks and times the programs: `python3 programs/bench.py [--no-superopt] [name…]`."""

import json
import re
import resource
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
MILO = HERE.parent / "target/release/milo"
SUPEROPT = HERE.parent / "superopt/target/release/milo-superopt"


def limited():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def run(command, where, rounds):
    best, out = float("inf"), None
    for _ in range(rounds):
        start = time.perf_counter()
        r = subprocess.run(command, cwd=where, shell=isinstance(command, str), capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=600, preexec_fn=limited)
        best = min(best, time.perf_counter() - start)
        out = r.stdout
        if r.returncode:
            return best, None, r.stderr[-400:]
        if best > 5:
            break
    return best * 1e3, out, None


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
        expected = None
        for name, c in {"milo": [str(MILO), "run", s["milo"]], **s.get("others", {})}.items():
            same = s.get("same", True)
            if isinstance(c, dict):
                c, same = c["command"], c.get("same", True)
            ms, out, error = run(c, where, 5)
            if error is not None:
                print(f"  {name:22} FAILED: {error}")
                continue
            note = ""
            if name == "milo":
                expected, first = out, ms
            elif expected is not None:
                note = f"milo takes {first / ms:.1f}x"
                if same and out.split() != expected.split():
                    note += "  PRINTS SOMETHING ELSE"
            print(f"  {name:22} {ms:10.1f} ms  {note}")
        if "--no-superopt" not in sys.argv:
            r = subprocess.run([str(SUPEROPT), "bench", s["milo"], "--rounds", "5"], cwd=where, capture_output=True, text=True)
            print("  on the VM alone:")
            print(re.sub("^", "    ", (r.stdout + r.stderr).rstrip(), flags=re.M))


if __name__ == "__main__":
    main()
