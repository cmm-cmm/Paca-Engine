use paca::{App, Context, Error, Response, Result, StatusCode, TestClient};
use serde::{Deserialize, Serialize};

struct State {
    name: &'static str,
}

#[tokio::test]
async fn state_is_typed() {
    async fn h(ctx: Context<State>) -> String {
        ctx.state().name.to_owned()
    }
    let c = TestClient::new(App::with_state(State { name: "paca" }).get("/", h));
    assert_eq!(c.get("/").send().await.text(), "paca");
}

#[tokio::test]
async fn query_pairs_and_typed_query() {
    #[derive(Deserialize)]
    struct Q {
        page: u32,
        q: String,
    }
    async fn pairs(ctx: Context) -> String {
        ctx.query_pairs()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&")
    }
    async fn typed(ctx: Context) -> Result<String> {
        let q: Q = ctx.query()?;
        Ok(format!("{}:{}", q.page, q.q))
    }
    let c = TestClient::new(App::new().get("/p", pairs).get("/t", typed));
    assert_eq!(c.get("/p?a=1&b=x+y").send().await.text(), "a=1&b=x y");
    assert_eq!(
        c.get("/t?page=2&q=rust%20web").send().await.text(),
        "2:rust web"
    );
    assert_eq!(
        c.get("/t?page=x&q=1").send().await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn body_reads_once() {
    async fn twice(mut ctx: Context) -> Result<String> {
        let first = ctx.body_text().await?;
        let second = ctx.body_text().await;
        Ok(format!(
            "{first}|{}",
            second.err().map(|e| e.status().as_u16()).unwrap_or(0)
        ))
    }
    let c = TestClient::new(App::new().post("/", twice));
    assert_eq!(c.post("/").body("abc").send().await.text(), "abc|500");
}

#[tokio::test]
async fn body_over_limit_is_413() {
    async fn read(mut ctx: Context) -> Result<Response> {
        Ok(Response::bytes(ctx.body_bytes().await?))
    }
    let c = TestClient::new(App::new().post("/", read)).body_limit(8);
    assert_eq!(
        c.post("/").body("12345678").send().await.status(),
        StatusCode::OK
    );
    assert_eq!(
        c.post("/").body("123456789").send().await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn invalid_utf8_text_is_400() {
    async fn text(mut ctx: Context) -> Result<String> {
        ctx.body_text().await
    }
    let c = TestClient::new(App::new().post("/", text));
    assert_eq!(
        c.post("/").body(vec![0xff, 0xfe]).send().await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Item {
    id: u64,
    name: String,
}

async fn create(mut ctx: Context) -> Result<(StatusCode, Response)> {
    let item: Item = ctx.json().await?;
    Ok((StatusCode::CREATED, Response::json(&item)))
}

#[tokio::test]
async fn json_round_trip() {
    let c = TestClient::new(App::new().post("/items", create));
    let item = Item {
        id: 1,
        name: "paca".into(),
    };
    let r = c.post("/items").json(&item).send().await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(r.header("content-type"), Some("application/json"));
    assert_eq!(r.json::<Item>(), item);
}

#[tokio::test]
async fn json_needs_json_content_type() {
    let c = TestClient::new(App::new().post("/items", create));
    let r = c
        .post("/items")
        .header("content-type", "text/plain")
        .body(r#"{"id":1,"name":"x"}"#)
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let r = c
        .post("/items")
        .header("content-type", "application/vnd.api+json; charset=utf-8")
        .body(r#"{"id":1,"name":"x"}"#)
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn invalid_json_is_400_with_reason() {
    let c = TestClient::new(App::new().post("/items", create));
    let r = c
        .post("/items")
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.text().starts_with("invalid JSON"), "{}", r.text());
}

#[tokio::test]
async fn request_facts() {
    async fn facts(ctx: Context) -> String {
        format!(
            "{} {} {:?} {}",
            ctx.scheme(),
            ctx.path(),
            ctx.host(),
            ctx.header("x-a").unwrap_or("-")
        )
    }
    let c = TestClient::new(App::new().get("/f", facts));
    assert_eq!(
        c.get("/f").header("x-a", "1").send().await.text(),
        "http /f Some(\"localhost\") 1"
    );
}

#[test]
fn error_is_usable_from_main() {
    let e = Error::bad_request("bad");
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert_eq!(format!("{e}"), "400 bad");
    assert_eq!(format!("{}", Error::internal("boom")), "boom");
}
