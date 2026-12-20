//! A tiny site that runs as the Windows service `PacaDemo` (or normally).
//! CI registers it with sc.exe, checks that it serves, then stops it while
//! a slow request is in flight to check that the request still completes.
//!
//!     cargo build --release -p paca-service --example service-demo
//!     sc.exe create PacaDemo binPath= "C:\full\path\service-demo.exe"
//!     sc.exe start PacaDemo

use paca_core::{App, Context, Server};
use std::time::Duration;

fn main() -> paca_core::Result<()> {
    paca_service::run("PacaDemo", || {
        let app = App::new()
            .get("/", |_c: Context| async { "service ok" })
            .get("/slow", |_c: Context| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                "slow done"
            });
        Ok(Server::bind("127.0.0.1:18095").mount("localhost", app))
    })
}
