//! Middleware order, short-circuit, groups and the router's own answers
//! (ADR "Middleware và extractor").

use paca::{App, Context, Next, Response, StatusCode, TestClient};
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<String>>>;

fn tag(
    name: &'static str,
) -> impl Fn(
    Context<Log>,
    Next<Log>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
+ Clone
+ Send
+ Sync
+ 'static {
    move |ctx: Context<Log>, next: Next<Log>| {
        Box::pin(async move {
            ctx.state().lock().unwrap().push(format!("{name}>"));
            let log = ctx.state().clone();
            let response = next.run(ctx).await;
            log.lock().unwrap().push(format!("<{name}"));
            response.header(format!("x-{name}"), "1")
        })
    }
}

async fn handler(ctx: Context<Log>) -> &'static str {
    ctx.state().lock().unwrap().push("handler".into());
    "ok"
}

fn take(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

#[tokio::test]
async fn app_then_group_middleware_wrap_in_registration_order() {
    let log: Log = Arc::default();
    let app = App::with_state(log.clone())
        .middleware(tag("a"))
        .get("/open", handler)
        .group("/admin", |g| {
            g.get("/users", handler)
                .middleware(tag("g1"))
                .middleware(tag("g2"))
        })
        .middleware(tag("b"));
    let c = TestClient::new(app);

    let r = c.get("/admin/users").send().await;
    assert_eq!(r.text(), "ok");
    assert_eq!(
        take(&log),
        [
            "a>", "b>", "g1>", "g2>", "handler", "<g2", "<g1", "<b", "<a"
        ]
    );
    assert_eq!(r.header("x-g2"), Some("1"));

    let r = c.get("/open").send().await;
    assert_eq!(
        r.header("x-g1"),
        None,
        "group middleware stays in its group"
    );
    assert_eq!(take(&log), ["a>", "b>", "handler", "<b", "<a"]);
}

#[tokio::test]
async fn returning_early_skips_the_rest() {
    async fn deny(ctx: Context, next: Next) -> Response {
        if ctx.header("authorization") != Some("Bearer ok") {
            return Response::text("no").status(StatusCode::UNAUTHORIZED);
        }
        next.run(ctx).await
    }
    let hits = Arc::new(Mutex::new(0));
    let counter = hits.clone();
    let app = App::new().group("/private", |g| {
        g.middleware(deny).get("/", move |_c: Context| {
            let counter = counter.clone();
            async move {
                *counter.lock().unwrap() += 1;
                "secret"
            }
        })
    });
    let c = TestClient::new(app);
    assert_eq!(c.get("/private").send().await.status(), 401);
    assert_eq!(*hits.lock().unwrap(), 0);
    let r = c
        .get("/private")
        .header("authorization", "Bearer ok")
        .send()
        .await;
    assert_eq!(r.text(), "secret");
}

#[tokio::test]
async fn app_middleware_sees_404_405_and_options() {
    async fn stamp(ctx: Context, next: Next) -> Response {
        next.run(ctx).await.header("x-stamped", "yes")
    }
    let c = TestClient::new(
        App::new()
            .middleware(stamp)
            .get("/a", |_c: Context| async { "a" }),
    );
    for (method, path, status) in [
        (paca::Method::GET, "/missing", 404),
        (paca::Method::POST, "/a", 405),
        (paca::Method::OPTIONS, "/a", 204),
        (paca::Method::GET, "/a", 200),
    ] {
        let r = c.request(method.clone(), path).send().await;
        assert_eq!(r.status(), status, "{method} {path}");
        assert_eq!(r.header("x-stamped"), Some("yes"), "{method} {path}");
    }
    let r = c.post("/a").send().await;
    assert!(r.header("allow").unwrap().contains("GET"));
}

#[tokio::test]
async fn middleware_hands_values_to_the_handler() {
    #[derive(Clone)]
    struct User(&'static str);
    async fn auth(mut ctx: Context, next: Next) -> Response {
        ctx.set_extension(User("min"));
        next.run(ctx).await
    }
    async fn me(ctx: Context) -> String {
        ctx.extension::<User>().map_or("nobody", |u| u.0).to_owned()
    }
    let c = TestClient::new(App::new().middleware(auth).get("/me", me));
    assert_eq!(c.get("/me").send().await.text(), "min");
}

#[tokio::test]
async fn group_paths_and_errors() {
    let ok = |_c: Context| async { "x" };
    let c = TestClient::new(App::new().group("/api/", |g| {
        g.get("/", ok).group("/v1", |g| g.get("/items/{id}", ok))
    }));
    assert_eq!(c.get("/api").send().await.status(), 200);
    assert_eq!(
        c.get("/api/").send().await.status(),
        404,
        "exact trailing slash"
    );
    assert_eq!(c.get("/api/v1/items/7").send().await.status(), 200);

    let errors = TestClient::try_new(App::new().group("api", |g| g.get("/", ok)))
        .err()
        .unwrap();
    assert!(
        errors.iter().any(|e| e.contains("must start with '/'")),
        "{errors:?}"
    );
    let errors = TestClient::try_new(App::new().get("/x/a", ok).group("/x", |g| g.get("/a", ok)))
        .err()
        .unwrap();
    assert!(
        errors.iter().any(|e| e.contains("registered twice")),
        "{errors:?}"
    );
}

#[tokio::test]
async fn handler_panic_inside_middleware_is_still_500() {
    async fn pass(ctx: Context, next: Next) -> Response {
        next.run(ctx).await
    }
    let c = TestClient::new(
        App::new()
            .middleware(pass)
            .get("/boom", |_c: Context| async {
                if true {
                    panic!("boom");
                }
                "never"
            }),
    );
    assert_eq!(c.get("/boom").send().await.status(), 500);
}
