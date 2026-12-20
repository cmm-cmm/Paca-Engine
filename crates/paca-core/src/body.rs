use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use std::fmt;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

/// Boxed error type used by bodies and conversions.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A request body: empty, fully buffered, or streamed from the connection.
///
/// It implements [`http_body::Body`], so any crate of the `http` ecosystem can read it.
pub struct Body {
    inner: BodyInner,
}

enum BodyInner {
    Empty,
    Full(Option<Bytes>),
    Incoming(hyper::body::Incoming),
}

impl Body {
    /// An empty body.
    pub fn empty() -> Self {
        Self {
            inner: BodyInner::Empty,
        }
    }

    /// A body holding `bytes`.
    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        let bytes = bytes.into();
        if bytes.is_empty() {
            Self::empty()
        } else {
            Self {
                inner: BodyInner::Full(Some(bytes)),
            }
        }
    }

    pub(crate) fn incoming(body: hyper::body::Incoming) -> Self {
        Self {
            inner: BodyInner::Incoming(body),
        }
    }
}

impl Body {
    /// The next chunk of data, `None` at the end. Trailers are skipped.
    /// For streaming a large upload without holding it in memory:
    ///
    /// ```no_run
    /// # async fn f(mut ctx: paca_core::Context) -> paca_core::Result<u64> {
    /// let mut body = ctx.take_body()?;
    /// let mut total = 0u64;
    /// while let Some(chunk) = body.chunk().await? {
    ///     total += chunk.len() as u64; // write it somewhere instead
    /// }
    /// # Ok(total) }
    /// ```
    pub async fn chunk(&mut self) -> crate::Result<Option<Bytes>> {
        use http_body_util::BodyExt;
        loop {
            match self.frame().await {
                None => return Ok(None),
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                }
                Some(Err(error)) => {
                    return Err(
                        crate::Error::bad_request("could not read request body").with_source(error)
                    );
                }
            }
        }
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Body")
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match &mut self.get_mut().inner {
            BodyInner::Empty => Poll::Ready(None),
            BodyInner::Full(bytes) => Poll::Ready(bytes.take().map(|b| Ok(Frame::data(b)))),
            BodyInner::Incoming(body) => Pin::new(body)
                .poll_frame(cx)
                .map(|frame| frame.map(|r| r.map_err(Into::into))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.inner {
            BodyInner::Empty => true,
            BodyInner::Full(bytes) => bytes.is_none(),
            BodyInner::Incoming(body) => body.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.inner {
            BodyInner::Empty => SizeHint::with_exact(0),
            BodyInner::Full(bytes) => {
                SizeHint::with_exact(bytes.as_ref().map_or(0, |b| b.len() as u64))
            }
            BodyInner::Incoming(body) => body.size_hint(),
        }
    }
}

type BoxBody = Pin<Box<dyn HttpBody<Data = Bytes, Error = BoxError> + Send + 'static>>;

/// A response body: empty, a single buffer, or a stream.
pub struct ResponseBody {
    inner: ResponseInner,
}

enum ResponseInner {
    Empty,
    Full(Option<Bytes>),
    Stream(BoxBody),
}

impl ResponseBody {
    pub(crate) fn empty() -> Self {
        Self {
            inner: ResponseInner::Empty,
        }
    }

    /// The whole body when it is held in memory.
    pub(crate) fn as_full(&self) -> Option<&Bytes> {
        match &self.inner {
            ResponseInner::Full(bytes) => bytes.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn full(bytes: Bytes) -> Self {
        Self {
            inner: ResponseInner::Full(Some(bytes)),
        }
    }

    pub(crate) fn stream<B>(body: B) -> Self
    where
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let mapped = http_body_util::BodyExt::map_err(body, Into::into);
        Self {
            inner: ResponseInner::Stream(Box::pin(mapped)),
        }
    }
}

impl fmt::Debug for ResponseBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ResponseBody")
    }
}

impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match &mut self.get_mut().inner {
            ResponseInner::Empty => Poll::Ready(None),
            ResponseInner::Full(bytes) => Poll::Ready(bytes.take().map(|b| Ok(Frame::data(b)))),
            ResponseInner::Stream(body) => body.as_mut().poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.inner {
            ResponseInner::Empty => true,
            ResponseInner::Full(bytes) => bytes.is_none(),
            ResponseInner::Stream(body) => body.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.inner {
            ResponseInner::Empty => SizeHint::with_exact(0),
            ResponseInner::Full(bytes) => {
                SizeHint::with_exact(bytes.as_ref().map_or(0, |b| b.len() as u64))
            }
            ResponseInner::Stream(body) => body.size_hint(),
        }
    }
}
