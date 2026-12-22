//! Static files under a URL prefix (ADR §8 step 4, doc 03 G1).
//!
//! Containment, in order: the request path is percent-decoded and split
//! into segments; a segment that is empty, `.`, `..`, hidden (starts with
//! `.`), holds `\`, `:` or NUL, ends with `.` or a space, or is a Windows
//! device name is refused with 404. The joined path is then canonicalized
//! and must stay under the canonical root, so a symlink cannot lead out.
//! Only regular files are served; a directory serves its `index.html`.
//!
//! Single byte ranges (`Range: bytes=...`, `If-Range`) give 206 or 416;
//! several ranges are answered with the whole file.
//!
//! Known gap (G2): the check and the open are two steps, so a file swapped
//! for a symlink between them is not caught; handle-based checks come later.

use crate::response::{IntoResponse, Response};
use bytes::{Bytes, BytesMut};
use http::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderMap, HeaderValue,
    IF_MODIFIED_SINCE, IF_NONE_MATCH, IF_RANGE, LAST_MODIFIED, LOCATION, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use http::{Method, StatusCode};
use http_body::{Body as HttpBody, Frame, SizeHint};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, ready};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncSeekExt, ReadBuf};

/// Files up to this size are read in one go; larger ones are streamed.
const INLINE_LIMIT: u64 = 256 * 1024;
const CHUNK: usize = 64 * 1024;

#[derive(Clone)]
pub(crate) struct StaticMount {
    /// Normalized prefix without trailing slash; `""` for the whole site.
    pub prefix: String,
    pub root: Arc<Path>,
}

pub(crate) struct PendingMount {
    pub prefix: String,
    pub root: PathBuf,
}

/// `/assets/` → `/assets`, `/` → `""`.
pub(crate) fn normalize_prefix(prefix: &str) -> Result<String, String> {
    if !prefix.starts_with('/') {
        return Err(format!("static prefix {prefix:?} must start with '/'"));
    }
    if prefix.contains(['{', '}', '*']) {
        return Err(format!(
            "static prefix {prefix:?} cannot hold route parameters"
        ));
    }
    Ok(prefix.trim_end_matches('/').to_owned())
}

impl PendingMount {
    pub(crate) fn finish(self) -> Result<StaticMount, String> {
        let root = std::fs::canonicalize(&self.root).map_err(|e| {
            format!(
                "static root {} for {:?}: {e}",
                self.root.display(),
                self.prefix
            )
        })?;
        if !root.is_dir() {
            return Err(format!("static root {} is not a directory", root.display()));
        }
        Ok(StaticMount {
            prefix: self.prefix,
            root: root.into(),
        })
    }
}

impl StaticMount {
    /// The part of `path` under this mount (starting with `/`), if any.
    pub(crate) fn strip<'p>(&self, path: &'p str) -> Option<&'p str> {
        if self.prefix.is_empty() {
            return Some(path);
        }
        let rest = path.strip_prefix(self.prefix.as_str())?;
        if rest.is_empty() || rest.starts_with('/') {
            Some(rest)
        } else {
            None
        }
    }

    /// True if an app route at `route` would be hidden by this mount.
    pub(crate) fn covers_route(&self, route: &str) -> bool {
        self.strip(route).is_some()
    }
}

pub(crate) fn method_allowed(method: &Method) -> bool {
    method == Method::GET || method == Method::HEAD
}

fn not_found() -> Response {
    crate::dispatch::not_found()
}

/// Splits the decoded path into safe segments, or `None` to answer 404.
fn safe_segments(decoded: &str) -> Option<Vec<&str>> {
    let trimmed = decoded.strip_prefix('/').unwrap_or(decoded);
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    let directory = trimmed.ends_with('/');
    let body = if directory {
        &trimmed[..trimmed.len() - 1]
    } else {
        trimmed
    };
    let mut out = Vec::new();
    for segment in body.split('/') {
        if segment.is_empty()
            || segment.starts_with('.')
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || segment.contains(['\\', ':', '\0'])
            || is_windows_device(segment)
        {
            return None;
        }
        out.push(segment);
    }
    Some(out)
}

fn is_windows_device(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || ((stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.len() == 4
        && stem.as_bytes()[3].is_ascii_digit())
}

pub(crate) async fn serve(
    mount: StaticMount,
    raw_rest: String,
    query: Option<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Ok(decoded) = percent_encoding::percent_decode_str(&raw_rest).decode_utf8() else {
        return crate::Error::bad_request("invalid percent-encoding in path").into_response();
    };
    let Some(segments) = safe_segments(&decoded) else {
        return not_found();
    };
    if raw_rest.is_empty() {
        // `/assets` → `/assets/`; the prefix itself names the root directory.
        return redirect(format!("{}/", mount.prefix), query.as_deref());
    }
    let wants_directory = decoded.ends_with('/');
    let mut path = mount.root.to_path_buf();
    path.extend(&segments);

    let Ok(metadata) = tokio::fs::metadata(&path).await else {
        return not_found();
    };
    if metadata.is_dir() {
        if !wants_directory {
            // `/docs` → `/docs/`, so relative links inside index.html resolve.
            return redirect(format!("{}{}/", mount.prefix, raw_rest), query.as_deref());
        }
        path.push("index.html");
    } else if wants_directory {
        return not_found();
    }

    let Ok(canonical) = tokio::fs::canonicalize(&path).await else {
        return not_found();
    };
    if !canonical.starts_with(&*mount.root) {
        return not_found();
    }
    let Ok(file) = tokio::fs::File::open(&canonical).await else {
        return not_found();
    };
    let Ok(metadata) = file.metadata().await else {
        return not_found();
    };
    if !metadata.is_file() {
        return not_found();
    }

    let length = metadata.len();
    let modified = metadata.modified().ok();
    let etag = etag(length, modified);
    let last_modified = modified.map(httpdate::fmt_http_date);

    if not_modified(&headers, &etag, modified) {
        let mut response = Response::empty().status(StatusCode::NOT_MODIFIED);
        let h = response.headers_mut();
        h.insert(ETAG, etag);
        if let Some(lm) = &last_modified
            && let Ok(v) = HeaderValue::from_str(lm)
        {
            h.insert(LAST_MODIFIED, v);
        }
        return response;
    }

    // Range applies only when If-Range (if any) still names this version.
    let range = match parse_range(&headers, length) {
        Some(range) if if_range_holds(&headers, &etag, last_modified.as_deref()) => range,
        _ => RangeRequest::Full,
    };
    let (status, start, count) = match range {
        RangeRequest::Full => (StatusCode::OK, 0, length),
        RangeRequest::Part(start, end) => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        RangeRequest::Unsatisfiable => {
            let mut response = Response::empty().status(StatusCode::RANGE_NOT_SATISFIABLE);
            let h = response.headers_mut();
            h.insert(CONTENT_RANGE, header(format!("bytes */{length}")));
            h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            return response;
        }
    };

    let mut response = if method == Method::HEAD {
        Response::empty()
    } else {
        let mut file = file;
        if start > 0 && file.seek(io::SeekFrom::Start(start)).await.is_err() {
            return not_found();
        }
        if count <= INLINE_LIMIT {
            match read_exact(file, count).await {
                Ok(bytes) => Response::bytes(bytes),
                Err(_) => return not_found(),
            }
        } else {
            Response::stream(FileBody::new(file, count))
        }
    }
    .status(status);
    let h = response.headers_mut();
    h.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(content_type(&canonical)),
    );
    h.insert(CONTENT_LENGTH, HeaderValue::from(count));
    if status == StatusCode::PARTIAL_CONTENT {
        h.insert(
            CONTENT_RANGE,
            header(format!("bytes {start}-{}/{length}", start + count - 1)),
        );
    }
    h.insert(ETAG, etag);
    if let Some(lm) = last_modified
        && let Ok(v) = HeaderValue::from_str(&lm)
    {
        h.insert(LAST_MODIFIED, v);
    }
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response
}

/// Bytes a request target may carry (httparse accepts obs-text) but a
/// header value may not; existing `%XX` escapes pass through unchanged.
const NOT_IN_LOCATION: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'|')
    .add(b'\\')
    .add(b'^');

/// 308 to the slash form of a directory. The path and query come from the
/// request as sent, so anything outside visible ASCII is percent-encoded
/// rather than turning the redirect into a 500.
fn redirect(path: String, query: Option<&str>) -> Response {
    let mut location = percent_encoding::utf8_percent_encode(&path, NOT_IN_LOCATION).to_string();
    if let Some(q) = query {
        location.push('?');
        location.extend(percent_encoding::utf8_percent_encode(q, NOT_IN_LOCATION));
    }
    Response::empty()
        .status(StatusCode::PERMANENT_REDIRECT)
        .header(LOCATION, location)
}

fn header(value: String) -> HeaderValue {
    HeaderValue::from_str(&value).expect("ASCII digits and spaces")
}

/// Reads exactly `count` bytes, so a file that grew since `metadata` does
/// not send more than `Content-Length` announced.
async fn read_exact(file: tokio::fs::File, count: u64) -> io::Result<Bytes> {
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; count as usize];
    let mut file = file;
    file.read_exact(&mut buf).await?;
    Ok(Bytes::from(buf))
}

enum RangeRequest {
    Full,
    /// Inclusive byte positions.
    Part(u64, u64),
    Unsatisfiable,
}

/// One `bytes=` range (RFC 9110 §14). Several ranges, other units or bad
/// syntax are ignored, which the RFC allows: the whole file is sent.
fn parse_range(headers: &HeaderMap, length: u64) -> Option<RangeRequest> {
    let value = headers.get(RANGE)?.to_str().ok()?.trim();
    let spec = value.strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None;
    }
    let (first, last) = spec.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let suffix: u64 = last.parse().ok()?;
        if suffix == 0 || length == 0 {
            return Some(RangeRequest::Unsatisfiable);
        }
        return Some(RangeRequest::Part(
            length.saturating_sub(suffix),
            length - 1,
        ));
    }
    let start: u64 = first.parse().ok()?;
    let end = if last.is_empty() {
        u64::MAX
    } else {
        last.parse().ok()?
    };
    if end < start {
        return None;
    }
    if start >= length {
        return Some(RangeRequest::Unsatisfiable);
    }
    Some(RangeRequest::Part(start, end.min(length - 1)))
}

/// If-Range holds when absent, or when it equals the current strong ETag or
/// the exact Last-Modified date.
fn if_range_holds(headers: &HeaderMap, etag: &HeaderValue, last_modified: Option<&str>) -> bool {
    let Some(value) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let value = value.trim();
    if value.starts_with('"') {
        return etag.to_str().is_ok_and(|ours| ours == value);
    }
    last_modified == Some(value)
}

fn etag(length: u64, modified: Option<SystemTime>) -> HeaderValue {
    let nanos = modified
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    // Strong: size and modification time in nanoseconds, so it can serve
    // If-Range, which accepts only strong validators.
    HeaderValue::from_str(&format!("\"{length:x}-{nanos:x}\"")).expect("hex is a valid header")
}

/// RFC 9110 §13.1: If-None-Match wins; If-Modified-Since only without it.
fn not_modified(headers: &HeaderMap, etag: &HeaderValue, modified: Option<SystemTime>) -> bool {
    if let Some(inm) = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        let ours = etag.to_str().unwrap_or("");
        let ours_weakless = ours.trim_start_matches("W/");
        return inm
            .split(',')
            .map(str::trim)
            .any(|tag| tag == "*" || tag.trim_start_matches("W/") == ours_weakless);
    }
    if let (Some(since), Some(modified)) = (
        headers
            .get(IF_MODIFIED_SINCE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| httpdate::parse_http_date(v).ok()),
        modified,
    ) {
        // HTTP dates have whole seconds.
        let modified_secs = modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(u64::MAX);
        let since_secs = since
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        return modified_secs <= since_secs;
    }
    false
}

fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

/// Streams a file in 64 KiB chunks, stopping at the length announced in
/// `Content-Length` even if the file grows meanwhile.
struct FileBody {
    file: tokio::fs::File,
    remaining: u64,
    chunk: Option<BytesMut>,
}

impl FileBody {
    fn new(file: tokio::fs::File, length: u64) -> Self {
        Self {
            file,
            remaining: length,
            chunk: None,
        }
    }
}

impl HttpBody for FileBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(None);
        }
        let want = this.remaining.min(CHUNK as u64) as usize;
        let chunk = this.chunk.get_or_insert_with(|| BytesMut::zeroed(want));
        let mut read_buf = ReadBuf::new(&mut chunk[..]);
        ready!(Pin::new(&mut this.file).poll_read(cx, &mut read_buf))?;
        let filled = read_buf.filled().len();
        let mut chunk = this.chunk.take().expect("chunk present");
        if filled == 0 {
            return Poll::Ready(Some(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "file shrank while being sent",
            ))));
        }
        chunk.truncate(filled);
        this.remaining -= filled as u64;
        Poll::Ready(Some(Ok(Frame::data(chunk.freeze()))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

#[cfg(test)]
mod properties {
    //! Property tests (doc 05 §6): path checks and Range parsing on any input.
    use super::*;
    use proptest::prelude::*;
    use std::path::{Component, PathBuf};

    fn hostile_path() -> impl Strategy<Value = String> {
        let pieces = prop::sample::select(vec![
            "..", ".", "/", "\\", ":", "\0", " ", "a", "b.txt", "con", "COM1", "nul.txt", "~",
            ".git", "x.", "%", "é", "//",
        ]);
        prop::collection::vec(pieces, 0..12).prop_map(|v| v.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4096))]

        #[test]
        fn safe_segments_never_leave_the_root(path in prop_oneof![hostile_path(), any::<String>()]) {
            if let Some(segments) = safe_segments(&path) {
                let joined: PathBuf = segments.iter().collect();
                for component in joined.components() {
                    prop_assert!(matches!(component, Component::Normal(_)), "{path:?} -> {component:?}");
                }
                for segment in &segments {
                    prop_assert!(!segment.is_empty() && !segment.starts_with('.'));
                    prop_assert!(!segment.contains(['\\', ':', '\0', '/']));
                    prop_assert!(!is_windows_device(segment));
                }
            }
        }

        #[test]
        fn range_parts_stay_inside_the_file(spec in "[ -~]{0,40}", length in 0u64..1_000_000) {
            let mut headers = HeaderMap::new();
            if let Ok(value) = HeaderValue::from_str(&format!("bytes={spec}")) {
                headers.insert(RANGE, value);
                if let Some(RangeRequest::Part(start, end)) = parse_range(&headers, length) {
                    prop_assert!(start <= end && end < length, "{spec:?} len {length}: {start}-{end}");
                }
            }
        }

        #[test]
        fn numeric_ranges_follow_the_rfc(a in 0u64..2_000, b in 0u64..2_000, length in 1u64..1_000) {
            let mut headers = HeaderMap::new();
            headers.insert(RANGE, HeaderValue::from_str(&format!("bytes={a}-{b}")).unwrap());
            match parse_range(&headers, length) {
                None => prop_assert!(b < a),
                Some(RangeRequest::Unsatisfiable) => prop_assert!(a >= length),
                Some(RangeRequest::Part(s, e)) => {
                    prop_assert_eq!(s, a);
                    prop_assert_eq!(e, b.min(length - 1));
                }
                Some(RangeRequest::Full) => prop_assert!(false, "Full from a valid range"),
            }
        }
    }
}
