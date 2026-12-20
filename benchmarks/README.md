# Benchmarks

`servers/` is a separate Cargo workspace with three servers that answer the
same routes with byte-identical bodies: raw Hyper 1.x, Axum 0.8 standalone and
Paca. Axum stays out of the Paca lockfile.

| Route | Body |
| --- | --- |
| `GET /` | 22 bytes `text/plain; charset=utf-8` |
| `GET /json` | `{"message":"Hello, World!","id":42,"ok":true}` |
| `POST /echo` | request body echoed, 4 MiB limit |
| anything else | 404 `Not Found\n` |

```sh
cargo build --release --manifest-path benchmarks/servers/Cargo.toml
cargo install oha --locked
B=benchmarks/servers/target/release
python3 -I benchmarks/baseline.py --hyper $B/hyper_baseline --axum $B/axum_baseline \
    --paca $B/paca_baseline --runs 5 --seconds 5 --out results.jsonl
python3 -I benchmarks/summarize.py results.jsonl
```

`baseline.py` pins servers to CPUs 0–1 and oha to CPUs 2–3 (Linux,
`taskset`), starts a fresh server per run, rotates the server order every
round, checks status and body before measuring, and records RPS, p50/p99,
CPU µs per request for the whole process tree and PSS. oha's "errors" are
requests still open when the timed run ends ("aborted due to deadline").
`--hamster BIN --hamster-root DIR` adds Hamster Wheel's static and not_found
handlers. `dx_edit.py` measures save → first correct response for a small
handler edit.

Results in `results/` come from a shared 4 vCPU cloud VM: exploration data,
not publishable claims (doc 02 §4).
