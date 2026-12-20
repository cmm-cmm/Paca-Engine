//! Raw Hyper 1.x, HTTP/1.1 keep-alive, one hand-written match per route.
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use paca_bench_servers::{BODY_LIMIT, HELLO, addr, message};
use std::convert::Infallible;
use tokio::net::TcpListener;

const TEXT: HeaderValue = HeaderValue::from_static("text/plain; charset=utf-8");
const JSON: HeaderValue = HeaderValue::from_static("application/json");
const OCTET: HeaderValue = HeaderValue::from_static("application/octet-stream");

fn reply(status: StatusCode, ct: HeaderValue, body: Bytes) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(body));
    *r.status_mut() = status;
    r.headers_mut().insert(CONTENT_TYPE, ct);
    r
}

async fn handle(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    Ok(match (req.method(), req.uri().path()) {
        (&Method::GET, "/") => reply(StatusCode::OK, TEXT, Bytes::from_static(HELLO)),
        (&Method::GET, "/json") => {
            let body = serde_json::to_vec(&message()).expect("serialize");
            reply(StatusCode::OK, JSON, Bytes::from(body))
        }
        (&Method::POST, "/echo") => match Limited::new(req.into_body(), BODY_LIMIT).collect().await {
            Ok(c) => reply(StatusCode::OK, OCTET, c.to_bytes()),
            Err(_) => reply(StatusCode::PAYLOAD_TOO_LARGE, TEXT, Bytes::from_static(b"too large\n")),
        },
        _ => reply(StatusCode::NOT_FOUND, TEXT, Bytes::from_static(b"Not Found\n")),
    })
}

#[tokio::main]
async fn main() {
    let listener = TcpListener::bind(addr()).await.expect("bind");
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = stream.set_nodelay(true);
        tokio::spawn(async move {
            let _ = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(TokioIo::new(stream), service_fn(handle))
                .await;
        });
    }
}
