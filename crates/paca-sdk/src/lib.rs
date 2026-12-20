//! # Paca Engine SDK
//!
//! Write the backend as plain `async fn`s; Paca owns HTTP, routing, limits
//! and the server lifecycle, in one native executable.
//!
//! ```no_run
//! use paca::{App, Context, Response, Result, Server};
//!
//! async fn hello(_ctx: Context) -> Response {
//!     Response::text("Hello Paca Engine!")
//! }
//!
//! fn main() -> Result<()> {
//!     Server::bind("127.0.0.1:8080").mount("localhost", App::new().get("/", hello)).run()
//! }
//! ```
//!
//! Status: G1 prototype. The API follows the ADR "Hợp đồng Core API" and may
//! change while G1 and G2 test it.

#![forbid(unsafe_code)]

pub use paca_core::*;

/// Run as a Windows service on Windows, [`Server::run`] elsewhere
/// (feature `service`).
#[cfg(feature = "service")]
pub use paca_service as service;
