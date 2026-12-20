#!/usr/bin/env python3
"""Browser smoke test: load a page in headless Chrome and read its DOM.

usage: check.py URL ID=EXPECTED [ID=EXPECTED ...]

Runs Chrome with --dump-dom and a virtual time budget, so scripts, fetch,
EventSource and WebSocket get to finish, then checks that each element id
holds the expected text. Exits non-zero with the DOM on failure.
"""
import os, re, shutil, subprocess, sys

def chrome():
    for name in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome"):
        path = shutil.which(name)
        if path:
            return path
    for path in (r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                 r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"):
        if os.path.exists(path):
            return path
    sys.exit("no Chrome found")

def main():
    url, checks = sys.argv[1], sys.argv[2:]
    dom = ""
    for attempt in range(3):
        result = subprocess.run(
            [chrome(), "--headless=new", "--disable-gpu", "--no-sandbox",
             "--no-first-run", "--virtual-time-budget=10000", "--dump-dom", url],
            capture_output=True, text=True, encoding="utf-8", timeout=120)
        dom = result.stdout
        failed = []
        for check in checks:
            element, expected = check.split("=", 1)
            match = re.search(r'id="%s"[^>]*>([^<]*)<' % re.escape(element), dom)
            got = match.group(1).strip() if match else None
            if got != expected:
                failed.append(f"{element}: expected {expected!r}, got {got!r}")
        if not failed:
            print(f"browser check ok: {url} ({', '.join(checks)})")
            return
    print("\n".join(failed))
    print(dom[:4000])
    sys.exit(1)

if __name__ == "__main__":
    main()
