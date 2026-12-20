//! Request order inside a site (ADR §8, steps 5–7): router → Context →
//! handler under `catch_unwind` → response.

use crate::body::{Body, ResponseBody};
use crate::context::{Context, RequestInfo};
use crate::error::Error;
use crate::handler::BoxFuture;
use crate::middleware::{End, Mw, Next};
use crate::response::{IntoResponse, Response};
use crate::router::{Lookup, Router};
use crate::static_files::{self, StaticMount};
use futures_util::FutureExt;
use http::header::{ALLOW, CONTENT_LENGTH};
use http::{HeaderValue, Method, StatusCode};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

pub(crate) enum Dispatched {
    Ready(Response),
    Pending(BoxFuture),
}

pub(crate) trait Site: Send + Sync {
    fn dispatch(&self, request: http::Request<Body>, info: RequestInfo) -> Dispatched;
    /// The app has routes that switch protocols (WebSocket).
    fn needs_upgrades(&self) -> bool {
        false
    }
}

pub(crate) struct AppSite<S> {
    pub state: Arc<S>,
    pub router: Router<S>,
    pub statics: Vec<StaticMount>,
    /// App-wide middleware, also run around the router's own answers.
    pub middleware: Option<Arc<[Mw<S>]>>,
    pub upgrades: bool,
}

pub(crate) fn not_found() -> Response {
    Response::text("Not Found\n").status(StatusCode::NOT_FOUND)
}

impl<S: Send + Sync + 'static> Site for AppSite<S> {
    fn needs_upgrades(&self) -> bool {
        self.upgrades
    }

    fn dispatch(&self, request: http::Request<Body>, info: RequestInfo) -> Dispatched {
        let path = request.uri().path();
        if !path.starts_with('/') {
            return Dispatched::Ready(Error::bad_request("invalid request path").into_response());
        }
        for mount in &self.statics {
            let Some(rest) = mount.strip(path) else {
                continue;
            };
            let method = request.method().clone();
            if !static_files::method_allowed(&method) {
                let allow = HeaderValue::from_static("GET, HEAD, OPTIONS");
                let response = if method == Method::OPTIONS {
                    Response::empty().status(StatusCode::NO_CONTENT)
                } else {
                    Response::text("Method Not Allowed\n").status(StatusCode::METHOD_NOT_ALLOWED)
                };
                return Dispatched::Ready(with_allow(response, &allow));
            }
            let rest = rest.to_owned();
            let query = request.uri().query().map(str::to_owned);
            let (parts, _body) = request.into_parts();
            return Dispatched::Pending(Box::pin(static_files::serve(
                mount.clone(),
                rest,
                query,
                method,
                parts.headers,
            )));
        }
        let (endpoint, params) = match self.router.lookup(path) {
            Lookup::Found(endpoint, params) => (endpoint, params),
            Lookup::NotFound => return self.answer(request, info, not_found()),
            Lookup::BadPath => {
                let response =
                    Error::bad_request("invalid percent-encoding in path").into_response();
                return self.answer(request, info, response);
            }
        };
        let method = request.method();
        let handler = endpoint.find(method).or_else(|| {
            if method == Method::HEAD {
                endpoint.find(&Method::GET)
            } else {
                None
            }
        });
        match handler {
            Some(handler) => {
                let (parts, body) = request.into_parts();
                let ctx = Context::new(parts, body, params, self.state.clone(), info);
                Dispatched::Pending(handler.call(ctx))
            }
            None => {
                let response = if method == Method::OPTIONS {
                    Response::empty().status(StatusCode::NO_CONTENT)
                } else {
                    Response::text("Method Not Allowed\n").status(StatusCode::METHOD_NOT_ALLOWED)
                };
                let allow = endpoint.allow().clone();
                self.answer(request, info, with_allow(response, &allow))
            }
        }
    }
}

impl<S: Send + Sync + 'static> AppSite<S> {
    /// The router's own answer (404, 405, OPTIONS, bad path), passed
    /// through app-wide middleware when there is any.
    fn answer(
        &self,
        request: http::Request<Body>,
        info: RequestInfo,
        response: Response,
    ) -> Dispatched {
        let Some(chain) = &self.middleware else {
            return Dispatched::Ready(response);
        };
        let (parts, body) = request.into_parts();
        let ctx = Context::new(parts, body, Default::default(), self.state.clone(), info);
        Dispatched::Pending(Next::start(chain.clone(), End::Ready(response)).call(ctx))
    }
}

fn with_allow(mut response: Response, allow: &HeaderValue) -> Response {
    response.headers_mut().insert(ALLOW, allow.clone());
    response
}

/// A request after the synchronous part of dispatch: routing is done and
/// the handler future, if any, owns everything it needs (no borrow of the
/// server), so the per-request future needs no shared `Arc` clone.
pub(crate) struct Started {
    head: bool,
    deadline: Option<std::time::Instant>,
    dispatched: Dispatched,
}

pub(crate) fn start(site: &dyn Site, request: http::Request<Body>, info: RequestInfo) -> Started {
    let head = request.method() == Method::HEAD;
    let deadline = info.deadline;
    Started {
        head,
        deadline,
        dispatched: site.dispatch(request, info),
    }
}

impl Started {
    pub(crate) fn ready(response: Response) -> Self {
        Self {
            head: false,
            deadline: None,
            dispatched: Dispatched::Ready(response),
        }
    }
}

/// Runs the handler, catching panics (with `panic = "unwind"`) so other
/// requests and connections are unaffected, then applies HEAD rules.
pub(crate) async fn finish(started: Started) -> Response {
    let mut response = match started.dispatched {
        Dispatched::Ready(response) => response,
        Dispatched::Pending(future) => match run_handler(future, started.deadline).await {
            Ok(response) => response,
            Err(HandlerFailure::TimedOut) => Error::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "handler did not finish before the request deadline",
            )
            .into_response(),
            Err(HandlerFailure::Panicked(panic)) => {
                let message = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic payload".to_owned());
                Error::internal("handler panicked")
                    .with_source(std::io::Error::other(message))
                    .into_response()
            }
        },
    };
    if started.head {
        if !response.headers().contains_key(CONTENT_LENGTH)
            && let Some(length) = response.body_size_hint()
        {
            response
                .headers_mut()
                .insert(CONTENT_LENGTH, HeaderValue::from(length));
        }
        response.replace_body(ResponseBody::empty());
    }
    response
}

enum HandlerFailure {
    TimedOut,
    Panicked(Box<dyn std::any::Any + Send>),
}

/// The handler under `catch_unwind`, cut off at the deadline. The timer is
/// registered only if the handler does not finish on its first poll.
async fn run_handler(
    future: crate::handler::BoxFuture,
    deadline: Option<std::time::Instant>,
) -> Result<Response, HandlerFailure> {
    let guarded = AssertUnwindSafe(future).catch_unwind();
    match deadline {
        None => guarded.await.map_err(HandlerFailure::Panicked),
        Some(at) => match tokio::time::timeout_at(at.into(), guarded).await {
            Ok(result) => result.map_err(HandlerFailure::Panicked),
            Err(_) => Err(HandlerFailure::TimedOut),
        },
    }
}

/// `start` then `finish`, for callers that hold the site for the whole request.
pub(crate) async fn respond(
    site: &dyn Site,
    request: http::Request<Body>,
    info: RequestInfo,
) -> Response {
    finish(start(site, request, info)).await
}
