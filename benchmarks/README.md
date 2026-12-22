# Benchmarks

`servers/` holds the comparison servers. They answer the same routes with
byte-identical bodies (Fastify's JSON content type adds no charset either):

| Name | What | Where |
| --- | --- | --- |
| `hyper` | raw Hyper 1.x | `servers/src/bin/hyper_baseline.rs` |
| `axum` | Axum 0.8 standalone | `servers/src/bin/axum_baseline.rs` |
| `actix` | Actix Web 4, one worker per allowed CPU | `servers/src/bin/actix_baseline.rs` |
| `paca` | Paca Engine | `servers/src/bin/paca_baseline.rs` |
| `fastify` | Node.js + Fastify 5, cluster with one worker per allowed CPU | `servers/node/server.js` |
| `axum_caddy` | client → Caddy → Axum, CPU and PSS of both counted | `servers/caddy/axum_caddy.sh` |

The Rust servers are a separate Cargo workspace, so Axum and Actix stay out
of the Paca lockfile. Every server gets the same CPUs (taskset), and each
uses all of them by default.

| Route | Body |
| --- | --- |
| `GET /` | 22 bytes `text/plain; charset=utf-8` |
| `GET /json` | `{"message":"Hello, World!","id":42,"ok":true}` |
| `POST /echo` | request body echoed, 4 MiB limit |
| anything else | 404 `Not Found\n` |

```sh
cargo build --release --manifest-path benchmarks/servers/Cargo.toml
cargo install oha --locked
npm ci --ignore-scripts --prefix benchmarks/servers/node   # Fastify
sudo apt-get install caddy                                  # or any Caddy 2 binary via --caddy
B=benchmarks/servers/target/release
python3 -I benchmarks/baseline.py --hyper $B/hyper_baseline --axum $B/axum_baseline \
    --paca $B/paca_baseline --actix $B/actix_baseline \
    --fastify benchmarks/servers/node/server.js \
    --axum-caddy benchmarks/servers/caddy/axum_caddy.sh \
    --cells hello22,not_found,json,echo4k,hello22_close --conc 1,32 \
    --runs 5 --seconds 5 --out results.jsonl
python3 -I benchmarks/report.py results.jsonl     # per-cell table + Paca/Axum targets
```

Open loop: `--offered 0.5,0.8,1,1.2,1.5` measures the reference server
(`--ref`, default `axum`) closed loop first, then runs every server at the
same offered load, each fraction of that RPS, with `oha -q` and latency
correction. That gives p99 at equal offered load and the overload ladder.
Above saturation the load generator on two CPUs can itself be the limit;
the final runs belong on a separate generator machine.

`instr_gate.py` runs `cg_per_request.sh` (callgrind) for Paca and Axum and
compares the Paca/Axum instructions per request with `instr_baseline.json`;
it fails on a growth of more than 5%. `--write` records new ratios after an
intended change. The Bench workflow runs this gate on every push to `dev`
that touches the crates or benchmarks, plus the six-server suite as a
report only.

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
