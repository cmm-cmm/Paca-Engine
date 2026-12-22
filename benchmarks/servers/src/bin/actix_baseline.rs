//! Actix Web 4, HTTP/1.1 only, the same routes and bodies. One worker per CPU
//! the process may use (taskset limits it), like Tokio's default in the others.
use actix_web::http::header::ContentType;
use actix_web::{App, HttpResponse, HttpServer, web};
use bytes::Bytes;
use paca_bench_servers::{BODY_LIMIT, HELLO, addr, message};

async fn hello() -> HttpResponse {
    HttpResponse::Ok()
        .content_type("text/plain; charset=utf-8")
        .body(Bytes::from_static(HELLO))
}

async fn json() -> HttpResponse {
    let body = serde_json::to_vec(&message()).expect("serialize");
    HttpResponse::Ok()
        .content_type(ContentType::json())
        .body(body)
}

async fn echo(body: Bytes) -> HttpResponse {
    HttpResponse::Ok()
        .content_type(ContentType::octet_stream())
        .body(body)
}

async fn not_found() -> HttpResponse {
    HttpResponse::NotFound()
        .content_type("text/plain; charset=utf-8")
        .body("Not Found\n")
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    HttpServer::new(|| {
        App::new()
            .app_data(web::PayloadConfig::new(BODY_LIMIT))
            .route("/", web::get().to(hello))
            .route("/json", web::get().to(json))
            .route("/echo", web::post().to(echo))
            .default_service(web::to(not_found))
    })
    .workers(workers)
    .bind(addr())?
    .run()
    .await
}
