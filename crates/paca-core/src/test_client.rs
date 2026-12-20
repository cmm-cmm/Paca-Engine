//! In-process client: runs requests through the same dispatch as the server,
//! without opening a socket (ADR §10).

use crate::app::App;
use crate::body::Body;
use crate::config::DEFAULT_BODY_LIMIT;
use crate::context::RequestInfo;
use crate::dispatch::{Site, respond};
use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use std::sync::Arc;

/// Calls an [`App`] in process, for tests.
///
/// ```
/// # tokio_test_block(async {
/// use paca_core::{App, Context, TestClient};
/// async fn hi(_: Context) -> &'static str { "hi" }
/// let client = TestClient::new(App::new().get("/", hi));
/// assert_eq!(client.get("/").send().await.text(), "hi");
/// # });
/// # fn tokio_test_block(f: impl std::future::Future) { tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(f); }
/// ```
pub struct TestClient {
    site: Arc<dyn Site>,
    body_limit: usize,
    request_timeout: Option<std::time::Duration>,
}

impl TestClient {
    /// A client for `app`. Panics with the route errors if the app would not mount.
    pub fn new<S: Send + Sync + 'static>(app: App<S>) -> Self {
        match Self::try_new(app) {
            Ok(client) => client,
            Err(errors) => panic!("app does not mount:\n  - {}", errors.join("\n  - ")),
        }
    }

    /// A client for `app`, or the route errors that would stop the server.
    pub fn try_new<S: Send + Sync + 'static>(app: App<S>) -> Result<Self, Vec<String>> {
        Ok(Self {
            site: app.into_site()?,
            body_limit: DEFAULT_BODY_LIMIT,
            request_timeout: None,
        })
    }

    /// Changes the body limit (default 1 MiB, as the server).
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = bytes;
        self
    }

    /// Applies a handler time limit, as the server does (none by default).
    pub fn request_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    /// A request with any method.
    pub fn request(&self, method: Method, path: &str) -> TestRequest<'_> {
        TestRequest {
            client: self,
            request: http::Request::builder()
                .method(method)
                .uri(path)
                .header("host", "localhost"),
            body: Bytes::new(),
        }
    }

    /// `GET path`.
    pub fn get(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::GET, path)
    }

    /// `HEAD path`.
    pub fn head(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::HEAD, path)
    }

    /// `POST path`.
    pub fn post(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::POST, path)
    }

    /// `PUT path`.
    pub fn put(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::PUT, path)
    }

    /// `DELETE path`.
    pub fn delete(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::DELETE, path)
    }

    /// `OPTIONS path`.
    pub fn options(&self, path: &str) -> TestRequest<'_> {
        self.request(Method::OPTIONS, path)
    }
}

/// A request being built by [`TestClient`].
pub struct TestRequest<'c> {
    client: &'c TestClient,
    request: http::request::Builder,
    body: Bytes,
}

impl TestRequest<'_> {
    /// Adds a header.
    pub fn header<K, V>(mut self, name: K, value: V) -> Self
    where
        K: TryInto<HeaderName>,
        <K as TryInto<HeaderName>>::Error: Into<http::Error>,
        V: TryInto<HeaderValue>,
        <V as TryInto<HeaderValue>>::Error: Into<http::Error>,
    {
        self.request = self.request.header(name, value);
        self
    }

    /// Sets the body (and its `content-length`).
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    /// Sets a JSON body and `content-type: application/json`.
    #[cfg(feature = "json")]
    pub fn json<T: serde::Serialize + ?Sized>(self, value: &T) -> Self {
        let body = serde_json::to_vec(value).expect("test value serializes to JSON");
        self.header("content-type", "application/json").body(body)
    }

    /// Sends the request and reads the whole response.
    pub async fn send(self) -> TestResponse {
        let length = self.body.len();
        let request = self
            .request
            .header("content-length", length)
            .body(Body::from_bytes(self.body))
            .expect("valid test request");
        let mut info = RequestInfo::detached(self.client.body_limit);
        info.deadline = self
            .client
            .request_timeout
            .map(|t| std::time::Instant::now() + t);
        let response = respond(self.client.site.as_ref(), request, info)
            .await
            .into_http_response();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.expect("response body").to_bytes();
        TestResponse {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }
}

/// A fully read response from [`TestClient`].
#[derive(Debug)]
pub struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl TestResponse {
    /// The status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// One header as text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The body bytes.
    pub fn bytes(&self) -> &Bytes {
        &self.body
    }

    /// The body as text (lossy UTF-8).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body parsed as JSON.
    #[cfg(feature = "json")]
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body).expect("response body is JSON")
    }
}
