//! `paca package`: a release build plus everything the server reads at run
//! time, in one archive per platform: `dist/<name>-<version>-<os>-<arch>`
//! as `.tar.gz` (Linux, macOS) or `.zip` (Windows). Unpack, then start the
//! binary or install the service files in `deploy/`.

use std::path::{Path, PathBuf};

use std::process::Command;

/// Copied next to the binary when present.
const RUNTIME_FILES: &[&str] = &["paca.toml", "public", "templates", "deploy"];

pub fn run(args: &[String]) -> Result<(), String> {
    if let Some(extra) = args.first() {
        return Err(format!("unexpected argument {extra:?}"));
    }
    let (name, version) = package_id()?;
    let built = crate::cargo::build_binary(true)?;
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let stem = format!(
        "{name}-{version}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let dist = PathBuf::from("dist");
    let staging = dist.join(&stem);
    if staging.exists() {
        return Err(format!(
            "{} already exists; remove it or bump the version",
            staging.display()
        ));
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    copy(&built, &staging.join(&exe))?;
    for item in RUNTIME_FILES {
        let path = Path::new(item);
        if path.exists() {
            copy(path, &staging.join(item))?;
        }
    }
    let archive = if cfg!(windows) {
        format!("{stem}.zip")
    } else {
        format!("{stem}.tar.gz")
    };
    // bsdtar on Windows 10+ writes zip with -a; GNU tar and bsdtar gzip with -z.
    let flags = if cfg!(windows) {
        "-a -c -f"
    } else {
        "-c -z -f"
    };
    let mut tar = Command::new(tar_program());
    tar.current_dir(&dist);
    tar.args(flags.split(' '));
    tar.args([archive.as_str(), stem.as_str()]);
    println!("$ tar {flags} {archive} {stem}  (in dist/)");
    let status = tar.status().map_err(|e| format!("cannot run tar: {e}"))?;
    if !status.success() {
        return Err("tar failed".to_owned());
    }
    println!("packaged dist/{archive}");
    Ok(())
}

/// On Windows, the system's bsdtar (it writes zip); a GNU tar earlier on
/// PATH, as in Git Bash, would write a tar file named `.zip`.
fn tar_program() -> PathBuf {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let system = PathBuf::from(root).join("System32").join("tar.exe");
        if system.exists() {
            return system;
        }
    }
    PathBuf::from("tar")
}

/// Package name and version from `cargo metadata`.
fn package_id() -> Result<(String, String), String> {
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !output.status.success() {
        return Err("cargo metadata failed; run paca package in the app folder".to_owned());
    }
    parse_id(&String::from_utf8_lossy(&output.stdout))
}

fn parse_id(metadata: &str) -> Result<(String, String), String> {
    let value: serde_json::Value =
        serde_json::from_str(metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let root = value["resolve"]["root"].as_str();
    let packages = value["packages"]
        .as_array()
        .ok_or("cargo metadata: no packages")?;
    let package = packages
        .iter()
        .find(|p| root.is_some_and(|r| p["id"] == r))
        .or_else(|| packages.first())
        .ok_or("cargo metadata: no packages")?;
    let name = package["name"].as_str().ok_or("cargo metadata: no name")?;
    let version = package["version"]
        .as_str()
        .ok_or("cargo metadata: no version")?;
    Ok((name.to_owned(), version.to_owned()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if from.is_dir() {
        std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
        let entries = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
        for entry in entries.flatten() {
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to)
            .map(|_| ())
            .map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn name_and_version_from_metadata() {
        let m = r#"{"packages":[{"id":"a","name":"dep","version":"1.0.0"},
                    {"id":"b","name":"site","version":"0.3.1"}],
                    "resolve":null}"#;
        assert_eq!(super::parse_id(m).unwrap(), ("dep".into(), "1.0.0".into()));
        let m = r#"{"packages":[{"id":"a","name":"dep","version":"1.0.0"},
                    {"id":"b","name":"site","version":"0.3.1"}],
                    "resolve":{"root":"b"}}"#;
        assert_eq!(super::parse_id(m).unwrap(), ("site".into(), "0.3.1".into()));
    }
}
