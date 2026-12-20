//! Middleware (ADR "Middleware và extractor", G3): `async fn(Context<S>,
//! Next<S>) -> impl IntoResponse`. Code before `next.run(ctx)` runs before
//! the handler, code after it sees the response; returning without calling
//! `next` stops the request there. Chains are assembled once at start-up,
//! so routes without middleware keep the plain handler path.

use crate::context::Context;
use crate::handler::{BoxFuture, ErasedHandler};
use crate::response::{IntoResponse, Response};
use std::future::Future;
use std::sync::Arc;

/// A middleware with its concrete type erased.
pub(crate) type Mw<S> = Arc<dyn Fn(Context<S>, Next<S>) -> BoxFuture + Send + Sync>;

pub(crate) fn erase<S, F, Fut, R>(f: F) -> Mw<S>
where
    S: Send + Sync + 'static,
    F: Fn(Context<S>, Next<S>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: IntoResponse,
{
    Arc::new(move |ctx, next| {
        let future = f(ctx, next);
        Box::pin(async move { future.await.into_response() })
    })
}

/// The rest of the chain: later middleware, then the handler (or the
/// router's own 404/405/OPTIONS answer). Usable once.
pub struct Next<S = ()> {
    chain: Arc<[Mw<S>]>,
    index: usize,
    end: End<S>,
}

pub(crate) enum End<S> {
    Handler(Arc<dyn ErasedHandler<S>>),
    Ready(Response),
}

impl<S: Send + Sync + 'static> Next<S> {
    pub(crate) fn start(chain: Arc<[Mw<S>]>, end: End<S>) -> Self {
        Self {
            chain,
            index: 0,
            end,
        }
    }

    /// Runs the rest of the chain and returns its response.
    pub fn run(self, ctx: Context<S>) -> impl Future<Output = Response> + Send + 'static {
        self.call(ctx)
    }

    pub(crate) fn call(self, ctx: Context<S>) -> BoxFuture {
        match self.chain.get(self.index) {
            Some(mw) => {
                let mw = mw.clone();
                let next = Next {
                    chain: self.chain,
                    index: self.index + 1,
                    end: self.end,
                };
                mw(ctx, next)
            }
            None => match self.end {
                End::Handler(handler) => handler.call(ctx),
                End::Ready(response) => Box::pin(std::future::ready(response)),
            },
        }
    }
}

/// A handler wrapped in its middleware chain.
pub(crate) struct Chained<S> {
    pub chain: Arc<[Mw<S>]>,
    pub handler: Arc<dyn ErasedHandler<S>>,
}

impl<S: Send + Sync + 'static> ErasedHandler<S> for Chained<S> {
    fn call(&self, ctx: Context<S>) -> BoxFuture {
        Next::start(self.chain.clone(), End::Handler(self.handler.clone())).call(ctx)
    }
}
