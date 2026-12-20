//! WebSocket routes over a real socket. Runs with `--features ws`.

use futures_util::{SinkExt, StreamExt};
use paca::ws::Message;
use paca::{App, Context, Next, Response, Server, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn start(server: Server) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx)
}

struct Room {
    name: &'static str,
}

async fn token(ctx: Context<Room>, next: Next<Room>) -> Response {
    if ctx.query_str() != Some("token=ok") {
        return Response::text("no").status(StatusCode::UNAUTHORIZED);
    }
    next.run(ctx).await
}

fn app() -> App<Room> {
    App::with_state(Room { name: "lobby" })
        .websocket("/echo", |mut socket, ctx: Context<Room>| async move {
            let hello = format!("welcome to {}", ctx.state().name);
            if socket.send(Message::text(hello)).await.is_err() {
                return;
            }
            while let Some(Ok(message)) = socket.recv().await {
                if (message.is_text() || message.is_binary()) && socket.send(message).await.is_err()
                {
                    break;
                }
            }
        })
        .group("/private", |g| {
            g.middleware(token)
                .websocket("/ws", |socket, _ctx: Context<Room>| async move {
                    let _ = socket.close().await;
                })
        })
}

#[tokio::test]
async fn echo_text_and_binary_with_state() {
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app())).await;
    let tcp = TcpStream::connect(addr).await.unwrap();
    let request = format!("ws://{addr}/echo").into_client_request().unwrap();
    let (mut ws, response) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
    assert_eq!(response.status(), 101);
    let first = ws.next().await.unwrap().unwrap();
    assert_eq!(first.to_text().unwrap(), "welcome to lobby");
    ws.send(Message::text("hi")).await.unwrap();
    assert_eq!(ws.next().await.unwrap().unwrap().to_text().unwrap(), "hi");
    ws.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    assert_eq!(
        ws.next().await.unwrap().unwrap().into_data().to_vec(),
        vec![1u8, 2, 3]
    );
    ws.close(None).await.unwrap();
}

#[tokio::test]
async fn middleware_can_refuse_the_handshake() {
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app())).await;
    let tcp = TcpStream::connect(addr).await.unwrap();
    let request = format!("ws://{addr}/private/ws")
        .into_client_request()
        .unwrap();
    let err = tokio_tungstenite::client_async(request, tcp)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");

    let tcp = TcpStream::connect(addr).await.unwrap();
    let request = format!("ws://{addr}/private/ws?token=ok")
        .into_client_request()
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
    assert!(matches!(
        ws.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
}

async fn raw(addr: std::net::SocketAddr, request: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

#[tokio::test]
async fn plain_get_and_wrong_version_are_refused() {
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app())).await;
    let plain = raw(
        addr,
        "GET /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(plain.starts_with("HTTP/1.1 400"), "{plain}");
    let old = raw(
        addr,
        "GET /echo HTTP/1.1\r\nHost: x\r\nConnection: Upgrade, close\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 8\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    )
    .await;
    assert!(old.starts_with("HTTP/1.1 426"), "{old}");
    assert!(
        old.to_ascii_lowercase()
            .contains("sec-websocket-version: 13"),
        "{old}"
    );
}
