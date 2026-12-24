#!/usr/bin/env python3
"""Reference implementation using Python's standard json module."""

import json
import sys
from collections import defaultdict
from pathlib import Path

MOD = 1_000_000_007


def dump_compact(obj) -> str:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=True)


def compact_checksum(doc) -> tuple[int, int]:
    raw = dump_compact(doc).encode("ascii")
    h = 0
    for pos, b in enumerate(raw, start=1):
        h = (h + b * pos) % MOD
    return len(raw), h


def main() -> None:
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("out/data.json")
    doc = json.loads(path.read_text(encoding="ascii"))
    orders = doc["orders"]

    # Query 1: paid orders grouped by region, sorted by revenue desc.
    by_region = defaultdict(list)
    for o in orders:
        if o["status"] == "paid":
            by_region[o["region"]].append(o)
    q1 = [
        {
            "key": k,
            "count": len(items),
            "revenue": sum(x["total_cents"] for x in items),
            "max_order": max(x["total_cents"] for x in items),
        }
        for k, items in sorted(by_region.items())
    ]
    q1.sort(key=lambda r: r["revenue"], reverse=True)
    print(dump_compact(q1))

    # Query 2: top 5 priority orders from gold or platinum customers.
    vip = [
        o for o in orders
        if o["priority"] is True and o["customer"]["tier"] in ("gold", "platinum")
    ]
    vip.sort(key=lambda o: o["total_cents"], reverse=True)
    q2 = [
        {
            "id": o["id"],
            "customer": o["customer"]["name"],
            "tier": o["customer"]["tier"],
            "total_cents": o["total_cents"],
            "item_count": len(o["items"]),
        }
        for o in vip[:5]
    ]
    print(dump_compact(q2))

    # Query 3: items of paid/shipped orders grouped by category, sorted by sales_cents desc.
    by_cat = defaultdict(list)
    for o in orders:
        if o["status"] in ("paid", "shipped"):
            for it in o["items"]:
                by_cat[it["category"]].append(it)
    q3 = [
        {
            "key": k,
            "lines": len(items),
            "units": sum(it["qty"] for it in items),
            "sales_cents": sum(it["qty"] * it["unit_cents"] for it in items),
            "max_weight": max(it["weight"] for it in items),
        }
        for k, items in sorted(by_cat.items())
    ]
    q3.sort(key=lambda r: r["sales_cents"], reverse=True)
    print(dump_compact(q3))

    # Query 4: non-cancelled/non-refunded orders grouped by customer tier.
    by_tier = defaultdict(list)
    for o in orders:
        if o["status"] not in ("cancelled", "refunded"):
            by_tier[o["customer"]["tier"]].append(o)
    q4 = [
        {
            "key": k,
            "orders": len(items),
            "total_cents": sum(x["total_cents"] for x in items),
        }
        for k, items in sorted(by_tier.items())
    ]
    print(dump_compact(q4))

    length, checksum = compact_checksum(doc)
    print(f"{length} {checksum}")


if __name__ == "__main__":
    main()
