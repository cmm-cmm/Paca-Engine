#!/usr/bin/env python3
"""Baseline for Paca Engine: raw Hyper vs Axum standalone vs Paca (and Hamster Wheel).

Pinned split: servers on CPUs 0-1, oha on CPUs 2-3 (taskset). A fresh server
per run, 1 s warm-up, then one fixed-duration oha run. Servers rotate order
every round (A B C, B C A, C A B, ...). CPU is user+system ticks of the whole
server process tree over the measured run, divided by successful requests.
PSS is summed over the tree from /proc/<pid>/smaps_rollup at the end of the
run. Every server's response is checked once (status, body bytes) before
measuring, and every measured run must return only the expected status.

  baseline.py --hyper BIN --axum BIN [--paca BIN] [--hamster BIN --hamster-root DIR]
              [--runs N] [--seconds S] [--oha PATH] [--out FILE] [--cells a,b]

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


def oha(args, path, method, body_file, conc, seconds):
    cmd = ["taskset", "-c", CLIENT_CPUS, args.oha, "--no-tui", "--output-format", "json",
           "-z", f"{seconds}s", "-c", str(conc), "-m", method]
    if body_file:
        cmd += ["-D", body_file, "-H", "Content-Type: application/octet-stream"]
    cmd.append(f"http://127.0.0.1:{PORT}{path}")
    return json.loads(subprocess.run(cmd, check=True, capture_output=True, text=True).stdout)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--hyper", required=True); ap.add_argument("--axum", required=True)
    ap.add_argument("--paca"); ap.add_argument("--hamster"); ap.add_argument("--hamster-root")
    ap.add_argument("--runs", type=int, default=5); ap.add_argument("--seconds", type=int, default=5)
    ap.add_argument("--oha", default="oha"); ap.add_argument("--out", default="-")
    ap.add_argument("--cells", default="all")
    a = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="paca-baseline-")
    head = f'[server]\nlisten = "127.0.0.1:{PORT}"\n[[hosts]]\nname = "localhost"\naliases = ["127.0.0.1"]\n[[hosts.locations]]\npath = "/"\n'
    conf_static = os.path.join(tmp, "static.toml"); open(conf_static, "w").write(head + f'handler = "static"\nroot = "{a.hamster_root}/public"\n')  # used only with --hamster
    conf_nf = os.path.join(tmp, "not_found.toml"); open(conf_nf, "w").write(head + 'handler = "not_found"\n')
    echo_body = bytes((i * 31 + 7) % 251 for i in range(4096))
    echo_file = os.path.join(tmp, "echo4k.bin"); open(echo_file, "wb").write(echo_body)
    hello = b"Hello from a baseline\n"
    servers = {"hyper": [a.hyper], "axum": [a.axum]}
    extra = {"hello22": [], "not_found": [], "json": [], "echo4k": []}
    if a.paca:
        servers["paca"] = [a.paca]
        extra = {"hello22": [("paca", hello)], "not_found": [("paca", None)],
                 "json": [("paca", None)], "echo4k": [("paca", echo_body)]}
    if a.hamster:
        index = open(f"{a.hamster_root}/public/index.html", "rb").read()
        assert len(hello) == len(index) == 22
        servers["hamster_static"] = [a.hamster, "--config", conf_static]
        servers["hamster_not_found"] = [a.hamster, "--config", conf_nf]
        extra["hello22"].append(("hamster_static", index))
        extra["not_found"].append(("hamster_not_found", None))
    # cell, path, method, body, status, expected body, concurrency list, servers
    cells = [
        ("hello22", "/", "GET", None, 200, None, (1, 32), [("hyper", hello), ("axum", hello)] + extra["hello22"]),
        ("not_found", "/missing", "GET", None, 404, None, (1, 32), [("hyper", None), ("axum", None)] + extra["not_found"]),
        ("json", "/json", "GET", None, 200, None, (1, 32), [("hyper", None), ("axum", None)] + extra["json"]),
        ("echo4k", "/echo", "POST", echo_body, 200, echo_body, (1, 32), [("hyper", echo_body), ("axum", echo_body)] + extra["echo4k"]),
    ]
    if a.cells != "all":
        keep = set(a.cells.split(",")); cells = [c for c in cells if c[0] in keep]
    out = sys.stdout if a.out == "-" else open(a.out, "a")
    for name, path, method, body, status, _, concs, srvs in cells:
        for conc in concs:
            for r in range(a.runs):
                order = srvs[r % len(srvs):] + srvs[:r % len(srvs)]
                for sname, expect in order:
                    port_free()
                    proc = subprocess.Popen(["taskset", "-c", SERVER_CPUS, *servers[sname]],
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    try:
                        wait_port()
                        blen, hdrs = check(path, method, body, status, expect)
                        oha(a, path, method, echo_file if body else None, conc, 1)
                        t0 = ticks(proc.pid)
                        res = oha(a, path, method, echo_file if body else None, conc, a.seconds)
                        t1 = ticks(proc.pid); pss = pss_kib(proc.pid)
                    finally:
                        proc.send_signal(signal.SIGTERM)
                        try: proc.wait(10)
                        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
                    codes = res.get("statusCodeDistribution", {})
                    ok = int(codes.get(str(status), 0))
                    bad = sum(int(v) for k, v in codes.items() if k != str(status))
                    errs = sum(res.get("errorDistribution", {}).values())
                    s = res["summary"]; lat = res["latencyPercentiles"]
                    row = dict(cell=name, conc=conc, run=r + 1, server=sname,
                               rps=round(ok / s["total"], 1), ok=ok, wrong_status=bad, errors=errs,
                               p50_ms=round(lat["p50"] * 1000, 3), p99_ms=round(lat["p99"] * 1000, 3),
                               cpu_us_per_req=round((t1 - t0) / TICK * 1e6 / max(ok, 1), 2),
                               pss_mib=round(pss / 1024, 1), body_bytes=blen,
                               header_names=sorted(k.lower() for k in hdrs),
                               pin=f"server {SERVER_CPUS}, oha {CLIENT_CPUS}")
                    print(json.dumps(row), file=out, flush=True)
                    print(f"{name} C{conc} r{r+1} {sname}: {row['rps']} rps p99 {row['p99_ms']} ms cpu {row['cpu_us_per_req']} us pss {row['pss_mib']}", file=sys.stderr, flush=True)

if __name__ == "__main__":
    main()
