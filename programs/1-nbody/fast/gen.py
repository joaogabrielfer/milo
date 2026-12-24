"""Writes ../fast.milo: every pair of bodies written out, with all the state in parameters.

A distance changes little in a step, so Newton's method for the root starts from the one before.
"""
from pathlib import Path

N = range(5)
PAIRS = [(i, j) for i in N for j in N if i < j]
state = [f"{c}{i}" for c in ("x", "y", "z", "vx", "vy", "vz") for i in N]
dist = [f"d{i}{j}" for i, j in PAIRS]
masses = ["39.47841760435743", "0.03769367487038949", "0.011286326131968767", "0.0017237240570597112", "0.0020336868699246304"]

out = ["// Written by fast/gen.py. The same as main.milo, for speed only: see ../FAST.md.",
       'slow := import "./main.milo"', ""]
params = " ".join(f"({p}: Float)" for p in state + dist)
body = []
speed = {p: p for p in state}
for i, j in PAIRS:
    k = f"{i}{j}"
    body += [f"dx{k} := x{i} - x{j}", f"dy{k} := y{i} - y{j}", f"dz{k} := z{i} - z{j}",
             f"q{k} := dx{k} * dx{k} + dy{k} * dy{k} + dz{k} * dz{k}",
             f"r{k} := 0.5 * (d{k} + q{k} / d{k})", f"s{k} := 0.5 * (r{k} + q{k} / r{k})", f"t{k} := 0.5 * (s{k} + q{k} / s{k})",
             f"by{k} := 0.01 / (q{k} * t{k})", f"a{k} := by{k} * {masses[j]}", f"b{k} := by{k} * {masses[i]}"]
for i in N:
    for c in "xyz":
        terms = f"v{c}{i}"
        for a, b in PAIRS:
            if a == i:
                terms += f" - d{c}{a}{b} * a{a}{b}"
            if b == i:
                terms += f" + d{c}{a}{b} * b{a}{b}"
        body.append(f"w{c}{i} := {terms}")
new = [f"({c}{i} + 0.01 * w{c}{i})" for c in "xyz" for i in N] + [f"w{c}{i}" for c in "xyz" for i in N] + [f"t{i}{j}" for i, j in PAIRS]
fields = ["; ".join(f"{f} := {f}{i}" for f in ("x", "y", "z", "vx", "vy", "vz")) + f"; mass := {masses[i]}" for i in N]
out += [f"run (n: Int) {params} -> List slow.Body =", "    if n == 0 then ["]
out += [f"        {{ {f} }}," for f in fields]
out += ["    ] else ("] + [f"        {b};" for b in body]
out += ["        run (n - 1) " + " ".join(new), "    )", ""]
out += ["main () := (", "    all := slow.at_rest slow.bodies;", '    println "$(slow.energy all)";', "    case all of",
        "        | [" + ", ".join(f"p{i}" for i in N) + "] => ("]
out += [f"            distance{i}{j} := slow.sqrt ((p{i}.x - p{j}.x) * (p{i}.x - p{j}.x) + (p{i}.y - p{j}.y) * (p{i}.y - p{j}.y) + (p{i}.z - p{j}.z) * (p{i}.z - p{j}.z));" for i, j in PAIRS]
out += ["            end := run 20_000 " + " ".join(f"p{i}.{c}" for c in ("x", "y", "z", "vx", "vy", "vz") for i in N) + " " + " ".join(f"distance{i}{j}" for i, j in PAIRS) + ";",
        '            println "$(slow.energy end)"', "        )", '        | _ => println "there are five bodies"', ")"]
Path(__file__).parent.parent.joinpath("fast.milo").write_text("\n".join(out) + "\n")
