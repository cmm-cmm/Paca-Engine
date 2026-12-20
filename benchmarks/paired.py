#!/usr/bin/env python3
"""Paired ratios: within each round, server A / server B, then median and
range over rounds. Pairs run back to back, so slow drift of a shared VM
cancels out better than in a ratio of medians.

  paired.py RESULTS.jsonl [A] [B]     (default A=paca, B=axum)
"""
import json, statistics, sys
from collections import defaultdict
rows = [json.loads(l) for l in open(sys.argv[1])]
a = sys.argv[2] if len(sys.argv) > 2 else "paca"
b = sys.argv[3] if len(sys.argv) > 3 else "axum"
by = defaultdict(dict)
for r in rows:
    by[(r["cell"], r["conc"], r["run"])][r["server"]] = r
cells = defaultdict(lambda: {"rps": [], "cpu": []})
for (cell, conc, run), s in by.items():
    if a in s and b in s:
        cells[(cell, conc)]["rps"].append(s[a]["rps"] / s[b]["rps"])
        cells[(cell, conc)]["cpu"].append(s[a]["cpu_us_per_req"] / s[b]["cpu_us_per_req"])
print(f"| Cell | C | {a}/{b} RPS median (min–max) | CPU/req {a}/{b} median | pairs |")
print("|---|---|---|---|---|")
for (cell, conc), v in cells.items():
    r = v["rps"]
    print(f"| {cell} | {conc} | {statistics.median(r):.2f}x ({min(r):.2f}–{max(r):.2f}) | {statistics.median(v['cpu']):.2f}x | {len(r)} |")
