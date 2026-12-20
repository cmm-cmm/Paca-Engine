//! The `paca::access` event. Alone in its test binary: tracing caches a
//! callsite's interest when it is first hit, so another test hitting the
//! server without a subscriber could hide the events from this one.

use paca::{App, Context, Server};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn get(addr: std::net::SocketAddr, path: &str) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
}

/// Collects `paca::access` events as `field=value` strings.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if event.metadata().target() == "paca::access" {
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            self.0.lock().unwrap().push(fields.0);
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test(flavor = "current_thread")]
async fn access_log_has_one_structured_event_per_request() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    // Observed with tracing 0.1.45: without touching a callsite here first,
    // this scoped (thread-local) subscriber received no events from the
    // server's callsites.
    assert!(tracing::enabled!(target: "paca::access", tracing::Level::INFO));
    let server = Server::bind("127.0.0.1:0").mount(
        "x",
        App::new().get("/users/{id}", |_c: Context| async { "u" }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (_stop, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(server.serve(listener, async {
        let _ = rx.await;
    }));
    get(addr, "/users/7?secret=1").await;
    get(addr, "/missing").await;
    let events = capture.0.lock().unwrap().clone();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events[0].contains("method=GET"), "{}", events[0]);
    assert!(
        events[0].contains("path=/users/7 "),
        "query must stay out: {}",
        events[0]
    );
    assert!(events[0].contains("status=200"), "{}", events[0]);
    assert!(events[0].contains("request_id="), "{}", events[0]);
    assert!(events[0].contains("micros="), "{}", events[0]);
    assert!(events[1].contains("status=404"), "{}", events[1]);
}
