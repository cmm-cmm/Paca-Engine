#!/usr/bin/env python3
"""Median and min-max per cell, concurrency and server; ratios against Axum."""
import json, statistics, sys
from collections import defaultdict
rows = [json.loads(l) for l in open(sys.argv[1])]
g = defaultdict(list)
for r in rows:
    g[(r["cell"], r["conc"], r["server"])].append(r)
cells = []
for (c, k, s) in g:
    if (c, k) not in cells: cells.append((c, k))
def med(xs): return statistics.median(xs)
print("| Cell | C | Server | RPS median (min–max) | vs Axum | p99 ms | CPU µs/req | PSS MiB | sai status / lỗi |")
print("|---|---|---|---|---|---|---|---|---|")
for c, k in cells:
    ax = med([r["rps"] for r in g[(c, k, "axum")]])
    for s in [x for (cc, kk, x) in g if cc == c and kk == k]:
        rs = g[(c, k, s)]
        rps = [r["rps"] for r in rs]
        print(f"| {c} | {k} | {s} | {med(rps):,.0f} ({min(rps):,.0f}–{max(rps):,.0f}) | {med(rps)/ax:.2f}x | "
              f"{med([r['p99_ms'] for r in rs]):.3f} | {med([r['cpu_us_per_req'] for r in rs]):.1f} | "
              f"{med([r['pss_mib'] for r in rs]):.1f} | {sum(r['wrong_status'] for r in rs)} / {sum(r['errors'] for r in rs)} |")
