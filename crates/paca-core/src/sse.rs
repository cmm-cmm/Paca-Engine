//! Server-sent events: a channel whose receiving end is the response body.
//!
//! ```no_run
//! use paca_core::{Context, Response, sse};
//! async fn clock(_ctx: Context) -> Response {
//!     let (events, response) = sse::channel(16);
//!     tokio::spawn(async move {
//!         for i in 0.. {
//!             if events.send(sse::Event::data(format!("tick {i}"))).await.is_err() {
//!                 break; // the client went away
//!             }
//!             tokio::time::sleep(std::time::Duration::from_secs(1)).await;
//!         }
//!     });
//!     response
//! }
//! ```

use crate::response::Response;
use bytes::Bytes;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use http_body::Frame;
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::mpsc;

/// One event: optional name and id, and data (multi-line data is split
/// into `data:` lines as the format requires).
#[derive(Clone, Debug, Default)]
pub struct Event {
    name: Option<String>,
    id: Option<String>,
    data: String,
}

impl Event {
    /// An unnamed event carrying `data`.
    pub fn data(data: impl Into<String>) -> Self {
        Self {
            data: data.into(),
            ..Self::default()
        }
    }

    /// Sets the event name (`event:` field).
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets the event id (`id:` field), which browsers send back as
    /// `Last-Event-ID` when they reconnect.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    fn encode(&self) -> Bytes {
        let mut out = String::with_capacity(self.data.len() + 16);
        // Newlines inside name or id would start a new field; drop them.
        if let Some(name) = &self.name {
            out.push_str("event: ");
            out.push_str(&name.replace(['\r', '\n'], ""));
            out.push('\n');
        }
        if let Some(id) = &self.id {
            out.push_str("id: ");
            out.push_str(&id.replace(['\r', '\n'], ""));
            out.push('\n');
        }
        for line in self.data.split('\n') {
            out.push_str("data: ");
            out.push_str(line.strip_suffix('\r').unwrap_or(line));
            out.push('\n');
        }
        out.push('\n');
        Bytes::from(out)
    }
}

/// Sends events to one client; dropping it ends the response.
#[derive(Clone, Debug)]
pub struct Sender(mpsc::Sender<Bytes>);

/// The client disconnected (or the response was dropped).
#[derive(Debug)]
pub struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("event stream closed")
    }
}

impl std::error::Error for Closed {}

impl Sender {
    /// Queues an event, waiting while `buffer` events are already queued
    /// (backpressure from a slow client).
    pub async fn send(&self, event: Event) -> Result<(), Closed> {
        self.0.send(event.encode()).await.map_err(|_| Closed)
    }

    /// A comment line, ignored by browsers; keeps idle proxies from closing
    /// the connection.
    pub async fn keep_alive(&self) -> Result<(), Closed> {
        self.0
            .send(Bytes::from_static(b": keep-alive\n\n"))
            .await
            .map_err(|_| Closed)
    }
}

/// A `text/event-stream` response and the sender that feeds it. At most
/// `buffer` events wait in memory.
pub fn channel(buffer: usize) -> (Sender, Response) {
    let (tx, rx) = mpsc::channel(buffer.max(1));
    let response = Response::stream(EventBody(rx))
        .header(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))
        .header(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    (Sender(tx), response)
}

struct EventBody(mpsc::Receiver<Bytes>);

impl http_body::Body for EventBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|chunk| chunk.map(|b| Ok(Frame::data(b))))
    }
}

#[cfg(test)]
mod tests {
    use super::Event;

    #[test]
    fn encoding() {
        let e = Event::data("a\nb\r\nc").name("up\ndate").id("7");
        assert_eq!(
            &e.encode()[..],
            b"event: update\nid: 7\ndata: a\ndata: b\ndata: c\n\n"
        );
    }
}
