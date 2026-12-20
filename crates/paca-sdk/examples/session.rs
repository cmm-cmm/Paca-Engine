//! Log in with a form, keep a session in a cookie, protect pages with
//! middleware:
//!
//!     cargo run --example session
//!     open http://127.0.0.1:8080/
//!
//! Sessions live in memory, so they end when the server restarts. A real
//! app would also check a CSRF token on the form and store hashed
//! passwords.

use paca::{App, Context, Next, Response, Result, Server, StatusCode};
use serde::Deserialize;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;

/// Sessions in memory, plus the one passphrase this demo accepts for any
/// name. It comes from PACA_DEMO_PASSPHRASE or is generated at start-up and
/// printed; a real app checks a stored password hash per user instead.
pub(crate) struct Sessions {
    by_token: Mutex<HashMap<String, String>>,
    passphrase: String,
}

#[derive(Clone)]
struct User(String);

/// 128 random bits from the standard library's randomly seeded hasher.
fn new_token() -> String {
    let a = RandomState::new().hash_one(std::time::SystemTime::now());
    let b = RandomState::new().hash_one(a);
    format!("{a:016x}{b:016x}")
}

async fn require_login(mut ctx: Context<Sessions>, next: Next<Sessions>) -> Response {
    let user = ctx
        .cookie("sid")
        .and_then(|sid| ctx.state().by_token.lock().unwrap().get(sid).cloned());
    match user {
        Some(name) => {
            ctx.set_extension(User(name));
            next.run(ctx).await
        }
        None => Response::redirect_see_other("/"),
    }
}

async fn home(_ctx: Context<Sessions>) -> Response {
    Response::html(
        r#"<form method="post" action="/login">
  <input name="user" placeholder="name">
  <input name="password" type="password" placeholder="password">
  <button>Log in</button>
</form>"#,
    )
}

#[derive(Deserialize)]
struct Login {
    user: String,
    password: String,
}

async fn login(mut ctx: Context<Sessions>) -> Result<Response> {
    let form: Login = ctx.form().await?;
    if form.user.is_empty() || form.password != ctx.state().passphrase {
        return Ok(Response::text("wrong name or password\n").status(StatusCode::UNAUTHORIZED));
    }
    let token = new_token();
    ctx.state()
        .by_token
        .lock()
        .unwrap()
        .insert(token.clone(), form.user);
    Ok(Response::redirect_see_other("/account").header(
        "set-cookie",
        format!("sid={token}; HttpOnly; SameSite=Lax; Path=/"),
    ))
}

async fn account(ctx: Context<Sessions>) -> String {
    let user = ctx.extension::<User>().map_or("?", |u| u.0.as_str());
    format!("Hello, {user}\n")
}

async fn logout(ctx: Context<Sessions>) -> Response {
    if let Some(sid) = ctx.cookie("sid") {
        ctx.state().by_token.lock().unwrap().remove(sid);
    }
    Response::redirect_see_other("/").header("set-cookie", "sid=; Max-Age=0; Path=/")
}

pub(crate) fn app(passphrase: String) -> App<Sessions> {
    let sessions = Sessions {
        by_token: Mutex::default(),
        passphrase,
    };
    App::with_state(sessions)
        .get("/", home)
        .post("/login", login)
        .group("/account", |g| {
            g.middleware(require_login)
                .get("/", account)
                .post("/logout", logout)
        })
}

fn main() -> Result<()> {
    let listen = std::env::var("PACA_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let passphrase = std::env::var("PACA_DEMO_PASSPHRASE").unwrap_or_else(|_| {
        let generated = new_token()[..12].to_owned();
        println!("demo passphrase (any user name): {generated}");
        generated
    });
    Server::bind(&listen)
        .mount("localhost", app(passphrase))
        .run()
}
