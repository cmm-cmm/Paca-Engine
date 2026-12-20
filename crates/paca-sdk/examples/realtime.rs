//! Streaming both ways and server-sent events:
//!
//!     cargo run --example realtime
//!     curl -N http://127.0.0.1:8080/clock               # an event a second
//!     curl --data-binary @big.iso http://127.0.0.1:8080/upload
//!     curl -O http://127.0.0.1:8080/files/upload.bin
//!
//! Uploads are written to disk chunk by chunk, so memory stays small
//! whatever the size (capped at 1 GiB here). Set PACA_LISTEN to change the
//! address.

use paca::{App, Context, Error, Result, Server, sse};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const MAX_UPLOAD: u64 = 1 << 30;

fn upload_dir() -> PathBuf {
    std::env::temp_dir().join("paca-realtime")
}

async fn clock(_ctx: Context) -> paca::Response {
    let (events, response) = sse::channel(16);
    tokio::spawn(async move {
        for i in 0u64.. {
            let event = sse::Event::data(format!("tick {i}")).id(i.to_string());
            if events.send(event).await.is_err() {
                break; // the client went away
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    response
}

async fn upload(mut ctx: Context) -> Result<String> {
    let path = upload_dir().join("upload.bin");
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| Error::internal("cannot create upload file").with_source(e))?;
    let mut body = ctx.take_body()?;
    let mut total = 0u64;
    while let Some(chunk) = body.chunk().await? {
        total += chunk.len() as u64;
        if total > MAX_UPLOAD {
            return Err(Error::payload_too_large("uploads are limited to 1 GiB"));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| Error::internal("cannot write upload").with_source(e))?;
    }
    file.flush()
        .await
        .map_err(|e| Error::internal("cannot write upload").with_source(e))?;
    Ok(format!("stored {total} bytes\n"))
}

fn main() -> Result<()> {
    std::fs::create_dir_all(upload_dir())
        .map_err(|e| Error::internal("cannot create upload dir").with_source(e))?;
    let listen = std::env::var("PACA_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let app = App::new()
        .get("/clock", clock)
        .post("/upload", upload)
        .static_dir("/files", upload_dir());
    Server::bind(&listen)
        .request_timeout(Duration::from_secs(3600))
        .mount("localhost", app)
        .run()
}
