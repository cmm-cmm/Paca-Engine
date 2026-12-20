//! The session example's flow, through TestClient.

#[allow(dead_code)]
#[path = "../examples/session.rs"]
mod session;

use paca::TestClient;

/// The login form body for user `min`.
fn form_body(passphrase: &str) -> String {
    format!("user=min&password={passphrase}")
}

#[tokio::test]
async fn login_session_and_logout() {
    // Generated per run, like the example does without PACA_DEMO_PASSPHRASE.
    let passphrase = format!("t{}", std::process::id());
    let c = TestClient::new(session::app(passphrase.clone()));
    let r = c.get("/account").send().await;
    assert_eq!(r.status(), 303, "protected page redirects to the form");

    let form = "application/x-www-form-urlencoded";
    let r = c
        .post("/login")
        .header("content-type", form)
        .body(form_body("not-the-passphrase"))
        .send()
        .await;
    assert_eq!(r.status(), 401);

    let r = c
        .post("/login")
        .header("content-type", form)
        .body(form_body(&passphrase))
        .send()
        .await;
    assert_eq!(r.status(), 303);
    let cookie = r.header("set-cookie").unwrap().to_owned();
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    let sid = cookie.split(';').next().unwrap().to_owned();

    let r = c
        .get("/account")
        .header("cookie", sid.as_str())
        .send()
        .await;
    assert_eq!(r.text(), "Hello, min\n");

    let r = c
        .post("/account/logout")
        .header("cookie", sid.as_str())
        .send()
        .await;
    assert_eq!(r.status(), 303);
    let r = c
        .get("/account")
        .header("cookie", sid.as_str())
        .send()
        .await;
    assert_eq!(r.status(), 303, "session is gone after logout");
}
