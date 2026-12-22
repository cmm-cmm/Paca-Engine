//! Paca server for the soak run (doc 05 §5): a mixed workload with every
//! kind of response the engine produces, plus a route that panics so the
//! error path is exercised for hours too.
//!
//!   BASELINE_ADDR=127.0.0.1:8080 SOAK_PUBLIC=dir paca_soak
use paca::bytes::Bytes;
use paca::{App, Context, Response, Result, Server, sse};
use paca_bench_servers::{BODY_LIMIT, message};
use std::time::Duration;

async fn json(_: Context) -> Response {
    Response::json(&message())
}

async fn echo(mut ctx: Context) -> Result<Response> {
    Ok(Response::bytes(ctx.body_bytes().await?))
}

async fn slow(_: Context) -> &'static str {
    tokio::time::sleep(Duration::from_millis(50)).await;
    "slow\n"
}

async fn panics(_: Context) -> &'static str {
    panic!("soak: deliberate handler panic")
}

/// 1 MiB as 16 chunks of 64 KiB, produced as the client reads.
struct Chunks(u8);

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::io::Result<http_body::Frame<Bytes>>>> {
        if self.0 == 0 {
            return std::task::Poll::Ready(None);
        }
        self.0 -= 1;
        std::task::Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from_static(
            &[b's'; 64 * 1024],
        )))))
    }
}

async fn stream(_: Context) -> Response {
    Response::stream(Chunks(16))
}

fn main() -> Result<()> {
    let addr = std::env::var("BASELINE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let public = std::env::var("SOAK_PUBLIC").unwrap_or_else(|_| "public".to_owned());
    let app = App::new()
        .get("/json", json)
        .post("/echo", echo)
        .get("/slow", slow)
        .get("/panic", panics)
        .get("/stream", stream)
        .get("/sse", |_c: Context| {
            let (events, response) = sse::channel(4);
            tokio::spawn(async move {
                for i in 0..10u32 {
                    if events.send(sse::Event::data(format!("e{i}"))).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
            async move { response }
        })
        .websocket("/ws", |mut socket, _ctx: Context| async move {
            while let Some(Ok(m)) = socket.recv().await {
                if (m.is_text() || m.is_binary()) && socket.send(m).await.is_err() {
                    break;
                }
            }
        })
        .static_dir("/static", public);
    Server::bind(&addr)
        .body_limit(BODY_LIMIT)
        .mount("localhost", app)
        .run()
}
