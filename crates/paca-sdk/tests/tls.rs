//! HTTPS with ALPN: HTTP/2 when the client offers h2, HTTP/1.1 otherwise.
//! Runs with `--features tls`.

use http_body_util::{BodyExt, Empty};
use hyper_util::rt::{TokioExecutor, TokioIo};
use paca::bytes::Bytes;
use paca::http;
use paca::{App, Context, Server};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

async fn scheme(ctx: Context) -> String {
    format!("{} {:?}", ctx.scheme(), ctx.host())
}

struct Certs {
    dir: PathBuf,
    der: CertificateDer<'static>,
}

impl Drop for Certs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn certs(name: &str) -> Certs {
    let key = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let dir = std::env::temp_dir().join(format!("paca-tls-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cert.pem"), key.cert.pem()).unwrap();
    std::fs::write(dir.join("key.pem"), key.signing_key.serialize_pem()).unwrap();
    Certs {
        der: key.cert.der().clone(),
        dir,
    }
}

fn connector(certs: &Certs, alpn: &[&[u8]]) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(certs.der.clone()).unwrap();
    let mut config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    TlsConnector::from(Arc::new(config))
}

async fn start(
    c: &Certs,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<paca::Result<()>>,
) {
    let server = Server::bind("127.0.0.1:0")
        .tls(c.dir.join("cert.pem"), c.dir.join("key.pem"))
        .mount("localhost", App::new().get("/", scheme));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    (addr, tx, task)
}

#[tokio::test]
async fn h2_is_negotiated_by_alpn() {
    let c = certs("h2");
    let (addr, stop, task) = start(&c).await;
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = connector(&c, &[b"h2", b"http/1.1"])
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let (mut send, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
    tokio::spawn(conn);
    for _ in 0..3 {
        let request = http::Request::get("https://localhost/")
            .body(Empty::<Bytes>::new())
            .unwrap();
        let response = send.send_request(request).await.unwrap();
        assert_eq!(response.version(), http::Version::HTTP_2);
        assert_eq!(response.status(), 200);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"https Some(\"localhost\")");
    }
    drop(send);
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn http1_over_tls_without_h2() {
    let c = certs("h1");
    let (addr, stop, task) = start(&c).await;
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut tls = connector(&c, &[])
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    tls.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200 OK\r\n"), "{out}");
    assert!(out.ends_with("https Some(\"localhost\")"), "{out}");
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn plaintext_client_on_tls_port_is_dropped() {
    let c = certs("plain");
    let (addr, stop, task) = start(&c).await;
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut buf = Vec::new();
    let _ = tcp.read_to_end(&mut buf).await;
    assert!(!String::from_utf8_lossy(&buf).contains("200 OK"));
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn bad_certificate_paths_stop_start_up() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = Server::bind("127.0.0.1:0")
        .tls("/nonexistent/cert.pem", "/nonexistent/key.pem")
        .mount("x", App::new().get("/", scheme))
        .serve(listener, std::future::pending())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("TLS certificate"), "{err}");
}

#[test]
fn tls_section_in_paca_toml_is_relative_to_the_file() {
    let c = certs("toml");
    std::fs::write(
        c.dir.join("paca.toml"),
        "[server]\nlisten = \"127.0.0.1:0\"\n[server.tls]\ncert = \"cert.pem\"\nkey = \"key.pem\"\n",
    )
    .unwrap();
    assert!(Server::from_config(c.dir.join("paca.toml")).is_ok());
}
