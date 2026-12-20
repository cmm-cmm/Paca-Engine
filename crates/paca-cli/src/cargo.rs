//! Running Cargo. Every command is printed before it runs.

use std::path::PathBuf;
use std::process::{Command, Stdio};

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// Runs `cargo <args>` with inherited output; an error unless it succeeds.
pub fn status(args: &[&str]) -> Result<(), String> {
    println!("$ cargo {}", args.join(" "));
    let status = cargo()
        .args(args)
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} failed", args[0]))
    }
}

/// `cargo build` (dev profile, or `--release`) with diagnostics on stderr;
/// returns the path of the package's binary, wherever the target folder is.
pub fn build_binary(release: bool) -> Result<PathBuf, String> {
    let mut args = vec!["build", "--message-format=json-render-diagnostics"];
    if release {
        args.push("--release");
    }
    println!("$ cargo build{}", if release { " --release" } else { "" });
    let output = cargo()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !output.status.success() {
        return Err("build failed".to_owned());
    }
    executable(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| "cargo built no binary (is there a src/main.rs?)".to_owned())
}

/// The last binary artifact in Cargo's JSON messages.
pub fn executable(messages: &str) -> Option<PathBuf> {
    messages
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact")
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_binary_among_messages() {
        let messages = r#"{"reason":"compiler-artifact","executable":null}
not json
{"reason":"compiler-artifact","executable":"/t/debug/site"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(
            super::executable(messages),
            Some(std::path::PathBuf::from("/t/debug/site"))
        );
        assert_eq!(super::executable(""), None);
    }
}
