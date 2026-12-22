#!/usr/bin/env python3
"""Instruction-count regression gate. Runs cg_per_request.sh (callgrind) for
Paca and Axum on the same cells, on the same machine, and compares the ratio
Paca/Axum instructions per request with benchmarks/instr_baseline.json.
Instruction counts barely move with VM noise, and a ratio against Axum
cancels most CPU and libc differences between machines, so this can run on a
shared CI runner where an RPS gate could not.

  instr_gate.py --paca BIN --axum BIN [--baseline FILE] [--tolerance 0.05]
                [--write]            # record the current ratios as the baseline
Exit status 1 when a ratio grows by more than the tolerance.
"""
import argparse, json, os, re, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
CELLS = [("hello22", "/", "GET"), ("not_found", "/missing", "GET"),
         ("json", "/json", "GET"), ("echo4k", "/echo", "POST")]


def ir(binary, name, path, method, body):
    args = ["bash", os.path.join(HERE, "cg_per_request.sh"), binary, name, path, method]
    if method == "POST":
        args.append(body)
    out = subprocess.run(args, check=True, capture_output=True, text=True).stdout
    return int(re.search(r"ir_per_req=(\d+)", out).group(1))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--paca", required=True); ap.add_argument("--axum", required=True)
    ap.add_argument("--baseline", default=os.path.join(HERE, "instr_baseline.json"))
    ap.add_argument("--tolerance", type=float, default=0.05)
    ap.add_argument("--write", action="store_true")
    a = ap.parse_args()
    body = os.path.join(tempfile.mkdtemp(prefix="paca-instr-"), "echo4k.bin")
    open(body, "wb").write(bytes((i * 31 + 7) % 251 for i in range(4096)))
    base = {} if a.write or not os.path.exists(a.baseline) else json.load(open(a.baseline))["ratios"]
    ratios, failed = {}, False
    print("| Cell | Axum instr/req | Paca instr/req | Paca/Axum | baseline | result |")
    print("|---|---|---|---|---|---|")
    for cell, path, method in CELLS:
        ax = ir(a.axum, f"axum_{cell}", path, method, body)
        pa = ir(a.paca, f"paca_{cell}", path, method, body)
        r = pa / ax
        ratios[cell] = round(r, 4)
        b = base.get(cell)
        if b is None:
            verdict = "recorded"
        elif r > b * (1 + a.tolerance):
            verdict = f"REGRESSION (> +{a.tolerance:.0%})"; failed = True
        else:
            verdict = "ok"
        print(f"| {cell} | {ax} | {pa} | {r:.3f} | {b if b is not None else '—'} | {verdict} |", flush=True)
    if a.write:
        json.dump({"note": "Paca/Axum instructions per request under callgrind, C32, 20000 requests; "
                           "written by instr_gate.py --write", "ratios": ratios},
                  open(a.baseline, "w"), indent=2)
        print(f"\nwrote {a.baseline}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
