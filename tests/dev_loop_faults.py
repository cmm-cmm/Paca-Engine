#!/usr/bin/env python3
"""Fault behaviour of `paca dev` (doc 05 §6-7), on Linux and Windows.

usage: dev_loop_faults.py PACA_BIN PACA_SDK_PATH WORKDIR

1. restart drains: a 2 s request in flight when a Rust edit restarts the app
   still completes with 200 (graceful stop, not a kill), twice.
2. failed build keeps the old server: a syntax error leaves the last good
   build serving; fixing it brings the new build.
3. paca dev dies: when `paca dev` is killed hard, the app stops by itself
   (its stdin closes), so no orphan keeps the port.
Prints one JSON line per check; exits non-zero on the first failure.
"""
import json, os, re, signal, subprocess, sys, threading, time, urllib.request

PORT = 18090
BASE = f"http://127.0.0.1:{PORT}"


def get(path, timeout=2.0):
    try:
        with urllib.request.urlopen(BASE + path, timeout=timeout) as r:
            return r.status, r.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, ""
    except Exception as e:  # connection refused, reset, timeout
        return None, repr(e)


def wait_for(path, needle, timeout=120.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if needle in (get(path)[1] or ""):
            return True
        time.sleep(0.05)
    return False


def log_tail(app):
    try:
        with open(os.path.join(app, "dev.log"), errors="replace") as f:
            return "".join(f.readlines()[-40:])
    except OSError:
        return "(no dev.log)"


def edit(path, pattern, replacement):
    with open(path, encoding="utf-8") as f:
        text = f.read()
    new, n = re.subn(pattern, replacement, text, count=1)
    assert n == 1, (path, pattern)
    with open(path, "w", encoding="utf-8") as f:
        f.write(new)


def report(check, ok, **detail):
    print(json.dumps({"check": check, "ok": ok, **detail}), flush=True)
    if not ok:
        sys.exit(1)


def main():
    paca, sdk, work = sys.argv[1], sys.argv[2], sys.argv[3]
    os.makedirs(work, exist_ok=True)
    app = os.path.join(work, "faults")
    subprocess.run([paca, "init", app, "--paca-path", sdk], check=True)
    main_rs = os.path.join(app, "src", "main.rs")
    with open(main_rs, encoding="utf-8") as f:
        text = f.read()
    text = text.replace(
        "fn main() -> Result<()> {",
        "async fn slow(_ctx: Context) -> Result<&'static str> {\n"
        "    paca::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_secs(2)))\n"
        "        .await\n"
        "        .map_err(|e| Error::internal(\"sleep failed\").with_source(e))?;\n"
        "    Ok(\"slow done\")\n"
        "}\n\n"
        "fn main() -> Result<()> {", 1)
    text = text.replace('.get("/api/hello", hello)', '.get("/api/hello", hello)\n            .get("/slow", slow)', 1)
    with open(main_rs, "w", encoding="utf-8") as f:
        f.write(text)
    toml = os.path.join(app, "paca.toml")
    with open(toml) as f:
        conf = f.read().replace("127.0.0.1:8080", f"127.0.0.1:{PORT}")
    with open(toml, "w") as f:
        f.write(conf)

    log = open(os.path.join(app, "dev.log"), "w")
    kw = {"cwd": app, "stdout": log, "stderr": subprocess.STDOUT}
    if os.name == "nt":
        kw["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
    dev = subprocess.Popen([paca, "dev"], **kw)
    try:
        assert wait_for("/api/hello?name=x", "Hello, x!", timeout=900), log_tail(app)

        # 1. A restart lets the request in flight finish.
        for i in (1, 2):
            result = {}
            def slow_request():
                result["status"], result["body"] = get("/slow", timeout=20)
            t = threading.Thread(target=slow_request)
            t.start()
            time.sleep(0.5)  # the request is inside the 2 s handler now
            edit(main_rs, r'"Hello, \{name\}![^"]*"', f'"Hello, {{name}}! r{i}"')
            restarted = wait_for("/api/hello?name=x", f"r{i}", timeout=300)
            t.join(30)
            ok = restarted and result.get("status") == 200 and result.get("body") == "slow done"
            report("restart_drains_request_in_flight", ok, round=i, restarted=restarted,
                   status=result.get("status"), body=result.get("body"), log=None if ok else log_tail(app))
            time.sleep(0.5)

        # 2. A failed build leaves the last good server running.
        with open(main_rs, "a", encoding="utf-8") as f:
            f.write("\nfn broken( {\n")
        end = time.monotonic() + 300
        while "previous build keeps running" not in log_tail(app) and time.monotonic() < end:
            time.sleep(0.2)
        noticed = "previous build keeps running" in log_tail(app)
        status, body = get("/api/hello?name=x")
        report("failed_build_keeps_old_server", noticed and status == 200 and "r2" in body,
               noticed=noticed, status=status, body=body)
        with open(main_rs, encoding="utf-8") as f:
            text = f.read().replace("\nfn broken( {\n", "")
        with open(main_rs, "w", encoding="utf-8") as f:
            f.write(text)
        edit(main_rs, r'"Hello, \{name\}![^"]*"', '"Hello, {name}! r3"')
        report("fixed_build_replaces_old_server", wait_for("/api/hello?name=x", "r3", timeout=300),
               log=log_tail(app)[-400:])

        # 3. paca dev killed hard: the app notices its stdin closed and stops.
        if os.name == "nt":
            subprocess.run(["taskkill", "/F", "/PID", str(dev.pid)], capture_output=True)
        else:
            os.kill(dev.pid, signal.SIGKILL)
        dev.wait(30)
        end = time.monotonic() + 15
        while get("/api/hello?name=x")[0] is not None and time.monotonic() < end:
            time.sleep(0.1)
        status, _ = get("/api/hello?name=x")
        report("app_stops_when_paca_dev_dies", status is None, still_answering=status)
    finally:
        if dev.poll() is None:
            if os.name == "nt":
                subprocess.run(["taskkill", "/T", "/F", "/PID", str(dev.pid)], capture_output=True)
            else:
                dev.kill()
            dev.wait(30)


if __name__ == "__main__":
    main()
