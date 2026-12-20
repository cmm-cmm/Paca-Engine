//! The ADR "Hợp đồng Core API" example, runnable:
//!
//!     cargo run --example hello
//!     curl http://127.0.0.1:8080/users/7
//!
//! Set PACA_LISTEN to change the address.

use paca::{App, Context, Error, Response, Result, Server};

struct AppState {
    greeting: String,
}

async fn hello(ctx: Context<AppState>) -> Response {
    Response::text(&ctx.state().greeting)
}

async fn user(ctx: Context<AppState>) -> Result<Response> {
    let id: u64 = ctx
        .param("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::bad_request("id phải là số"))?;
    Ok(Response::json(&paca::serde_json::json!({ "id": id })))
}

async fn echo(mut ctx: Context<AppState>) -> Result<Response> {
    let body = ctx.body_bytes().await?;
    Ok(Response::bytes(body).header("content-type", "application/octet-stream"))
}

fn main() -> Result<()> {
    let listen = std::env::var("PACA_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let app = App::with_state(AppState {
        greeting: "Hello Paca Engine!\n".into(),
    })
    .get("/", hello)
    .get("/users/{id}", user)
    .post("/echo", echo);
    Server::bind(&listen).mount("localhost", app).run()
}
