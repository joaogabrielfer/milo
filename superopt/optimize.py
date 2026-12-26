"""Looks for better versions of regions and proves them: egg, and then the model of isonet-jepa.

Every proof is with `trap_overflow`: the two versions have to stop on the same inputs, and give the
same value on the others. What is proven goes to the cache, and regions that are there already are
skipped. Run by `milo-superopt optimize`.
"""

import argparse
import json
import os
import sys
import time
from pathlib import Path

from model import vocab as v
from model.verifier_client import VerifierClient

HOME = Path(os.environ["ISONET_JEPA"])


INTS = [*range(-16, 17), 31, 32, 63, 64, 100, 127, 128, 255, 256, 512, 1000, 1024, 4096, 65535, 65536]
ARITY = {v.ID_APP: 2, v.ID_NEG: 1, v.ID_NOT: 1, v.ID_IF: 3, v.ID_PAIR: 2, v.ID_FST: 1, v.ID_SND: 1, v.ID_SOME: 1, v.ID_MATCH_OPT: 3}
ARITY |= {op: 2 for op in range(v.ID_ADD, v.ID_NEG)} | {op: 2 for op in range(v.ID_BIT_AND, v.ID_NOT)}


def for_the_vm(tokens):
    """The same with `x * 8` for `x << 3`, which the VM doesn't have. They don't overflow for the
    same numbers, so this needs a proof of its own. `None` if there is nothing to change."""
    at, changed = 0, False

    def type_end(i):
        kids = {v.ID_T_PAIR: 2, v.ID_T_ARROW: 2, v.ID_T_OPTION: 1}.get(tokens[i], 0)
        i += 1
        for _ in range(kids):
            i = type_end(i)
        return i

    def go():
        nonlocal at, changed
        op, start = tokens[at], at
        if op in (v.ID_LAM, v.ID_NONE):
            at = type_end(at + 1)
            return tokens[start:at] + (go() if op == v.ID_LAM else [])
        at += 1
        kids = [go() for _ in range(ARITY.get(op, 0))]
        if op == v.ID_SHL and len(kids[1]) == 1 and v.ID_INT_BASE + 16 <= kids[1][0] <= v.ID_INT_BASE + 32:
            by = 1 << INTS[kids[1][0] - v.ID_INT_BASE]
            if by in INTS:
                changed = True
                return [v.ID_MUL] + kids[0] + [v.ID_INT_BASE + INTS.index(by)]
        return [op] + sum(kids, [])

    out = go()
    return out if changed else None


class Recorder(VerifierClient):
    """Remembers all that it proves. The search only returns what is best for native code."""

    proven = []

    def verify(self, orig_tokens, cand_tokens, **options):
        answer = super().verify(orig_tokens, cand_tokens, **options)
        if answer.get("smt_proven"):
            self.proven.append(cand_tokens)
        return answer


def load_model():
    import torch
    from model.architecture import ASTDecoder, ASTJepaBackbone, CostHead, EquivEnergyHead, LatentFlowHead, ModelConfig

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    enc = torch.load(HOME / "checkpoints/v3/jepa_v3.pt", map_location=device, weights_only=False)
    dec = torch.load(HOME / "checkpoints/v3/decoder_v3.pt", map_location=device, weights_only=False)
    cfg = ModelConfig.from_dict(dec["cfg"])
    backbone = ASTJepaBackbone(ModelConfig.from_dict(enc["cfg"])).to(device)
    backbone.load_state_dict(enc["state_dict"])
    decoder = ASTDecoder(cfg).to(device)
    decoder.load_state_dict(dec["decoder_state_dict"])
    cost = CostHead(cfg.d_model, hidden=cfg.d_model, cost_dims=cfg.cost_dims).to(device)
    cost.load_state_dict(dec["cost_head_state_dict"])
    aux = torch.load(HOME / "checkpoints/v3/aux_heads_v3.pt", map_location=device, weights_only=False)
    width = backbone.cfg.d_model
    energy = EquivEnergyHead(width, hidden=width).to(device)
    energy.load_state_dict(aux["energy_head_state_dict"])
    flow = LatentFlowHead(width, hidden=width * 2, cost_dims=cfg.cost_dims).to(device)
    flow.load_state_dict(aux["flow_head_state_dict"])
    return [m.eval() for m in (backbone, decoder, cost, energy, flow)], device


def prove(pairs, path):
    """Adds the versions of `milo-superopt --pair` that Z3 can prove to the cache."""
    entries = [json.loads(line) for line in open(path)] if os.path.exists(path) else []
    at = {tuple(e["orig_tokens"]): e for e in entries}
    proven, new, better = 0, 0, set()
    with Recorder() as verifier:
        for i, p in enumerate(pairs):
            orig, tokens = p["before"], p["after"]
            found = {}
            for t in (tokens, for_the_vm(tokens)):
                if t and VerifierClient.verify(verifier, orig, t, smt_prove=True, trap_overflow=True, smt_timeout_ms=2000).get("smt_proven"):
                    found[tuple(t)] = "llvm"
            p["proven"] = tuple(tokens) in found
            proven += p["proven"]
            if found:
                if tuple(orig) not in at:
                    at[tuple(orig)] = {"orig_tokens": orig, "trap_overflow": True, "model": None, "show": p["show_before"], "proven": []}
                    entries.append(at[tuple(orig)])
                e = at[tuple(orig)]
                had = {tuple(x["tokens"]) for x in e["proven"]}
                for t, by in found.items():
                    if t not in had:
                        e["proven"].append({"by": by, "tokens": list(t)})
                        new += 1
                        better.add(tuple(orig))
            print(f"\r{i + 1}/{len(pairs)}, {proven} proven, {new} new versions for {len(better)} parts", end="", flush=True)
    print()
    with open(path, "w") as f:
        f.writelines(json.dumps(e) + "\n" for e in entries)
    return pairs


def main():
    a = argparse.ArgumentParser()
    a.add_argument("regions")
    a.add_argument("cache")
    a.add_argument("--no-model", action="store_true")
    a.add_argument("--pairs", action="store_true", help="the first file has versions made elsewhere: prove them")
    a.add_argument("--again", action="store_true", help="also those that were tried without `max_perf`")
    a.add_argument("--most", type=int, help="only the first of them")
    a = a.parse_args()

    if a.pairs:
        pairs = prove(json.load(open(a.regions)), a.cache)
        Path(a.regions).write_text("[\n" + ",\n".join(map(json.dumps, pairs)) + "\n]\n")
        return

    # What was tried: with the model at its best, with less of it, or only with egg.
    done = {}
    if os.path.exists(a.cache):
        for line in open(a.cache):
            e = json.loads(line)
            done[tuple(e["orig_tokens"])] = e.get("max_perf", False) if a.again else e["model"]
    # One that only egg has seen is tried again with the model.
    def left(r):
        before = done.get(tuple(r["core_tokens"]))
        return before is None or not (before or a.no_model)

    regions = [r for r in json.load(open(a.regions)) if left(r)][: a.most]
    if not regions:
        return print("all of them are in the cache")

    model = None if a.no_model else load_model()
    start, better = time.time(), 0
    with Recorder() as verifier, open(a.cache, "a") as cache:
        for i, r in enumerate(regions):
            orig = r["core_tokens"]
            found = {}

            def offer(tokens, by):
                tokens = [int(t) for t in tokens]
                if tokens == orig or tuple(tokens) in found:
                    return
                answer = VerifierClient.verify(verifier, orig, tokens, smt_prove=True, trap_overflow=True, smt_timeout_ms=2000)
                if answer.get("smt_proven"):
                    found[tuple(tokens)] = by
                if (vm := for_the_vm(tokens)) is not None:
                    offer(vm, by)

            core = orig
            for extended in (False, True):
                e = verifier.egg_baseline(orig, extended=extended, max_tokens=128)
                if "result" in e:
                    offer(e["result"]["best_expr_tokens"], "egg")
                    if not extended and tuple(e["result"]["best_expr_tokens"]) in found:
                        core = e["result"]["best_expr_tokens"]
            if model:
                from model.superopt import superoptimize_program

                (backbone, decoder, cost, energy, flow), device = model
                for tokens in [orig] + ([core] if core != orig else []):
                    verifier.proven = []
                    try:
                        superoptimize_program(
                            backbone, decoder, cost, verifier, tokens, r["type_tokens"], device,
                            max_decode_steps=max(84, len(tokens) + 8), smt_prove=True, trap_overflow=True,
                            energy_head=energy, flow_head=flow, max_perf=True,
                        )
                    except Exception as e:  # the model can't take every program
                        print(f"{r['name']}: {type(e).__name__}: {e}", file=sys.stderr)
                    for t in sorted(verifier.proven, key=len)[:12]:
                        offer(t, "model")
            better += bool(found)
            entry = {
                "orig_tokens": orig, "trap_overflow": True, "model": bool(model), "max_perf": bool(model), "show": r["show"],
                "proven": [{"by": by, "tokens": list(t)} for t, by in found.items()],
            }
            cache.write(json.dumps(entry) + "\n")
            cache.flush()
            print(f"\r{i + 1}/{len(regions)}, {better} with another version, {time.time() - start:.0f} s", end="", flush=True)
    print()


if __name__ == "__main__":
    main()
