//! Property tests (doc 05 §6) through the public API: random and hostile
//! paths never panic, never answer outside a small set of statuses, and never
//! serve a file from outside the static root.

use paca::{App, Context, StatusCode, TestClient};
use proptest::prelude::*;

fn hostile_path() -> impl Strategy<Value = String> {
    let pieces = prop::sample::select(vec![
        "/",
        "..",
        ".",
        "%2e",
        "%2E",
        "%2f",
        "%5c",
        "\\",
        "%00",
        "secret.txt",
        "public",
        "a",
        "users",
        "1",
        "%",
        "%zz",
        "?",
        "#",
        "//",
        "files",
        "con",
        "é",
        "%c3%a9",
    ]);
    prop::collection::vec(pieces, 0..14).prop_map(|v| format!("/{}", v.concat()))
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn router_answers_any_path_with_a_known_status(path in prop_oneof![hostile_path(), "/[ -~]{0,60}"]) {
        let c = TestClient::new(
            App::new()
                .get("/", |_c: Context| async { "root" })
                .get("/users/{id}", |_c: Context| async { "user" })
                .post("/users", |_c: Context| async { "made" })
                .get("/files/{*rest}", |_c: Context| async { "file" }),
        );
        if path.parse::<paca::http::Uri>().is_err() {
            return Ok(());
        }
        let status = rt().block_on(c.get(&path).send()).status();
        prop_assert!(
            [StatusCode::OK, StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED,
             StatusCode::PERMANENT_REDIRECT, StatusCode::BAD_REQUEST].contains(&status),
            "{path:?} -> {status}"
        );
    }
}

#[test]
fn static_root_never_leaks_a_file_beside_it() {
    let base = std::env::temp_dir().join(format!("paca-props-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let public = base.join("public");
    std::fs::create_dir_all(public.join("a")).unwrap();
    std::fs::write(public.join("a/ok.txt"), "public file").unwrap();
    std::fs::write(base.join("secret.txt"), "TOP SECRET").unwrap();
    let c = TestClient::new(App::new().static_dir("/", &public));
    let runtime = rt();
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(2048));
    runner
        .run(&hostile_path(), |path| {
            if path.parse::<paca::http::Uri>().is_err() {
                return Ok(());
            }
            let res = runtime.block_on(c.get(&path).send());
            prop_assert!(
                !res.text().contains("TOP SECRET"),
                "{path:?} leaked the secret"
            );
            prop_assert!(
                res.status() != StatusCode::INTERNAL_SERVER_ERROR,
                "{path:?} -> 500"
            );
            Ok(())
        })
        .unwrap();
    let _ = std::fs::remove_dir_all(&base);
}
