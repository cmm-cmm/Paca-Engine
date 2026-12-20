use crate::dispatch::{AppSite, Site};
use crate::handler::{Erased, Handler};
use crate::router::Router;
use http::Method;
use std::sync::Arc;

/// An application: typed state plus routes.
///
/// Registration never fails on the spot; problems (a malformed or ambiguous
/// route, a duplicate) are collected and reported when the app is mounted,
/// so the server refuses to start instead of hiding a route.
pub struct App<S = ()> {
    state: Arc<S>,
    router: Router<S>,
}

impl App<()> {
    /// An app without state.
    pub fn new() -> Self {
        Self::with_state(())
    }
}

impl Default for App<()> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Send + Sync + 'static> App<S> {
    /// An app whose handlers read `state` through [`crate::Context::state`].
    pub fn with_state(state: S) -> Self {
        Self {
            state: Arc::new(state),
            router: Router::new(),
        }
    }

    /// Registers `handler` for `method` on `path` (`/users/{id}`, `/files/{*rest}`).
    pub fn route<H: Handler<S>>(mut self, method: Method, path: &str, handler: H) -> Self {
        self.router.add(method, path, Arc::new(Erased(handler)));
        self
    }

    /// `GET` (HEAD is answered from it automatically).
    pub fn get<H: Handler<S>>(self, path: &str, handler: H) -> Self {
        self.route(Method::GET, path, handler)
    }

    /// `POST`.
    pub fn post<H: Handler<S>>(self, path: &str, handler: H) -> Self {
        self.route(Method::POST, path, handler)
    }

    /// `PUT`.
    pub fn put<H: Handler<S>>(self, path: &str, handler: H) -> Self {
        self.route(Method::PUT, path, handler)
    }

    /// `PATCH`.
    pub fn patch<H: Handler<S>>(self, path: &str, handler: H) -> Self {
        self.route(Method::PATCH, path, handler)
    }

    /// `DELETE`.
    pub fn delete<H: Handler<S>>(self, path: &str, handler: H) -> Self {
        self.route(Method::DELETE, path, handler)
    }

    pub(crate) fn into_site(mut self) -> Result<Arc<dyn Site>, Vec<String>> {
        self.router.finish()?;
        Ok(Arc::new(AppSite {
            state: self.state,
            router: self.router,
        }))
    }
}
