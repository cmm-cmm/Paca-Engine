use crate::body::{BoxError, ResponseBody};
use bytes::Bytes;
use http::header::{CONTENT_TYPE, HeaderName, HeaderValue, LOCATION};
use http::{HeaderMap, StatusCode};
use http_body::Body as HttpBody;
use std::fmt;

const TEXT: HeaderValue = HeaderValue::from_static("text/plain; charset=utf-8");
const HTML: HeaderValue = HeaderValue::from_static("text/html; charset=utf-8");
const OCTET: HeaderValue = HeaderValue::from_static("application/octet-stream");
#[cfg(feature = "json")]
const JSON: HeaderValue = HeaderValue::from_static("application/json");

/// An HTTP response built with chained calls.
///
/// ```
/// use paca_core::{Response, StatusCode};
/// let r = Response::text("created").status(StatusCode::CREATED).header("x-id", "7");
/// assert_eq!(r.status_code(), StatusCode::CREATED);
/// ```
pub struct Response {
    inner: http::Response<ResponseBody>,
}

impl Response {
    fn with(content_type: Option<HeaderValue>, body: ResponseBody) -> Self {
        let mut inner = http::Response::new(body);
        if let Some(ct) = content_type {
            inner.headers_mut().insert(CONTENT_TYPE, ct);
        }
        Self { inner }
    }

    /// `text/plain; charset=utf-8`.
    pub fn text(body: impl Into<String>) -> Self {
        Self::with(Some(TEXT), ResponseBody::full(Bytes::from(body.into())))
    }

    /// `text/html; charset=utf-8`.
    pub fn html(body: impl Into<String>) -> Self {
        Self::with(Some(HTML), ResponseBody::full(Bytes::from(body.into())))
    }

    /// `application/octet-stream`; override with [`Response::header`].
    pub fn bytes(body: impl Into<Bytes>) -> Self {
        Self::with(Some(OCTET), ResponseBody::full(body.into()))
    }

    /// `application/json`. A serialization failure gives 500 and a log line.
    #[cfg(feature = "json")]
    pub fn json<T: serde::Serialize + ?Sized>(value: &T) -> Self {
        use bytes::BufMut;
        let mut writer = bytes::BytesMut::with_capacity(128).writer();
        match serde_json::to_writer(&mut writer, value) {
            Ok(()) => Self::with(Some(JSON), ResponseBody::full(writer.into_inner().freeze())),
            Err(error) => crate::response::IntoResponse::into_response(
                crate::Error::internal("JSON serialization failed").with_source(error),
            ),
        }
    }

    /// No body, status 200 (change it with [`Response::status`]).
    pub fn empty() -> Self {
        Self::with(None, ResponseBody::empty())
    }

    /// 303 See Other to `location` (after a form POST).
    pub fn redirect_see_other(location: &str) -> Self {
        Self::empty()
            .status(StatusCode::SEE_OTHER)
            .header(LOCATION, location)
    }

    /// 308 Permanent Redirect to `location`.
    pub fn redirect_permanent(location: &str) -> Self {
        Self::empty()
            .status(StatusCode::PERMANENT_REDIRECT)
            .header(LOCATION, location)
    }

    /// A streamed body, sent as it is produced (chunked when the length is unknown).
    pub fn stream<B>(body: B) -> Self
    where
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        Self::with(Some(OCTET), ResponseBody::stream(body))
    }

    /// Sets the status code.
    pub fn status(mut self, status: StatusCode) -> Self {
        *self.inner.status_mut() = status;
        self
    }

    /// Sets (replaces) a header. An invalid name or value turns the response
    /// into a 500 and logs why, so a typo never sends a half-built response.
    pub fn header<K, V>(mut self, name: K, value: V) -> Self
    where
        K: TryInto<HeaderName>,
        V: TryInto<HeaderValue>,
    {
        match (name.try_into(), value.try_into()) {
            (Ok(name), Ok(value)) => {
                self.inner.headers_mut().insert(name, value);
                self
            }
            _ => crate::Error::internal("invalid response header name or value").into_response(),
        }
    }

    /// The status code.
    pub fn status_code(&self) -> StatusCode {
        self.inner.status()
    }

    /// The headers.
    pub fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    /// Mutable headers.
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        self.inner.headers_mut()
    }

    /// Converts into an `http::Response`.
    pub fn into_http_response(self) -> http::Response<ResponseBody> {
        self.inner
    }

    /// Wraps an `http::Response` whose body Paca can stream.
    pub fn from_http_response<B>(response: http::Response<B>) -> Self
    where
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let (parts, body) = response.into_parts();
        Self {
            inner: http::Response::from_parts(parts, ResponseBody::stream(body)),
        }
    }

    pub(crate) fn replace_body(&mut self, body: ResponseBody) {
        *self.inner.body_mut() = body;
    }

    /// Development only: adds `snippet` before `</body>` of an HTML page
    /// held in memory (streamed bodies and other types are left alone) and
    /// fixes Content-Length.
    pub(crate) fn inject_html(&mut self, snippet: &[u8]) {
        let is_html = self
            .inner
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
        let Some(body) = self.inner.body().as_full().filter(|_| is_html) else {
            return;
        };
        let at = body
            .windows(7)
            .rposition(|w| w.eq_ignore_ascii_case(b"</body>"))
            .unwrap_or(body.len());
        let mut out = Vec::with_capacity(body.len() + snippet.len());
        out.extend_from_slice(&body[..at]);
        out.extend_from_slice(snippet);
        out.extend_from_slice(&body[at..]);
        let length = out.len();
        *self.inner.body_mut() = ResponseBody::full(Bytes::from(out));
        let headers = self.inner.headers_mut();
        if headers.contains_key(http::header::CONTENT_LENGTH) {
            headers.insert(http::header::CONTENT_LENGTH, HeaderValue::from(length));
        }
        headers.remove(http::header::ETAG);
    }

    pub(crate) fn body_size_hint(&self) -> Option<u64> {
        self.inner.body().size_hint().exact()
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.inner.status())
            .finish_non_exhaustive()
    }
}

/// Anything a handler may return.
pub trait IntoResponse {
    /// Converts into a [`Response`].
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        Response::with(
            Some(TEXT),
            ResponseBody::full(Bytes::from_static(self.as_bytes())),
        )
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        Response::text(self)
    }
}

impl IntoResponse for Bytes {
    fn into_response(self) -> Response {
        Response::bytes(self)
    }
}

impl IntoResponse for Vec<u8> {
    fn into_response(self) -> Response {
        Response::bytes(self)
    }
}

impl IntoResponse for StatusCode {
    fn into_response(self) -> Response {
        Response::empty().status(self)
    }
}

impl IntoResponse for () {
    fn into_response(self) -> Response {
        Response::empty()
    }
}

impl<T: IntoResponse> IntoResponse for (StatusCode, T) {
    fn into_response(self) -> Response {
        self.1.into_response().status(self.0)
    }
}

impl<T: IntoResponse, E: IntoResponse> IntoResponse for Result<T, E> {
    fn into_response(self) -> Response {
        match self {
            Ok(value) => value.into_response(),
            Err(error) => error.into_response(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Response;
    use http_body::Body as _;

    fn body(r: &Response) -> Vec<u8> {
        r.inner
            .body()
            .as_full()
            .map(|b| b.to_vec())
            .unwrap_or_default()
    }

    #[test]
    fn inject_before_closing_body_and_fix_length() {
        let mut r = Response::html("<html><BODY>hi</Body></html>").header("content-length", "28");
        r.inject_html(b"<s>");
        assert_eq!(body(&r), b"<html><BODY>hi<s></Body></html>");
        assert_eq!(r.headers()["content-length"], "31");
        assert_eq!(r.inner.body().size_hint().exact(), Some(31));

        let mut plain = Response::text("</body>");
        plain.inject_html(b"<s>");
        assert_eq!(body(&plain), b"</body>", "only HTML pages");

        let mut fragment = Response::html("<p>x</p>");
        fragment.inject_html(b"<s>");
        assert_eq!(body(&fragment), b"<p>x</p><s>");
    }
}
