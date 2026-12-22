#!/usr/bin/env python3
"""Save-to-correct-response times for `paca dev` (doc 03 G3 DX gate).

usage: dx_loop.py PACA_BIN PACA_SDK_PATH WORKDIR [EDITS]

Scaffolds a site and an ssr app with `paca init`, runs `paca dev` in each,
and times EDITS edits per class from the file write to the first response
that shows the edit:
  static   public/index.html (served from disk, no build)
  template templates/index.html in the ssr app (no build)
  rust     a string in src/main.rs (incremental build + restart)
  rust-medium  a string in a 300-route module (src/big.rs, about 2,400
               lines of handlers) added to the same app
  cold     one sample per app: `paca dev` in a fresh scaffold (empty target
           folder, so Paca and every dependency compile; the Cargo registry
           cache may be warm) to the first correct response
Prints one JSON line per class with p50/p95/max in ms.
"""
import json, os, re, signal, subprocess, sys, time, urllib.request

def get(url):
    try:
        with urllib.request.urlopen(url, timeout=2) as r:
            return r.read().decode("utf-8", "replace")
    except Exception:
        return ""

def tail(app):
    try:
        with open(os.path.join(app, "dev.log"), errors="replace") as f:
            return "".join(f.readlines()[-30:])
    except OSError:
        return "(no dev.log)"

def wait_for(url, needle, timeout=120.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in get(url):
            return True
        time.sleep(0.01)
    return False

def start_dev(paca, app, port):
    toml = os.path.join(app, "paca.toml")
    with open(toml) as f:
        text = f.read().replace("127.0.0.1:8080", f"127.0.0.1:{port}")
    with open(toml, "w") as f:
        f.write(text)
    log = open(os.path.join(app, "dev.log"), "w")
    kw = {"cwd": app, "stdout": log, "stderr": subprocess.STDOUT}
    if os.name == "nt":
        kw["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
    else:
        kw["start_new_session"] = True
    return subprocess.Popen([paca, "dev"], **kw)

def stop_dev(proc):
    if os.name == "nt":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
    else:
        os.killpg(proc.pid, signal.SIGTERM)
    proc.wait(timeout=30)

def edit(path, pattern, replacement):
    with open(path, encoding="utf-8") as f:
        text = f.read()
    new, n = re.subn(pattern, replacement, text, count=1)
    assert n == 1, (path, pattern)
    t0 = time.monotonic()
    with open(path, "w", encoding="utf-8") as f:
        f.write(new)
    return t0

MEDIUM_ROUTES = 300

def write_medium(site):
    """Adds src/big.rs with MEDIUM_ROUTES JSON handlers and mounts them."""
    lines = ["use paca::{App, Context, Response, Result};", "",
             "#[derive(serde::Deserialize)]", "struct Q {", "    n: Option<i64>,", "}", ""]
    for i in range(MEDIUM_ROUTES):
        lines += [
            f"pub async fn h{i}(ctx: Context) -> Result<Response> {{",
            "    let q: Q = ctx.query()?;",
            f'    let tag = "m{i}-base";',
            "    let n = q.n.unwrap_or(0);",
            f"    Ok(Response::json(&paca::serde_json::json!({{ \"route\": {i}, \"n\": n * {i + 1}, \"tag\": tag }})))",
            "}", ""]
    lines.append("pub fn routes(app: App) -> App {")
    lines.append("    app" + "".join(f'\n        .get("/big/{i}", h{i})' for i in range(MEDIUM_ROUTES)))
    lines.append("}")
    with open(os.path.join(site, "src", "big.rs"), "w") as f:
        f.write("\n".join(lines) + "\n")
    main = os.path.join(site, "src", "main.rs")
    with open(main, encoding="utf-8") as f:
        text = f.read()
    text = text.replace('.static_dir("/static", "public");',
                        '.static_dir("/static", "public");\n    let app = big::routes(app);', 1)
    with open(main, "w", encoding="utf-8") as f:
        f.write(text + "\nmod big;\n")

def summary(name, samples):
    s = sorted(samples)
    pick = lambda q: s[min(len(s) - 1, int(round(q * (len(s) - 1))))]
    return {"class": name, "edits": len(s), "p50_ms": round(pick(0.5)),
            "p95_ms": round(pick(0.95)), "max_ms": round(s[-1])}

def main():
    paca, sdk, work = sys.argv[1], sys.argv[2], sys.argv[3]
    edits = int(sys.argv[4]) if len(sys.argv) > 4 else 20
    os.makedirs(work, exist_ok=True)
    results = []

    site = os.path.join(work, "site")
    subprocess.run([paca, "init", site, "--paca-path", sdk], check=True)
    cold = []
    t0 = time.monotonic()
    proc = start_dev(paca, site, 18080)
    try:
        base = "http://127.0.0.1:18080"
        assert wait_for(base + "/api/hello?name=x", "Hello, x!", timeout=900), tail(site)
        cold.append((time.monotonic() - t0) * 1000)
        times = []
        for i in range(edits):
            t0 = edit(os.path.join(site, "public", "index.html"), r"<h1>[^<]*</h1>", f"<h1>static {i}</h1>")
            assert wait_for(base + "/", f"static {i}")
            times.append((time.monotonic() - t0) * 1000)
        results.append(summary("static", times))
        times = []
        for i in range(edits):
            t0 = edit(os.path.join(site, "src", "main.rs"), r'"Hello, \{name\}![^"]*"', f'"Hello, {{name}}! r{i}"')
            assert wait_for(base + "/api/hello?name=x", f"r{i}", timeout=300), tail(site)
            times.append((time.monotonic() - t0) * 1000)
            time.sleep(0.3)  # let the watcher settle before the next edit
        results.append(summary("rust", times))
        write_medium(site)
        assert wait_for(base + "/big/0", "m0-base", timeout=600), tail(site)
        times = []
        for i in range(edits):
            t0 = edit(os.path.join(site, "src", "big.rs"), r'"m0-[^"]*"', f'"m0-e{i}"')
            assert wait_for(base + "/big/0", f"m0-e{i}", timeout=300), tail(site)
            times.append((time.monotonic() - t0) * 1000)
            time.sleep(0.3)
        results.append(summary("rust-medium", times))
    finally:
        stop_dev(proc)

    ssr = os.path.join(work, "ssr")
    subprocess.run([paca, "init", ssr, "--template", "ssr", "--paca-path", sdk], check=True)
    t0 = time.monotonic()
    proc = start_dev(paca, ssr, 18081)
    try:
        base = "http://127.0.0.1:18081"
        assert wait_for(base + "/", "Hello, world!", timeout=900), tail(ssr)
        cold.append((time.monotonic() - t0) * 1000)
        times = []
        for i in range(edits):
            t0 = edit(os.path.join(ssr, "templates", "index.html"), r"<h1>[^<]*</h1>", f"<h1>tpl {i}</h1>")
            assert wait_for(base + "/", f"tpl {i}")
            times.append((time.monotonic() - t0) * 1000)
        results.append(summary("template", times))
    finally:
        stop_dev(proc)

    results.append(summary("cold", cold))
    for r in results:
        print(json.dumps(r))

if __name__ == "__main__":
    main()
