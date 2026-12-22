//! Fault tolerance (doc 05 §6): what happens when a handler, a body, a client
//! or the disk misbehaves. In every case the server keeps serving other
//! requests and releases what the failed request held.

use http_body::{Body as HttpBody, Frame};
use paca::bytes::Bytes;
use paca::{App, Context, Response, Server};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn start(server: Server) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx)
}

/// One request with `Connection: close`; the whole raw response.
async fn get(addr: std::net::SocketAddr, path: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

async fn wait_until(what: &str, limit: Duration, check: impl Fn() -> bool) {
    let end = Instant::now() + limit;
    while !check() {
        assert!(Instant::now() < end, "timed out waiting: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Sets the flag when dropped: proves a body or handler was released.
struct Released(Arc<AtomicBool>);
impl Drop for Released {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A response body that yields `chunks` 64 KiB chunks (forever with `None`),
/// then panics if `panic_after` is set.
struct TestBody {
    sent: usize,
    chunks: Option<usize>,
    panic_after: bool,
    _released: Released,
}

impl HttpBody for TestBody {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut TaskContext<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Self::Error>>> {
        if self.chunks.is_some_and(|n| self.sent >= n) {
            if self.panic_after {
                panic!("body bug after {} chunks", self.sent);
            }
            return Poll::Ready(None);
        }
        self.sent += 1;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from(vec![b'x'; 64 * 1024])))))
    }
}

fn body_route(chunks: Option<usize>, panic_after: bool, flag: Arc<AtomicBool>) -> App {
    App::new()
        .get("/body", move |_c: Context| {
            let body = TestBody {
                sent: 0,
                chunks,
                panic_after,
                _released: Released(flag.clone()),
            };
            async move { Response::stream(body) }
        })
        .get("/ok", |_c: Context| async { "ok" })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn body_panic_after_the_headers_closes_only_that_connection() {
    let released = Arc::new(AtomicBool::new(false));
    let app = body_route(Some(2), true, released.clone());
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app)).await;
    let out = get(addr, "/body").await;
    assert!(
        out.starts_with("HTTP/1.1 200"),
        "{}",
        &out[..out.len().min(80)]
    );
    // Chunked, cut off: the terminating zero-length chunk never arrives.
    assert!(!out.ends_with("0\r\n\r\n"), "body looked complete");
    wait_until("body released", Duration::from_secs(5), || {
        released.load(Ordering::SeqCst)
    })
    .await;
    for _ in 0..3 {
        assert!(get(addr, "/ok").await.ends_with("\r\n\r\nok"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_leaving_mid_download_releases_the_body() {
    let released = Arc::new(AtomicBool::new(false));
    let app = body_route(None, false, released.clone());
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app)).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /body HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0;
    while got < 1 << 20 {
        got += s.read(&mut buf).await.unwrap();
    }
    drop(s);
    wait_until("endless body dropped", Duration::from_secs(5), || {
        released.load(Ordering::SeqCst)
    })
    .await;
    assert!(get(addr, "/ok").await.ends_with("\r\n\r\nok"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_leaving_mid_upload_ends_the_handler() {
    let finished = Arc::new(AtomicUsize::new(0));
    let f = finished.clone();
    let app = App::new()
        .post("/up", move |mut ctx: Context| {
            let f = f.clone();
            async move {
                let mut body = ctx.take_body()?;
                let outcome = loop {
                    match body.chunk().await {
                        Ok(Some(_)) => continue,
                        Ok(None) => break "complete",
                        Err(_) => break "cut off",
                    }
                };
                f.fetch_add(1, Ordering::SeqCst);
                Ok::<_, paca::Error>(outcome)
            }
        })
        .get("/ok", |_c: Context| async { "ok" });
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app)).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "POST /up HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
        10 << 20
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(&vec![1u8; 1 << 20]).await.unwrap();
    drop(s);
    wait_until("upload handler finished", Duration::from_secs(5), || {
        finished.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(get(addr, "/ok").await.ends_with("\r\n\r\nok"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_handler_is_released_when_the_client_leaves_or_the_deadline_passes() {
    let released = Arc::new(AtomicBool::new(false));
    let flag = released.clone();
    let app = App::new()
        .get("/stuck", move |_c: Context| {
            let guard = Released(flag.clone());
            async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                drop(guard);
                "late"
            }
        })
        .get("/ok", |_c: Context| async { "ok" });
    let server = Server::bind("127.0.0.1:0")
        .request_timeout(Duration::from_millis(500))
        .mount("x", app);
    let (addr, _stop) = start(server).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /stuck HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    drop(s);
    wait_until("stuck handler dropped", Duration::from_secs(5), || {
        released.load(Ordering::SeqCst)
    })
    .await;
    assert!(get(addr, "/ok").await.ends_with("\r\n\r\nok"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_header_clients_cannot_hold_every_connection_slot() {
    let app = App::new().get("/ok", |_c: Context| async { "ok" });
    let server = Server::bind("127.0.0.1:0")
        .max_connections(4)
        .header_read_timeout(Duration::from_millis(300))
        .mount("x", app);
    let (addr, _stop) = start(server).await;
    // Four clients take every slot and dribble a request line, never ending
    // the head.
    let mut slow = Vec::new();
    for _ in 0..4 {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /ok HTTP/1.1\r\nHost: x\r\n")
            .await
            .unwrap();
        slow.push(s);
    }
    let started = Instant::now();
    let out = get(addr, "/ok").await;
    assert!(out.ends_with("\r\n\r\nok"), "{out}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited {:?} for a slot",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_files_that_vanish_or_shrink_do_not_break_the_server() {
    let dir = std::env::temp_dir().join(format!("paca-faults-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("gone.txt"), "soon gone").unwrap();
    std::fs::write(dir.join("big.bin"), vec![3u8; 8 << 20]).unwrap();
    let app = App::new()
        .static_dir("/files", &dir)
        .get("/ok", |_c: Context| async { "ok" });
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app)).await;

    assert!(get(addr, "/files/gone.txt").await.ends_with("soon gone"));
    std::fs::remove_file(dir.join("gone.txt")).unwrap();
    assert!(
        get(addr, "/files/gone.txt")
            .await
            .starts_with("HTTP/1.1 404")
    );

    // A file replaced by a directory of the same name: the directory rules
    // apply (redirect to the slash form, or not found), never a 500.
    std::fs::create_dir(dir.join("gone.txt")).unwrap();
    let out = get(addr, "/files/gone.txt").await;
    assert!(
        ["HTTP/1.1 308", "HTTP/1.1 404", "HTTP/1.1 403"]
            .iter()
            .any(|s| out.starts_with(s)),
        "{}",
        &out[..out.len().min(80)]
    );

    // The file shrinks while it is being sent: the response is cut short
    // (Content-Length was already sent), never padded or hung.
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /files/big.bin HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut first = vec![0u8; 64 * 1024];
    let n = s.read(&mut first).await.unwrap();
    assert!(String::from_utf8_lossy(&first[..n]).starts_with("HTTP/1.1 200"));
    std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join("big.bin"))
        .unwrap()
        .set_len(1 << 20)
        .unwrap();
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut rest)).await;
    assert!(read.is_ok(), "download hung after the file shrank");
    assert!(
        n + rest.len() < (8 << 20),
        "got a full 8 MiB from a 1 MiB file"
    );

    assert!(get(addr, "/ok").await.ends_with("\r\n\r\nok"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Set in the child process of `abort_in_a_handler_ends_the_process`.
const ABORT_CHILD: &str = "PACA_FAULTS_ABORT_CHILD";

#[test]
fn abort_child() {
    // Only does something when started by the test below.
    let Ok(port_file) = std::env::var(ABORT_CHILD) else {
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(
        &port_file,
        listener.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    let app = App::new()
        .get("/abort", |_c: Context| async {
            std::process::abort();
            #[allow(unreachable_code)]
            "unreachable"
        })
        .get("/ok", |_c: Context| async { "ok" });
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        listener.set_nonblocking(true).unwrap();
        let listener = TcpListener::from_std(listener).unwrap();
        Server::bind("127.0.0.1:0")
            .mount("x", app)
            .serve(listener, std::future::pending())
            .await
    })
    .unwrap();
}

/// `abort` (or `panic = "abort"`) is not recoverable inside the process: the
/// process must end so a supervisor (systemd `Restart=on-failure`, the
/// Windows service recovery that `paca init` sets up) starts a fresh one.
#[test]
fn abort_in_a_handler_ends_the_process() {
    let port_file = std::env::temp_dir().join(format!("paca-abort-{}.port", std::process::id()));
    let _ = std::fs::remove_file(&port_file);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "abort_child", "--nocapture", "--test-threads=1"])
        .env(ABORT_CHILD, &port_file)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let port: u16 = loop {
        if let Some(p) = std::fs::read_to_string(&port_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            break p;
        }
        assert!(Instant::now() < end, "child never started");
        std::thread::sleep(Duration::from_millis(50));
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    let ok = rt.block_on(get(addr, "/ok"));
    assert!(ok.ends_with("\r\n\r\nok"), "{ok}");
    let _ = rt.block_on(get(addr, "/abort"));
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            panic!("process kept running after abort");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!status.success(), "abort exited with success");
    let _ = std::fs::remove_file(&port_file);
}
