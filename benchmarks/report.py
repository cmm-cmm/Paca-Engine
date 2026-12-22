#!/usr/bin/env python3
"""Per-cell table from baseline.py JSONL: median RPS, p99, CPU µs/request and
PSS for every server, then Paca against Axum with the candidate targets of
doc 02 §5 (RPS ≥95%, p99 ≤110%, CPU/req ≤110%, PSS ≤120%, no wrong status).
Ratios are paired per round (same round, back to back), then the median.
Open-loop rows are grouped by offered load; there RPS is what was served.

  report.py RESULTS.jsonl [--a paca] [--b axum]
"""
import argparse, json, statistics
from collections import defaultdict

TARGETS = {"rps": (0.95, ">="), "p99_ms": (1.10, "<="), "cpu_us_per_req": (1.10, "<="), "pss_mib": (1.20, "<=")}


def key(r):
    return (r["cell"], r["conc"], r.get("mode", "closed"), r.get("offered_fraction"))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("results"); ap.add_argument("--a", default="paca"); ap.add_argument("--b", default="axum")
    a = ap.parse_args()
    rows = [json.loads(l) for l in open(a.results) if l.strip()]
    groups = defaultdict(lambda: defaultdict(list))
    for r in rows:
        groups[key(r)][r["server"]].append(r)
    for k in sorted(groups, key=lambda k: (k[0], k[1], k[2], k[3] or 0)):
        cell, conc, mode, frac = k
        title = f"{cell} C{conc} {mode}" + (f" at {frac:g}x of {rows[0].get('ref', 'ref')} saturation" if frac else "")
        print(f"\n### {title}\n")
        print("| Server | RPS median | p99 ms | CPU µs/req | PSS MiB | wrong status | runs |")
        print("|---|---|---|---|---|---|---|")
        for s, rs in sorted(groups[k].items(), key=lambda kv: -statistics.median(x["rps"] for x in kv[1])):
            m = lambda f: statistics.median(x[f] for x in rs)
            print(f"| {s} | {m('rps'):.0f} | {m('p99_ms'):.3f} | {m('cpu_us_per_req'):.2f} | {m('pss_mib'):.1f} | "
                  f"{sum(x['wrong_status'] for x in rs)} | {len(rs)} |")
        A, B = groups[k].get(a.a), groups[k].get(a.b)
        if not A or not B:
            continue
        byrun = {x["run"]: x for x in B}
        verdicts = []
        for f, (lim, op) in TARGETS.items():
            if mode == "open" and f == "rps":
                continue
            ratios = [x[f] / byrun[x["run"]][f] for x in A if x["run"] in byrun and byrun[x["run"]][f]]
            if not ratios:
                continue
            med = statistics.median(ratios)
            ok = med >= lim if op == ">=" else med <= lim
            verdicts.append(f"{f} {med:.2f}x ({min(ratios):.2f}–{max(ratios):.2f}) {'meets' if ok else 'misses'} {op}{lim:g}")
        wrong = sum(x["wrong_status"] for x in A)
        verdicts.append("no wrong status" if wrong == 0 else f"{wrong} wrong status")
        print(f"\n{a.a}/{a.b}: " + "; ".join(verdicts))


if __name__ == "__main__":
    main()
