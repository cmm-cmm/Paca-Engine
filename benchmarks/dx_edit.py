#!/usr/bin/env python3
"""Save -> first correct response for a small Rust handler edit (Axum workflow).

Each edit rewrites the 404 body in src/bin/axum_baseline.rs with a new
revision marker, then: cargo build (dev or release profile), stop the old
server, start the new one, poll GET /missing until the body carries the
marker. Reports build seconds and save-to-correct-response seconds.

  dx_edit.py CRATE_DIR [--edits N] [--profile dev|release]
"""
import argparse, json, os, re, socket, statistics, subprocess, time, urllib.request, urllib.error
ap = argparse.ArgumentParser(); ap.add_argument("crate"); ap.add_argument("--edits", type=int, default=20)
ap.add_argument("--profile", default="dev"); a = ap.parse_args()
src = os.path.join(a.crate, "src/bin/axum_baseline.rs")
orig = open(src).read()
binpath = os.path.join(a.crate, "target", "debug" if a.profile == "dev" else "release", "axum_baseline")
flags = [] if a.profile == "dev" else ["--release"]
def get():
    try:
        with urllib.request.urlopen("http://127.0.0.1:8080/missing", timeout=1) as r: return r.read()
    except urllib.error.HTTPError as e: return e.read()
    except OSError: return b""
subprocess.run(["cargo", "build", "--bin", "axum_baseline", *flags], cwd=a.crate, check=True, capture_output=True)
proc = subprocess.Popen([binpath], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
builds, totals = [], []
try:
    for i in range(1, a.edits + 1):
        marker = f"rev-{a.profile}-{i}-{time.time_ns()}"
        t0 = time.monotonic()
        open(src, "w").write(re.sub(r'"Not Found[^"]*\\n"', f'"Not Found {marker}\\\\n"', orig))
        b0 = time.monotonic()
        subprocess.run(["cargo", "build", "--bin", "axum_baseline", *flags], cwd=a.crate, check=True, capture_output=True)
        builds.append(time.monotonic() - b0)
        proc.terminate(); proc.wait()
        proc = subprocess.Popen([binpath], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while marker.encode() not in get(): time.sleep(0.005)
        totals.append(time.monotonic() - t0)
finally:
    proc.terminate(); proc.wait(); open(src, "w").write(orig)
q = lambda xs, p: sorted(xs)[min(len(xs) - 1, int(round(p * (len(xs) - 1))))]
print(json.dumps(dict(profile=a.profile, edits=a.edits,
    build_s=dict(p50=round(statistics.median(builds), 2), p95=round(q(builds, .95), 2), min=round(min(builds), 2), max=round(max(builds), 2)),
    save_to_response_s=dict(p50=round(statistics.median(totals), 2), p95=round(q(totals, .95), 2), min=round(min(totals), 2), max=round(max(totals), 2)))))
