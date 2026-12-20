//! Method/path router. `matchit` stays private to this module so it can be
//! replaced without touching the public API.

use crate::context::Params;
use crate::handler::ErasedHandler;
use http::{HeaderValue, Method};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) struct Endpoint<S> {
    handlers: Vec<(Method, Arc<dyn ErasedHandler<S>>)>,
    allow: HeaderValue,
}

impl<S> Endpoint<S> {
    pub(crate) fn find(&self, method: &Method) -> Option<&Arc<dyn ErasedHandler<S>>> {
        self.handlers
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, h)| h)
    }

    pub(crate) fn allow(&self) -> &HeaderValue {
        &self.allow
    }

    fn compute_allow(&mut self) {
        let mut methods: Vec<&str> = self.handlers.iter().map(|(m, _)| m.as_str()).collect();
        if methods.contains(&"GET") && !methods.contains(&"HEAD") {
            methods.push("HEAD");
        }
        if !methods.contains(&"OPTIONS") {
            methods.push("OPTIONS");
        }
        self.allow = HeaderValue::from_str(&methods.join(", ")).expect("method names are tokens");
    }
}

pub(crate) struct Router<S> {
    matcher: matchit::Router<usize>,
    endpoints: Vec<Endpoint<S>>,
    paths: HashMap<String, usize>,
    errors: Vec<String>,
}

pub(crate) enum Lookup<'r, S> {
    Found(&'r Endpoint<S>, Params),
    NotFound,
    BadPath,
}

impl<S> Router<S> {
    pub(crate) fn new() -> Self {
        Self {
            matcher: matchit::Router::new(),
            endpoints: Vec::new(),
            paths: HashMap::new(),
            errors: Vec::new(),
        }
    }

    pub(crate) fn add(&mut self, method: Method, path: &str, handler: Arc<dyn ErasedHandler<S>>) {
        if !path.starts_with('/') {
            self.errors
                .push(format!("route {method} {path:?}: path must start with '/'"));
            return;
        }
        let index = match self.paths.get(path) {
            Some(&index) => index,
            None => {
                let index = self.endpoints.len();
                if let Err(error) = self.matcher.insert(path, index) {
                    self.errors
                        .push(format!("route {method} {path:?}: {error}"));
                    return;
                }
                self.paths.insert(path.to_owned(), index);
                self.endpoints.push(Endpoint {
                    handlers: Vec::new(),
                    allow: HeaderValue::from_static(""),
                });
                index
            }
        };
        let endpoint = &mut self.endpoints[index];
        if endpoint.find(&method).is_some() {
            self.errors
                .push(format!("route {method} {path:?} is registered twice"));
            return;
        }
        endpoint.handlers.push((method, handler));
    }

    /// Finishes registration; returns every routing error found.
    pub(crate) fn finish(&mut self) -> Result<(), Vec<String>> {
        for endpoint in &mut self.endpoints {
            endpoint.compute_allow();
        }
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(std::mem::take(&mut self.errors))
        }
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        self.paths.keys().map(String::as_str)
    }

    pub(crate) fn lookup(&self, path: &str) -> Lookup<'_, S> {
        let Ok(matched) = self.matcher.at(path) else {
            return Lookup::NotFound;
        };
        let mut params = Params::default();
        for (name, raw) in matched.params.iter() {
            match percent_encoding::percent_decode_str(raw).decode_utf8() {
                Ok(value) => params.push(name, value.into_owned()),
                Err(_) => return Lookup::BadPath,
            }
        }
        Lookup::Found(&self.endpoints[*matched.value], params)
    }
}
