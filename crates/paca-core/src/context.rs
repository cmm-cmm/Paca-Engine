use crate::body::Body;
use crate::error::{Error, Result};
use bytes::Bytes;
use http::header::{CONTENT_LENGTH, HOST};
use http::{HeaderMap, Method, Uri};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use std::borrow::Cow;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

/// Per-connection facts the server knows about a request.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RequestInfo {
    pub peer: Option<SocketAddr>,
    pub secure: bool,
    pub request_id: u64,
    pub body_limit: usize,
    pub deadline: Option<std::time::Instant>,
}

impl RequestInfo {
    pub(crate) fn detached(body_limit: usize) -> Self {
        Self {
            peer: None,
            secure: false,
            request_id: 0,
            body_limit,
            deadline: None,
        }
    }
}

/// Route parameters, already percent-decoded.
#[derive(Default, Debug, Clone)]
pub(crate) struct Params(Vec<(Box<str>, String)>);

impl Params {
    pub(crate) fn push(&mut self, name: &str, value: String) {
        self.0.push((name.into(), value));
    }
}

/// Everything a handler gets: the request, route parameters and app state.
///
/// The body can be read once ([`Context::body_bytes`], [`Context::body_text`],
/// [`Context::json`] or [`Context::take_body`]); a second read is an error.
pub struct Context<S = ()> {
    parts: http::request::Parts,
    body: Option<Body>,
    params: Params,
    state: Arc<S>,
    info: RequestInfo,
}

impl<S> Context<S> {
    pub(crate) fn new(
        parts: http::request::Parts,
        body: Body,
        params: Params,
        state: Arc<S>,
        info: RequestInfo,
    ) -> Self {
        Self {
            parts,
            body: Some(body),
            params,
            state,
            info,
        }
    }

    /// Builds a context from a plain `http::Request` (tests, adapters).
    /// Route parameters are empty and the body limit is 1 MiB.
    pub fn from_http_request(request: http::Request<Body>, state: Arc<S>) -> Self {
        let (parts, body) = request.into_parts();
        Self::new(
            parts,
            body,
            Params::default(),
            state,
            RequestInfo::detached(1024 * 1024),
        )
    }

    /// Returns the underlying `http::Request`; route parameters and state are dropped.
    pub fn into_http_request(self) -> http::Request<Body> {
        http::Request::from_parts(self.parts, self.body.unwrap_or_else(Body::empty))
    }

    /// The application state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The request method.
    pub fn method(&self) -> &Method {
        &self.parts.method
    }

    /// The request URI.
    pub fn uri(&self) -> &Uri {
        &self.parts.uri
    }

    /// The path, as sent (not percent-decoded).
    pub fn path(&self) -> &str {
        self.parts.uri.path()
    }

    /// The request headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.parts.headers
    }

    /// One header as text; `None` if absent or not visible ASCII.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.parts.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The client's address, when the request came over a socket.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.info.peer
    }

    /// `"https"` or `"http"`.
    pub fn scheme(&self) -> &'static str {
        if self.info.secure { "https" } else { "http" }
    }

    /// The host the client asked for, without port.
    pub fn host(&self) -> Option<&str> {
        request_host(&self.parts.headers, &self.parts.uri)
    }

    /// A number unique to this request within the server process (not
    /// sequential; 0 outside a server, as in `TestClient`).
    pub fn request_id(&self) -> u64 {
        self.info.request_id
    }

    /// When the server stops waiting for this handler (it then answers 503
    /// and drops the handler's future). `None` without a time limit.
    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.info.deadline
    }

    /// A route parameter, such as `id` in `/users/{id}`.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .0
            .iter()
            .find(|(k, _)| &**k == name)
            .map(|(_, v)| v.as_str())
    }

    /// All route parameters, in route order.
    pub fn params(&self) -> impl Iterator<Item = (&str, &str)> {
        self.params.0.iter().map(|(k, v)| (&**k, v.as_str()))
    }

    /// A route parameter parsed into `T` (`ctx.param_as::<u64>("id")`).
    /// 400 when it does not parse; 500 when the route has no such
    /// parameter, which is a mistake in the app.
    pub fn param_as<T: std::str::FromStr>(&self, name: &str) -> Result<T> {
        let raw = self
            .param(name)
            .ok_or_else(|| Error::internal(format!("route has no parameter {name:?}")))?;
        raw.parse()
            .map_err(|_| Error::bad_request(format!("invalid {name}: {raw:?}")))
    }

    /// All route parameters deserialized into `T` (a struct whose fields
    /// name the parameters); 400 if they do not fit.
    #[cfg(feature = "query")]
    pub fn path_params<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        let mut encoded = form_urlencoded::Serializer::new(String::new());
        for (name, value) in self.params() {
            encoded.append_pair(name, value);
        }
        serde_urlencoded::from_str(&encoded.finish())
            .map_err(|e| Error::bad_request(format!("invalid path parameters: {e}")))
    }

    /// A header parsed into `T`: `None` when absent, 400 when present but
    /// not text or not parseable.
    pub fn header_as<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>> {
        let Some(value) = self.parts.headers.get(name) else {
            return Ok(None);
        };
        value
            .to_str()
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map(Some)
            .ok_or_else(|| Error::bad_request(format!("invalid {name} header")))
    }

    /// A cookie's value from the `Cookie` headers, as sent (no decoding).
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// All cookies as `(name, value)` pairs, in the order sent.
    pub fn cookies(&self) -> impl Iterator<Item = (&str, &str)> {
        self.parts
            .headers
            .get_all(http::header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| {
                let (name, value) = pair.trim().split_once('=')?;
                let value = value.trim();
                let value = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value);
                (!name.is_empty()).then_some((name, value))
            })
    }

    /// A value a middleware stored for this request with
    /// [`Context::set_extension`].
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.parts.extensions.get::<T>()
    }

    /// Stores a value for later middleware and the handler (one per type);
    /// returns the value it replaces.
    pub fn set_extension<T: Clone + Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.parts.extensions.insert(value)
    }

    /// Takes the connection's upgrade slot, for a handler that answers
    /// `101 Switching Protocols`. Await the result after returning the
    /// response (usually in a spawned task). Errors when the request cannot
    /// upgrade: HTTP/2, an in-process test, or a server without upgrades
    /// (see `Server::upgrades`; WebSocket routes turn them on).
    pub fn upgrade(&mut self) -> Result<crate::upgrade::Upgrade> {
        self.parts
            .extensions
            .remove::<hyper::upgrade::OnUpgrade>()
            .map(crate::upgrade::Upgrade)
            .ok_or_else(|| Error::bad_request("this request cannot switch protocols"))
    }

    /// The raw query string, without `?`.
    pub fn query_str(&self) -> Option<&str> {
        self.parts.uri.query()
    }

    /// Query pairs, decoded (`+` is a space).
    pub fn query_pairs(&self) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
        form_urlencoded::parse(self.query_str().unwrap_or("").as_bytes())
    }

    /// The query string deserialized into `T`; 400 if it does not fit.
    #[cfg(feature = "query")]
    pub fn query<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_urlencoded::from_str(self.query_str().unwrap_or(""))
            .map_err(|e| Error::bad_request(format!("invalid query string: {e}")))
    }

    /// Takes the body as a stream, for large uploads. The size limit is not
    /// applied to a taken body; the caller decides how much to read.
    pub fn take_body(&mut self) -> Result<Body> {
        self.body.take().ok_or_else(already_read)
    }

    /// Reads the whole body, up to the server's limit (413 beyond it).
    pub async fn body_bytes(&mut self) -> Result<Bytes> {
        let limit = self.info.body_limit;
        if let Some(length) = self.parts.headers.get(CONTENT_LENGTH) {
            let length: u64 = length
                .to_str()
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| Error::bad_request("invalid content-length"))?;
            if length > limit as u64 {
                return Err(too_large(limit));
            }
        }
        let body = self.take_body()?;
        match Limited::new(body, limit).collect().await {
            Ok(collected) => Ok(collected.to_bytes()),
            Err(error) if error.is::<LengthLimitError>() => Err(too_large(limit)),
            Err(error) => Err(Error::bad_request("could not read request body").with_source(error)),
        }
    }

    /// Reads the body as UTF-8 text (400 if it is not).
    pub async fn body_text(&mut self) -> Result<String> {
        let bytes = self.body_bytes().await?;
        String::from_utf8(bytes.into())
            .map_err(|_| Error::bad_request("request body is not valid UTF-8"))
    }

    /// Reads a JSON body. Requires `Content-Type: application/json` (or
    /// `+json`), else 415, so a cross-site form cannot post JSON; 400 if the
    /// body does not parse into `T`.
    #[cfg(feature = "json")]
    pub async fn json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        let is_json = self
            .header(http::header::CONTENT_TYPE.as_str())
            .map(|ct| {
                let mime = ct
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                mime == "application/json"
                    || (mime.starts_with("application/") && mime.ends_with("+json"))
            })
            .unwrap_or(false);
        if !is_json {
            return Err(Error::unsupported_media_type(
                "expected Content-Type: application/json",
            ));
        }
        let bytes = self.body_bytes().await?;
        serde_json::from_slice(&bytes).map_err(|e| Error::bad_request(format!("invalid JSON: {e}")))
    }
}

impl<S> Context<S> {
    /// An `application/x-www-form-urlencoded` body deserialized into `T`:
    /// 415 for another content type, 400 if it does not fit, 413 over the
    /// body limit. Reads the body (once).
    #[cfg(feature = "form")]
    pub async fn form<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        let is_form = self
            .header(http::header::CONTENT_TYPE.as_str())
            .and_then(|ct| ct.split(';').next())
            .is_some_and(|mime| {
                mime.trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            });
        if !is_form {
            return Err(Error::unsupported_media_type(
                "expected Content-Type: application/x-www-form-urlencoded",
            ));
        }
        let bytes = self.body_bytes().await?;
        serde_urlencoded::from_bytes(&bytes)
            .map_err(|e| Error::bad_request(format!("invalid form: {e}")))
    }
}

impl<S> fmt::Debug for Context<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("method", &self.parts.method)
            .field("uri", &self.parts.uri)
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

fn already_read() -> Error {
    Error::internal("request body was already read")
}

fn too_large(limit: usize) -> Error {
    Error::payload_too_large(format!("request body is larger than {limit} bytes"))
}

/// Host from the `Host` header (or the URI authority), lowercased check left
/// to the caller, port removed. IPv6 literals keep their brackets.
pub(crate) fn request_host<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    let raw = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()))?;
    if let Some(rest) = raw.strip_prefix('[') {
        let end = rest.find(']')?;
        return Some(&raw[..end + 2]);
    }
    Some(raw.rsplit_once(':').map_or(raw, |(host, _)| host))
}
