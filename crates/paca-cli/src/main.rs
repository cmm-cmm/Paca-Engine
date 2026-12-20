//! `paca`: scaffold, develop, check, build and run a Paca Engine app.
//! A thin, transparent layer over Cargo: every step prints the Cargo
//! command it runs.

#![forbid(unsafe_code)]

mod cargo;
mod dev;
mod init;
mod package;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
paca: native Rust web apps with Paca Engine

usage:
  paca init <dir> [--template site|ssr] [--name <crate>] [--paca-path <path>]
                         new app; site: public/ HTML/CSS/JS + JSON API,
                         ssr: MiniJinja pages from templates/
  paca dev               build, run and rebuild on change (src/, Cargo.toml,
                         paca.toml); files in public/ need no rebuild
  paca check             cargo check + validate paca.toml
  paca build             cargo build --release
  paca run [-- args]     cargo run --release
  paca package           release build + paca.toml, public/, templates/,
                         deploy/ in dist/<name>-<version>-<os>-<arch>
                         (.tar.gz, or .zip on Windows)
  paca help              this text
";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".to_owned());
    let rest: Vec<String> = args.collect();
    let result = match command.as_str() {
        "init" => init::run(&rest),
        "dev" => dev::run(&rest),
        "check" => check(),
        "package" => package::run(&rest),
        "build" => cargo::status(&["build", "--release"]).map(|_| ()),
        "run" => {
            let mut cargo_args = vec!["run".to_owned(), "--release".to_owned()];
            cargo_args.extend(rest);
            let refs: Vec<&str> = cargo_args.iter().map(String::as_str).collect();
            cargo::status(&refs).map(|_| ())
        }
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("paca: {message}");
            ExitCode::FAILURE
        }
    }
}

/// `cargo check`, then `paca.toml` through the same parser the server uses.
fn check() -> Result<(), String> {
    cargo::status(&["check", "--all-targets"])?;
    let config = PathBuf::from("paca.toml");
    if config.exists() {
        paca_core::Server::from_config(&config)
            .map_err(|e| format!("paca.toml: {}", e.message()))?;
        println!("paca.toml: ok");
    } else {
        println!("paca.toml: not found (the app may configure the server in code)");
    }
    Ok(())
}
