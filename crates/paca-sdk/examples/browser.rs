//! A page that exercises what browsers use: a script and stylesheet from a
//! static mount, fetch() to a JSON API, a form POST, server-sent events and
//! a WebSocket echo. Each check writes its result into the page, so a
//! headless browser's DOM shows what worked. CI runs it under Chrome:
//!
//!     cargo run --example browser --features ws
//!     open http://127.0.0.1:8080/
//!
//! PACA_LISTEN changes the address.

use paca::{App, Context, Response, Result, Server, sse};
use serde::Deserialize;

const PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Paca browser check</title>
<link rel="stylesheet" href="/assets/page.css"></head>
<body>
<ul>
  <li>css: <span id="css">pending</span></li>
  <li>fetch: <span id="fetch">pending</span></li>
  <li>form: <span id="form">pending</span></li>
  <li>sse: <span id="sse">pending</span></li>
  <li>ws: <span id="ws">pending</span></li>
</ul>
<script src="/assets/page.js"></script>
</body></html>
"#;

const SCRIPT: &str = r#"const set = (id, v) => { document.getElementById(id).textContent = v; };
set("css", getComputedStyle(document.body).marginLeft === "42px" ? "ok" : "missing");
fetch("/api/sum?a=2&b=3").then(r => r.json()).then(d => set("fetch", d.sum === 5 ? "ok" : "bad " + JSON.stringify(d)))
  .catch(e => set("fetch", "error " + e));
const body = new URLSearchParams({ name: "Min Nguyễn" });
fetch("/form", { method: "POST", body }).then(r => r.text()).then(t => set("form", t === "hi Min Nguyễn" ? "ok" : "bad " + t))
  .catch(e => set("form", "error " + e));
const es = new EventSource("/events");
es.onmessage = (e) => { set("sse", e.data === "first" ? "ok" : "bad " + e.data); es.close(); };
es.onerror = () => set("sse", "error");
const ws = new WebSocket("ws://" + location.host + "/ws");
ws.onopen = () => ws.send("ping");
ws.onmessage = (e) => { set("ws", e.data === "ping" ? "ok" : "bad " + e.data); ws.close(); };
ws.onerror = () => set("ws", "error");
"#;

#[derive(Deserialize)]
struct Sum {
    a: i64,
    b: i64,
}

#[derive(Deserialize)]
struct Hello {
    name: String,
}

async fn sum(ctx: Context) -> Result<Response> {
    let q: Sum = ctx.query()?;
    Ok(Response::json(
        &paca::serde_json::json!({ "sum": q.a + q.b }),
    ))
}

async fn form(mut ctx: Context) -> Result<String> {
    let f: Hello = ctx.form().await?;
    Ok(format!("hi {}", f.name))
}

async fn events(_ctx: Context) -> Response {
    let (tx, response) = sse::channel(4);
    tokio::spawn(async move {
        let _ = tx.send(sse::Event::data("first")).await;
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });
    response
}

fn main() -> Result<()> {
    let app = App::new()
        .get("/", |_c: Context| async { Response::html(PAGE) })
        .get("/assets/page.js", |_c: Context| async {
            Response::text(SCRIPT).header("content-type", "text/javascript; charset=utf-8")
        })
        .get("/assets/page.css", |_c: Context| async {
            Response::text("body { margin-left: 42px; }\n").header("content-type", "text/css")
        })
        .get("/api/sum", sum)
        .post("/form", form)
        .get("/events", events)
        .websocket("/ws", |mut socket, _ctx| async move {
            while let Some(Ok(message)) = socket.recv().await {
                if message.is_text() && socket.send(message).await.is_err() {
                    break;
                }
            }
        });
    let listen = std::env::var("PACA_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
    Server::bind(&listen).mount("localhost", app).run()
}
