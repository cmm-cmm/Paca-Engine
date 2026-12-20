//! Paca Engine core.
//!
//! Applications use the `paca` crate (package `paca-sdk`), which re-exports
//! this one. The contract follows the ADR "Hợp đồng Core API" (2026-12-20):
//! one `Context<S>` argument per handler, typed state, `{id}`/`{*rest}`
//! routes, exact trailing-slash matching, automatic HEAD/OPTIONS/405.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod app;
mod body;
mod config;
mod context;
mod dispatch;
mod error;
mod handler;
mod middleware;
mod response;
mod router;
mod server;
pub mod sse;
mod stall;
mod static_files;
mod test_client;
#[cfg(feature = "tls")]
mod tls;
mod upgrade;
#[cfg(feature = "ws")]
pub mod ws;

pub use app::{App, Group};
pub use body::{Body, BoxError, ResponseBody};
pub use context::Context;
pub use error::{Error, Result};
pub use handler::Handler;
pub use middleware::Next;
pub use response::{IntoResponse, Response};
pub use server::Server;
pub use test_client::{TestClient, TestRequest, TestResponse};
pub use upgrade::{Upgrade, Upgraded};

/// Runs blocking or CPU-heavy work on Tokio's blocking pool, off the request threads.
pub use tokio::task::spawn_blocking;

pub use bytes;
pub use http;
pub use http::{Method, StatusCode};
#[cfg(feature = "json")]
pub use serde_json;
