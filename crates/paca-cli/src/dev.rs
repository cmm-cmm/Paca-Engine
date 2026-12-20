//! `paca dev`: build, run, and on every change to the Rust sources or the
//! config, rebuild and restart. A failed build leaves the last good server
//! running. Files under `public/` (and anything else read at run time) are
//! not watched: the running server picks them up from disk.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

const WATCHED: &[&str] = &["src", "Cargo.toml", "build.rs", "paca.toml"];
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
    let mut seen = snapshot(Path::new("."));
    loop {
        let started = Instant::now();
        match crate::cargo::build_binary() {
            Ok(binary) => {
                if let Some(old) = child.take() {
                    stop(old);
                }
                match start(&binary) {
                    Ok(new) => {
                        child = Some(new);
                        report_ready(started);
                    }
                    Err(error) => eprintln!("paca: {error}"),
                }
            }
            Err(error) if child.is_some() => {
                eprintln!("paca: {error}; the previous build keeps running");
            }
            Err(error) => eprintln!("paca: {error}; waiting for a change"),
        }
        seen = wait_for_change(seen, &mut child);
    }
}

/// Blocks until a watched file changes and stays unchanged for SETTLE.
fn wait_for_change(seen: Snapshot, child: &mut Option<Child>) -> Snapshot {
    loop {
        std::thread::sleep(POLL);
        if let Some(c) = child
            && let Ok(Some(status)) = c.try_wait()
        {
            eprintln!("paca: the app exited ({status}); waiting for a change");
            *child = None;
        }
        let now = snapshot(Path::new("."));
        if now != seen {
            let mut settled = now;
            loop {
                std::thread::sleep(SETTLE);
                let again = snapshot(Path::new("."));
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

fn snapshot(root: &Path) -> Snapshot {
    let mut out = Vec::new();
    for entry in WATCHED {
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

fn start(binary: &Path) -> Result<Child, String> {
    println!("$ {}", binary.display());
    Command::new(binary)
        // Apps may use it to reload templates on each request.
        .env("PACA_DEV", "1")
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", binary.display()))
}

/// Asks the app to shut down gracefully (SIGTERM on Unix), then kills it
/// if it is still running after five seconds. On Windows the process is
/// stopped directly.
fn stop(mut child: Child) {
    #[cfg(unix)]
    {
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
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits until the configured address accepts connections, then prints how
/// long the change took to become a running server.
fn report_ready(started: Instant) {
    let addr = listen_addr();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            println!(
                "paca: ready on http://{addr} ({} ms from change to first accept)",
                started.elapsed().as_millis()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    eprintln!("paca: the app is running but {addr} did not accept a connection within 15 s");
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
        let first = snapshot(&dir);
        assert_eq!(first.len(), 1);
        std::fs::write(dir.join("public/index.html"), "x").unwrap();
        assert_eq!(snapshot(&dir), first, "public/ is not watched");
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        assert_ne!(snapshot(&dir), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
