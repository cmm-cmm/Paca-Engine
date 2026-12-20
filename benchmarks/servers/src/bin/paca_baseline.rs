//! Paca Engine with the same routes and bodies as hyper_baseline and axum_baseline.
use paca::{App, Context, Response, Result, Server};
use paca_bench_servers::{BODY_LIMIT, HELLO, message};

async fn hello(_: Context) -> &'static str {
    // HELLO is ASCII; &'static str answers without copying.
    std::str::from_utf8(HELLO).expect("ascii")
}

async fn json(_: Context) -> Response {
    Response::json(&message())
}

async fn echo(mut ctx: Context) -> Result<Response> {
    Ok(Response::bytes(ctx.body_bytes().await?))
}

fn main() -> Result<()> {
    let addr = std::env::var("BASELINE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let app = App::new().get("/", hello).get("/json", json).post("/echo", echo);
    Server::bind(&addr).body_limit(BODY_LIMIT).mount("localhost", app).run()
}
