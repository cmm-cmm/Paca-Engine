//! `paca init`: a traditional website with a Rust backend. HTML, CSS and
//! JS live in `public/` and are served from disk, so editing them needs no
//! build; Rust code is in `src/main.rs`.

use std::path::{Path, PathBuf};

pub fn run(args: &[String]) -> Result<(), String> {
    let mut dir = None;
    let mut name = None;
    let mut paca_path = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--name" => name = Some(it.next().ok_or("--name needs a value")?.clone()),
            "--paca-path" => {
                paca_path = Some(PathBuf::from(it.next().ok_or("--paca-path needs a value")?))
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag:?}")),
            path if dir.is_none() => dir = Some(PathBuf::from(path)),
            extra => return Err(format!("unexpected argument {extra:?}")),
        }
    }
    let dir = dir.ok_or("usage: paca init <dir>")?;
    let name = match name {
        Some(n) => n,
        None => crate_name(&dir)?,
    };
    validate_name(&name)?;
    let files = files(&name, paca_path.as_deref());
    write(&dir, &files)?;
    println!("created {} ({} files)", dir.display(), files.len());
    println!("next: cd {} && paca dev", dir.display());
    Ok(())
}

fn crate_name(dir: &Path) -> Result<String, String> {
    let base = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("cannot take a crate name from the directory; pass --name")?;
    Ok(base.to_ascii_lowercase().replace([' ', '.'], "-"))
}

fn validate_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a usable crate name (lowercase letters, digits, - or _, starting with a letter)"
        ))
    }
}

/// Refuses to touch a directory that already has files.
fn write(dir: &Path, files: &[(&str, String)]) -> Result<(), String> {
    if dir.exists() {
        let mut entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if entries.next().is_some() {
            return Err(format!("{} is not empty", dir.display()));
        }
    }
    for (path, content) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

pub fn files(name: &str, paca_path: Option<&Path>) -> Vec<(&'static str, String)> {
    let dependency = match paca_path {
        Some(path) => format!(
            "paca = {{ package = \"paca-sdk\", path = {:?} }}",
            path.display().to_string().replace('\\', "/")
        ),
        None => "paca = { package = \"paca-sdk\", git = \"https://github.com/cmm-cmm/Paca-Engine\", branch = \"dev\" }"
            .to_owned(),
    };
    vec![
        (
            "Cargo.toml",
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [dependencies]\n{dependency}\nserde = {{ version = \"1\", features = [\"derive\"] }}\n"
            ),
        ),
        ("src/main.rs", MAIN_RS.to_owned()),
        ("paca.toml", PACA_TOML.to_owned()),
        ("public/index.html", INDEX_HTML.to_owned()),
        ("public/style.css", STYLE_CSS.to_owned()),
        ("public/app.js", APP_JS.to_owned()),
        (".gitignore", "/target\n".to_owned()),
    ]
}

const MAIN_RS: &str = r#"//! A traditional website: pages and assets from public/ (served from disk,
//! edit them without rebuilding) and a small JSON API in Rust.

use paca::{App, Context, Error, Response, Result, Server};
use serde::Deserialize;

async fn index(_ctx: Context) -> Result<Response> {
    let html = paca::spawn_blocking(|| std::fs::read_to_string("public/index.html"))
        .await
        .map_err(|e| Error::internal("index task failed").with_source(e))?
        .map_err(|e| Error::internal("cannot read public/index.html").with_source(e))?;
    Ok(Response::html(html))
}

#[derive(Deserialize)]
struct Greet {
    name: Option<String>,
}

async fn hello(ctx: Context) -> Result<Response> {
    let q: Greet = ctx.query()?;
    let name = q.name.unwrap_or_else(|| "world".to_owned());
    Ok(Response::json(&paca::serde_json::json!({ "message": format!("Hello, {name}!") })))
}

fn main() -> Result<()> {
    let app = App::new()
        .get("/", index)
        .get("/api/hello", hello)
        .static_dir("/static", "public");
    Server::from_config("paca.toml")?.mount("localhost", app).run()
}
"#;

const PACA_TOML: &str = r#"[server]
listen = "127.0.0.1:8080"

[server.health]
live = "/livez"
ready = "/readyz"
"#;

const INDEX_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Paca Engine</title>
  <link rel="stylesheet" href="/static/style.css">
</head>
<body>
  <main>
    <h1>Paca Engine</h1>
    <p id="greeting">Loading…</p>
  </main>
  <script src="/static/app.js"></script>
</body>
</html>
"#;

const STYLE_CSS: &str = "body { font-family: system-ui, sans-serif; margin: 3rem; }\n";

const APP_JS: &str = r#"fetch("/api/hello?name=Paca")
  .then((r) => r.json())
  .then((data) => {
    document.getElementById("greeting").textContent = data.message;
  });
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(crate_name(Path::new("/tmp/My Site")).unwrap(), "my-site");
        assert!(validate_name("site_2").is_ok());
        assert!(validate_name("2site").is_err());
        assert!(validate_name("Site").is_err());
    }

    #[test]
    fn writes_into_an_empty_dir_only() {
        let dir = std::env::temp_dir().join(format!("paca-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = files("site", Some(Path::new("C:\\paca\\crates\\paca-sdk")));
        write(&dir, &files).unwrap();
        let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        assert!(
            cargo.contains("path = \"C:/paca/crates/paca-sdk\""),
            "{cargo}"
        );
        assert!(dir.join("public/index.html").exists());
        assert!(write(&dir, &files).unwrap_err().contains("not empty"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
