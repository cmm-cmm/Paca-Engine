//! `paca dev`: build, run, and on every change to the Rust sources or the
//! config, rebuild and restart. A failed build leaves the last good server
//! running. Files under `public/` and `templates/` need no rebuild (the
//! server reads them from disk); a change there, or a finished restart,
//! reloads open browser tabs through a small event stream that the app adds
//! to its HTML pages (PACA_DEV_RELOAD).

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

const WATCHED: &[&str] = &["src", "Cargo.toml", "build.rs", "paca.toml"];
/// Read at run time: a change only reloads the browser.
const ASSETS: &[&str] = &["public", "templates"];
const POLL: Duration = Duration::from_millis(250);
/// Changes closer together than this are one change (editors write twice).
const SETTLE: Duration = Duration::from_millis(150);

pub fn run(args: &[String]) -> Result<(), String> {
    if let Some(extra) = args.first() {
        return Err(format!("unexpected argument {extra:?}"));
    }
    if !Path::new("Cargo.toml").exists() {
        return Err("no Cargo.toml here; run paca dev in the app folder".to_owned());
    }
    let mut child: Option<Child> = None;
    let mut seen = snapshot(Path::new("."), WATCHED);
    let reload = Reload::start()?;
    let mut generation = 0u32;
    loop {
        let started = Instant::now();
        match crate::cargo::build_binary(false) {
            Ok(built) => {
                generation += 1;
                let binary = match run_copy(&built, generation) {
                    Ok(path) => path,
                    Err(error) => {
                        eprintln!("paca: {error}");
                        seen = wait_for_change(seen, &mut child, &reload);
                        continue;
                    }
                };
                if let Some(old) = child.take() {
                    stop(old);
                }
                match start(&binary, &reload.url) {
                    Ok(new) => {
                        child = Some(new);
                        if report_ready(started) {
                            reload.broadcast();
                        }
                    }
                    Err(error) => eprintln!("paca: {error}"),
                }
            }
            Err(error) if child.is_some() => {
                eprintln!("paca: {error}; the previous build keeps running");
            }
            Err(error) => eprintln!("paca: {error}; waiting for a change"),
        }
        seen = wait_for_change(seen, &mut child, &reload);
    }
}

/// Windows locks a running executable, so Cargo could not replace it on the
/// next build while the old server keeps serving. Run a copy instead,
/// alternating two names so the copy in use is never the one overwritten.
/// Elsewhere the built binary runs in place.
fn run_copy(built: &Path, generation: u32) -> Result<PathBuf, String> {
    if !cfg!(windows) {
        return Ok(built.to_path_buf());
    }
    let dir = built
        .parent()
        .ok_or("cannot find the build folder")?
        .join("paca-dev");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = built.file_stem().and_then(|s| s.to_str()).unwrap_or("app");
    let copy = dir.join(format!("{stem}-{}.exe", generation % 2));
    std::fs::copy(built, &copy)
        .map_err(|e| format!("cannot copy the build to {}: {e}", copy.display()))?;
    Ok(copy)
}

/// Browsers listening for reloads: a plain event stream on a loopback port.
struct Reload {
    url: String,
    clients: std::sync::Arc<std::sync::Mutex<Vec<TcpStream>>>,
}

impl Reload {
    fn start() -> Result<Self, String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("cannot open the live-reload port: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let clients = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let accepted = clients.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Some(stream) = answer(stream) {
                    accepted.lock().unwrap().push(stream);
                }
            }
        });
        Ok(Self {
            url: format!("http://{addr}/"),
            clients,
        })
    }

    fn broadcast(&self) {
        use std::io::Write;
        self.clients
            .lock()
            .unwrap()
            .retain_mut(|c| c.write_all(b"data: reload\n\n").is_ok());
    }
}

/// Reads the request head and answers with an open event stream.
fn answer(mut stream: TcpStream) -> Option<TcpStream> {
    use std::io::{BufRead, BufReader, Write};
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\naccess-control-allow-origin: *\r\n\r\n: connected\n\n",
        )
        .ok()?;
    Some(stream)
}

/// Blocks until a watched file changes and stays unchanged for SETTLE.
fn wait_for_change(seen: Snapshot, child: &mut Option<Child>, reload: &Reload) -> Snapshot {
    let mut assets = snapshot(Path::new("."), ASSETS);
    loop {
        std::thread::sleep(POLL);
        if let Some(c) = child
            && let Ok(Some(status)) = c.try_wait()
        {
            eprintln!("paca: the app exited ({status}); waiting for a change");
            *child = None;
        }
        let now_assets = snapshot(Path::new("."), ASSETS);
        if now_assets != assets {
            assets = now_assets;
            println!("paca: page files changed, reloading browsers");
            reload.broadcast();
        }
        let now = snapshot(Path::new("."), WATCHED);
        if now != seen {
            let mut settled = now;
            loop {
                std::thread::sleep(SETTLE);
                let again = snapshot(Path::new("."), WATCHED);
                if again == settled {
                    println!("paca: change detected, rebuilding");
                    return settled;
                }
                settled = again;
            }
        }
    }
}

/// Modification time and size of every watched file, sorted by path.
type Snapshot = Vec<(PathBuf, Option<SystemTime>, u64)>;

fn snapshot(root: &Path, entries: &[&str]) -> Snapshot {
    let mut out = Vec::new();
    for entry in entries {
        collect(&root.join(entry), &mut out);
    }
    out.sort();
    out
}

fn collect(path: &Path, out: &mut Snapshot) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                collect(&entry.path(), out);
            }
        }
    } else {
        out.push((path.to_path_buf(), meta.modified().ok(), meta.len()));
    }
}

fn start(binary: &Path, reload_url: &str) -> Result<Child, String> {
    println!("$ {}", binary.display());
    Command::new(binary)
        // Apps may use it to reload templates on each request.
        .env("PACA_DEV", "1")
        .env("PACA_DEV_RELOAD", reload_url)
        // Closing the app's stdin asks Paca for a graceful stop (see `stop`).
        .env("PACA_DEV_STOP", "stdin")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", binary.display()))
}

/// Asks the app to shut down gracefully, so requests in flight finish, then
/// kills it if it is still running after five seconds. Closing its stdin is
/// the request on every OS (`PACA_DEV_STOP=stdin`, read by `Server::run`);
/// Unix also gets SIGTERM, for apps that start the server another way.
/// If `paca dev` itself ends, the pipe closes and the app stops too.
fn stop(mut child: Child) {
    drop(child.stdin.take());
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits until the configured address accepts connections, then prints how
/// long the change took to become a running server.
fn report_ready(started: Instant) -> bool {
    let addr = listen_addr();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            println!(
                "paca: ready on http://{addr} ({} ms from change to first accept)",
                started.elapsed().as_millis()
            );
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    eprintln!("paca: the app is running but {addr} did not accept a connection within 15 s");
    false
}

/// `[server] listen` from `paca.toml`, with wildcard addresses turned into
/// loopback for the readiness check; 127.0.0.1:8080 otherwise.
pub fn listen_addr() -> SocketAddr {
    let text = std::fs::read_to_string("paca.toml").unwrap_or_default();
    parse_listen(&text).unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8080)))
}

fn parse_listen(text: &str) -> Option<SocketAddr> {
    let value: toml::Value = toml::from_str(text).ok()?;
    let listen = value.get("server")?.get("listen")?.as_str()?;
    let mut addr = listen.to_socket_addrs().ok()?.next()?;
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    Some(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_address_for_readiness() {
        let a = parse_listen("[server]\nlisten = \"0.0.0.0:9000\"\n").unwrap();
        assert_eq!(a, SocketAddr::from(([127, 0, 0, 1], 9000)));
        let b = parse_listen("[server]\nlisten = \"[::]:9001\"\n").unwrap();
        assert!(b.ip().is_loopback() && b.port() == 9001);
        assert_eq!(parse_listen("nonsense"), None);
    }

    #[test]
    fn snapshot_sees_edits_and_new_files() {
        let dir = std::env::temp_dir().join(format!("paca-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::create_dir_all(dir.join("public")).unwrap();
        let first = snapshot(&dir, WATCHED);
        assert_eq!(first.len(), 1);
        std::fs::write(dir.join("public/index.html"), "x").unwrap();
        assert_eq!(snapshot(&dir, WATCHED), first, "public/ is not watched");
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        assert_ne!(snapshot(&dir, WATCHED), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
