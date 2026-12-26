"""The two versions of C programs with every function kept: `v4_keep.py <corpus directory> <out directory>`.

In `fast.milo` of the corpus nearly everything is in `run_it`, so there is nothing to compare with
`clear.milo`. Here `-O2` has to keep each function. Then both are harvested, for `v4_corpus.py`.
"""

import os
import re
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "programs/translated"))
from llvm2milo import translate, without_jumps_into_loops


def one(job):
    ll, out = job
    name = str(ll.parent.relative_to(ll.parents[1] if ll.parents[1].name == "out" else ll.parents[2])).replace("/", "__")
    text = re.sub(r"^define internal", "define", ll.read_text(), flags=re.M)
    # What these say was taken away already.
    text = re.sub(r",? ![\w.]+ !\d+|(?<=[\w)]) #\d+", "", text)
    names = [n for n in re.findall(r"^define [^@\n]*@([\w.]+)\(", text, re.M)]
    here = out / name
    here.mkdir(parents=True, exist_ok=True)
    try:
        for mode, passes in (("clear", None), ("fast", "default<O2>")):
            a, b = here / f"{mode}.ll", here / f"{mode}.reducible"
            (here / "in.ll").write_text(text)
            subprocess.run(["opt", "-S", "-vectorize-loops=false", "-vectorize-slp=false", "-unroll-threshold=0", "-passes=" + (passes or "verify"), "-o", a, here / "in.ll"], check=True, capture_output=True, timeout=300)
            subprocess.run(["opt", "-S", "-passes=function(lower-switch,fix-irreducible,adce)", "-o", b, a], check=True, capture_output=True, timeout=300)
            parts = [re.sub(r"^(attributes |!|; |source_filename).*\n|^\n", "", f.read_text(), flags=re.M) for f in (a, b)]
            milo, _ = translate(without_jumps_into_loops(*parts), os.path.relpath(HERE.parent / "programs/translated", here), names)
            (here / f"{mode}.milo").write_text(milo + "\nmain () := ()\n")
            subprocess.run([HERE / "target/release/milo-superopt", "--dump-v4", here / f"{mode}.json", here / f"{mode}.milo"], check=True, capture_output=True, timeout=600)
            if (here / f"{mode}.json").stat().st_size < 10:
                return f"{name}: nothing in {mode}"
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as e:
        return f"{name}: {(e.stderr or b'')[-200:]}"
    except Exception as e:
        return f"{name}: {type(e).__name__}: {e}"
    return None


if __name__ == "__main__":
    os.nice(15)
    out = Path(sys.argv[2])
    files = sorted(Path(sys.argv[1]).glob("out/**/clear.ll"))
    with ProcessPoolExecutor(4) as pool:
        bad = [r for r in pool.map(one, [(f, out) for f in files]) if r]
    print(len(files), "programs,", len(bad), "failed", *bad[:8], sep="\n")
