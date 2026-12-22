//! Static mounts: content, caching headers, containment, start-up checks.

use paca::{App, Context, StatusCode, TestClient};
use std::path::{Path, PathBuf};

struct Site {
    root: PathBuf,
    outside: PathBuf,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

/// tmp/<unique>/{public/..., secret.txt}
fn site(name: &str) -> Site {
    let base = std::env::temp_dir().join(format!("paca-static-{}-{name}", std::process::id()));
    let root = base.join("public");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("index.html"), "<h1>home</h1>").unwrap();
    std::fs::write(root.join("style.css"), "body{}").unwrap();
    std::fs::write(root.join("app.wasm"), b"\0asm").unwrap();
    std::fs::write(root.join("docs").join("index.html"), "<h1>docs</h1>").unwrap();
    std::fs::write(root.join(".env"), "SECRET=1").unwrap();
    let big: Vec<u8> = (0..300 * 1024).map(|i| (i % 251) as u8).collect();
    std::fs::write(root.join("big.bin"), big).unwrap();
    let outside = base.join("secret.txt");
    std::fs::write(&outside, "outside").unwrap();
    Site { root, outside }
}

fn client(root: &Path) -> TestClient {
    TestClient::new(App::new().static_dir("/assets", root))
}

#[tokio::test]
async fn serves_files_with_type_length_and_validators() {
    let s = site("basic");
    let c = client(&s.root);
    let r = c.get("/assets/style.css").send().await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.text(), "body{}");
    assert_eq!(r.header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(r.header("content-length"), Some("6"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert!(r.header("etag").unwrap().starts_with('"'));
    assert_eq!(r.header("accept-ranges"), Some("bytes"));
    assert!(r.header("last-modified").is_some());
    assert_eq!(
        c.get("/assets/app.wasm")
            .send()
            .await
            .header("content-type"),
        Some("application/wasm")
    );
}

#[tokio::test]
async fn directories_serve_index_and_redirect_without_slash() {
    let s = site("dirs");
    let c = client(&s.root);
    assert_eq!(c.get("/assets/").send().await.text(), "<h1>home</h1>");
    assert_eq!(c.get("/assets/docs/").send().await.text(), "<h1>docs</h1>");
    let r = c.get("/assets/docs?x=1").send().await;
    assert_eq!(
        (r.status(), r.header("location")),
        (StatusCode::PERMANENT_REDIRECT, Some("/assets/docs/?x=1"))
    );
    let r = c.get("/assets").send().await;
    assert_eq!(
        (r.status(), r.header("location")),
        (StatusCode::PERMANENT_REDIRECT, Some("/assets/"))
    );
    assert_eq!(
        c.get("/assets/style.css/").send().await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn conditional_requests_give_304() {
    let s = site("cond");
    let c = client(&s.root);
    let first = c.get("/assets/style.css").send().await;
    let etag = first.header("etag").unwrap().to_owned();
    let lm = first.header("last-modified").unwrap().to_owned();
    let r = c
        .get("/assets/style.css")
        .header("if-none-match", etag.as_str())
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
    assert!(r.bytes().is_empty());
    let r = c
        .get("/assets/style.css")
        .header("if-none-match", "\"other\", *")
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
    let r = c
        .get("/assets/style.css")
        .header("if-modified-since", lm.as_str())
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
    // If-None-Match that does not match wins over a matching If-Modified-Since.
    let r = c
        .get("/assets/style.css")
        .header("if-none-match", "\"x\"")
        .header("if-modified-since", lm.as_str())
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn traversal_hidden_and_device_names_are_404() {
    let s = site("contain");
    let c = client(&s.root);
    let secret = std::fs::read_to_string(&s.outside).unwrap();
    for path in [
        "/assets/../secret.txt",
        "/assets/%2e%2e/secret.txt",
        "/assets/docs/%2e%2e%2f%2e%2e%2fsecret.txt",
        "/assets/..%5csecret.txt",
        "/assets/.env",
        "/assets/docs//index.html",
        "/assets/con",
        "/assets/NUL.txt",
        "/assets/style.css.",
        "/assets/a%00b",
        "/assets/c:%5cwindows",
        "/assets/missing.txt",
    ] {
        let r = c.get(path).send().await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!r.text().contains(&secret), "{path}");
    }
    assert_eq!(
        c.get("/assets/%ff").send().await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_out_of_root_is_404_but_inside_is_served() {
    let s = site("symlink");
    std::os::unix::fs::symlink(&s.outside, s.root.join("leak.txt")).unwrap();
    std::os::unix::fs::symlink(s.root.join("style.css"), s.root.join("alias.css")).unwrap();
    let c = client(&s.root);
    assert_eq!(
        c.get("/assets/leak.txt").send().await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(c.get("/assets/alias.css").send().await.text(), "body{}");
}

#[tokio::test]
async fn large_files_stream_intact_and_head_has_no_body() {
    let s = site("big");
    let c = client(&s.root);
    let r = c.get("/assets/big.bin").send().await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.header("content-length"), Some("307200"));
    assert_eq!(
        r.bytes().as_ref(),
        std::fs::read(s.root.join("big.bin")).unwrap().as_slice()
    );
    let r = c.head("/assets/big.bin").send().await;
    assert_eq!(r.header("content-length"), Some("307200"));
    assert!(r.bytes().is_empty());
}

#[tokio::test]
async fn only_get_and_head() {
    let s = site("methods");
    let c = client(&s.root);
    let r = c.post("/assets/style.css").send().await;
    assert_eq!(
        (r.status(), r.header("allow")),
        (StatusCode::METHOD_NOT_ALLOWED, Some("GET, HEAD, OPTIONS"))
    );
    assert_eq!(
        c.options("/assets/style.css").send().await.status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn app_routes_outside_the_prefix_still_work() {
    async fn api(_: Context) -> &'static str {
        "api"
    }
    let s = site("mixed");
    let c = TestClient::new(
        App::new()
            .get("/api", api)
            .get("/assetsx", api)
            .static_dir("/assets", &s.root),
    );
    assert_eq!(c.get("/api").send().await.text(), "api");
    assert_eq!(c.get("/assetsx").send().await.text(), "api");
    assert_eq!(c.get("/assets/style.css").send().await.text(), "body{}");
}

#[test]
fn hidden_routes_overlaps_and_missing_roots_stop_mounting() {
    async fn h(_: Context) -> &'static str {
        ""
    }
    let s = site("errors");
    let errors = TestClient::try_new(
        App::new()
            .get("/assets/x", h)
            .static_dir("/assets", &s.root)
            .static_dir("/assets/img", &s.root)
            .static_dir("/nope", s.root.join("missing"))
            .static_dir("files", &s.root),
    )
    .err()
    .unwrap();
    let text = errors.join("\n");
    assert!(text.contains("hidden by static mount"), "{text}");
    assert!(text.contains("overlap"), "{text}");
    assert!(text.contains("missing"), "{text}");
    assert!(text.contains("must start with '/'"), "{text}");
}

#[tokio::test]
async fn whole_site_mount_serves_root_index() {
    let s = site("root");
    let c = TestClient::new(App::new().static_dir("/", &s.root));
    assert_eq!(c.get("/").send().await.text(), "<h1>home</h1>");
    assert_eq!(c.get("/docs/").send().await.text(), "<h1>docs</h1>");
}

#[tokio::test]
async fn single_byte_ranges() {
    let s = site("range");
    std::fs::write(s.root.join("abc.txt"), "0123456789").unwrap();
    let c = client(&s.root);
    let get = |range: &'static str| c.get("/assets/abc.txt").header("range", range).send();

    let r = get("bytes=0-4").await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::PARTIAL_CONTENT, "01234")
    );
    assert_eq!(r.header("content-range"), Some("bytes 0-4/10"));
    assert_eq!(r.header("content-length"), Some("5"));

    let r = get("bytes=-3").await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::PARTIAL_CONTENT, "789")
    );
    let r = get("bytes=7-").await;
    assert_eq!(
        (r.text().as_str(), r.header("content-range")),
        ("789", Some("bytes 7-9/10"))
    );
    let r = get("bytes=8-100").await;
    assert_eq!(r.text(), "89");

    let r = get("bytes=10-").await;
    assert_eq!(
        (r.status(), r.header("content-range")),
        (StatusCode::RANGE_NOT_SATISFIABLE, Some("bytes */10"))
    );

    for ignored in ["bytes=0-1,4-5", "items=0-1", "bytes=5-2", "bytes=x-1"] {
        let r = get(ignored).await;
        assert_eq!(
            (r.status(), r.text().as_str()),
            (StatusCode::OK, "0123456789"),
            "{ignored}"
        );
    }
}

#[tokio::test]
async fn if_range_falls_back_to_the_whole_file_when_stale() {
    let s = site("ifrange");
    std::fs::write(s.root.join("abc.txt"), "0123456789").unwrap();
    let c = client(&s.root);
    let etag = c
        .get("/assets/abc.txt")
        .send()
        .await
        .header("etag")
        .unwrap()
        .to_owned();
    let r = c
        .get("/assets/abc.txt")
        .header("range", "bytes=0-1")
        .header("if-range", etag.as_str())
        .send()
        .await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::PARTIAL_CONTENT, "01")
    );
    let r = c
        .get("/assets/abc.txt")
        .header("range", "bytes=0-1")
        .header("if-range", "\"old\"")
        .send()
        .await;
    assert_eq!(
        (r.status(), r.text().as_str()),
        (StatusCode::OK, "0123456789")
    );
}

#[tokio::test]
async fn ranges_in_large_files_stream_the_right_slice() {
    let s = site("bigrange");
    let c = client(&s.root);
    let all = std::fs::read(s.root.join("big.bin")).unwrap();
    let r = c
        .get("/assets/big.bin")
        .header("range", "bytes=1000-299999")
        .send()
        .await;
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.bytes().as_ref(), &all[1000..300_000]);
    let r = c
        .head("/assets/big.bin")
        .header("range", "bytes=0-99")
        .send()
        .await;
    assert_eq!(
        (r.status(), r.header("content-length")),
        (StatusCode::PARTIAL_CONTENT, Some("100"))
    );
    assert!(r.bytes().is_empty());
}

/// Found by the property test (G4): a query outside visible ASCII on a
/// directory redirect used to make the Location header invalid and answer 500.
#[tokio::test]
async fn directory_redirect_percent_encodes_the_query() {
    let s = site("redirect-query");
    let c = client(&s.root);
    let r = c.get("/assets/docs?q=é").send().await;
    assert_eq!(
        (r.status(), r.header("location")),
        (
            StatusCode::PERMANENT_REDIRECT,
            Some("/assets/docs/?q=%C3%A9")
        )
    );
}
