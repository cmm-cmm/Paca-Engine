//! Over a real socket: keep-alive, HEAD, hosts, graceful shutdown, start-up errors.

use paca::{App, Context, Server};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

async fn hello(_: Context) -> &'static str {
    "Hello from a baseline\n"
}

async fn slow(_: Context) -> &'static str {
    tokio::time::sleep(Duration::from_millis(300)).await;
    "slow done"
}

async fn start(
    server: Server,
) -> (
    std::net::SocketAddr,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<paca::Result<()>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx, task)
}

/// Reads one HTTP/1.1 response with a content-length body (or none for HEAD).
async fn read_response(stream: &mut TcpStream, head_request: bool) -> String {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).await.unwrap();
        buf.push(byte[0]);
    }
    let head = String::from_utf8(buf).unwrap();
    let length: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(|v| v.trim().parse().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0u8; if head_request { 0 } else { length }];
    stream.read_exact(&mut body).await.unwrap();
    head + &String::from_utf8(body).unwrap()
}

#[tokio::test]
async fn keep_alive_and_head_over_the_wire() {
    let (addr, stop, task) =
        start(Server::bind("127.0.0.1:0").mount("localhost", App::new().get("/", hello))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let first = read_response(&mut s, false).await;
    assert!(first.starts_with("HTTP/1.1 200 OK\r\n"), "{first}");
    assert!(first.ends_with("Hello from a baseline\n"));
    s.write_all(b"HEAD / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let head = read_response(&mut s, true).await;
    assert!(
        head.to_ascii_lowercase().contains("content-length: 22\r\n"),
        "{head}"
    );
    // Same connection still answers, so HEAD sent no stray body bytes.
    s.write_all(b"GET /missing HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    assert!(
        read_response(&mut s, false)
            .await
            .starts_with("HTTP/1.1 404 Not Found\r\n")
    );
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn several_hosts_route_by_host_and_421_otherwise() {
    async fn a(_: Context) -> &'static str {
        "a"
    }
    async fn b(_: Context) -> &'static str {
        "b"
    }
    let server = Server::bind("127.0.0.1:0")
        .mount("a.test", App::new().get("/", a))
        .mount("B.test", App::new().get("/", b));
    let (addr, stop, task) = start(server).await;
    for (host, want) in [
        ("a.test", "200 OK"),
        ("b.test:8080", "200 OK"),
        ("c.test", "421 Misdirected Request"),
    ] {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let r = read_response(&mut s, false).await;
        assert!(
            r.starts_with(&format!("HTTP/1.1 {want}\r\n")),
            "{host}: {r}"
        );
    }
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn graceful_shutdown_finishes_open_requests() {
    let (addr, stop, task) =
        start(Server::bind("127.0.0.1:0").mount("x", App::new().get("/slow", slow))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.send(()).unwrap();
    let r = read_response(&mut s, false).await;
    assert!(r.ends_with("slow done"), "{r}");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "listener should be closed"
    );
}

#[test]
fn start_up_errors_are_reported_together() {
    async fn h(_: Context) -> &'static str {
        ""
    }
    let err = Server::bind("not-an-address")
        .mount("x", App::new().get("/", h).get("/", h))
        .run()
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("invalid listen address"), "{text}");
    assert!(text.contains("registered twice"), "{text}");
    let err = Server::bind("127.0.0.1:0").run().unwrap_err();
    assert!(err.to_string().contains("no app is mounted"));
}

#[test]
fn config_rejects_unknown_keys() {
    let ok = Server::from_toml(
        "[server]\nlisten = \"127.0.0.1:0\"\n[limits]\nrequest_body_bytes = 10\n",
    );
    assert!(ok.is_ok());
    let err = Server::from_toml("[server]\nlisten = \"127.0.0.1:0\"\nlisen = 1\n")
        .err()
        .unwrap();
    assert!(err.to_string().contains("invalid configuration"), "{err}");
}

#[tokio::test]
async fn request_ids_are_unique_and_nonzero() {
    async fn id(ctx: Context) -> String {
        ctx.request_id().to_string()
    }
    let (addr, stop, task) =
        start(Server::bind("127.0.0.1:0").mount("x", App::new().get("/", id))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..20 {
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let r = read_response(&mut s, false).await;
        let id: u64 = r.rsplit("\r\n\r\n").next().unwrap().parse().unwrap();
        assert_ne!(id, 0);
        assert!(seen.insert(id), "duplicate request id {id}");
    }
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn static_file_streams_over_the_wire() {
    let dir = std::env::temp_dir().join(format!("paca-wire-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data: Vec<u8> = (0..1024 * 1024 + 7).map(|i| (i * 7 % 256) as u8).collect();
    std::fs::write(dir.join("big.bin"), &data).unwrap();
    let (addr, stop, task) =
        start(Server::bind("127.0.0.1:0").mount("x", App::new().static_dir("/f", &dir))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /f/big.bin HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut byte).await.unwrap();
        buf.push(byte[0]);
    }
    let head = String::from_utf8(buf).unwrap().to_ascii_lowercase();
    assert!(head.contains("content-length: 1048583\r\n"), "{head}");
    let mut body = vec![0u8; data.len()];
    s.read_exact(&mut body).await.unwrap();
    assert!(body == data, "streamed bytes differ");
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
