//! `paca init`: a traditional website with a Rust backend. HTML, CSS and
//! JS live in `public/` and are served from disk, so editing them needs no
//! build; Rust code is in `src/main.rs`.

use std::path::{Path, PathBuf};

pub fn run(args: &[String]) -> Result<(), String> {
    let mut dir = None;
    let mut name = None;
    let mut paca_path = None;
    let mut template = Template::Site;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--name" => name = Some(it.next().ok_or("--name needs a value")?.clone()),
            "--template" => {
                template = match it.next().map(String::as_str) {
                    Some("site") => Template::Site,
                    Some("ssr") => Template::Ssr,
                    other => return Err(format!("--template takes site or ssr, not {other:?}")),
                }
            }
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
    let files = files(&name, paca_path.as_deref(), template);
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

/// What `paca init` scaffolds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    /// HTML, CSS and JS in public/ plus a JSON API.
    Site,
    /// Server-rendered pages from templates/ (MiniJinja, read at run time).
    Ssr,
}

pub fn files(
    name: &str,
    paca_path: Option<&Path>,
    template: Template,
) -> Vec<(&'static str, String)> {
    let dependency = match paca_path {
        Some(path) => format!(
            "paca = {{ package = \"paca-sdk\", path = {:?}, features = [\"service\"] }}",
            path.display().to_string().replace('\\', "/")
        ),
        None => "paca = { package = \"paca-sdk\", git = \"https://github.com/cmm-cmm/Paca-Engine\", branch = \"dev\", features = [\"service\"] }"
            .to_owned(),
    };
    let extra = match template {
        Template::Site => "",
        Template::Ssr => "minijinja = { version = \"2\", features = [\"loader\"] }\n",
    };
    let cargo = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         # Its own workspace, also when created inside another one.\n[workspace]\n\n\
         [dependencies]\n{dependency}\nserde = {{ version = \"1\", features = [\"derive\"] }}\n{extra}"
    );
    let mut files = vec![
        ("Cargo.toml", cargo),
        ("paca.toml", PACA_TOML.to_owned()),
        ("public/style.css", STYLE_CSS.to_owned()),
        (".gitignore", "/target\n/dist\n".to_owned()),
        (".dockerignore", "target\ndist\n".to_owned()),
        ("Dockerfile", DOCKERFILE.replace("{name}", name)),
        ("deploy/app.service", SERVICE.replace("{name}", name)),
        (
            "deploy/windows-service.ps1",
            WINDOWS_SERVICE.replace("__APP_NAME__", name),
        ),
    ];
    match template {
        Template::Site => files.extend([
            ("src/main.rs", MAIN_RS.replace("__APP_NAME__", name)),
            ("public/index.html", INDEX_HTML.to_owned()),
            ("public/app.js", APP_JS.to_owned()),
        ]),
        Template::Ssr => files.extend([
            ("src/main.rs", SSR_MAIN_RS.replace("__APP_NAME__", name)),
            ("templates/base.html", SSR_BASE.to_owned()),
            ("templates/index.html", SSR_INDEX.to_owned()),
        ]),
    }
    files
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
    // A Windows service when started by the Service Control Manager
    // (deploy/windows-service.ps1), Server::run everywhere else. The closure
    // runs after a service moves to the executable's folder, so paca.toml
    // and public/ are found there.
    paca::service::run("__APP_NAME__", || {
        let app = App::new()
            .get("/", index)
            .get("/api/hello", hello)
            .static_dir("/static", "public");
        Ok(Server::from_config("paca.toml")?.mount("localhost", app))
    })
}
"#;

const SSR_MAIN_RS: &str = r#"//! Server-rendered pages: MiniJinja templates in templates/, read at run
//! time. Under `paca dev` (PACA_DEV set) they are reloaded on every request,
//! so editing a template needs no build; otherwise they load once.

use minijinja::{Environment, context, path_loader};
use paca::{App, Context, Error, Response, Result, Server};

struct State {
    /// Loaded once in production; `None` under `paca dev`.
    templates: Option<Environment<'static>>,
}

fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_loader(path_loader("templates"));
    env
}

fn render(state: &State, name: &str, values: minijinja::Value) -> Result<Response> {
    let fresh;
    let env = match &state.templates {
        Some(env) => env,
        None => {
            fresh = environment();
            &fresh
        }
    };
    let html = env.get_template(name).and_then(|t| t.render(values)).map_err(|e| {
        eprintln!("template {name}: {e:#}");
        Error::internal("template error").with_source(e)
    })?;
    Ok(Response::html(html))
}

async fn index(ctx: Context<State>) -> Result<Response> {
    let name = ctx
        .query_pairs()
        .find(|(k, _)| k == "name")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| "world".to_owned());
    let items = ["Rust handlers", "Templates read at run time", "No Wasm, no framework"];
    render(ctx.state(), "index.html", context! { name, items })
}

fn main() -> Result<()> {
    // A Windows service when started by the Service Control Manager
    // (deploy/windows-service.ps1), Server::run everywhere else. The closure
    // runs after a service moves to the executable's folder, so paca.toml,
    // public/ and templates/ are found there.
    paca::service::run("__APP_NAME__", || {
        let dev = std::env::var_os("PACA_DEV").is_some();
        let state = State {
            templates: (!dev).then(environment),
        };
        let app = App::with_state(state)
            .get("/", index)
            .static_dir("/static", "public");
        Ok(Server::from_config("paca.toml")?.mount("localhost", app))
    })
}
"#;

const SSR_BASE: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{% block title %}Paca Engine{% endblock %}</title>
  <link rel="stylesheet" href="/static/style.css">
</head>
<body>
  <main>{% block content %}{% endblock %}</main>
</body>
</html>
"#;

const SSR_INDEX: &str = r#"{% extends "base.html" %}
{% block content %}
  <h1>Hello, {{ name }}!</h1>
  <ul>
  {% for item in items %}
    <li>{{ item }}</li>
  {% endfor %}
  </ul>
{% endblock %}
"#;

const DOCKERFILE: &str = r#"# Build: docker build -t {name} .
# Run:   docker run --rm -p 8080:8080 {name}
# APP_DIR: path of this app inside the build context, when the context is
# a parent folder (for example a workspace with a local Paca checkout).
FROM rust:1-bookworm AS build
ARG APP_DIR=.
WORKDIR /src
COPY . .
WORKDIR /src/${APP_DIR}
RUN cargo build --release \
 && mkdir -p /out \
 && cp target/release/{name} /out/app \
 && sed 's/127\.0\.0\.1:8080/0.0.0.0:8080/' paca.toml > /out/paca.toml \
 && for d in public templates; do if [ -d "$d" ]; then cp -r "$d" /out/; fi; done

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home paca
WORKDIR /srv
COPY --from=build /out/ /srv/
USER paca
EXPOSE 8080
STOPSIGNAL SIGTERM
CMD ["/srv/app"]
"#;

const SERVICE: &str = r#"# systemd unit; see doc/DEPLOY.md in the Paca repository. Each release
# goes in /opt/{name}/releases/<version> (binary, paca.toml, public/,
# templates/) and /opt/{name}/current points at the one to run.
[Unit]
Description={name} (Paca Engine)
After=network-online.target
Wants=network-online.target

[Service]
User=paca
Group=paca
WorkingDirectory=/opt/{name}/current
ExecStart=/opt/{name}/current/{name}
Restart=on-failure
# SIGTERM drains connections; keep this above graceful_shutdown_ms.
KillSignal=SIGTERM
TimeoutStopSec=40
# Only for ports below 1024. Prefer this over setcap on the binary, which
# is lost every time the binary is replaced.
#AmbientCapabilities=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
# The system is read-only to the app; list folders it writes, if any:
#ReadWritePaths=/var/lib/{name}
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
"#;

const WINDOWS_SERVICE: &str = r#"# Registers this app as a Windows service. Run once in an elevated
# PowerShell, after copying the release build (__APP_NAME__.exe, paca.toml,
# public/, templates/) into -Dir. The service runs as LocalService, a
# low-privilege account, and restarts after a crash. -Remove unregisters it.
param(
    [string]$Dir = "C:\Services\__APP_NAME__",
    [switch]$Remove
)
$ErrorActionPreference = "Stop"
$name = "__APP_NAME__"
if ($Remove) {
    sc.exe stop $name | Out-Null
    sc.exe delete $name
    exit $LASTEXITCODE
}
$exe = Join-Path $Dir "$name.exe"
if (-not (Test-Path $exe)) { throw "$exe not found; copy the release build first" }
# LocalService only needs to read the app folder.
icacls $Dir /grant "NT AUTHORITY\LocalService:(OI)(CI)RX" | Out-Null
sc.exe create $name binPath= "`"$exe`"" start= auto obj= "NT AUTHORITY\LocalService" DisplayName= "$name (Paca Engine)"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
sc.exe failure $name reset= 86400 actions= restart/5000 | Out-Null
sc.exe start $name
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
        let files = files(
            "site",
            Some(Path::new("C:\\paca\\crates\\paca-sdk")),
            Template::Site,
        );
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
