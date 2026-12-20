//! Hostile or broken HTTP/1.1 input must be refused, not served (doc 03 G2
//! security negative cases). Raw bytes over a real socket.

use paca::{App, Context, Server};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn echo(mut ctx: Context) -> paca::Result<String> {
    Ok(format!("handled:{}", ctx.body_text().await?.len()))
}

async fn start(server: Server) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx)
}

fn app() -> Server {
    Server::bind("127.0.0.1:0").mount(
        "x",
        App::new()
            .post("/", echo)
            .get("/", |_c: Context| async { "ok" }),
    )
}

/// Sends `raw` and returns everything the server writes before closing (or
/// within two seconds).
async fn exchange(addr: std::net::SocketAddr, raw: &[u8]) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let _ = s.write_all(raw).await;
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn status_line(response: &str) -> &str {
    response.lines().next().unwrap_or("")
}

/// RFC 9112 6.3: Transfer-Encoding wins over Content-Length and the server
/// must close the connection afterwards. Hyper does exactly that (it drops
/// the Content-Length before the request reaches Paca), so the request
/// hidden in the body is never served.
#[tokio::test]
async fn transfer_encoding_wins_and_smuggled_request_is_not_served() {
    let (addr, _stop) = start(app()).await;
    let raw = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 30\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET / HTTP/1.1\r\nHost: x\r\n\r\n";
    let out = exchange(addr, raw).await;
    assert_eq!(out.matches("HTTP/1.1 ").count(), 1, "{out}");
    assert!(out.contains("connection: close"), "{out}");
    assert!(out.ends_with("handled:0"), "{out}");
}

#[tokio::test]
async fn conflicting_content_lengths_are_refused() {
    let (addr, _stop) = start(app()).await;
    let out = exchange(
        addr,
        b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
    )
    .await;
    assert!(!out.contains("handled"), "{out}");
    assert!(
        status_line(&out).starts_with("HTTP/1.1 400") || out.is_empty(),
        "{out}"
    );
}

#[tokio::test]
async fn garbage_request_line_and_bad_header_names_are_400() {
    let (addr, _stop) = start(app()).await;
    for raw in [
        &b"HELLO\r\n\r\n"[..],
        b"GET / HTTP/1.1\r\nHost: x\r\nBad Header: 1\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: x\r\nX: a\0b\r\n\r\n",
    ] {
        let out = exchange(addr, raw).await;
        assert!(
            status_line(&out).starts_with("HTTP/1.1 400") || out.is_empty(),
            "{:?}: {out}",
            String::from_utf8_lossy(raw)
        );
        assert!(!out.contains("\r\n\r\nok"), "{out}");
    }
}

#[tokio::test]
async fn invalid_chunk_size_is_not_handled() {
    let (addr, _stop) = start(app()).await;
    let out = exchange(
        addr,
        b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nhello\r\n0\r\n\r\n",
    )
    .await;
    assert!(!out.contains("handled:5"), "{out}");
}

#[tokio::test]
async fn oversized_head_gets_431() {
    let (addr, _stop) = start(app().header_bytes(8192)).await;
    let mut raw = b"GET / HTTP/1.1\r\nHost: x\r\nX-Big: ".to_vec();
    raw.extend(std::iter::repeat_n(b'a', 20_000));
    raw.extend_from_slice(b"\r\n\r\n");
    let out = exchange(addr, &raw).await;
    assert!(
        status_line(&out).starts_with("HTTP/1.1 431"),
        "{}",
        status_line(&out)
    );
}

#[tokio::test]
async fn slow_headers_are_cut_off() {
    let (addr, _stop) = start(app().header_read_timeout(Duration::from_millis(200))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    let started = std::time::Instant::now();
    let mut out = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut out)).await;
    assert!(read.is_ok(), "connection still open after 3 s");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let out = String::from_utf8_lossy(&out);
    assert!(
        out.is_empty() || status_line(&out).starts_with("HTTP/1.1 408"),
        "{out}"
    );
}

#[tokio::test]
async fn a_valid_request_still_works_after_the_bad_ones() {
    let (addr, _stop) = start(app()).await;
    let _ = exchange(addr, b"HELLO\r\n\r\n").await;
    let out = exchange(
        addr,
        b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
    )
    .await;
    assert!(
        out.starts_with("HTTP/1.1 200") && out.ends_with("handled:3"),
        "{out}"
    );
}

#[test]
fn header_bytes_from_paca_toml() {
    let base = "[server]\nlisten = \"127.0.0.1:0\"\n[limits]\n";
    assert!(Server::from_toml(&format!("{base}header_bytes = 16384\n")).is_ok());
    let err = Server::from_toml(&format!("{base}header_bytes = 100\n"))
        .err()
        .unwrap();
    assert!(err.to_string().contains("at least 8192"), "{err}");
    assert!(Server::from_toml(&format!("{base}write_timeout_ms = 5000\n")).is_ok());
    let err = Server::from_toml(&format!("{base}write_timeout_ms = 0\n"))
        .err()
        .unwrap();
    assert!(err.to_string().contains("write_timeout_ms"), "{err}");
}

/// The header read timeout also closes keep-alive connections that sit idle
/// between requests.
#[tokio::test]
async fn idle_keep_alive_connection_is_closed() {
    let (addr, _stop) = start(app().header_read_timeout(Duration::from_millis(200))).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0u8; 4096];
    assert!(s.read(&mut buf).await.unwrap() > 0);
    let next = tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf)).await;
    assert!(matches!(next, Ok(Ok(0))), "{next:?}");
}

/// An endless response body, so the server can only stop by giving up on
/// the client (some platforms buffer tens of MiB on loopback).
struct Endless;

impl http_body::Body for Endless {
    type Data = paca::bytes::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        static CHUNK: [u8; 64 * 1024] = [0; 64 * 1024];
        std::task::Poll::Ready(Some(Ok(http_body::Frame::data(
            paca::bytes::Bytes::from_static(&CHUNK),
        ))))
    }
}

/// A client that stops reading a response is cut off after the write
/// timeout instead of holding the connection forever.
#[tokio::test]
async fn client_that_stops_reading_is_cut_off() {
    let endless = App::new().get("/", |_c: Context| async { paca::Response::stream(Endless) });
    let server = Server::bind("127.0.0.1:0")
        .write_timeout(Duration::from_millis(300))
        .mount("x", endless);
    let (addr, _stop) = start(server).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    // Drain what the kernel buffered; a guard that works closes the
    // connection, otherwise the body never ends and the cap trips.
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0usize;
    let closed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => return true,
                Ok(n) => total += n,
            }
            if total > 512 << 20 {
                return false;
            }
        }
    })
    .await;
    assert_eq!(
        closed,
        Ok(true),
        "connection still open after {total} bytes"
    );
}
