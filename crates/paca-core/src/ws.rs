//! WebSocket over HTTP/1.1 (feature `ws`), with tokio-tungstenite.
//!
//! ```no_run
//! use paca_core::{App, ws::Message};
//! let app = App::new().websocket("/echo", |mut socket, _ctx| async move {
//!     while let Some(Ok(message)) = socket.recv().await {
//!         if message.is_text() || message.is_binary() {
//!             if socket.send(message).await.is_err() {
//!                 break;
//!             }
//!         }
//!     }
//! });
//! ```
//!
//! The socket lives in its own task: it is not bound by the request
//! deadline and is not waited for when the server drains. Writes still
//! time out when the client stops reading (the server's write timeout).

use crate::context::Context;
use crate::error::Error;
use crate::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use http::StatusCode;
use http::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use std::future::Future;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

pub use tokio_tungstenite::tungstenite::Error as WsError;
pub use tokio_tungstenite::tungstenite::Message;

/// An open WebSocket.
pub struct WebSocket(WebSocketStream<crate::upgrade::Upgraded>);

impl WebSocket {
    /// The next message; `None` once the connection is closed.
    pub async fn recv(&mut self) -> Option<Result<Message, WsError>> {
        self.0.next().await
    }

    /// Sends one message.
    pub async fn send(&mut self, message: Message) -> Result<(), WsError> {
        self.0.send(message).await
    }

    /// Sends a close frame and waits for the peer's.
    pub async fn close(mut self) -> Result<(), WsError> {
        self.0.close(None).await
    }
}

impl std::fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebSocket")
    }
}

fn has_token(value: Option<&str>, token: &str) -> bool {
    value.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
}

/// Answers a WebSocket handshake with 101 and runs `on_open` with the socket
/// once the switch is done. Not a handshake: 400; wrong version: 426.
/// Messages are capped at 16 MiB (frames at 4 MiB).
pub fn accept<S, F, Fut>(mut ctx: Context<S>, on_open: F) -> Response
where
    S: Send + Sync + 'static,
    F: FnOnce(WebSocket, Context<S>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    if ctx.method() != http::Method::GET
        || !has_token(ctx.header(UPGRADE.as_str()), "websocket")
        || !has_token(ctx.header(CONNECTION.as_str()), "upgrade")
    {
        return Error::bad_request("expected a WebSocket handshake").into_response();
    }
    if ctx.header(SEC_WEBSOCKET_VERSION.as_str()) != Some("13") {
        return Response::text("unsupported WebSocket version\n")
            .status(StatusCode::UPGRADE_REQUIRED)
            .header(SEC_WEBSOCKET_VERSION, "13");
    }
    let Some(key) = ctx.header(SEC_WEBSOCKET_KEY.as_str()) else {
        return Error::bad_request("missing Sec-WebSocket-Key").into_response();
    };
    let accept_key = derive_accept_key(key.as_bytes());
    let upgrade = match ctx.upgrade() {
        Ok(upgrade) => upgrade,
        Err(error) => return error.into_response(),
    };
    tokio::spawn(async move {
        let io = match upgrade.await {
            Ok(io) => io,
            Err(error) => {
                tracing::debug!(error = %error.message(), "WebSocket upgrade did not complete");
                return;
            }
        };
        let mut config = WebSocketConfig::default();
        config.max_message_size = Some(16 << 20);
        config.max_frame_size = Some(4 << 20);
        let stream = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
        on_open(WebSocket(stream), ctx).await;
    });
    Response::empty()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, accept_key)
}
