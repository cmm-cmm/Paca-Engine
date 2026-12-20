//! Shared payloads so both servers answer byte-for-byte the same bodies.
use serde::Serialize;

/// 22-byte body, the size of Hamster's `public/index.html` and the
/// "hello 22 B" cell in the Hamster benchmarks.
pub const HELLO: &[u8] = b"Hello from a baseline\n";

#[derive(Serialize)]
pub struct Message {
    pub message: &'static str,
    pub id: u64,
    pub ok: bool,
}

pub fn message() -> Message {
    Message { message: "Hello, World!", id: 42, ok: true }
}

pub fn addr() -> std::net::SocketAddr {
    std::env::var("BASELINE_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8080".to_owned())
        .parse()
        .expect("BASELINE_ADDR must be host:port")
}

/// 4 MiB cap on echo bodies, the same policy for both servers.
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
