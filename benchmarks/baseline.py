#!/usr/bin/env python3
"""Benchmark driver for Paca Engine: raw Hyper, Axum standalone, Axum + Caddy,
Actix Web, Node.js + Fastify and Paca (and Hamster Wheel handlers).

Pinned split: servers on CPUs 0-1, oha on CPUs 2-3 (taskset). A fresh server
per run, 1 s warm-up, then one fixed-duration oha run. Servers rotate order
every round (A B C, B C A, C A B, ...). CPU is user+system ticks of the whole
server process tree over the measured run, divided by successful requests.
PSS is summed over the tree from /proc/<pid>/smaps_rollup at the end of the
run. Every server's response is checked once (status, body bytes) before
measuring, and every measured run must return only the expected status.

Closed loop (default): oha keeps C connections busy; RPS is the maximum.
Open loop (--offered 0.5,0.8,1,1.2,1.5): first the reference server (--ref,
default axum) is measured closed loop, then every server gets the same
offered load, each fraction of that RPS, through oha -q with latency
correction (no coordinated omission). This is the "p99 at the same offered
load" comparison in doc 02 and the overload ladder.

  baseline.py --hyper BIN --axum BIN [--paca BIN] [--actix BIN]
              [--fastify SERVER_JS] [--axum-caddy WRAPPER] [--caddy BIN]
              [--hamster BIN --hamster-root DIR]
              [--runs N] [--seconds S] [--conc 1,32] [--cells a,b]
              [--offered FRACTIONS --ref NAME] [--oha PATH] [--out FILE]

Cells: hello22, not_found, json, echo4k, hello22_close (keep-alive off).

Build the comparison servers with `cargo build --release` in benchmarks/servers.
"""
import argparse, json, os, signal, socket, subprocess, sys, tempfile, time, urllib.request

TICK = os.sysconf("SC_CLK_TCK")
PORT = 8080
SERVER_CPUS, CLIENT_CPUS = "0,1", "2,3"


def children(pid):
    out = [pid]
    try:
        for t in os.listdir(f"/proc/{pid}/task"):
            with open(f"/proc/{pid}/task/{t}/children") as f:
                for c in f.read().split():
                    out += children(int(c))
    except FileNotFoundError:
        pass
    return out


def ticks(pid):
    total = 0
    for p in children(pid):
        try:
            with open(f"/proc/{p}/stat") as f:
                fields = f.read().rsplit(")", 1)[1].split()
            total += int(fields[11]) + int(fields[12])
        except FileNotFoundError:
            pass
    return total


def pss_kib(pid):
    total = 0
    for p in children(pid):
        try:
            with open(f"/proc/{p}/smaps_rollup") as f:
                for line in f:
                    if line.startswith("Pss:"):
                        total += int(line.split()[1])
        except FileNotFoundError:
            pass
    return total


def wait_port(seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        try:
            socket.create_connection(("127.0.0.1", PORT), 0.2).close()
            return
        except OSError:
            time.sleep(0.05)
    raise SystemExit("server did not open port")


def port_free():
    for _ in range(100):
        try:
            s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.bind(("127.0.0.1", PORT)); s.close(); return
        except OSError:
            time.sleep(0.1)
    raise SystemExit("port 8080 busy")


def check(path, method, body, status, expect_body):
    req = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", data=body, method=method)
    if body is not None:
        req.add_header("Content-Type", "application/octet-stream")
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            code, data, headers = r.status, r.read(), dict(r.headers)
    except urllib.error.HTTPError as e:
        code, data, headers = e.code, e.read(), dict(e.headers)
    if code != status:
        raise SystemExit(f"{path}: status {code}, want {status}")
    if expect_body is not None and data != expect_body:
        raise SystemExit(f"{path}: body {data[:60]!r} differs")
    return len(data), headers


def oha(args, path, method, body_file, conc, seconds, extra=(), qps=None):
    cmd = ["taskset", "-c", CLIENT_CPUS, args.oha, "--no-tui", "--output-format", "json",
           "-z", f"{seconds}s", "-c", str(conc), "-m", method, *extra]
    if qps:
        cmd += ["-q", str(qps), "--latency-correction"]
    if body_file:
        cmd += ["-D", body_file, "-H", "Content-Type: application/octet-stream"]
    cmd.append(f"http://127.0.0.1:{PORT}{path}")
    return json.loads(subprocess.run(cmd, check=True, capture_output=True, text=True).stdout)


def measure(a, argv, cell, conc, qps=None):
    """One fresh server, checked, warmed, measured. Returns (oha result, cpu ticks, pss KiB, body len, headers)."""
    name, path, method, body, status, expect, extra, body_file = cell
    port_free()
    proc = subprocess.Popen(["taskset", "-c", SERVER_CPUS, *argv],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        wait_port()
        blen, hdrs = check(path, method, body, status, expect)
        oha(a, path, method, body_file, conc, 1, extra)
        t0 = ticks(proc.pid)
        res = oha(a, path, method, body_file, conc, a.seconds, extra, qps)
        t1 = ticks(proc.pid); pss = pss_kib(proc.pid)
    finally:
        proc.send_signal(signal.SIGTERM)
        try: proc.wait(10)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
    return res, t1 - t0, pss, blen, hdrs


def row_of(cell, conc, run, sname, res, dticks, pss, blen, hdrs, **more):
    status = cell[4]
    codes = res.get("statusCodeDistribution", {})
    ok = int(codes.get(str(status), 0))
    bad = sum(int(v) for k, v in codes.items() if k != str(status))
    errs = sum(res.get("errorDistribution", {}).values())
    s = res["summary"]; lat = res["latencyPercentiles"]
    p999 = lat.get("p99.9")
    return dict(cell=cell[0], conc=conc, run=run, server=sname,
                rps=round(ok / s["total"], 1), ok=ok, wrong_status=bad, errors=errs,
                p50_ms=round(lat["p50"] * 1000, 3), p99_ms=round(lat["p99"] * 1000, 3),
                p999_ms=round(p999 * 1000, 3) if p999 is not None else None,
                cpu_us_per_req=round(dticks / TICK * 1e6 / max(ok, 1), 2),
                pss_mib=round(pss / 1024, 1), body_bytes=blen,
                header_names=sorted(k.lower() for k in hdrs),
                pin=f"server {SERVER_CPUS}, oha {CLIENT_CPUS}", **more)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--hyper", required=True); ap.add_argument("--axum", required=True)
    ap.add_argument("--paca"); ap.add_argument("--actix"); ap.add_argument("--fastify")
    ap.add_argument("--axum-caddy"); ap.add_argument("--caddy", default="caddy")
    ap.add_argument("--node", default="node")
    ap.add_argument("--hamster"); ap.add_argument("--hamster-root")
    ap.add_argument("--runs", type=int, default=5); ap.add_argument("--seconds", type=int, default=5)
    ap.add_argument("--conc", default="1,32")
    ap.add_argument("--offered", help="open loop: fractions of the reference server's RPS")
    ap.add_argument("--ref", default="axum")
    ap.add_argument("--oha", default="oha"); ap.add_argument("--out", default="-")
    ap.add_argument("--cells", default="hello22,not_found,json,echo4k")
    a = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="paca-baseline-")
    head = f'[server]\nlisten = "127.0.0.1:{PORT}"\n[[hosts]]\nname = "localhost"\naliases = ["127.0.0.1"]\n[[hosts.locations]]\npath = "/"\n'
    conf_static = os.path.join(tmp, "static.toml"); open(conf_static, "w").write(head + f'handler = "static"\nroot = "{a.hamster_root}/public"\n')  # used only with --hamster
    conf_nf = os.path.join(tmp, "not_found.toml"); open(conf_nf, "w").write(head + 'handler = "not_found"\n')
    echo_body = bytes((i * 31 + 7) % 251 for i in range(4096))
    echo_file = os.path.join(tmp, "echo4k.bin"); open(echo_file, "wb").write(echo_body)
    hello = b"Hello from a baseline\n"

    servers = {"hyper": [a.hyper], "axum": [a.axum]}
    if a.paca: servers["paca"] = [a.paca]
    if a.actix: servers["actix"] = [a.actix]
    if a.fastify: servers["fastify"] = [a.node, a.fastify]
    if a.axum_caddy: servers["axum_caddy"] = [a.axum_caddy, a.axum, a.caddy]
    native = list(servers)
    hamster = {}
    if a.hamster:
        index = open(f"{a.hamster_root}/public/index.html", "rb").read()
        assert len(hello) == len(index) == 22
        servers["hamster_static"] = [a.hamster, "--config", conf_static]
        servers["hamster_not_found"] = [a.hamster, "--config", conf_nf]
        hamster = {"hello22": "hamster_static", "not_found": "hamster_not_found"}

    # name, path, method, body, status, expected body, extra oha args, body file
    all_cells = {
        "hello22": ("hello22", "/", "GET", None, 200, hello, (), None),
        "hello22_close": ("hello22_close", "/", "GET", None, 200, hello, ("--disable-keepalive",), None),
        "not_found": ("not_found", "/missing", "GET", None, 404, None, (), None),
        "json": ("json", "/json", "GET", None, 200, None, (), None),
        "echo4k": ("echo4k", "/echo", "POST", echo_body, 200, echo_body, (), echo_file),
    }
    cells = [all_cells[c] for c in a.cells.split(",")]
    concs = [int(c) for c in a.conc.split(",")]
    fractions = [float(f) for f in a.offered.split(",")] if a.offered else None
    if fractions and a.ref not in servers:
        raise SystemExit(f"--ref {a.ref} is not one of the servers")

    out = sys.stdout if a.out == "-" else open(a.out, "a")
    def emit(row):
        print(json.dumps(row), file=out, flush=True)
        extra = f" offered {row['offered_rps']}" if "offered_rps" in row else ""
        print(f"{row['cell']} C{row['conc']} r{row['run']} {row['server']}{extra}: {row['rps']} rps "
              f"p99 {row['p99_ms']} ms errors {row['errors']} cpu {row['cpu_us_per_req']} us pss {row['pss_mib']}",
              file=sys.stderr, flush=True)

    for cell in cells:
        srvs = native + ([hamster[cell[0]]] if cell[0] in hamster else [])
        for conc in concs:
            if not fractions:
                for r in range(a.runs):
                    order = srvs[r % len(srvs):] + srvs[:r % len(srvs)]
                    for sname in order:
                        emit(row_of(cell, conc, r + 1, sname, *measure(a, servers[sname], cell, conc), mode="closed"))
                continue
            res, *_ = measure(a, servers[a.ref], cell, conc)
            sat = res.get("statusCodeDistribution", {}).get(str(cell[4]), 0) / res["summary"]["total"]
            for frac in fractions:
                qps = max(1, int(sat * frac))
                for r in range(a.runs):
                    order = srvs[r % len(srvs):] + srvs[:r % len(srvs)]
                    for sname in order:
                        emit(row_of(cell, conc, r + 1, sname, *measure(a, servers[sname], cell, conc, qps),
                                    mode="open", offered_rps=qps, offered_fraction=frac,
                                    ref=a.ref, ref_saturation_rps=round(sat, 1)))

if __name__ == "__main__":
    main()
