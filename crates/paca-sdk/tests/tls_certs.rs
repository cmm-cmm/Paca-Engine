//! Several certificates chosen by SNI, and certificate reload without a
//! restart. Runs with `--features tls`.

use paca::{App, Context, Server};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("paca-tlsc-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// Writes `<stem>.pem` and `<stem>.key` for these names; returns the DER.
fn issue(dir: &Path, stem: &str, names: &[&str]) -> CertificateDer<'static> {
    let names = names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    let key = rcgen::generate_simple_self_signed(names).unwrap();
    std::fs::write(
        dir.join(format!("{stem}.key")),
        key.signing_key.serialize_pem(),
    )
    .unwrap();
    std::fs::write(dir.join(format!("{stem}.pem")), key.cert.pem()).unwrap();
    key.cert.der().clone()
}

fn connector(trust: &CertificateDer<'static>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(trust.clone()).unwrap();
    let config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

/// One HTTPS GET; `Err` when the handshake fails (wrong certificate).
async fn get(
    addr: std::net::SocketAddr,
    name: &str,
    trust: &CertificateDer<'static>,
) -> Result<String, String> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let server_name = ServerName::try_from(name.to_owned()).unwrap();
    let mut tls = connector(trust)
        .connect(server_name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    tls.write_all(b"GET / HTTP/1.1\r\nHost: any\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    tls.read_to_string(&mut out)
        .await
        .map_err(|e| e.to_string())?;
    Ok(out)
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

fn app() -> App {
    App::new().get("/", |_c: Context| async { "ok" })
}

#[tokio::test]
async fn sni_picks_the_covering_certificate_and_falls_back_to_the_first() {
    let d = dir("sni");
    let a = issue(&d.0, "a", &["a.test", "127.0.0.1"]);
    let b = issue(&d.0, "b", &["b.test", "*.wild.test"]);
    let server = Server::bind("127.0.0.1:0")
        .tls(d.0.join("a.pem"), d.0.join("a.key"))
        .tls(d.0.join("b.pem"), d.0.join("b.key"))
        .mount("any", app());
    let (addr, _stop) = start(server).await;

    assert!(get(addr, "a.test", &a).await.unwrap().ends_with("ok"));
    assert!(get(addr, "b.test", &b).await.unwrap().ends_with("ok"));
    assert!(get(addr, "x.wild.test", &b).await.unwrap().ends_with("ok"));
    // No SNI (IP address): the first pair.
    assert!(get(addr, "127.0.0.1", &a).await.unwrap().ends_with("ok"));
    // A name no pair covers gets the first pair too, which b's client rejects.
    assert!(get(addr, "other.test", &b).await.is_err());
}

#[tokio::test]
async fn sni_list_from_paca_toml() {
    let d = dir("toml");
    let a = issue(&d.0, "a", &["a.test"]);
    let b = issue(&d.0, "b", &["b.test"]);
    let path = d.0.join("paca.toml");
    std::fs::write(
        &path,
        "[server]\nlisten = \"127.0.0.1:0\"\n\
         [[server.tls]]\ncert = \"a.pem\"\nkey = \"a.key\"\n\
         [[server.tls]]\ncert = \"b.pem\"\nkey = \"b.key\"\n",
    )
    .unwrap();
    let server = Server::from_config(&path).unwrap().mount("any", app());
    let (addr, _stop) = start(server).await;
    assert!(get(addr, "a.test", &a).await.is_ok());
    assert!(get(addr, "b.test", &b).await.is_ok());
}

#[tokio::test]
async fn renewed_certificate_is_picked_up_and_a_broken_one_is_ignored() {
    let d = dir("reload");
    let old = issue(&d.0, "site", &["localhost"]);
    let server = Server::bind("127.0.0.1:0")
        .tls(d.0.join("site.pem"), d.0.join("site.key"))
        .tls_reload(Duration::from_millis(50))
        .mount("any", app());
    let (addr, _stop) = start(server).await;
    assert!(get(addr, "localhost", &old).await.is_ok());

    let new = issue(&d.0, "site", &["localhost"]);
    let mut renewed = false;
    for _ in 0..60 {
        if get(addr, "localhost", &new).await.is_ok() {
            renewed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(renewed, "server never switched to the renewed certificate");
    assert!(get(addr, "localhost", &old).await.is_err());

    // A half-written renewal: the key no longer parses. Keep serving `new`.
    std::fs::write(d.0.join("site.key"), "not a key").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(get(addr, "localhost", &new).await.is_ok());
}

#[tokio::test]
async fn a_bad_pair_at_start_up_is_an_error() {
    let d = dir("bad");
    issue(&d.0, "a", &["a.test"]);
    issue(&d.0, "b", &["b.test"]);
    let server = Server::bind("127.0.0.1:0")
        .tls(d.0.join("a.pem"), d.0.join("b.key"))
        .mount("any", app());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = server.serve(listener, async {}).await.unwrap_err();
    assert!(err.to_string().contains("do not match"), "{err}");
}

/// HTTP/2 connections that go quiet are closed (GOAWAY) after the header
/// read timeout, like idle HTTP/1.1 keep-alive connections.
#[tokio::test]
async fn idle_http2_connection_is_closed() {
    use hyper_util::rt::{TokioExecutor, TokioIo};
    let d = dir("h2idle");
    let cert = issue(&d.0, "site", &["localhost"]);
    let server = Server::bind("127.0.0.1:0")
        .tls(d.0.join("site.pem"), d.0.join("site.key"))
        .header_read_timeout(Duration::from_millis(200))
        .mount("any", app());
    let (addr, _stop) = start(server).await;
    let mut roots = RootCertStore::empty();
    roots.add(cert).unwrap();
    let mut config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let (mut send, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
    let conn = tokio::spawn(conn);
    let request = paca::http::Request::get("https://localhost/")
        .body(http_body_util::Empty::<paca::bytes::Bytes>::new())
        .unwrap();
    assert_eq!(send.send_request(request).await.unwrap().status(), 200);
    let ended = tokio::time::timeout(Duration::from_secs(3), conn).await;
    assert!(ended.is_ok(), "idle HTTP/2 connection still open");
}
