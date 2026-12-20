use paca::{App, Context, Method, StatusCode, TestClient};

async fn ok(ctx: Context) -> String {
    let params: Vec<String> = ctx.params().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{} {}", ctx.method(), params.join(","))
}

async fn fixed(_: Context) -> &'static str {
    "static"
}

fn app() -> App {
    App::new()
        .get("/", ok)
        .get("/users/new", fixed)
        .get("/users/{id}", ok)
        .post("/users/{id}", ok)
        .get("/files/{*rest}", ok)
        .get("/a", ok)
}

#[tokio::test]
async fn exact_param_and_wildcard() {
    let c = TestClient::new(app());
    assert_eq!(c.get("/").send().await.text(), "GET ");
    assert_eq!(c.get("/users/42").send().await.text(), "GET id=42");
    assert_eq!(c.post("/users/42").send().await.text(), "POST id=42");
    assert_eq!(
        c.get("/files/a/b/c.txt").send().await.text(),
        "GET rest=a/b/c.txt"
    );
}

#[tokio::test]
async fn static_segment_wins_over_parameter() {
    let c = TestClient::new(app());
    assert_eq!(c.get("/users/new").send().await.text(), "static");
}

#[tokio::test]
async fn params_are_percent_decoded_without_splitting_segments() {
    let c = TestClient::new(app());
    assert_eq!(c.get("/users/a%20b").send().await.text(), "GET id=a b");
    assert_eq!(c.get("/users/a%2Fb").send().await.text(), "GET id=a/b");
    let bad = c.get("/users/%FF").send().await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_path_is_404() {
    let c = TestClient::new(app());
    let r = c.get("/nope").send().await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(r.text(), "Not Found\n");
}

#[tokio::test]
async fn trailing_slash_is_exact() {
    let c = TestClient::new(app());
    assert_eq!(c.get("/a").send().await.status(), StatusCode::OK);
    assert_eq!(c.get("/a/").send().await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn wrong_method_is_405_with_allow() {
    let c = TestClient::new(app());
    let r = c.delete("/users/1").send().await;
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(r.header("allow"), Some("GET, POST, HEAD, OPTIONS"));
}

#[tokio::test]
async fn head_comes_from_get_without_body() {
    let c = TestClient::new(App::new().get("/", fixed));
    let r = c.head("/").send().await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.header("content-length"), Some("6"));
    assert!(r.bytes().is_empty());
}

#[tokio::test]
async fn explicit_head_handler_wins() {
    async fn head(_: Context) -> StatusCode {
        StatusCode::NO_CONTENT
    }
    let app = App::new().get("/", fixed).route(Method::HEAD, "/", head);
    let r = TestClient::new(app).head("/").send().await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn options_lists_methods() {
    let c = TestClient::new(app());
    let r = c.options("/users/1").send().await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    assert_eq!(r.header("allow"), Some("GET, POST, HEAD, OPTIONS"));
}

#[test]
fn duplicate_route_stops_mounting() {
    let errors = TestClient::try_new(App::new().get("/x", fixed).get("/x", fixed))
        .err()
        .unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("registered twice"), "{errors:?}");
}

#[test]
fn ambiguous_route_stops_mounting() {
    let errors = TestClient::try_new(App::new().get("/u/{id}", ok).get("/u/{name}", ok))
        .err()
        .unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[test]
fn route_without_leading_slash_stops_mounting() {
    let errors = TestClient::try_new(App::new().get("x", ok)).err().unwrap();
    assert!(errors[0].contains("must start with '/'"), "{errors:?}");
}

#[test]
fn every_error_is_reported_at_once() {
    let app = App::new()
        .get("x", ok)
        .get("/d", ok)
        .get("/d", ok)
        .get("/u/{a}", ok)
        .get("/u/{b}", ok);
    assert_eq!(TestClient::try_new(app).err().unwrap().len(), 3);
}
