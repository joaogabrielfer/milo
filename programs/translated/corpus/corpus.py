"""C programs from GitHub in Milo: `corpus.py <directory> [name…]`.

It fetches each program, translates it twice (close to the C code, and what `-O2` makes of it), runs
both, and compares the result with the same C code as WebAssembly in node. Everything goes into the
directory: `<name>/clear.milo`, `<name>/fast.milo`, and `results.json`. `ZIG` is a `zig` that can
compile to WebAssembly.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
MILO = HERE.parents[2] / "target/release/milo"
sys.path.insert(0, str(HERE.parent))
from llvm2milo import translate, without_jumps_into_loops

# name: repository, commit, directories for #include, and files besides the driver (which mostly
# has an #include of the C code itself).
PROGRAMS = {
    "jsmn": ("zserge/jsmn", "25647e6", ["."], []),
    "tinyregex": ("kokke/tiny-regex-c", "f2632c6", ["."], []),
    "siphash": ("veorq/SipHash", "32d0676", ["."], []),
    "fastlz": ("ariya/FastLZ", "b1342da", ["."], []),
    "heatshrink": ("atomicobject/heatshrink", "7d419e1", ["."], ["heatshrink_encoder.c", "heatshrink_decoder.c"]),
    "aes": ("kokke/tiny-AES-c", "2385675", ["."], []),
    "bignum": ("kokke/tiny-bignum-c", "2ffac69", ["."], []),
    "qoi": ("phoboslab/qoi", "ffb2d2c", ["."], []),
    "i8080": ("superzazu/8080", "274ffd7", ["."], []),
    "cryptoalg": ("B-Con/crypto-algorithms", "cfbde48", ["."], [f"{n}.c" for n in "sha1 sha256 md5 md2 des blowfish aes arcfour base64".split()]),
    "coremark": ("eembc/coremark", "96a71e4", ["."], ["core_list_join.c", "core_main.c", "core_matrix.c", "core_state.c", "core_util.c"]),
    "xxhash": ("Cyan4973/xxHash", "2ec67ca", ["."], []),
    "lz4": ("lz4/lz4", "64307ea", ["lib"], []),
    "zlib": ("madler/zlib", "3a4e515", ["."], [f"{n}.c" for n in "adler32 compress crc32 deflate inffast inflate inftrees trees uncompr zutil".split()]),
    "monocypher": ("LoupVaillant/Monocypher", "00264d3", ["src"], []),
    "brotli": ("google/brotli", "eb91887", ["c/include", "c"], ["c/common/*.c", "c/dec/*.c"]),
    "zstd": ("facebook/zstd", "9943ea1", ["lib", "lib/common"], ["lib/common/*.c", "lib/decompress/*.c"]),
}
FLAGS = {
    "zlib": ["-DNO_GZIP"],
    "coremark": ["-Dmain=coremark_main"],
    "heatshrink": ["-DHEATSHRINK_DYNAMIC_ALLOC=0"],
    "xxhash": ["-DXXH_NO_STREAM", "-U__SIZEOF_INT128__"],
    "zstd": ["-DZSTD_DISABLE_ASM", "-DZSTD_LEGACY_SUPPORT=0", "-DXXH_NO_XXH3", "-DDEBUGLEVEL=0", "-DZSTD_TRACE=0", "-DZSTD_NO_INTRINSICS"],
}
RUN = """const m = await WebAssembly.instantiate(require('fs').readFileSync(process.argv[1]), {});
const t = performance.now(); console.log(m.instance.exports.run_it() >>> 0, performance.now() - t)"""


def sh(*args, timeout=300, **more):
    return subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=timeout, **more)


def fetch(to, repository, commit):
    if not to.exists():
        sh("git", "-c", "credential.helper=", "clone", "-q", f"https://github.com/{repository}", to, env={**os.environ, "GIT_TERMINAL_PROMPT": "0"})
        sh("git", "-C", to, "checkout", "-q", commit)


def algorithms(root):
    """Each file of TheAlgorithms/C is a program that tests itself."""
    fetch(root / "src/algorithms", "TheAlgorithms/C", "e5dad3f")
    for f in sorted((root / "src/algorithms").rglob("*.c")):
        text = f.read_text(errors="replace")
        if "main(" in text and not re.search(r"\b(double|float|scanf|getchar|fopen|FILE|pthread\w*|fork)\b|<math|<sys/", text):
            yield f"algorithms/{f.parent.name}_{f.stem}", f


def algorithm(f):
    """The flags and files of one of them."""
    none = ["-DNO_ARGUMENTS"] if re.search(r"\bmain\s*\(\s*(void)?\s*\)", f.read_text(errors="replace")) else []
    others = [g for g in f.parent.glob("*.c") if not re.search(r"\bmain\s*\(", g.read_text(errors="replace"))] if f.stem in ("main", "test_program") else []
    return [f"-I{f.parent}", "-Dmain=its_main", *none], [HERE / "drivers/algorithms.c", HERE / "include/libc.c", f, *others]


def files_of(root, name):
    src = root / "src" / name
    here = root / "out" / name
    here.mkdir(parents=True, exist_ok=True)
    fetch(src, *PROGRAMS[name][:2])
    if name == "i8080":
        rom = (src / "cpu_tests/TST8080.COM").read_bytes()
        (here / "rom.h").write_text("static const unsigned char rom[] = {" + ",".join(map(str, rom)) + "};\n")
    if name in ("brotli", "zstd"):
        # Packed by the installed program, from the same text as `text` in the driver makes.
        c = here / "text.c"
        c.write_text('#include <stdio.h>\n#define printf0\n#include "driver.h"\nvoid note_number(long n) {}\nint write(int, const void *, unsigned long);\nint main(void) { static unsigned char b[6000]; text(b, 6000); return write(1, b, 6000) != 6000; }\n')
        sh("clang", "-w", "-I", HERE / "include", "-o", here / "text", c)
        plain = subprocess.run([here / "text"], capture_output=True).stdout
        packed = subprocess.run([name, "-c", "-q", "11"] if name == "brotli" else ["zstd", "-c", "-9"], input=plain, capture_output=True).stdout
        (here / "packed.h").write_text("static const unsigned char packed[] = {" + ",".join(map(str, packed)) + "};\n")
    flags = [f"-I{here}", *(f"-I{src / d}" for d in PROGRAMS[name][2]), *FLAGS.get(name, [])]
    return flags, [HERE / f"drivers/{name}.c", HERE / "include/libc.c", *(f for pattern in PROGRAMS[name][3] for f in sorted(src.glob(pattern)))]


def one(root, name, flags, files):
    """Translates a program and runs it. What went wrong, or how it went."""
    here = root / "out" / name
    here.mkdir(parents=True, exist_ok=True)
    for f in ("memory.milo", "word.milo", "c.milo"):
        shutil.copy(HERE.parent / f, root / "out" / f)
    up = "../" * name.count("/") + ".."
    flags = [f"-I{HERE / 'include'}", *flags]
    wasm = here / "it.wasm"
    r = sh(os.environ["ZIG"], "cc", "-target", "wasm32-freestanding", "-O1", "-w", "-mcpu=mvp", "-nostdlib", "-Wl,--no-entry", "-Wl,--export=run_it", "-Wl,-z,stack-size=262144", *flags, "-o", wasm, *files, HERE / "include/for_wasm.c")
    if r.returncode:
        return {"name": name, "error": "C: " + next((s for s in r.stderr.splitlines() if "error" in s), r.stderr[-300:])}
    r = sh("node", "--input-type=commonjs", "-e", "(async () => {" + RUN + "})()", wasm, timeout=30)
    if r.returncode:
        return {"name": name, "error": "it doesn't run in C: " + r.stderr.strip()[-100:]}
    expected, took = r.stdout.split()
    out = {"name": name, "result": int(expected), "wasm_ms": round(float(took), 3)}
    for mode in ("clear", "fast"):
        ll = here / f"{mode}.ll"
        r = sh(HERE.parent / "c2ll.sh", mode, ll, "run_it", *flags, *files)
        if r.returncode:
            return {**out, "error": f"{mode}: {r.stderr[-300:]}"}
        text = without_jumps_into_loops(ll.read_text(), Path(f"{ll}.reducible").read_text())
        milo, m = translate(text, up, ["run_it"])
        bad = {n[1:]: f.error for n, f in m.functions.items() if f.error is not None}
        end = max([m.top, *(at + len(b) for at, b in m.data)])
        milo += f"""started (words: List (Int * Int)) (mem: Memory) -> Memory = case words of
    | [] => mem
    | [(at, w), ..rest] => started rest (store32 mem at w)

main () := (
    (_, n) := run_it (started start_words (make {end + (1 << 16)}));
    println (word.unsigned n)
)
"""
        if "run_it (mem: Memory) -> Int" in milo:
            milo = milo.replace("(_, n) := run_it", "n := run_it")
        elif "run_it () -> Int" in milo:
            milo = re.sub(r"\(_, n\) := run_it .*", "n := run_it ();", milo)
        file = here / f"{mode}.milo"
        file.write_text(milo)
        start = time.time()
        try:
            r = sh("bash", "-c", f'ulimit -v 8000000; exec "{MILO}" run "{file}"', timeout=120)
            got = r.stdout.strip() or (r.stderr.strip().splitlines() or ["nothing"])[0][:200]
        except subprocess.TimeoutExpired:
            got = "more than 120 s"
        out[mode] = {"lines": milo.count("\n"), "functions": len(m.functions), "not": bad, "ok": got == expected, "got": got, "ms": round(1000 * (time.time() - start))}
    return out


def main():
    root = Path(sys.argv[1]).resolve()
    wanted = sys.argv[2:]
    jobs = [(n, None) for n in PROGRAMS if not wanted or n in wanted]
    jobs += [(n, f) for n, f in algorithms(root) if not wanted or "algorithms" in wanted or n in wanted]
    file = root / "results.json"
    results = {r["name"]: r for r in json.loads(file.read_text())} if file.exists() else {}
    for name, f in jobs:
        try:
            r = one(root, name, *(files_of(root, name) if f is None else algorithm(f)))
        except subprocess.TimeoutExpired:
            r = {"name": name, "error": "it takes too long in C"}
        results[name] = r
        print(name, r.get("error") or " ".join(f"{m}: {r[m]['lines']} lines, {len(r[m]['not'])} of {r[m]['functions']} not, {r[m]['got'] if not r[m]['ok'] else 'ok'}, {r[m]['ms']} ms" for m in ("clear", "fast")), flush=True)
        file.write_text(json.dumps(list(results.values()), indent=1))


if __name__ == "__main__":
    main()
