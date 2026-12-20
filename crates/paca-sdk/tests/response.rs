use paca::{App, Context, Error, Response, StatusCode, TestClient};

async fn get(c: &TestClient, path: &str) -> paca::TestResponse {
    c.get(path).send().await
}

#[tokio::test]
async fn into_response_conversions() {
    async fn s(_: Context) -> &'static str {
        "s"
    }
    async fn owned(_: Context) -> String {
        "o".into()
    }
    async fn bytes(_: Context) -> Vec<u8> {
        vec![1, 2]
    }
    async fn status(_: Context) -> StatusCode {
        StatusCode::ACCEPTED
    }
    async fn tuple(_: Context) -> (StatusCode, &'static str) {
        (StatusCode::CREATED, "t")
    }
    async fn html(_: Context) -> Response {
        Response::html("<b>h</b>")
    }
    let c = TestClient::new(
        App::new()
            .get("/s", s)
            .get("/o", owned)
            .get("/b", bytes)
            .get("/st", status)
            .get("/t", tuple)
            .get("/h", html),
    );
    let r = get(&c, "/s").await;
    assert_eq!(
        (r.text().as_str(), r.header("content-type")),
        ("s", Some("text/plain; charset=utf-8"))
    );
    assert_eq!(get(&c, "/o").await.text(), "o");
    let r = get(&c, "/b").await;
    assert_eq!(
        (r.bytes().as_ref(), r.header("content-type")),
        (&[1u8, 2][..], Some("application/octet-stream"))
    );
    assert_eq!(get(&c, "/st").await.status(), StatusCode::ACCEPTED);
    let r = get(&c, "/t").await;
    assert_eq!((r.status(), r.text().as_str()), (StatusCode::CREATED, "t"));
    assert_eq!(
        get(&c, "/h").await.header("content-type"),
        Some("text/html; charset=utf-8")
    );
}

#[tokio::test]
async fn client_errors_show_message_server_errors_do_not() {
    async fn bad(_: Context) -> Result<String, Error> {
        Err(Error::bad_request("id phải là số"))
    }
    async fn boom(_: Context) -> Result<String, Error> {
        Err(Error::internal("db password wrong"))
    }
    let c = TestClient::new(App::new().get("/bad", bad).get("/boom", boom));
    let r = get(&c, "/bad").await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::BAD_REQUEST, "id phải là số\n")
    );
    let r = get(&c, "/boom").await;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(r.text(), "Internal Server Error\n");
}

#[tokio::test]
async fn invalid_header_becomes_500() {
    async fn h(_: Context) -> Response {
        Response::text("x").header("bad header", "v")
    }
    let r = get(&TestClient::new(App::new().get("/", h)), "/").await;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn panic_becomes_500_and_server_keeps_going() {
    async fn panics(_: Context) -> &'static str {
        panic!("handler bug")
    }
    async fn fine(_: Context) -> &'static str {
        "fine"
    }
    let c = TestClient::new(App::new().get("/p", panics).get("/f", fine));
    let r = get(&c, "/p").await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error\n")
    );
    assert_eq!(get(&c, "/f").await.text(), "fine");
}

#[tokio::test]
async fn redirects() {
    async fn see(_: Context) -> Response {
        Response::redirect_see_other("/done")
    }
    async fn perm(_: Context) -> Response {
        Response::redirect_permanent("/new")
    }
    let c = TestClient::new(App::new().get("/s", see).get("/p", perm));
    let r = get(&c, "/s").await;
    assert_eq!(
        (r.status(), r.header("location")),
        (StatusCode::SEE_OTHER, Some("/done"))
    );
    let r = get(&c, "/p").await;
    assert_eq!(
        (r.status(), r.header("location")),
        (StatusCode::PERMANENT_REDIRECT, Some("/new"))
    );
}

#[tokio::test]
async fn closures_are_handlers() {
    let c = TestClient::new(App::new().get("/", |_ctx: Context| async { "closure" }));
    assert_eq!(get(&c, "/").await.text(), "closure");
}
