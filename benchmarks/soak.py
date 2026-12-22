#!/usr/bin/env python3
"""Soak run for Paca Engine (doc 05 §5), Linux and Windows.

  soak.py --server PACA_SOAK_BIN --minutes 60 [--oha oha] [--out soak.jsonl]
          [--scale 1.0]

Starts benchmarks/servers' paca_soak and keeps a mixed workload on it for the
given time, in one-minute segments:
  open-loop oha streams at fixed rates (JSON, 4 KiB echo, 32 KiB and 1 MiB
  static files, a 1 MiB streamed body, a 50 ms handler, 404s and a handler
  that panics), plus Python clients for SSE (10 events), WebSocket echo,
  slow-header clients that never finish their request, and downloads the
  client abandons after 64 KiB.
Every 10 s it samples the server's memory (RSS / working set), open file
descriptors (handles on Windows) and threads. When the load stops it waits
for idle connections to time out, samples again, and asks the server to
stop (SIGTERM / Ctrl+Break).

Fails (exit 1) on: a status a route should never give, SSE or WebSocket
failures above 0.5%, memory in the last quarter more than 10% + 8 MiB above
the early steady state (after warm-up), descriptors or threads not back near
the starting level after the idle wait, or a server that does not stop
cleanly. p99 per segment is reported, not gated (shared runners are noisy).
"""
import argparse, base64, json, os, signal, socket, statistics, subprocess, sys, tempfile, threading, time

PORT = 8080
WINDOWS = os.name == "nt"
# path, method, qps, connections, statuses that route may answer
STREAMS = [
    ("/json", "GET", 2000, 16, {200}),
    ("/echo", "POST", 1000, 16, {200}),
    ("/static/32k.bin", "GET", 500, 8, {200}),
    ("/static/1m.bin", "GET", 20, 4, {200}),
    ("/stream", "GET", 20, 4, {200}),
    ("/slow", "GET", 200, 32, {200}),
    ("/missing", "GET", 100, 4, {404}),
    ("/panic", "GET", 30, 2, {500}),
]


def pin(cmd, cpus):
    if not WINDOWS and os.cpu_count() and os.cpu_count() >= 4:
        return ["taskset", "-c", cpus, *cmd]
    return cmd


def sample(pid):
    if WINDOWS:
        ps = ("$p=Get-Process -Id %d; Write-Output \"$($p.WorkingSet64) $($p.HandleCount) $($p.Threads.Count)\"" % pid)
        out = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True).stdout.split()
        return {"rss_mib": round(int(out[0]) / 2**20, 1), "fds": int(out[1]), "threads": int(out[2])}
    status = open(f"/proc/{pid}/status").read()
    field = lambda name: int(next(l for l in status.splitlines() if l.startswith(name)).split()[1])
    return {"rss_mib": round(field("VmRSS:") / 1024, 1), "fds": len(os.listdir(f"/proc/{pid}/fd")),
            "threads": field("Threads:")}


def wait_port(seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        try:
            socket.create_connection(("127.0.0.1", PORT), 0.2).close()
            return
        except OSError:
            time.sleep(0.05)
    raise SystemExit("soak server did not open its port")


class Counter:
    def __init__(self):
        self.lock = threading.Lock(); self.ok = 0; self.failed = 0; self.last_error = None

    def add(self, ok, error=None):
        with self.lock:
            if ok: self.ok += 1
            else: self.failed += 1; self.last_error = error


def sse_client(stop, c):
    while not stop.is_set():
        try:
            s = socket.create_connection(("127.0.0.1", PORT), 5); s.settimeout(5)
            s.sendall(b"GET /sse HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            data = b""
            while b"data: e9\n" not in data:
                chunk = s.recv(4096)
                if not chunk: break
                data += chunk
            s.close()
            c.add(b"data: e9\n" in data and data.startswith(b"HTTP/1.1 200"), data[:80])
        except OSError as e:
            c.add(False, repr(e))
        time.sleep(0.05)


def ws_frame(opcode, payload):
    mask = os.urandom(4)
    head = bytes([0x80 | opcode, 0x80 | len(payload)]) + mask
    return head + bytes(b ^ mask[i % 4] for i, b in enumerate(payload))


def recv_exact(s, n):
    buf = b""
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk: raise OSError("closed")
        buf += chunk
    return buf


def ws_client(stop, c):
    while not stop.is_set():
        try:
            s = socket.create_connection(("127.0.0.1", PORT), 5); s.settimeout(5)
            key = base64.b64encode(os.urandom(16)).decode()
            s.sendall((f"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                       f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
            head = b""
            while b"\r\n\r\n" not in head:
                chunk = s.recv(1024)
                if not chunk: raise OSError("closed during handshake")
                head += chunk
            if not head.startswith(b"HTTP/1.1 101"): raise OSError(head[:60])
            ok = True
            for i in range(10):
                msg = f"m{i}".encode()
                s.sendall(ws_frame(0x1, msg))
                b0, b1 = recv_exact(s, 2)
                body = recv_exact(s, b1 & 0x7F)
                ok = ok and b0 & 0x0F == 0x1 and body == msg
            s.sendall(ws_frame(0x8, b""))
            s.close()
            c.add(ok, "echo mismatch")
        except OSError as e:
            c.add(False, repr(e))
        time.sleep(0.05)


def slow_headers(stop, c):
    """Five clients every 5 s that never finish their request head."""
    held = []
    while not stop.is_set():
        for _ in range(5):
            try:
                s = socket.create_connection(("127.0.0.1", PORT), 5)
                s.sendall(b"GET /json HTTP/1.1\r\nHost: localhost\r\n")
                held.append((time.time(), s)); c.add(True)
            except OSError as e:
                c.add(False, repr(e))
        now = time.time()
        for t, s in [h for h in held if now - h[0] > 40]:
            s.close()
        held = [h for h in held if now - h[0] <= 40]
        stop.wait(5)
    for _, s in held:
        s.close()


def abandoned_downloads(stop, c):
    while not stop.is_set():
        try:
            s = socket.create_connection(("127.0.0.1", PORT), 5); s.settimeout(5)
            s.sendall(b"GET /static/1m.bin HTTP/1.1\r\nHost: localhost\r\n\r\n")
            got = 0
            while got < 64 * 1024:
                chunk = s.recv(16384)
                if not chunk: break
                got += len(chunk)
            s.close(); c.add(got >= 64 * 1024, f"got {got}")
        except OSError as e:
            c.add(False, repr(e))
        stop.wait(1)


def oha_segment(a, path, method, qps, conc, body_file, seconds):
    cmd = [a.oha, "--no-tui", "--output-format", "json", "-z", f"{seconds}s", "-c", str(conc),
           "-q", str(max(1, int(qps * a.scale))), "--latency-correction", "-m", method]
    if body_file:
        cmd += ["-D", body_file, "-H", "Content-Type: application/octet-stream"]
    cmd.append(f"http://127.0.0.1:{PORT}{path}")
    out = subprocess.run(pin(cmd, "2,3"), capture_output=True, text=True)
    return json.loads(out.stdout) if out.returncode == 0 else {"error": out.stderr[-300:]}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--server", required=True); ap.add_argument("--minutes", type=float, default=60)
    ap.add_argument("--oha", default="oha"); ap.add_argument("--out", default="soak.jsonl")
    ap.add_argument("--scale", type=float, default=1.0, help="multiply every stream's rate")
    ap.add_argument("--idle-wait", type=int, default=45)
    ap.add_argument("--summary", help="also write a Markdown summary here")
    a = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="paca-soak-")
    public = os.path.join(tmp, "public"); os.makedirs(public)
    open(os.path.join(public, "32k.bin"), "wb").write(os.urandom(32 * 1024))
    open(os.path.join(public, "1m.bin"), "wb").write(os.urandom(1 << 20))
    echo = os.path.join(tmp, "echo4k.bin"); open(echo, "wb").write(os.urandom(4096))
    out = open(a.out, "w")
    def emit(kind, **row):
        row = {"kind": kind, "t": round(time.time() - t_start, 1), **row}
        out.write(json.dumps(row) + "\n"); out.flush()
        return row

    env = dict(os.environ, BASELINE_ADDR=f"127.0.0.1:{PORT}", SOAK_PUBLIC=public)
    kw = {"env": env, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
    if WINDOWS:
        kw["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
    t_start = time.time()
    server = subprocess.Popen(pin([a.server], "0,1"), **kw)
    failures = []
    try:
        wait_port()
        time.sleep(1)
        start_sample = emit("sample", phase="start", **sample(server.pid))

        stop = threading.Event()
        counters = {name: Counter() for name in ("sse", "ws", "slow_headers", "abandoned")}
        threads = [threading.Thread(target=f, args=(stop, counters[n]), daemon=True)
                   for n, f in (("sse", sse_client), ("ws", ws_client), ("slow_headers", slow_headers),
                                ("abandoned", abandoned_downloads))]
        for t in threads: t.start()
        sampling = threading.Event()
        samples = []
        def sampler():
            while not sampling.wait(10):
                try: samples.append(emit("sample", phase="load", **sample(server.pid)))
                except Exception as e: failures.append(f"sampling failed: {e!r}")
        threading.Thread(target=sampler, daemon=True).start()

        segments = max(1, int(round(a.minutes)))
        seg_seconds = 60 if a.minutes >= 1 else max(10, int(a.minutes * 60))
        for seg in range(segments):
            results = {}
            def run(stream):
                path, method, qps, conc, _ = stream
                results[path] = oha_segment(a, path, method, qps, conc, echo if method == "POST" else None, seg_seconds)
            workers = [threading.Thread(target=run, args=(st,)) for st in STREAMS]
            for w in workers: w.start()
            for w in workers: w.join()
            for path, method, qps, conc, allowed in STREAMS:
                r = results[path]
                if "error" in r:
                    failures.append(f"segment {seg + 1} {path}: oha failed {r['error']}"); continue
                codes = {int(k): int(v) for k, v in r.get("statusCodeDistribution", {}).items()}
                wrong = {k: v for k, v in codes.items() if k not in allowed}
                errors = {k: v for k, v in r.get("errorDistribution", {}).items()
                          if "aborted due to deadline" not in k}
                served = sum(codes.values())
                emit("segment", segment=seg + 1, path=path, offered_qps=int(qps * a.scale),
                     rps=round(served / r["summary"]["total"], 1),
                     p99_ms=round((r["latencyPercentiles"]["p99"] or 0) * 1000, 2), statuses=codes,
                     errors=errors)
                if wrong: failures.append(f"segment {seg + 1} {path}: unexpected statuses {wrong}")
                if sum(errors.values()) > max(5, served // 1000):
                    failures.append(f"segment {seg + 1} {path}: client errors {errors}")
            print(f"segment {seg + 1}/{segments} done; "
                  f"rss {samples[-1]['rss_mib'] if samples else '?'} MiB", file=sys.stderr, flush=True)

        stop.set(); sampling.set()
        for t in threads: t.join(60)
        for name, c in counters.items():
            emit("client", name=name, ok=c.ok, failed=c.failed, last_error=repr(c.last_error)[:120])
            total = c.ok + c.failed
            if name in ("sse", "ws", "abandoned") and total and c.failed / total > 0.005:
                failures.append(f"{name}: {c.failed}/{total} failed, last {c.last_error!r:.120}")
            if name in ("sse", "ws") and c.ok == 0:
                failures.append(f"{name}: no successful session")

        time.sleep(a.idle_wait)
        end_sample = emit("sample", phase="idle", **sample(server.pid))
        # Memory trend: early steady state (after the first 10%) vs the last quarter.
        rss = [s["rss_mib"] for s in samples]
        if len(rss) >= 8:
            early = statistics.median(rss[len(rss) // 10: len(rss) // 4 + 1])
            late = statistics.median(rss[-(len(rss) // 4):])
            emit("memory", early_mib=early, late_mib=late, peak_mib=max(rss))
            if late > early * 1.10 + 8:
                failures.append(f"memory grew from {early} MiB to {late} MiB (possible leak)")
        if end_sample["fds"] > start_sample["fds"] + 8:
            failures.append(f"descriptors {start_sample['fds']} at start, {end_sample['fds']} after idle")
        if end_sample["threads"] > start_sample["threads"] + 16:
            failures.append(f"threads {start_sample['threads']} at start, {end_sample['threads']} after idle")
    finally:
        if WINDOWS:
            server.send_signal(signal.CTRL_BREAK_EVENT)
        else:
            server.send_signal(signal.SIGTERM)
        try:
            code = server.wait(40)
            if code != 0: failures.append(f"server exited with {code} on stop")
        except subprocess.TimeoutExpired:
            server.kill(); server.wait(); failures.append("server did not stop within 40 s")
    emit("verdict", ok=not failures, failures=failures)
    if a.summary:
        write_summary(a.out, a.summary)
    print(json.dumps({"ok": not failures, "failures": failures}))
    sys.exit(1 if failures else 0)


def write_summary(jsonl, path):
    rows = [json.loads(l) for l in open(jsonl)]
    seg = [r for r in rows if r["kind"] == "segment"]
    load = [r for r in rows if r["kind"] == "sample" and r["phase"] == "load"]
    lines = ["| Route | offered/s | served/s median | p99 ms first / median / last segment |",
             "|---|---|---|---|"]
    for route in dict.fromkeys(r["path"] for r in seg):
        rs = [r for r in seg if r["path"] == route]
        p99 = [r["p99_ms"] for r in rs]
        lines.append(f"| {route} | {rs[0]['offered_qps']} | {statistics.median(r['rps'] for r in rs):.0f} | "
                     f"{p99[0]} / {statistics.median(p99)} / {p99[-1]} |")
    lines += ["", "| Sample | RSS MiB | fds/handles | threads |", "|---|---|---|---|"]
    for r in [x for x in rows if x["kind"] == "sample" and x["phase"] == "start"] + load[:1] + load[-1:] + \
             [x for x in rows if x["kind"] == "sample" and x["phase"] == "idle"]:
        lines.append(f"| {r['phase']} t={r['t']} s | {r['rss_mib']} | {r['fds']} | {r['threads']} |")
    lines += ["", "| Client | ok | failed |", "|---|---|---|"]
    lines += [f"| {r['name']} | {r['ok']} | {r['failed']} |" for r in rows if r["kind"] == "client"]
    mem = [r for r in rows if r["kind"] == "memory"]
    if mem:
        m = mem[0]
        lines += ["", f"Memory: early steady state {m['early_mib']:.1f} MiB, last quarter {m['late_mib']:.1f} MiB, "
                      f"peak {m['peak_mib']} MiB."]
    v = rows[-1]
    lines += ["", "Verdict: " + ("pass" if v["ok"] else "FAIL: " + "; ".join(v["failures"]))]
    open(path, "w").write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
