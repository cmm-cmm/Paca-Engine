//! `paca.toml`. Unknown keys are errors, never ignored.

use crate::error::{Error, Result};
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const DEFAULT_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    pub body_limit: usize,
    pub graceful_shutdown: Duration,
    pub header_read_timeout: Duration,
    pub request_timeout: Duration,
    pub max_connections: usize,
    pub header_bytes: usize,
    /// How often TLS files are checked for changes; zero turns it off.
    pub tls_reload: Duration,
    /// How long a write may wait on a client that stopped reading.
    pub write_timeout: Duration,
    /// Accepting continues this long after shutdown starts.
    pub shutdown_delay: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            body_limit: DEFAULT_BODY_LIMIT,
            graceful_shutdown: Duration::from_secs(30),
            header_read_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
            max_connections: 1024,
            header_bytes: 64 * 1024,
            tls_reload: Duration::from_secs(10),
            write_timeout: Duration::from_secs(30),
            shutdown_delay: Duration::ZERO,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    server: ServerSection,
    #[serde(default)]
    limits: LimitsSection,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerSection {
    listen: String,
    graceful_shutdown_ms: Option<u64>,
    max_connections: Option<usize>,
    tls_reload_ms: Option<u64>,
    shutdown_delay_ms: Option<u64>,
    tls: Option<TlsList>,
    health: Option<HealthSection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthSection {
    live: Option<String>,
    ready: Option<String>,
}

/// `[server.tls]` (one pair) or `[[server.tls]]` (several, chosen by SNI).
#[derive(Deserialize)]
#[serde(untagged)]
enum TlsList {
    One(TlsSection),
    Many(Vec<TlsSection>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsSection {
    cert: String,
    key: String,
}

/// What `paca.toml` sets.
pub(crate) struct Parsed {
    pub listen: SocketAddr,
    pub settings: Settings,
    /// Certificate and key paths, resolved against the config file's folder.
    pub tls: Vec<(PathBuf, PathBuf)>,
    /// `[server.health]` probe paths.
    pub live: Option<String>,
    pub ready: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LimitsSection {
    request_body_bytes: Option<usize>,
    header_read_timeout_ms: Option<u64>,
    request_timeout_ms: Option<u64>,
    header_bytes: Option<usize>,
    write_timeout_ms: Option<u64>,
}

pub(crate) fn parse(text: &str, base: Option<&Path>) -> Result<Parsed> {
    let file: File =
        toml::from_str(text).map_err(|e| Error::internal(format!("invalid configuration: {e}")))?;
    let listen = parse_listen(&file.server.listen)?;
    let mut settings = Settings::default();
    if let Some(ms) = file.server.graceful_shutdown_ms {
        settings.graceful_shutdown = Duration::from_millis(ms);
    }
    if let Some(bytes) = file.limits.request_body_bytes {
        settings.body_limit = bytes;
    }
    if let Some(ms) = file.limits.header_read_timeout_ms {
        if ms == 0 {
            return Err(Error::internal(
                "invalid configuration: limits.header_read_timeout_ms must be > 0",
            ));
        }
        settings.header_read_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = file.limits.request_timeout_ms {
        if ms == 0 {
            return Err(Error::internal(
                "invalid configuration: limits.request_timeout_ms must be > 0",
            ));
        }
        settings.request_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = file.limits.write_timeout_ms {
        if ms == 0 {
            return Err(Error::internal(
                "invalid configuration: limits.write_timeout_ms must be > 0",
            ));
        }
        settings.write_timeout = Duration::from_millis(ms);
    }
    if let Some(bytes) = file.limits.header_bytes {
        if bytes < 8192 {
            return Err(Error::internal(
                "invalid configuration: limits.header_bytes must be at least 8192",
            ));
        }
        settings.header_bytes = bytes;
    }
    if let Some(n) = file.server.max_connections {
        if n == 0 {
            return Err(Error::internal(
                "invalid configuration: server.max_connections must be > 0",
            ));
        }
        settings.max_connections = n;
    }
    let resolve = |p: &str| match base {
        Some(dir) if Path::new(p).is_relative() => dir.join(p),
        _ => PathBuf::from(p),
    };
    if let Some(ms) = file.server.shutdown_delay_ms {
        settings.shutdown_delay = Duration::from_millis(ms);
    }
    if let Some(ms) = file.server.tls_reload_ms {
        settings.tls_reload = Duration::from_millis(ms);
    }
    let tls = match file.server.tls {
        None => Vec::new(),
        Some(TlsList::One(t)) => vec![t],
        Some(TlsList::Many(list)) => list,
    }
    .into_iter()
    .map(|t| (resolve(&t.cert), resolve(&t.key)))
    .collect();
    let (live, ready) = file
        .server
        .health
        .map_or((None, None), |h| (h.live, h.ready));
    Ok(Parsed {
        listen,
        settings,
        tls,
        live,
        ready,
    })
}

pub(crate) fn parse_listen(text: &str) -> Result<SocketAddr> {
    text.parse()
        .map_err(|_| Error::internal(format!("invalid listen address {text:?}: expected ip:port")))
}
