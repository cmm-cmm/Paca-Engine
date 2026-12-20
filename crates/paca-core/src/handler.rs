use crate::context::Context;
use crate::response::{IntoResponse, Response};
use std::future::Future;
use std::pin::Pin;

mod sealed {
    pub trait Sealed<S> {}
}

/// A request handler: any `async fn(Context<S>) -> impl IntoResponse`.
///
/// The trait is sealed until the API settles (G1–G2); write plain `async fn`s
/// or closures returning a future.
pub trait Handler<S>: sealed::Sealed<S> + Clone + Send + Sync + 'static {
    #[doc(hidden)]
    fn call(&self, ctx: Context<S>) -> impl Future<Output = Response> + Send + 'static;
}

impl<S, F, Fut, R> sealed::Sealed<S> for F
where
    F: Fn(Context<S>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: IntoResponse,
{
}

impl<S, F, Fut, R> Handler<S> for F
where
    S: Send + Sync + 'static,
    F: Fn(Context<S>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: IntoResponse,
{
    fn call(&self, ctx: Context<S>) -> impl Future<Output = Response> + Send + 'static {
        let future = self(ctx);
        async move { future.await.into_response() }
    }
}

pub(crate) type BoxFuture = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

/// A handler with its concrete type erased once, at registration.
pub(crate) trait ErasedHandler<S>: Send + Sync {
    fn call(&self, ctx: Context<S>) -> BoxFuture;
}

pub(crate) struct Erased<H>(pub H);

impl<S, H> ErasedHandler<S> for Erased<H>
where
    S: Send + Sync + 'static,
    H: Handler<S>,
{
    fn call(&self, ctx: Context<S>) -> BoxFuture {
        Box::pin(self.0.call(ctx))
    }
}
