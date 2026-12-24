"""Verify Milo's gzip output with Python's gzip and real `gzip -dc`, and compare main.milo vs reference.py."""

import gzip
import subprocess
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
MILO = ROOT / "target/release/milo"
OUT = HERE / "out"


def main() -> None:
    raw = (OUT / "input.txt").read_bytes()

    # 1. Run emit.milo and verify its gzip stream with Python's gzip and system gunzip.
    r = subprocess.run([str(MILO), "run", "emit.milo"], cwd=HERE, capture_output=True, text=True, check=True)
    comp = bytes(int(tok) for tok in r.stdout.split())
    dec_py = gzip.decompress(comp)
    assert dec_py == raw, f"Python gzip.decompress mismatch: len {len(dec_py)} vs {len(raw)}"

    r_gunzip = subprocess.run(["gzip", "-dc"], input=comp, capture_output=True, check=True)
    assert r_gunzip.stdout == raw, "system gzip -dc mismatch"

    comp_crc = zlib.crc32(comp) & 0xFFFFFFFF

    # 2. Compare main.milo against reference.py (inflate line must match exactly; deflate line must match emit.milo).
    milo_out = subprocess.run([str(MILO), "run", "main.milo"], cwd=HERE, capture_output=True, text=True, check=True).stdout.splitlines()
    ref_out = subprocess.run(["python3", "reference.py"], cwd=HERE, capture_output=True, text=True, check=True).stdout.splitlines()

    assert len(milo_out) == 2 and len(ref_out) == 2, f"unexpected line count: {milo_out} vs {ref_out}"
    assert milo_out[0] == ref_out[0], f"inflate line mismatch: {milo_out[0]!r} vs {ref_out[0]!r}"
    expected_deflate = f"deflate: {len(comp)} {comp_crc}"
    assert milo_out[1] == expected_deflate, f"deflate line mismatch: {milo_out[1]!r} vs {expected_deflate!r}"

    print(f"check ok: inflate={milo_out[0]}, milo_gz={len(comp)} bytes (python gzip -6: {ref_out[1]})")


if __name__ == "__main__":
    main()
