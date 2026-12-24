"""Reference implementation using Python's gzip/zlib, printing the same first line as main.milo."""

import gzip
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"


def main() -> None:
    raw = (OUT / "input.txt").read_bytes()
    gz = (OUT / "input.gz").read_bytes()

    dec = gzip.decompress(gz)
    assert dec == raw, "gunzip mismatch"
    dec_crc = zlib.crc32(dec) & 0xFFFFFFFF
    print(f"inflate: {len(dec)} {dec_crc}")

    comp = gzip.compress(raw, compresslevel=6, mtime=0)
    dec2 = gzip.decompress(comp)
    assert dec2 == raw, "roundtrip mismatch"
    comp_crc = zlib.crc32(comp) & 0xFFFFFFFF
    print(f"deflate: {len(comp)} {comp_crc}")


if __name__ == "__main__":
    main()
