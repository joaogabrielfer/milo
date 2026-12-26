"""Better versions of the wider parts, for `milo-superopt native`. Two steps, because only the first
needs the GPU, and it can be stopped and started again:

    optimize_v4.py search <harvest.json> <found.jsonl> [--most n] [--programs p…]
    optimize_v4.py choose <harvest.json> <found.jsonl> <rewrites.json> [--llvm pairs.json] [--bench runs.json…]

`search` asks egg and the model (`checkpoints/v4`) of isonet-jepa, with the bounds that are proven
for each argument. `choose` turns what they gave back into code, proves it again with our own
meaning of the code (`v4lib.prove`), so that no translation has to be trusted, and keeps what costs
less in Cranelift. Run it with the Python of isonet-jepa, and `ISONET_JEPA` and `PYTHONPATH` on it.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from merge import key, read
from v4_tokens import TOOL, No, core
from v4lib import prove


def load_model(home):
    import torch
    from model.architecture import ASTDecoder, ASTJepaBackbone, CostHead, EquivEnergyHead, LatentFlowHead, ModelConfig
    from model.discrete_flow import DiscreteASTFlow

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    enc, dec, aux = (torch.load(home / f"checkpoints/v4/{n}_v4.pt", map_location=device, weights_only=False) for n in ("jepa", "decoder", "aux_heads"))
    e, d = ModelConfig.from_dict(enc["cfg"]), ModelConfig.from_dict(dec["cfg"])

    def ready(m, state):
        m = m.to(device)
        m.load_state_dict(state)
        return m.eval()

    return (
        ready(ASTJepaBackbone(e), enc["state_dict"]),
        ready(ASTDecoder(d), dec["decoder_state_dict"]),
        ready(CostHead(d.d_model, hidden=d.d_model, cost_dims=d.cost_dims), dec["cost_head_state_dict"]),
        {
            "energy_head": ready(EquivEnergyHead(e.d_model, hidden=e.d_model), dec["energy_head_state_dict"]),
            "flow_head": ready(LatentFlowHead(e.d_model, hidden=e.d_model * 2, cost_dims=d.cost_dims), dec["flow_head_state_dict"]),
            "discrete_flow": ready(
                DiscreteASTFlow(
                    latent_dim=e.d_model, d_model=256, layers=3, heads=4, ff=768, max_seq_len=max(144, e.max_seq_len),
                    cost_dims=d.cost_dims, vocab_version=getattr(e, "vocab_version", 4),
                ),
                aux["discrete_flow_state_dict"],
            ),
        },
        device,
    )


def name(e):
    f = e["milo_fn"]
    return json.dumps([[p["ty"] for p in f["params"]], f["body"], e["proven_ranges"]], sort_keys=True)


def wanted(a):
    parts = [e for e in read(a.harvest) if e.get("core_tokens") and e["runs"]]
    if a.programs:
        parts = [e for e in all if set(a.programs) & set(e["programs"])]
    return sorted(parts, key=lambda e: -e["runs"])


def search(a):
    from model.superopt import superoptimize_program
    from model.verifier_client import VerifierClient

    class Recorder(VerifierClient):
        """Remembers all that it proves, not only what the search likes best."""

        proven = []

        def verify(self, orig, new, **options):
            answer = super().verify(orig, new, **options)
            if answer.get("smt_proven"):
                self.proven.append([int(t) for t in new])
            return answer

    done = {json.loads(line)["name"] for line in open(a.found)} if os.path.exists(a.found) else set()
    left = [e for e in wanted(a)[: a.most] if name(e) not in done]
    print(f"{len(done)} done, {len(left)} left", flush=True)
    backbone, decoder, cost, heads, device = load_model(Path(os.environ["ISONET_JEPA"]))
    start = time.time()
    with Recorder() as verifier, open(a.found, "a") as out:
        for i, e in enumerate(left):
            orig = e["core_tokens"]
            bounds = e["proven_ranges"] + [[c, c] for c in e["constants"]]
            found = {}

            def take(by):
                for t in verifier.proven:
                    if t != orig:
                        found.setdefault(tuple(t), by)
                verifier.proven = []

            try:
                best = orig
                for extended in (False, True):
                    answer = verifier.egg_baseline(orig, extended=extended, probes=16, max_tokens=128)
                    if "result" in answer:
                        t = answer["result"]["best_expr_tokens"]
                        verifier.verify(orig, t, smt_prove=True, trap_overflow=True, smt_timeout_ms=1500, param_bounds=bounds)
                        best = list(t) if verifier.proven else best
                take("egg")
                for tokens in [orig] + ([best] if best != orig else []):
                    superoptimize_program(
                        backbone, decoder, cost, verifier, tokens, e["type_tokens"], device, beam_size=10, probes=16,
                        max_decode_steps=min(128, max(84, len(tokens) + 8)), smt_prove=True, trap_overflow=True, max_perf=True, param_bounds=bounds, **heads,
                    )
                take("model")
                # egg can take what the model gave further.
                for t in sorted(found, key=len)[:4]:
                    if found[t] == "model":
                        answer = verifier.egg_baseline(list(t), extended=True, probes=16, max_tokens=128)
                        if "result" in answer:
                            verifier.verify(orig, answer["result"]["best_expr_tokens"], smt_prove=True, trap_overflow=True, smt_timeout_ms=1500, param_bounds=bounds)
                take("model")
            except Exception as error:  # the model can't take every program
                take("model")
                print(f"{e['milo_fn']['name']}: {type(error).__name__}: {str(error)[:150]}", file=sys.stderr, flush=True)
            out.write(json.dumps({"name": name(e), "found": [{"by": by, "tokens": list(t)} for t, by in found.items()]}) + "\n")
            out.flush()
            if i % 20 == 19:
                print(f"{i + 1}/{len(left)}, {time.time() - start:.0f} s", flush=True)


class Plain:
    """Without what the IR of Milo has no form for."""

    def __init__(self):
        self.next = 9000

    def go(self, x):
        if isinstance(x, list):
            return [self.go(y) for y in x]
        if not isinstance(x, dict):
            return x
        x = {k: self.go(v) for k, v in x.items()}
        if "pat" in x and "body" in x:
            return {"guard": None, **x}  # the bridge leaves it out
        if "Select" in x:
            return {"If": x["Select"]}
        if x.get("Unary", {}).get("op") == "Abs":
            self.next += 1
            v = {"Local": self.next}
            return {"Block": {"stmts": [{"StoreLocal": {"slot": self.next, "value": x["Unary"]["expr"]}}], "result": {"Binary": {"op": "Max", "lhs": v, "rhs": {"Unary": {"op": "Neg", "expr": v}}}}}}
        return x


def right(job):
    f, body, ranges, parts = job
    return prove(f, {**f, "body": body}, ranges, parts, 5000) == "proven"


def choose(a):
    from v4_costs import costs

    found = {json.loads(line)["name"]: json.loads(line)["found"] for line in open(a.found)} if os.path.exists(a.found) else {}
    entries = {name(e): e for e in read(a.harvest) if e["runs"] and (not a.programs or set(a.programs) & set(e["programs"]))}
    jobs = []
    for file in a.bench or []:
        # `bench_milo_real.py` doesn't say which part a row is of. A wrong guess fails its proof.
        by_look = {}
        for k, e in entries.items():
            if e.get("core_tokens"):
                by_look.setdefault((e["milo_fn"]["name"], len(e["core_tokens"]), e["runs"]), []).append(k)
        for row in json.loads(Path(file).read_text())["rows"]:
            for k in by_look.get((row["show"], row["tok_len"], row["runs"]), []) if row["best_tokens"] else []:
                by = "model" if row["hybrid_max_steps"] < row["egg_ext_steps"] else "egg"
                if all(v["tokens"] != row["best_tokens"] for v in found.setdefault(k, [])):
                    found[k].append({"by": by, "tokens": row["best_tokens"]})
    lift = [(e, found[k]) for k, e in entries.items() if found.get(k)]
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        (d / "in.json").write_text(json.dumps([{"milo_fn": core(e["milo_fn"]), "versions": [v["tokens"] for v in vs]} for e, vs in lift]))
        subprocess.run([TOOL, "--lift", d / "in.json", d / "out.json"], check=True, stdout=subprocess.DEVNULL)
        for (e, vs), bodies in zip(lift, json.loads((d / "out.json").read_text())):
            jobs += [(e, v["by"], b) for v, b in zip(vs, bodies or []) if b]
    no_code = sum(len(vs) for _, vs in lift) - len(jobs)
    if a.llvm:
        by_code = {}
        for p in read(a.llvm):
            if p["proven"]:
                by_code.setdefault(key({"milo_fn": p["milo_before"]}), []).append(p["milo_after"]["body"])
        for e in entries.values():
            jobs += [(e, "llvm", b) for b in by_code.get(key({"milo_fn": e["milo_fn"]}), [])]
    jobs = [(e, by, Plain().go(b)) for e, by, b in jobs]
    with ProcessPoolExecutor(8) as pool:
        good = list(pool.map(right, [(e["milo_fn"], b, e["proven_ranges"], e["proven_parts"]) for e, _, b in jobs], chunksize=20))
    for who in dict.fromkeys(by for _, by, _ in jobs):
        ours = [g for (_, by, _), g in zip(jobs, good) if by == who]
        print(f"{who}: {len(ours)} versions, {sum(ours)} proven again")
    print(f"{no_code} have no code (vectors)")
    jobs = [j for j, g in zip(jobs, good) if g]
    used = list({id(e): e for e, _, _ in jobs}.values())
    before = {id(e): c for e, c in zip(used, costs([e["milo_fn"] for e in used], [e["samples"] for e in used]))}
    after = costs([{**e["milo_fn"], "body": b} for e, _, b in jobs], [e["samples"] for e, _, _ in jobs])
    out, wrong = {}, 0
    for (e, by, b), c in zip(jobs, after):
        old = before[id(e)]
        if "wrong" in c or "wrong" in old:
            wrong += 1
        elif "error" not in c and "error" not in old:
            cost = lambda c: (20 * c["cells"] + c["clif_cycles"], c["clif_ops"], c["native_bytes"])
            if cost(c)[0] < cost(old)[0] or (cost(c)[0] == cost(old)[0] and c["clif_ops"] < old["clif_ops"]):
                r = out.setdefault(id(e), {k: e[k] for k in ("milo_fn", "proven_ranges", "proven_parts", "runs", "programs")} | {"cost": old, "versions": []})
                r["versions"].append({"by": by, "cost": c, "body": b, "order": cost(c)})
    for r in out.values():
        r["versions"].sort(key=lambda v: v.pop("order"))
    chosen = sorted(out.values(), key=lambda r: -r["runs"])
    Path(a.rewrites).write_text("[\n" + ",\n".join(map(json.dumps, chosen)) + "\n]\n")
    print(f"{len(chosen)} of {len(entries)} parts have a cheaper version; {wrong} gave another answer")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("what", choices=["search", "choose"])
    a.add_argument("harvest")
    a.add_argument("found")
    a.add_argument("rewrites", nargs="?")
    a.add_argument("--most", type=int)
    a.add_argument("--programs", nargs="*")
    a.add_argument("--llvm", help="pairs_v4.json, for what LLVM found")
    a.add_argument("--bench", nargs="*", help="what bench_milo_real.py of isonet-jepa saved")
    a = a.parse_args()
    search(a) if a.what == "search" else choose(a)


if __name__ == "__main__":
    os.nice(10)
    main()
