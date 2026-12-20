//! HTTP/1.1 protocol upgrades (`Connection: upgrade`), the base for
//! WebSocket. The handler answers `101 Switching Protocols`; once that
//! response is sent, [`Upgrade`] resolves to the raw connection.

use crate::error::{Error, Result};
use hyper_util::rt::TokioIo;
use std::future::{Future, IntoFuture};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A pending upgrade: await it (after returning the 101 response) to get
/// the connection.
pub struct Upgrade(pub(crate) hyper::upgrade::OnUpgrade);

impl IntoFuture for Upgrade {
    type Output = Result<Upgraded>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<Upgraded>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            self.0
                .await
                .map(|io| Upgraded(TokioIo::new(io)))
                .map_err(|e| Error::bad_request("protocol upgrade failed").with_source(e))
        })
    }
}

/// The connection after an upgrade: plain bytes both ways.
pub struct Upgraded(TokioIo<hyper::upgrade::Upgraded>);

impl std::fmt::Debug for Upgraded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Upgraded")
    }
}

impl AsyncRead for Upgraded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Upgraded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }
}
