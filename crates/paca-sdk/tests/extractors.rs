//! Typed reads on Context: route parameters, headers, cookies, forms.

use paca::{App, Context, Result, TestClient};
use serde::Deserialize;

#[tokio::test]
async fn param_as_parses_or_rejects() {
    async fn h(ctx: Context) -> Result<String> {
        let id: u64 = ctx.param_as("id")?;
        Ok(format!("{}", id + 1))
    }
    async fn wrong_name(ctx: Context) -> Result<String> {
        ctx.param_as::<u64>("nope").map(|v| v.to_string())
    }
    let c = TestClient::new(App::new().get("/u/{id}", h).get("/w/{id}", wrong_name));
    assert_eq!(c.get("/u/41").send().await.text(), "42");
    let r = c.get("/u/abc").send().await;
    assert_eq!(r.status(), 400);
    assert!(r.text().contains("invalid id"), "{}", r.text());
    assert_eq!(c.get("/w/1").send().await.status(), 500);
}

#[tokio::test]
async fn path_params_into_a_struct() {
    #[derive(Deserialize)]
    struct P {
        org: String,
        id: u32,
    }
    async fn h(ctx: Context) -> Result<String> {
        let p: P = ctx.path_params()?;
        Ok(format!("{}:{}", p.org, p.id))
    }
    let c = TestClient::new(App::new().get("/{org}/items/{id}", h));
    assert_eq!(c.get("/kon%20ex/items/7").send().await.text(), "kon ex:7");
    assert_eq!(c.get("/k/items/x").send().await.status(), 400);
}

#[tokio::test]
async fn header_as_is_optional_and_checked() {
    async fn h(ctx: Context) -> Result<String> {
        let n: Option<u32> = ctx.header_as("x-count")?;
        Ok(format!("{n:?}"))
    }
    let c = TestClient::new(App::new().get("/", h));
    assert_eq!(c.get("/").send().await.text(), "None");
    assert_eq!(
        c.get("/").header("x-count", " 5 ").send().await.text(),
        "Some(5)"
    );
    assert_eq!(
        c.get("/").header("x-count", "five").send().await.status(),
        400
    );
}

#[tokio::test]
async fn cookies_across_headers() {
    async fn h(ctx: Context) -> String {
        let all: Vec<String> = ctx.cookies().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{:?} {}", ctx.cookie("sid"), all.join(","))
    }
    let c = TestClient::new(App::new().get("/", h));
    let r = c
        .get("/")
        .header("cookie", "theme=dark; sid=\"abc\"")
        .header("cookie", "lang=vi;junk")
        .send()
        .await;
    assert_eq!(r.text(), "Some(\"abc\") theme=dark,sid=abc,lang=vi");
    assert_eq!(c.get("/").send().await.text(), "None ");
}

#[tokio::test]
async fn form_body() {
    #[derive(Deserialize)]
    struct Login {
        user: String,
        remember: bool,
    }
    async fn h(mut ctx: Context) -> Result<String> {
        let f: Login = ctx.form().await?;
        Ok(format!("{} {}", f.user, f.remember))
    }
    let c = TestClient::new(App::new().post("/login", h));
    let form = "application/x-www-form-urlencoded; charset=utf-8";
    let r = c
        .post("/login")
        .header("content-type", form)
        .body("user=min+h&remember=true")
        .send()
        .await;
    assert_eq!(r.text(), "min h true");
    let r = c
        .post("/login")
        .header("content-type", "text/plain")
        .body("user=x")
        .send()
        .await;
    assert_eq!(r.status(), 415);
    let r = c
        .post("/login")
        .header("content-type", form)
        .body("user=x")
        .send()
        .await;
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn body_is_read_once_across_extractors() {
    async fn h(mut ctx: Context) -> Result<String> {
        let _ = ctx.body_text().await?;
        let again: Result<std::collections::HashMap<String, String>> = ctx.form().await;
        Ok(format!("{}", again.unwrap_err().status()))
    }
    let c = TestClient::new(App::new().post("/", h));
    let r = c
        .post("/")
        .header("content-type", "application/x-www-form-urlencoded")
        .body("a=1")
        .send()
        .await;
    assert_eq!(r.text(), "500 Internal Server Error");
}
