//! In-process microbench of routing + Context + handler + Response, without
//! sockets (doc 03 G1). Plain timing loop, no extra dependencies:
//!
//!     cargo bench -p paca-sdk --bench dispatch
//!
//! Numbers include TestClient's request building and body collection, so
//! compare runs with each other, not with load tests.

use paca::{App, Context, Next, Response, TestClient};
use std::time::Instant;

async fn hello(_: Context) -> &'static str {
    "Hello from a baseline\n"
}

async fn user(ctx: Context) -> String {
    ctx.param("id").unwrap_or("").to_owned()
}

async fn json(_: Context) -> Response {
    Response::json(&paca::serde_json::json!({"message": "Hello, World!", "id": 42, "ok": true}))
}

async fn pass(ctx: Context, next: Next) -> Response {
    next.run(ctx).await
}

fn app() -> App {
    let mut app = App::new()
        .get("/", hello)
        .get("/users/{id}", user)
        .get("/json", json)
        .group("/mw", |g| {
            g.middleware(pass).middleware(pass).get("/", hello)
        });
    // A realistic table: 50 more routes around the measured ones.
    for i in 0..50 {
        app = app
            .get(&format!("/r{i}/items/{{id}}"), user)
            .post(&format!("/r{i}"), hello);
    }
    app
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = TestClient::new(app());
    let cases: [(&str, &str); 6] = [
        ("static route", "/"),
        ("param route", "/users/42"),
        ("json response", "/json"),
        ("404", "/nope/nope"),
        ("405", "/r7"),
        ("2 middleware", "/mw"),
    ];
    let iterations = std::env::var("PACA_BENCH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000u32);
    println!(
        "{:<14} {:>10}  ({} iterations)",
        "case", "ns/request", iterations
    );
    for (name, path) in cases {
        runtime.block_on(async {
            for _ in 0..iterations / 10 {
                std::hint::black_box(client.get(path).send().await);
            }
            let start = Instant::now();
            for _ in 0..iterations {
                std::hint::black_box(client.get(path).send().await);
            }
            let ns = start.elapsed().as_nanos() as f64 / f64::from(iterations);
            println!("{name:<14} {ns:>10.0}");
        });
    }
}
