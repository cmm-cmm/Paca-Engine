//! `paca.toml`. Unknown keys are errors, never ignored.

use crate::error::{Error, Result};
use serde::Deserialize;
use std::net::SocketAddr;
use std::time::Duration;

pub(crate) const DEFAULT_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    pub body_limit: usize,
    pub graceful_shutdown: Duration,
    pub header_read_timeout: Duration,
    pub request_timeout: Duration,
    pub max_connections: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            body_limit: DEFAULT_BODY_LIMIT,
            graceful_shutdown: Duration::from_secs(30),
            header_read_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
            max_connections: 1024,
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
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LimitsSection {
    request_body_bytes: Option<usize>,
    header_read_timeout_ms: Option<u64>,
    request_timeout_ms: Option<u64>,
}

pub(crate) fn parse(text: &str) -> Result<(SocketAddr, Settings)> {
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
    if let Some(n) = file.server.max_connections {
        if n == 0 {
            return Err(Error::internal(
                "invalid configuration: server.max_connections must be > 0",
            ));
        }
        settings.max_connections = n;
    }
    Ok((listen, settings))
}

pub(crate) fn parse_listen(text: &str) -> Result<SocketAddr> {
    text.parse()
        .map_err(|_| Error::internal(format!("invalid listen address {text:?}: expected ip:port")))
}
