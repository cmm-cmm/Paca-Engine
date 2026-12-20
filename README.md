# Paca Engine

**Built in Rust. Built for Speed.**

Paca Engine is a native Rust web application server: you write the backend as
plain `async fn`s, Paca owns HTTP, routing, limits and the server lifecycle,
and everything builds into one native executable. No Axum, no Caddy, no
separate app process (design "phương án C": the app is linked at build time
and handles requests in the same process).

> **Status: G1 done, G2 started (0.0.1).** HTTP/1.1; HTTPS and HTTP/2 behind
> the `tls` feature. The API follows the ADR *Hợp đồng Core API* and may change while G1/G2
> test it. Not for production.

## Hello

```rust
use paca::{App, Context, Error, Response, Result, Server};

struct AppState { greeting: String }

async fn hello(ctx: Context<AppState>) -> Response {
    Response::text(&ctx.state().greeting)
}

async fn user(ctx: Context<AppState>) -> Result<Response> {
    let id: u64 = ctx.param("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::bad_request("id phải là số"))?;
    Ok(Response::json(&paca::serde_json::json!({ "id": id })))
}

fn main() -> Result<()> {
    let app = App::with_state(AppState { greeting: "Hello Paca Engine!".into() })
        .get("/", hello)
        .get("/users/{id}", user);
    Server::bind("127.0.0.1:8080").mount("localhost", app).run()
}
```

```sh
cargo run --example hello
curl http://127.0.0.1:8080/users/7
```

## What works in G1

- `App<S>` with typed state, `get/post/put/patch/delete/route`.
- Routes `/users/{id}` and `/files/{*rest}`; static segments win over
  parameters; ambiguous or duplicate routes stop the server at start-up, all
  errors listed at once. Trailing `/` matches exactly.
- Automatic `HEAD` (from `GET`), `OPTIONS` (204 + `Allow`) and 405 + `Allow`.
- `Context`: method, URI, headers, host, peer address, request id, decoded
  route params, query pairs, `query::<T>()`, body read once
  (`body_bytes`, `body_text`, `json::<T>()`, `take_body`), 413 past the limit
  (default 1 MiB), 415 for JSON without a JSON content type.
- `Response` builders (`text`, `html`, `json`, `bytes`, `empty`, redirects,
  `stream`) and `IntoResponse` for common types; `Error` shows its message for
  4xx and only a generic text for 5xx.
- `App::static_dir("/assets", "./public")`: GET/HEAD, MIME types, ETag and
  Last-Modified with 304, single byte ranges (206/416, `If-Range`),
  `index.html` for directories (308 to add the trailing `/`), large files
  streamed. Refuses `..`, hidden files, `\`, `:`,
  NUL, Windows device names and symlinks that lead out of the root. An app
  route under a static prefix stops the server at start-up.
- Handler panics become 500 without affecting other requests.
- HTTP/1.1 keep-alive, header read timeout, graceful shutdown on Ctrl+C or
  SIGTERM (Windows: Ctrl+C, Ctrl+Break, console close, system shutdown;
  drain up to 30 s), several apps by `Host` (421 for others).
- Request deadline (default 30 s): past it the handler is dropped and the
  client gets 503; `ctx.deadline()` tells the handler. Connection limit
  (default 1024): at the limit the server stops accepting until one closes.
- Request head cap (default 64 KiB, minimum 8 KiB): larger heads get 431
  on HTTP/1.1 and are refused on HTTP/2. Broken or hostile HTTP/1.1
  (bad request line, bad header names, conflicting `Content-Length`, bad
  chunk sizes) gets 400 or a closed connection, never a handler call; with
  both `Content-Length` and `Transfer-Encoding` the chunked body wins and
  the connection closes, so a request hidden in the body is not served.
- Slow clients: the header read timeout (default 30 s) also closes idle
  keep-alive connections (HTTP/2: graceful GOAWAY after a quiet window); a client that stops reading a response is cut off
  after the write timeout (default 30 s); slow uploads end at the request
  deadline. A body taken with `ctx.take_body()` is not size-limited; the
  handler decides how much to read.
- Probes: `Server::liveness_path("/livez")` and `readiness_path("/readyz")`
  (or `[server.health] live`, `ready`) answer GET/HEAD for every host before
  routing. Readiness turns 503 once shutdown is asked for; with
  `shutdown_delay` (`[server] shutdown_delay_ms`, default 0) the server keeps
  accepting that long so a load balancer can stop sending traffic first.
- Access log: one `tracing` event per request on target `paca::access`
  (method, path without the query string, version, status, micros, peer,
  request_id). Paca installs no subscriber; pick one, for example
  `tracing-subscriber` with JSON output. Captured only when a subscriber
  wants that target.
- `paca.toml` (`[server] listen`, `graceful_shutdown_ms`, `max_connections`,
  `shutdown_delay_ms`, `tls_reload_ms`, `[server.health]`, `[limits] request_body_bytes`, `header_bytes`,
  `header_read_timeout_ms`, `request_timeout_ms`, `write_timeout_ms`);
  unknown keys are errors.
- `TestClient` runs requests in process without a socket.

## The `paca` CLI (G3)

```sh
cargo install --path crates/paca-cli     # or: cargo run -p paca-cli -- <command>
paca init mysite      # src/main.rs, paca.toml, public/ (HTML, CSS, JS)
paca init blog --template ssr   # MiniJinja pages from templates/
cd mysite
paca dev              # build, run, rebuild on change; prints time to ready
paca check            # cargo check + validate paca.toml
paca build            # cargo build --release
paca run              # cargo run --release
paca package          # dist/<name>-<version>-<os>-<arch>.tar.gz (.zip on Windows)
```

`paca dev` watches `src/`, `Cargo.toml`, `build.rs` and `paca.toml`.
Files in `public/` are served from disk, so editing them needs no build. A
build that fails leaves the previous server running. On Unix the old
server gets SIGTERM (graceful drain) before the new one starts; on Windows
it is stopped directly. Measured on the shared Linux dev VM (dev profile):
a small Rust edit took 0.75 to 0.96 s from save to the first correct
response. The `ssr` template reads `templates/` at run time; under
`paca dev` (which sets `PACA_DEV=1`) it reloads them on every request, so a
template edit showed up in 16 ms with no build. Open browser tabs reload
by themselves after each restart and after edits in `public/` or
`templates/`: `paca dev` passes a loopback address in `PACA_DEV_RELOAD`,
and the server then adds a small script to HTML pages it holds in memory
(never outside `paca dev`). Not yet: a dev profile tuned for linking on
Windows.

`paca init` also writes a `Dockerfile`, a systemd unit
(`deploy/app.service`) and a Windows service script
(`deploy/windows-service.ps1`; apps run as a service through
`paca::service::run`, feature `service`). `paca package` puts the release
binary with `paca.toml`, `public/`, `templates/` and `deploy/` in one
archive; [doc/DEPLOY.md](doc/DEPLOY.md) covers Linux,
containers, Windows, upgrades and rollback.

Examples: `cargo run --example hello` (the ADR example), `realtime`
(server-sent events with `paca::sse`, uploads streamed to disk with
`body.chunk()`), `session` (form login, cookie session, middleware), and
`browser` (one page that checks CSS, fetch, a form POST, SSE and a
WebSocket; CI loads it in headless Chrome on Linux and Windows), and
[examples/crud-postgres](examples/crud-postgres) (JSON CRUD on PostgreSQL
with tokio-postgres; CI runs every route against a real database).

The generated `Cargo.toml` takes Paca from this repository's `dev` branch
(`--paca-path` points it at a local checkout instead) until the crates are
published.

## Middleware and typed reads (G3)

```rust
use paca::{App, Context, Next, Response, Result, StatusCode};

async fn require_token(ctx: Context, next: Next) -> Response {
    if ctx.header("authorization") != Some("Bearer secret") {
        return Response::text("no").status(StatusCode::UNAUTHORIZED); // stops here
    }
    let response = next.run(ctx).await; // later middleware, then the handler
    response.header("x-checked", "1")
}

async fn item(ctx: Context) -> Result<String> {
    let id: u64 = ctx.param_as("id")?; // 400 if not a number
    Ok(format!("item {id}"))
}

let app = App::new()
    .middleware(|ctx: Context, next: Next| async move { next.run(ctx).await })
    .group("/admin", |g| g.middleware(require_token).get("/items/{id}", item));
```

- `App::middleware` wraps every route and the router's own 404, 405 and
  OPTIONS answers; `group(prefix, ..)` middleware wraps only that group.
  Earlier registrations run first; app middleware runs before group
  middleware. Static mounts skip middleware. Routes without middleware keep
  the plain path (chains are built at start-up).
- `ctx.set_extension(v)` / `ctx.extension::<T>()` pass values from
  middleware to handlers.
- Typed reads: `param_as::<T>(name)`, `path_params::<T>()`, `query::<T>()`,
  `header_as::<T>(name)`, `cookie(name)` / `cookies()`, `json::<T>()`,
  `form::<T>()` (feature `form`, default). Wrong input is 400, wrong
  content type 415; the body is still read once.

## WebSocket (feature `ws`)

```rust
let app = App::new().websocket("/echo", |mut socket, _ctx| async move {
    while let Some(Ok(message)) = socket.recv().await {
        if socket.send(message).await.is_err() { break; }
    }
});
```

HTTP/1.1 upgrade with tokio-tungstenite; off by default. App and group
middleware run before the handshake, so they can refuse it. Messages are
capped at 16 MiB. The socket runs in its own task, outside the request
deadline. HTTP/1.1 upgrades are switched on only when an app has a
WebSocket route (or `Server::upgrades(true)`), because Hyper otherwise
prepares an upgrade slot for every request. `ctx.upgrade()` gives the raw
connection for other protocols. Not yet: WebSocket over HTTP/2.

## HTTPS and HTTP/2 (feature `tls`)

```toml
# Cargo.toml
paca = { package = "paca-sdk", version = "0.0.1", features = ["tls"] }
```

```toml
# paca.toml (paths relative to this file)
[server]
listen = "0.0.0.0:8443"
[server.tls]
cert = "cert.pem"   # PEM chain
key = "key.pem"     # PEM private key
```

or `Server::bind(..).tls("cert.pem", "key.pem")`. rustls with the aws-lc-rs
provider; ALPN offers `h2` then `http/1.1`. Building it needs CMake and a C
compiler (aws-lc-rs).

Several names: repeat the pair (`[[server.tls]]` in `paca.toml`, or call
`.tls()` again). The server picks the first certificate that covers the
name the client asks for (SNI, wildcards included) and otherwise the first
one.

Renewals need no restart: the files are checked every 10 s
(`[server] tls_reload_ms`, `Server::tls_reload`, 0 turns it off). A new
pair that fails to load (half-written file, key that does not match) is
logged and the previous certificate keeps serving. Write the files in place
or by rename; a change is noticed by modification time and size.

Not yet: ACME, HTTP/2 without TLS.

## Layout

```
crates/paca-core   server, router, Context, Response, Error, TestClient
crates/paca-sdk    the public crate, imported as `paca`
crates/paca-cli    the `paca` command (init, dev, check, build, run)
benchmarks/        Hyper / Axum / Paca comparison servers and load scripts
doc/               provenance and dependency notes
```

## Development

```sh
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all
```

`rust-toolchain.toml` pins Rust 1.97.0; rustup installs it per user, no admin
rights needed. Benchmarks: see `benchmarks/README.md`.

## License

MIT. See `LICENSE` and `doc/PROVENANCE.md`.
