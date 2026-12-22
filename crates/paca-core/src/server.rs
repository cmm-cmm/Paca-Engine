//! Connection handling (ADR §8, steps 1–3): accept → HTTP/1.1 → site by Host.

use crate::app::App;
use crate::body::Body;
use crate::config::{self, Settings};
use crate::context::{RequestInfo, request_host};
use crate::dispatch::{Site, Started, finish, start};
use crate::error::{Error, Result};
use crate::response::Response;
use crate::stall::StallGuard;
use http::StatusCode;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use std::cell::Cell;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;

/// The HTTP server: listener, limits and mounted apps.
///
/// One mounted app answers every host. With several, each answers only its
/// own host (exact, case-insensitive, port ignored) and others get 421.
pub struct Server {
    listen: Option<SocketAddr>,
    settings: Settings,
    tls: Vec<(PathBuf, PathBuf)>,
    health: Health,
    upgrades: bool,
    sites: Vec<(String, Arc<dyn Site>)>,
    errors: Vec<String>,
}

impl Server {
    /// A server listening on `addr` (`"127.0.0.1:8080"`) with default limits.
    pub fn bind(addr: &str) -> Self {
        let mut server = Self::empty();
        match config::parse_listen(addr) {
            Ok(listen) => server.listen = Some(listen),
            Err(error) => server.errors.push(error.message().to_owned()),
        }
        server
    }

    /// A server configured by a `paca.toml` file.
    pub fn from_config(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|e| {
            Error::internal(format!("cannot read {}", path.display())).with_source(e)
        })?;
        let parsed = config::parse(&text, path.parent())?;
        Ok(Self::from_parsed(parsed))
    }

    /// A server configured by `paca.toml` text (relative paths are taken
    /// from the current directory).
    pub fn from_toml(text: &str) -> Result<Self> {
        let parsed = config::parse(text, None)?;
        Ok(Self::from_parsed(parsed))
    }

    fn from_parsed(parsed: config::Parsed) -> Self {
        let mut server = Self {
            listen: Some(parsed.listen),
            settings: parsed.settings,
            tls: parsed.tls,
            ..Self::empty()
        };
        if let Some(path) = parsed.live {
            server = server.liveness_path(&path);
        }
        if let Some(path) = parsed.ready {
            server = server.readiness_path(&path);
        }
        server
    }

    fn empty() -> Self {
        Self {
            listen: None,
            settings: Settings::default(),
            tls: Vec::new(),
            health: Health::default(),
            upgrades: false,
            sites: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Largest request body [`crate::Context::body_bytes`] accepts (default 1 MiB).
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.settings.body_limit = bytes;
        self
    }

    /// Longest a handler may run before the server answers 503 and drops it
    /// (default 30 s). Read it in a handler with [`crate::Context::deadline`].
    pub fn request_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.settings.request_timeout = timeout;
        self
    }

    /// Most connections served at once (default 1024). At the limit the
    /// server stops accepting; new connections wait in the OS backlog.
    pub fn max_connections(mut self, connections: usize) -> Self {
        self.settings.max_connections = connections.max(1);
        self
    }

    /// Longest the server waits for a request's headers (default 30 s); a
    /// slow client is then disconnected. Also bounds the TLS handshake.
    pub fn header_read_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.settings.header_read_timeout = timeout;
        self
    }

    /// Largest request head (request line and headers) in bytes (default
    /// 64 KiB, at least 8 KiB); larger heads get 431.
    pub fn header_bytes(mut self, bytes: usize) -> Self {
        self.settings.header_bytes = bytes.max(8192);
        self
    }

    /// Answers `GET path` with 200 `ok` for every host, before routing: a
    /// liveness probe for load balancers and orchestrators.
    pub fn liveness_path(mut self, path: &str) -> Self {
        self.health.live = Some(self.probe_path(path));
        self
    }

    /// Answers `GET path` with 200 while serving and 503 once shutdown has
    /// started (connections still draining), for every host, before routing.
    pub fn readiness_path(mut self, path: &str) -> Self {
        self.health.ready = Some(self.probe_path(path));
        self
    }

    fn probe_path(&mut self, path: &str) -> String {
        if !path.starts_with('/') {
            self.errors
                .push(format!("probe path {path:?} must start with '/'"));
        }
        path.to_owned()
    }

    /// Allows HTTP/1.1 protocol upgrades ([`crate::Context::upgrade`]). On
    /// automatically when an app has a WebSocket route; off otherwise, since
    /// Hyper then prepares an upgrade slot for every request.
    pub fn upgrades(mut self, on: bool) -> Self {
        self.upgrades = on;
        self
    }

    /// Keeps accepting for this long after shutdown is asked for, with
    /// readiness already 503 (default 0). Then connections drain.
    pub fn shutdown_delay(mut self, delay: Duration) -> Self {
        self.settings.shutdown_delay = delay;
        self
    }

    /// How long a response write may wait for a client that stopped reading
    /// before the connection is closed (default 30 s).
    pub fn write_timeout(mut self, timeout: Duration) -> Self {
        self.settings.write_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// Serves HTTPS with this PEM certificate chain and private key; HTTP/2
    /// and HTTP/1.1 are offered by ALPN. Needs the `tls` feature.
    ///
    /// Call it again to add certificates for other names: the server picks
    /// the first whose certificate covers the name the client asks for (SNI)
    /// and otherwise the first one. Changed files are picked up without a
    /// restart (see [`Server::tls_reload`]).
    pub fn tls(mut self, cert: impl Into<PathBuf>, key: impl Into<PathBuf>) -> Self {
        self.tls.push((cert.into(), key.into()));
        self
    }

    /// How often certificate and key files are checked for changes (default
    /// 10 s; `Duration::ZERO` turns reloading off). A pair that fails to load
    /// is logged and the previous one keeps serving.
    pub fn tls_reload(mut self, every: Duration) -> Self {
        self.settings.tls_reload = every;
        self
    }

    /// Serves `app` for `host`. Route errors stop the server at start-up.
    pub fn mount<S: Send + Sync + 'static>(mut self, host: &str, app: App<S>) -> Self {
        let host = host.to_ascii_lowercase();
        if self.sites.iter().any(|(h, _)| *h == host) {
            self.errors.push(format!("host {host:?} is mounted twice"));
            return self;
        }
        match app.into_site() {
            Ok(site) => self.sites.push((host, site)),
            Err(errors) => self
                .errors
                .extend(errors.into_iter().map(|e| format!("app for {host:?}: {e}"))),
        }
        self
    }

    /// Starts a multi-thread Tokio runtime and serves until Ctrl+C or SIGTERM.
    pub fn run(self) -> Result<()> {
        self.check()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| Error::internal("cannot start the Tokio runtime").with_source(e))?;
        runtime.block_on(self.run_async())
    }

    /// Like [`Server::run`], but stops when `shutdown` completes instead of
    /// on Ctrl+C or SIGTERM (a Windows service's Stop, a test, an admin
    /// endpoint). Builds its own runtime.
    pub fn run_until(self, shutdown: impl Future<Output = ()> + Send) -> Result<()> {
        self.check()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| Error::internal("cannot start the Tokio runtime").with_source(e))?;
        runtime.block_on(self.listen_and_serve(shutdown))
    }

    /// Like [`Server::run`], inside a runtime you manage.
    pub async fn run_async(self) -> Result<()> {
        self.listen_and_serve(shutdown_signal()).await
    }

    async fn listen_and_serve(self, shutdown: impl Future<Output = ()> + Send) -> Result<()> {
        self.check()?;
        let addr = self.listen.expect("checked");
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| Error::internal(format!("cannot listen on {addr}")).with_source(e))?;
        tracing::info!(%addr, "Paca Engine listening");
        self.serve(listener, shutdown).await
    }

    /// Serves on an existing listener until `shutdown` completes, then stops
    /// accepting and drains open requests for up to the grace period.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send,
    ) -> Result<()> {
        if !self.errors.is_empty() || self.sites.is_empty() {
            self.check()?;
        }
        let settings = self.settings;
        #[cfg(feature = "tls")]
        let (tls, reloader) = self.tls_setup(settings.tls_reload)?;
        #[cfg(not(feature = "tls"))]
        if !self.tls.is_empty() {
            return Err(Error::internal(
                "TLS is configured but Paca was built without the `tls` feature",
            ));
        }
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let upgrades = self.upgrades || self.sites.iter().any(|(_, site)| site.needs_upgrades());
        let shared = Arc::new(Shared {
            single: self.sites.len() == 1,
            sites: self.sites,
            settings,
            health: self.health,
            draining: AtomicBool::new(false),
            stopping: stop_rx,
            upgrades,
        });
        LIVE_RELOAD.get_or_init(live_reload_snippet);
        let mut http1 = http1::Builder::new();
        http1
            .keep_alive(true)
            .timer(TokioTimer::new())
            .header_read_timeout(settings.header_read_timeout)
            .max_buf_size(settings.header_bytes);
        let graceful = GracefulShutdown::new();
        let slots = Arc::new(tokio::sync::Semaphore::new(settings.max_connections));
        // Readiness turns to 503 as soon as shutdown is asked for; with a
        // shutdown delay the server keeps accepting meanwhile, so a load
        // balancer can notice before connections start to close.
        let shutdown = {
            let shared = shared.clone();
            async move {
                shutdown.await;
                shared.draining.store(true, Ordering::Relaxed);
                if !settings.shutdown_delay.is_zero() {
                    tracing::info!(delay = ?settings.shutdown_delay, "shutdown requested; still accepting during the delay");
                    tokio::time::sleep(settings.shutdown_delay).await;
                }
            }
        };
        tokio::pin!(shutdown);
        loop {
            let slot = tokio::select! {
                slot = slots.clone().acquire_owned() => slot.expect("semaphore is never closed"),
                () = &mut shutdown => break,
            };
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, peer) = match accepted {
                        Ok(pair) => pair,
                        Err(error) => {
                            // EMFILE and friends: back off instead of spinning.
                            tracing::warn!(%error, "accept failed");
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            continue;
                        }
                    };
                    let _ = stream.set_nodelay(true);
                    let connection = Connection {
                        shared: shared.clone(),
                        peer,
                        http1: http1.clone(),
                        watcher: graceful.watcher(),
                    };
                    #[cfg(feature = "tls")]
                    let tls = tls.clone();
                    tokio::spawn(async move {
                        let _slot = slot;
                        #[cfg(feature = "tls")]
                        if let Some(acceptor) = tls {
                            connection.serve_tls(stream, acceptor).await;
                            return;
                        }
                        connection.serve_plain(stream).await;
                    });
                }
                () = &mut shutdown => break,
            }
        }
        drop(listener);
        let _ = stop_tx.send(true);
        #[cfg(feature = "tls")]
        if let Some(reloader) = reloader {
            reloader.abort();
        }
        tokio::select! {
            () = graceful.shutdown() => {}
            () = tokio::time::sleep(settings.graceful_shutdown) => {
                tracing::warn!("grace period over; closing remaining connections");
            }
        }
        Ok(())
    }

    /// Loads the certificates, builds the acceptor and starts the task that
    /// reloads changed files.
    #[cfg(feature = "tls")]
    #[allow(clippy::type_complexity)]
    fn tls_setup(
        &self,
        reload_every: Duration,
    ) -> Result<(
        Option<tokio_rustls::TlsAcceptor>,
        Option<tokio::task::JoinHandle<()>>,
    )> {
        if self.tls.is_empty() {
            return Ok((None, None));
        }
        let files: Vec<crate::tls::TlsFiles> = self
            .tls
            .iter()
            .map(|(cert, key)| crate::tls::TlsFiles {
                cert: cert.clone(),
                key: key.clone(),
            })
            .collect();
        let store = crate::tls::CertStore::load(&files).map_err(Error::internal)?;
        let acceptor = store.acceptor().map_err(Error::internal)?;
        let reloader = (!reload_every.is_zero()).then(|| {
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(reload_every);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                tick.tick().await;
                loop {
                    tick.tick().await;
                    let store = store.clone();
                    let _ = tokio::task::spawn_blocking(move || store.reload_changed()).await;
                }
            })
        });
        Ok((Some(acceptor), reloader))
    }

    fn check(&self) -> Result<()> {
        let mut errors = self.errors.clone();
        if self.sites.is_empty() {
            errors.push("no app is mounted".to_owned());
        }
        if self.listen.is_none() && errors.is_empty() {
            errors.push("no listen address".to_owned());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Error::internal(format!(
                "server not started:\n  - {}",
                errors.join("\n  - ")
            )))
        }
    }
}

struct Shared {
    sites: Vec<(String, Arc<dyn Site>)>,
    single: bool,
    settings: Settings,
    health: Health,
    /// Set once shutdown starts: readiness turns to 503 while connections
    /// drain.
    draining: AtomicBool,
    /// Turns true when the server stops accepting; HTTP/2 connections, which
    /// manage their own graceful shutdown, listen to it.
    stopping: tokio::sync::watch::Receiver<bool>,
    /// HTTP/1.1 protocol upgrades (WebSocket) are on: some mounted app has a
    /// WebSocket route, or [`Server::upgrades`] turned them on.
    upgrades: bool,
}

/// Set by `paca dev` (PACA_DEV_RELOAD): a script added to HTML pages that
/// reloads the browser after each rebuild. Process-wide like the variable,
/// so request futures read it without capturing anything.
static LIVE_RELOAD: std::sync::OnceLock<Option<bytes::Bytes>> = std::sync::OnceLock::new();

/// The live-reload snippet for `PACA_DEV_RELOAD=http://127.0.0.1:<port>/`.
/// Anything else is ignored, so the variable cannot inject arbitrary markup.
fn live_reload_snippet() -> Option<bytes::Bytes> {
    let snippet = reload_snippet_for(&std::env::var("PACA_DEV_RELOAD").ok()?)?;
    tracing::info!("live reload on (paca dev)");
    Some(snippet)
}

fn reload_snippet_for(value: &str) -> Option<bytes::Bytes> {
    let addr: SocketAddr = value
        .strip_prefix("http://")?
        .trim_end_matches('/')
        .parse()
        .ok()?;
    if !addr.ip().is_loopback() {
        return None;
    }
    Some(bytes::Bytes::from(format!(
        "<script>new EventSource(\"http://{addr}/\").onmessage=()=>location.reload()</script>"
    )))
}

/// Built-in probe paths, answered for every host before routing.
#[derive(Clone, Default)]
struct Health {
    live: Option<String>,
    ready: Option<String>,
}

/// What the access log needs, captured only when someone listens.
struct AccessLog {
    method: http::Method,
    path: String,
    version: http::Version,
    peer: SocketAddr,
    request_id: u64,
    started: std::time::Instant,
}

impl AccessLog {
    fn emit(self, status: StatusCode) {
        tracing::info!(
            target: "paca::access",
            method = %self.method,
            path = %self.path,
            version = ?self.version,
            status = status.as_u16(),
            micros = u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX),
            peer = %self.peer,
            request_id = self.request_id,
            "request"
        );
    }
}

impl Shared {
    fn select(&self, request: &http::Request<Incoming>) -> Option<&Arc<dyn Site>> {
        if self.single {
            return Some(&self.sites[0].1);
        }
        let host = request_host(request.headers(), request.uri())?;
        self.sites
            .iter()
            .find(|(h, _)| h.eq_ignore_ascii_case(host))
            .map(|(_, s)| s)
    }

    fn probe(&self, request: &http::Request<Incoming>) -> Option<Response> {
        let path = request.uri().path();
        let live = self.health.live.as_deref() == Some(path);
        let ready = self.health.ready.as_deref() == Some(path);
        if !live && !ready {
            return None;
        }
        let method = request.method();
        if method != http::Method::GET && method != http::Method::HEAD {
            return Some(
                Response::empty()
                    .status(StatusCode::METHOD_NOT_ALLOWED)
                    .header(http::header::ALLOW, "GET, HEAD"),
            );
        }
        let response = if ready && self.draining.load(Ordering::Relaxed) {
            Response::text("draining\n").status(StatusCode::SERVICE_UNAVAILABLE)
        } else {
            Response::text("ok\n")
        };
        Some(response.header(http::header::CACHE_CONTROL, "no-store"))
    }

    fn start(
        &self,
        request: http::Request<Incoming>,
        peer: SocketAddr,
        secure: bool,
    ) -> (Started, Option<Box<AccessLog>>) {
        let request_id = next_request_id();
        let log = tracing::enabled!(target: "paca::access", tracing::Level::INFO).then(|| {
            Box::new(AccessLog {
                method: request.method().clone(),
                path: request.uri().path().to_owned(),
                version: request.version(),
                peer,
                request_id,
                started: std::time::Instant::now(),
            })
        });
        let probed = (self.health.live.is_some() || self.health.ready.is_some())
            .then(|| self.probe(&request))
            .flatten();
        if let Some(response) = probed {
            return (Started::ready(response), log);
        }
        let Some(site) = self.select(&request) else {
            let misdirected =
                Response::text("Misdirected Request\n").status(StatusCode::MISDIRECTED_REQUEST);
            return (Started::ready(misdirected), log);
        };
        let info = RequestInfo {
            peer: Some(peer),
            secure,
            request_id,
            body_limit: self.settings.body_limit,
            deadline: Some(std::time::Instant::now() + self.settings.request_timeout),
        };
        (start(site.as_ref(), request.map(Body::incoming), info), log)
    }
}

/// One accepted connection and what serving it needs.
struct Connection {
    shared: Arc<Shared>,
    peer: SocketAddr,
    http1: http1::Builder,
    watcher: hyper_util::server::graceful::Watcher,
}

impl Connection {
    /// One Arc clone per connection. Routing runs synchronously in the
    /// closure; the returned future owns what it needs, so requests touch no
    /// shared reference count.
    fn service(
        &self,
        secure: bool,
    ) -> impl hyper::service::Service<
        http::Request<Incoming>,
        Response = http::Response<crate::body::ResponseBody>,
        Error = Infallible,
        Future = impl Future<
            Output = std::result::Result<http::Response<crate::body::ResponseBody>, Infallible>,
        > + Send
                 + 'static,
    > + Clone
    + Send
    + 'static {
        let shared = self.shared.clone();
        let peer = self.peer;
        service_fn(move |request: http::Request<Incoming>| {
            let (started, log) = shared.start(request, peer, secure);
            async move {
                let mut response = finish(started).await;
                if let Some(Some(snippet)) = LIVE_RELOAD.get() {
                    response.inject_html(snippet);
                }
                if let Some(log) = log {
                    log.emit(response.status_code());
                }
                Ok::<_, Infallible>(response.into_http_response())
            }
        })
    }

    async fn serve_plain(self, stream: tokio::net::TcpStream) {
        let service = self.service(false);
        let stream = StallGuard::new(stream, self.shared.settings.write_timeout);
        let connection = self.http1.serve_connection(TokioIo::new(stream), service);
        let result = if self.shared.upgrades {
            let _watcher = self.watcher;
            serve_h1(connection.with_upgrades(), self.shared.stopping.clone()).await
        } else {
            self.watcher.watch(connection).await
        };
        if let Err(error) = result {
            tracing::debug!(%error, peer = %self.peer, "connection ended with an error");
        }
    }

    #[cfg(feature = "tls")]
    async fn serve_tls(self, stream: tokio::net::TcpStream, acceptor: tokio_rustls::TlsAcceptor) {
        let handshake = tokio::time::timeout(
            self.shared.settings.header_read_timeout,
            acceptor.accept(StallGuard::new(stream, self.shared.settings.write_timeout)),
        );
        let stream = match handshake.await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::debug!(%error, peer = %self.peer, "TLS handshake failed");
                return;
            }
            Err(_) => {
                tracing::debug!(peer = %self.peer, "TLS handshake timed out");
                return;
            }
        };
        let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
        let service = self.service(true);
        let io = TokioIo::new(stream);
        let result = if h2 {
            let mut builder =
                hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new());
            builder.timer(TokioTimer::new()).max_header_list_size(
                u32::try_from(self.shared.settings.header_bytes).unwrap_or(u32::MAX),
            );
            // HTTP/2 has no idle timeout in Hyper: count requests here and
            // send GOAWAY (graceful) after a quiet header_read_timeout.
            // In-flight streams still finish. The watcher only keeps the
            // server's drain waiting for this connection.
            let activity = Arc::new(H2Activity::default());
            let counted = {
                let activity = activity.clone();
                service_fn(move |request: http::Request<Incoming>| {
                    activity.started.fetch_add(1, Ordering::Relaxed);
                    activity.in_flight.fetch_add(1, Ordering::Relaxed);
                    let guard = InFlight(activity.clone());
                    let response = hyper::service::Service::call(&service, request);
                    async move {
                        let _guard = guard;
                        response.await
                    }
                })
            };
            let _watcher = self.watcher;
            let connection = builder.serve_connection(io, counted);
            serve_h2(
                connection,
                &activity,
                self.shared.settings.header_read_timeout,
                self.shared.stopping.clone(),
            )
            .await
        } else if self.shared.upgrades {
            let _watcher = self.watcher;
            let connection = self.http1.serve_connection(io, service).with_upgrades();
            serve_h1(connection, self.shared.stopping.clone()).await
        } else {
            self.watcher
                .watch(self.http1.serve_connection(io, service))
                .await
        };
        if let Err(error) = result {
            tracing::debug!(%error, peer = %self.peer, "connection ended with an error");
        }
    }
}

#[cfg(feature = "tls")]
#[derive(Default)]
struct H2Activity {
    started: AtomicU64,
    in_flight: AtomicU64,
}

#[cfg(feature = "tls")]
struct InFlight(Arc<H2Activity>);

#[cfg(feature = "tls")]
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Drives an HTTP/2 connection, starting a graceful shutdown when the server
/// stops or when no request started during a whole `idle` window and none is
/// running.
#[cfg(feature = "tls")]
async fn serve_h2<C, E>(
    connection: C,
    activity: &H2Activity,
    idle: Duration,
    mut stopping: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), E>
where
    C: Future<Output = std::result::Result<(), E>> + GracefulH2,
{
    tokio::pin!(connection);
    let mut seen = activity.started.load(Ordering::Relaxed);
    let mut closing = false;
    loop {
        tokio::select! {
            result = connection.as_mut() => return result,
            () = tokio::time::sleep(idle), if !closing => {
                let now = activity.started.load(Ordering::Relaxed);
                if now == seen && activity.in_flight.load(Ordering::Relaxed) == 0 {
                    connection.as_mut().start_graceful();
                    closing = true;
                }
                seen = now;
            }
            changed = stopping.changed(), if !closing => {
                if changed.is_err() || *stopping.borrow() {
                    connection.as_mut().start_graceful();
                    closing = true;
                }
            }
        }
    }
}

/// Drives an HTTP/1.1 connection that allows protocol upgrades
/// (WebSocket), starting a graceful shutdown when the server stops. Hyper's
/// graceful watcher does not take upgradeable connections, hence this loop.
/// Idle keep-alive connections are closed by the header read timeout.
async fn serve_h1<C, E>(
    connection: C,
    mut stopping: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), E>
where
    C: Future<Output = std::result::Result<(), E>> + GracefulH2,
{
    tokio::pin!(connection);
    if *stopping.borrow() {
        connection.as_mut().start_graceful();
        return connection.await;
    }
    loop {
        tokio::select! {
            result = connection.as_mut() => return result,
            changed = stopping.changed() => {
                if changed.is_err() || *stopping.borrow() {
                    connection.as_mut().start_graceful();
                    return connection.await;
                }
            }
        }
    }
}

/// `graceful_shutdown` on Hyper's connections, behind a trait so the
/// drivers stay generic over the service type.
trait GracefulH2 {
    fn start_graceful(self: std::pin::Pin<&mut Self>);
}

impl<I, S, B> GracefulH2 for hyper::server::conn::http1::UpgradeableConnection<I, S>
where
    S: hyper::service::HttpService<Incoming, ResBody = B>,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
    B: http_body::Body + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    fn start_graceful(self: std::pin::Pin<&mut Self>) {
        self.graceful_shutdown();
    }
}

#[cfg(feature = "tls")]
impl<I, S, B, E> GracefulH2 for hyper::server::conn::http2::Connection<I, S, E>
where
    S: hyper::service::HttpService<Incoming, ResBody = B>,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    I: hyper::rt::Read + hyper::rt::Write + Unpin,
    B: http_body::Body + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    E: hyper::rt::bounds::Http2ServerConnExec<S::Future, B>,
{
    fn start_graceful(self: std::pin::Pin<&mut Self>) {
        self.graceful_shutdown();
    }
}

/// Unique within the process, not sequential: the high 24 bits name the
/// worker thread, the low 40 count its requests. Avoids a counter shared by
/// every core (a contended cache line at high request rates).
fn next_request_id() -> u64 {
    static THREADS: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static NEXT: Cell<u64> = const { Cell::new(0) };
    }
    NEXT.with(|next| {
        let mut id = next.get();
        if id == 0 {
            id = THREADS.fetch_add(1, Ordering::Relaxed) << 40;
        }
        id += 1;
        next.set(id);
        id
    })
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(windows)]
    let terminate = async {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        match (ctrl_break(), ctrl_close(), ctrl_shutdown()) {
            (Ok(mut brk), Ok(mut close), Ok(mut shutdown)) => {
                tokio::select! {
                    _ = brk.recv() => {}
                    _ = close.recv() => {}
                    _ = shutdown.recv() => {}
                }
            }
            _ => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(any(unix, windows)))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
        () = dev_stop() => {}
    }
    tracing::info!("shutdown signal received");
}

/// Under `paca dev` (`PACA_DEV_STOP=stdin`) the dev loop asks for a graceful
/// stop by closing the app's stdin. That works the same on every OS (no
/// signals or console process groups on Windows) and also stops the app when
/// `paca dev` itself ends. A plain thread, not `spawn_blocking`, so a read
/// that never returns cannot hold up runtime shutdown.
async fn dev_stop() {
    if std::env::var_os("PACA_DEV_STOP").is_none_or(|v| v != "stdin") {
        return std::future::pending().await;
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut sink = [0u8; 256];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        let _ = tx.send(());
    });
    let _ = rx.await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn reload_snippet_only_for_loopback_addresses() {
        let s = super::reload_snippet_for("http://127.0.0.1:4000/").unwrap();
        assert!(
            std::str::from_utf8(&s)
                .unwrap()
                .contains("\"http://127.0.0.1:4000/\"")
        );
        assert!(super::reload_snippet_for("http://10.0.0.1:4000/").is_none());
        assert!(super::reload_snippet_for("http://127.0.0.1:4000/\"><img>").is_none());
        assert!(super::reload_snippet_for("javascript:alert(1)").is_none());
    }
}
