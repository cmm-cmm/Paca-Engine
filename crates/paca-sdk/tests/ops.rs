//! Operations: health and readiness probes, shutdown delay. The access
//! log test lives in `access_log.rs`, alone in its binary.

use paca::{App, Context, Server};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn get(addr: std::net::SocketAddr, method: &str, path: &str, host: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

async fn start(
    server: Server,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<paca::Result<()>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx, task)
}

fn two_hosts() -> Server {
    Server::bind("127.0.0.1:0")
        .mount("a.test", App::new().get("/", |_c: Context| async { "a" }))
        .mount("b.test", App::new().get("/", |_c: Context| async { "b" }))
}

#[tokio::test]
async fn probes_answer_for_any_host_before_routing() {
    let server = two_hosts()
        .liveness_path("/livez")
        .readiness_path("/readyz");
    let (addr, _stop, _task) = start(server).await;
    for path in ["/livez", "/readyz"] {
        let out = get(addr, "GET", path, "10.0.0.7:8080").await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.contains("cache-control: no-store"), "{out}");
        assert!(out.ends_with("ok\n"), "{out}");
    }
    let head = get(addr, "HEAD", "/livez", "x").await;
    assert!(
        head.starts_with("HTTP/1.1 200") && head.ends_with("\r\n\r\n"),
        "{head}"
    );
    let post = get(addr, "POST", "/livez", "x").await;
    assert!(
        post.starts_with("HTTP/1.1 405") && post.contains("allow: GET, HEAD"),
        "{post}"
    );
    // Other paths still go through host selection.
    assert!(get(addr, "GET", "/", "x").await.starts_with("HTTP/1.1 421"));
    assert!(get(addr, "GET", "/", "a.test").await.ends_with("a"));
}

#[tokio::test]
async fn readiness_turns_503_during_the_shutdown_delay() {
    let server = two_hosts()
        .liveness_path("/livez")
        .readiness_path("/readyz")
        .shutdown_delay(Duration::from_millis(400));
    let (addr, stop, task) = start(server).await;
    stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ready = get(addr, "GET", "/readyz", "x").await;
    assert!(
        ready.starts_with("HTTP/1.1 503") && ready.ends_with("draining\n"),
        "{ready}"
    );
    assert!(
        get(addr, "GET", "/livez", "x")
            .await
            .starts_with("HTTP/1.1 200")
    );
    assert!(get(addr, "GET", "/", "b.test").await.ends_with("b"));
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("server did not stop after the delay")
        .unwrap()
        .unwrap();
    assert!(TcpStream::connect(addr).await.is_err());
}

#[test]
fn probes_and_delay_from_paca_toml() {
    let text = "[server]\nlisten = \"127.0.0.1:0\"\nshutdown_delay_ms = 100\n\
                [server.health]\nlive = \"/livez\"\nready = \"/readyz\"\n";
    assert!(Server::from_toml(text).is_ok());
    let bad = "[server]\nlisten = \"127.0.0.1:0\"\n[server.health]\nlive = \"livez\"\n";
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let err = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Server::from_toml(bad)
            .unwrap()
            .mount("x", App::new())
            .serve(listener, async {})
            .await
            .unwrap_err()
    });
    assert!(err.to_string().contains("must start with '/'"), "{err}");
}
