//! Streaming over a real socket (doc 03 G2): uploads of 1, 10 and 100 MiB
//! read chunk by chunk, a 100 MiB static download, server-sent events.

use paca::{App, Context, Result, Server, sse};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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

/// Counts the body without keeping it; reports the largest chunk.
async fn count(mut ctx: Context) -> Result<String> {
    let mut body = ctx.take_body()?;
    let (mut total, mut largest) = (0usize, 0usize);
    while let Some(chunk) = body.chunk().await? {
        total += chunk.len();
        largest = largest.max(chunk.len());
    }
    Ok(format!("{total} {largest}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_uploads_stream_in_small_chunks() {
    let (addr, _stop) =
        start(Server::bind("127.0.0.1:0").mount("x", App::new().post("/", count))).await;
    let block = vec![7u8; 1 << 20];
    for mib in [1usize, 10, 100] {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            mib << 20
        );
        s.write_all(head.as_bytes()).await.unwrap();
        for _ in 0..mib {
            s.write_all(&block).await.unwrap();
        }
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let body = out.rsplit("\r\n\r\n").next().unwrap();
        let mut parts = body.split(' ');
        let total: usize = parts.next().unwrap().parse().unwrap();
        let largest: usize = parts.next().unwrap().parse().unwrap();
        assert_eq!(total, mib << 20, "{mib} MiB");
        assert!(largest <= 1 << 20, "{mib} MiB: chunk of {largest} bytes");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hundred_mib_static_download() {
    let dir = std::env::temp_dir().join(format!("paca-big-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let size = 100usize << 20;
    std::fs::write(dir.join("big.bin"), vec![1u8; size]).unwrap();
    let server = Server::bind("127.0.0.1:0").mount("x", App::new().static_dir("/", &dir));
    let (addr, _stop) = start(server).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /big.bin HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut reader = BufReader::new(s);
    let mut line = String::new();
    let mut length = 0usize;
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
            length = v.trim().parse().unwrap();
        }
    }
    assert_eq!(length, size);
    let mut buf = vec![0u8; 1 << 16];
    let mut got = 0usize;
    loop {
        let n = reader.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        got += n;
    }
    assert_eq!(got, size);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn server_sent_events_arrive_and_end_when_the_client_leaves() {
    let (gone_tx, gone_rx) = tokio::sync::oneshot::channel::<()>();
    let gone_tx = std::sync::Arc::new(std::sync::Mutex::new(Some(gone_tx)));
    let app = App::new().get("/events", move |_c: Context| {
        let (events, response) = sse::channel(4);
        let gone = gone_tx.lock().unwrap().take();
        tokio::spawn(async move {
            for i in 0u32.. {
                let e = sse::Event::data(format!("n{i}")).name("tick");
                if events.send(e).await.is_err() {
                    if let Some(g) = gone {
                        let _ = g.send(());
                    }
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        async move { response }
    });
    let (addr, _stop) = start(Server::bind("127.0.0.1:0").mount("x", app)).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /events HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut reader = BufReader::new(s);
    let mut seen = String::new();
    while !seen.contains("data: n2\n") {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        seen.push_str(&line);
    }
    assert!(
        seen.to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "{seen}"
    );
    assert!(seen.contains("event: tick\ndata: n0\n\n"), "{seen}");
    drop(reader);
    tokio::time::timeout(Duration::from_secs(5), gone_rx)
        .await
        .expect("sender never noticed the client left")
        .unwrap();
}
