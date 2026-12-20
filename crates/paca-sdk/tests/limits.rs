//! Request deadline and connection limit.

use paca::{App, Context, Server, StatusCode, TestClient};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn slow_handler_gets_503_at_the_deadline_and_is_dropped() {
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let state = dropped.clone();
    let app = App::with_state(state).get("/slow", |ctx: Context<Arc<AtomicBool>>| async move {
        let _flag = Flag(ctx.state().clone());
        tokio::time::sleep(Duration::from_secs(5)).await;
        "too late"
    });
    let c = TestClient::new(app).request_timeout(Duration::from_millis(100));
    let started = Instant::now();
    let r = c.get("/slow").send().await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "handler future was not dropped"
    );
}

#[tokio::test]
async fn handlers_see_their_deadline() {
    async fn h(ctx: Context) -> String {
        let left = ctx
            .deadline()
            .map(|d| d.saturating_duration_since(Instant::now()));
        format!(
            "{}",
            left.is_some_and(|l| l <= Duration::from_secs(10) && l > Duration::ZERO)
        )
    }
    let c = TestClient::new(App::new().get("/", h)).request_timeout(Duration::from_secs(10));
    assert_eq!(c.get("/").send().await.text(), "true");
    let c = TestClient::new(App::new().get("/", h));
    assert_eq!(c.get("/").send().await.text(), "false");
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).await.unwrap();
        buf.push(byte[0]);
    }
    String::from_utf8(buf).unwrap()
}

#[tokio::test]
async fn connection_limit_holds_new_connections_until_a_slot_frees() {
    async fn ok(_: Context) -> &'static str {
        ""
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = Server::bind("127.0.0.1:0")
        .max_connections(1)
        .mount("x", App::new().get("/", ok));
    let task = tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    let request = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";

    let mut a = TcpStream::connect(addr).await.unwrap();
    a.write_all(request).await.unwrap();
    assert!(read_head(&mut a).await.starts_with("HTTP/1.1 200"));

    let mut b = TcpStream::connect(addr).await.unwrap();
    b.write_all(request).await.unwrap();
    let waited = tokio::time::timeout(Duration::from_millis(300), read_head(&mut b)).await;
    assert!(
        waited.is_err(),
        "second connection was served past the limit"
    );

    drop(a);
    let head = tokio::time::timeout(Duration::from_secs(5), read_head(&mut b))
        .await
        .unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    tx.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[test]
fn limits_come_from_paca_toml() {
    let base = "[server]\nlisten = \"127.0.0.1:0\"\n";
    assert!(
        Server::from_toml(&format!(
            "{base}max_connections = 10\n[limits]\nrequest_timeout_ms = 500\n"
        ))
        .is_ok()
    );
    for bad in [
        "max_connections = 0\n",
        "[limits]\nrequest_timeout_ms = 0\n",
    ] {
        let err = Server::from_toml(&format!("{base}{bad}")).err().unwrap();
        assert!(err.to_string().contains("must be > 0"), "{err}");
    }
}
