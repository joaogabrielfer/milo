"""What each clear way of writing costs against the fast one, one at a time: `python3 programs/costs/run.py`.

Both do the same work and print the same. Times are per step, without the start of the program.
"""
import json, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import bench

N = 2_000_000
LIST = 'list := import "../std/list.milo"\n'
NUMBERS = "numbers (n: Int) (acc: List Int) -> List Int = if n == 0 then acc else numbers (n - 1) [n % 100, ..acc]\n"
CASES = {
    "A record as the state of a loop": (
        """State :: { a: Int; b: Int; c: Int }
step (s: State) (n: Int) -> State = { ..s; a = s.a + n; b = s.b + 1 }
go (n: Int) (s: State) -> State = if n == 0 then s else go (n - 1) (step s n)
main () := (s := go N { a = 0; b = 0; c = 7 }; println "$(s.a + s.b + s.c)")""",
        """go (n: Int) (a: Int) (b: Int) (c: Int) -> Int = if n == 0 then a + b + c else go (n - 1) (a + n) (b + 1) c
main () := println "$(go N 0 0 7)\"""",
    ),
    "A pair as a result": (
        """divide (a: Int) (b: Int) -> (Int * Int) = if b == 0 then (0, 0) else if a > 5 then (a / b, a % b) else (0, a)
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else ((q, r) := divide n 7; go (n - 1) (acc + q - r))
main () := println "$(go N 0)\"""",
        """go (n: Int) (acc: Int) -> Int = if n == 0 then acc else (
    q := if n > 5 then n / 7 else 0; r := if n > 5 then n % 7 else n; go (n - 1) (acc + q - r))
main () := println "$(go N 0)\"""",
    ),
    "`Fallible` and `?` in a loop": (
        """check (n: Int) -> Fallible Int Atom = if n < 0 then Err $negative else if n % 2 == 0 then n + 1 else n - 1
go (n: Int) (acc: Int) -> Fallible Int Atom = if n == 0 then acc else (x := check n ?; go (n - 1) (acc + x))
main () := println "$(go N 0 !!)\"""",
        """check (n: Int) -> Int = if n < 0 then -1 else if n % 2 == 0 then n + 1 else n - 1
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else (x := check n; if x == -1 then -1 else go (n - 1) (acc + x))
main () := println "$(go N 0)\"""",
    ),
    "`Option` as a result": (
        """check (n: Int) -> Option Int = if n < 0 then None else if n % 2 == 0 then Some (n + 1) else Some (n - 1)
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else (case check n of
    | Some x => go (n - 1) (acc + x)
    | None => acc)
main () := println "$(go N 0)\"""",
        """check (n: Int) -> Int = if n < 0 then -1 else if n % 2 == 0 then n + 1 else n - 1
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else (x := check n; if x == -1 then acc else go (n - 1) (acc + x))
main () := println "$(go N 0)\"""",
    ),
    "`list.fold` with a lambda": (
        LIST + NUMBERS + 'main () := println "$(numbers N [] |> list.fold 0 (\\acc x => acc + x * 2))"',
        NUMBERS + """sum (xs: List Int) (acc: Int) -> Int = case xs of
    | [] => acc
    | [x, ..rest] => sum rest (acc + x * 2)
main () := println "$(sum (numbers N []) 0)\"""",
    ),
    "`map`, `filter` and `fold` in a row": (
        LIST + NUMBERS + 'main () := println "$(numbers N [] |> list.map (\\x => x * 3) |> list.filter (\\x => x % 2 == 0) |> list.fold 0 (\\acc x => acc + x))"',
        NUMBERS + """sum (xs: List Int) (acc: Int) -> Int = case xs of
    | [] => acc
    | [x, ..rest] => (y := x * 3; sum rest (if y % 2 == 0 then acc + y else acc))
main () := println "$(sum (numbers N []) 0)\"""",
    ),
    "A local function that reads what is around it": (
        """run (limit: Int) (step: Int) (scale: Int) -> Int = (
    go (i: Int) (acc: Int) -> Int = if i >= limit then acc else go (i + step) (acc + i % scale);
    go 0 0
)
main () := println "$(run N 1 7)\"""",
        """go (i: Int) (acc: Int) (limit: Int) (step: Int) (scale: Int) -> Int = if i >= limit then acc else go (i + step) (acc + i % scale) limit step scale
main () := println "$(go 0 0 N 1 7)\"""",
    ),
    "A table of 256 in `std/array`": (
        """array := import "../std/array.milo"
table: array.Array Int = (go (i: Int) (a: array.Array Int) -> array.Array Int = if i == 256 then a else go (i + 1) (array.set a i (i * 7 % 251)); go 0 (array.make 256 0))
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else go (n - 1) (acc + array.get table (n % 256))
main () := println "$(go N 0)\"""",
        "table (i: Int) -> Int = case i of\n" + "".join(f"    | {i} => {i * 7 % 251}\n" for i in range(256)) + """    | _ => 0
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else go (n - 1) (acc + table (n % 256))
main () := println "$(go N 0)\"""",
    ),
    "Constructors for a closed set": (
        """Kind ::= Pawn | Knight | Bishop | Rook
of_number (n: Int) -> Kind = case n % 4 of
    | 0 => Pawn
    | 1 => Knight
    | 2 => Bishop
    | _ => Rook
worth: Kind -> Int
worth Pawn = 1
worth Knight = 3
worth Bishop = 3
worth Rook = 5
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else go (n - 1) (acc + worth (of_number n))
main () := println "$(go N 0)\"""",
        """worth (k: Int) -> Int = case k of
    | 0 => 1
    | 1 => 3
    | 2 => 3
    | _ => 5
go (n: Int) (acc: Int) -> Int = if n == 0 then acc else go (n - 1) (acc + worth (n % 4))
main () := println "$(go N 0)\"""",
    ),
}

out = HERE / "out"
out.mkdir(exist_ok=True)
(out / "nothing.milo").write_text("main () := ()\n")
start = bench.run([str(bench.MILO), "run", "nothing.milo"], out, 9)[0]
rows = []
for name, sources in CASES.items():
    ms = []
    for kind, text in zip(("clear", "fast"), sources):
        text = text.replace("../std", "../../std").replace("N ", f"{N} ").replace("N)", f"{N})")
        (out / f"{kind}.milo").write_text(text + "\n")
        t, printed, error = bench.run([str(bench.MILO), "run", f"{kind}.milo"], out, 9)
        assert error is None and printed.strip(), (name, kind, error)
        ms.append((t, printed))
    assert ms[0][1] == ms[1][1], (name, ms)
    clear, fast = ((t - start) * 1e6 / N for t, _ in ms)
    rows.append({"idiom": name, "clear_ns": round(clear, 1), "fast_ns": round(fast, 1), "extra_ns": round(clear - fast, 1), "times": round(clear / fast, 1)})
rows.sort(key=lambda r: -r["extra_ns"])
for r in rows:
    print(f"{r['idiom']:48} {r['clear_ns']:7.1f} {r['fast_ns']:7.1f} ns  {r['times']}x")
(HERE.parent / "report" / "costs.json").write_text(json.dumps(rows, indent=1))
