use crate::context::Context;
use crate::dispatch::{AppSite, Site};
use crate::handler::{Erased, ErasedHandler, Handler};
use crate::middleware::{Chained, Mw, Next, erase};
use crate::response::IntoResponse;
use crate::router::Router;
use crate::static_files::{PendingMount, normalize_prefix};
use http::Method;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

/// An application: typed state plus routes.
///
/// Registration never fails on the spot; problems (a malformed or ambiguous
/// route, a duplicate) are collected and reported when the app is mounted,
/// so the server refuses to start instead of hiding a route.
pub struct App<S = ()> {
    state: Arc<S>,
    routes: Vec<PendingRoute<S>>,
    middleware: Vec<Mw<S>>,
    statics: Vec<PendingMount>,
    errors: Vec<String>,
    upgrades: bool,
}

/// A route waiting for the app's middleware, known only at mount time.
struct PendingRoute<S> {
    method: Method,
    path: String,
    handler: Arc<dyn ErasedHandler<S>>,
    /// Middleware from enclosing groups, outermost first.
    chain: Vec<Mw<S>>,
}

fn join(prefix: &str, path: &mut String) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err(format!("route {path:?}: path must start with '/'"));
    }
    *path = if path == "/" {
        if prefix.is_empty() {
            "/".to_owned()
        } else {
            prefix.to_owned()
        }
    } else {
        format!("{prefix}{path}")
    };
    Ok(())
}

// The route methods below are written out for both `App` and `Group`
// (no macro) so compile errors point at plain methods.

/// Routes sharing a path prefix and middleware; see [`App::group`].
pub struct Group<S = ()> {
    prefix: String,
    middleware: Vec<Mw<S>>,
    routes: Vec<PendingRoute<S>>,
    errors: Vec<String>,
    upgrades: bool,
}

impl<S: Send + Sync + 'static> Group<S> {
    fn new(prefix: &str) -> Self {
        let mut errors = Vec::new();
        let trimmed = prefix.trim_end_matches('/');
        if !prefix.starts_with('/') {
            errors.push(format!("group {prefix:?}: prefix must start with '/'"));
        }
        if trimmed.contains(['{', '}']) {
            errors.push(format!("group {prefix:?}: prefix cannot hold parameters"));
        }
        Self {
            prefix: trimmed.to_owned(),
            middleware: Vec::new(),
            routes: Vec::new(),
            errors,
            upgrades: false,
        }
    }

    /// Registers `handler` for `method` on `path`, under the group prefix.
    pub fn route<H: Handler<S>>(mut self, method: Method, path: &str, handler: H) -> Self {
        self.routes.push(PendingRoute {
            method,
            path: path.to_owned(),
            handler: Arc::new(Erased(handler)),
            chain: Vec::new(),
        });
        self
    }

    /// A WebSocket endpoint under the group prefix; see [`App::websocket`].
    #[cfg(feature = "ws")]
    pub fn websocket<F, Fut>(mut self, path: &str, on_open: F) -> Self
    where
        F: Fn(crate::ws::WebSocket, Context<S>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.upgrades = true;
        self.get(path, move |ctx: Context<S>| {
            let on_open = on_open.clone();
            async move { crate::ws::accept(ctx, on_open) }
        })
    }

    /// Middleware for every route of this group (and its inner groups),
    /// whenever it is registered; earlier registrations run first.
    pub fn middleware<F, Fut, R>(mut self, f: F) -> Self
    where
        F: Fn(Context<S>, Next<S>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.middleware.push(erase(f));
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

    /// Routes under `prefix` (`"/admin"`) that share middleware. Inside,
    /// `"/"` names the prefix itself and `"/users"` is `/admin/users`.
    /// Group middleware runs after the enclosing app's or group's.
    pub fn group(mut self, prefix: &str, build: impl FnOnce(Group<S>) -> Group<S>) -> Self {
        let group = build(Group::new(prefix));
        let Group {
            prefix,
            middleware,
            routes,
            errors,
            upgrades,
        } = group;
        self.errors.extend(errors);
        self.upgrades |= upgrades;
        for mut route in routes {
            let mut chain = middleware.clone();
            chain.append(&mut route.chain);
            route.chain = chain;
            if let Err(error) = join(&prefix, &mut route.path) {
                self.errors.push(error);
                continue;
            }
            self.routes.push(route);
        }
        self
    }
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
            routes: Vec::new(),
            middleware: Vec::new(),
            statics: Vec::new(),
            errors: Vec::new(),
            upgrades: false,
        }
    }

    /// A WebSocket endpoint at `path` (GET): `on_open` runs with the socket
    /// and the request's context once the handshake is done. App and group
    /// middleware run before the handshake, so they can refuse it.
    #[cfg(feature = "ws")]
    pub fn websocket<F, Fut>(mut self, path: &str, on_open: F) -> Self
    where
        F: Fn(crate::ws::WebSocket, Context<S>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.upgrades = true;
        self.get(path, move |ctx: Context<S>| {
            let on_open = on_open.clone();
            async move { crate::ws::accept(ctx, on_open) }
        })
    }

    /// Marks the app as switching protocols on some route (WebSocket), so
    /// the server allows HTTP/1.1 upgrades. `ws` routes do this themselves.
    pub fn allow_upgrades(mut self) -> Self {
        self.upgrades = true;
        self
    }

    /// Registers `handler` for `method` on `path` (`/users/{id}`, `/files/{*rest}`).
    pub fn route<H: Handler<S>>(mut self, method: Method, path: &str, handler: H) -> Self {
        self.routes.push(PendingRoute {
            method,
            path: path.to_owned(),
            handler: Arc::new(Erased(handler)),
            chain: Vec::new(),
        });
        self
    }

    /// Middleware for the whole app: every route, and the router's own
    /// 404, 405 and OPTIONS answers. Static mounts do not pass through it.
    /// Earlier registrations run first (outermost), before group middleware.
    pub fn middleware<F, Fut, R>(mut self, f: F) -> Self
    where
        F: Fn(Context<S>, Next<S>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.middleware.push(erase(f));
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

    /// Routes under `prefix` (`"/admin"`) that share middleware. Inside,
    /// `"/"` names the prefix itself and `"/users"` is `/admin/users`.
    /// Group middleware runs after the enclosing app's or group's.
    pub fn group(mut self, prefix: &str, build: impl FnOnce(Group<S>) -> Group<S>) -> Self {
        let group = build(Group::new(prefix));
        let Group {
            prefix,
            middleware,
            routes,
            errors,
            upgrades,
        } = group;
        self.errors.extend(errors);
        self.upgrades |= upgrades;
        for mut route in routes {
            let mut chain = middleware.clone();
            chain.append(&mut route.chain);
            route.chain = chain;
            if let Err(error) = join(&prefix, &mut route.path) {
                self.errors.push(error);
                continue;
            }
            self.routes.push(route);
        }
        self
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
        let mut router = Router::new();
        for route in self.routes {
            let mut chain = self.middleware.clone();
            chain.extend(route.chain);
            let handler: Arc<dyn ErasedHandler<S>> = if chain.is_empty() {
                route.handler
            } else {
                Arc::new(Chained {
                    chain: chain.into(),
                    handler: route.handler,
                })
            };
            router.add(route.method, &route.path, handler);
        }
        if let Err(route_errors) = router.finish() {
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
            for route in router.paths() {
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
            router,
            statics,
            middleware: (!self.middleware.is_empty()).then(|| self.middleware.into()),
            upgrades: self.upgrades,
        }))
    }
}

fn display(prefix: &str) -> &str {
    if prefix.is_empty() { "/" } else { prefix }
}
