use crate::dispatch::{AppSite, Site};
use crate::handler::{Erased, Handler};
use crate::router::Router;
use crate::static_files::{PendingMount, normalize_prefix};
use http::Method;
use std::path::PathBuf;
use std::sync::Arc;

/// An application: typed state plus routes.
///
/// Registration never fails on the spot; problems (a malformed or ambiguous
/// route, a duplicate) are collected and reported when the app is mounted,
/// so the server refuses to start instead of hiding a route.
pub struct App<S = ()> {
    state: Arc<S>,
    router: Router<S>,
    statics: Vec<PendingMount>,
    errors: Vec<String>,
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
            statics: Vec::new(),
            errors: Vec::new(),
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

    /// Serves files from `root` under `prefix` (`"/assets"`, or `"/"` for
    /// the whole site), with `GET` and `HEAD`. Inside its prefix the mount
    /// wins; an app route under the prefix stops the server at start-up.
    /// A directory serves its `index.html`; there are no listings.
    pub fn static_dir(mut self, prefix: &str, root: impl Into<PathBuf>) -> Self {
        match normalize_prefix(prefix) {
            Ok(prefix) => self.statics.push(PendingMount {
                prefix,
                root: root.into(),
            }),
            Err(error) => self.errors.push(error),
        }
        self
    }

    pub(crate) fn into_site(mut self) -> Result<Arc<dyn Site>, Vec<String>> {
        let mut errors = std::mem::take(&mut self.errors);
        if let Err(route_errors) = self.router.finish() {
            errors.extend(route_errors);
        }
        let mut statics = Vec::new();
        for pending in self.statics {
            match pending.finish() {
                Ok(mount) => statics.push(mount),
                Err(error) => errors.push(error),
            }
        }
        for (i, a) in statics.iter().enumerate() {
            for b in &statics[i + 1..] {
                if a.covers_route(display(&b.prefix)) || b.covers_route(display(&a.prefix)) {
                    errors.push(format!(
                        "static mounts {:?} and {:?} overlap",
                        display(&a.prefix),
                        display(&b.prefix)
                    ));
                }
            }
            for route in self.router.paths() {
                if a.covers_route(route) {
                    errors.push(format!(
                        "route {route:?} is hidden by static mount {:?}",
                        display(&a.prefix)
                    ));
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Arc::new(AppSite {
            state: self.state,
            router: self.router,
            statics,
        }))
    }
}

fn display(prefix: &str) -> &str {
    if prefix.is_empty() { "/" } else { prefix }
}
