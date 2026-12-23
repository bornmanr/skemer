use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::models::{UpdateItem, UpdateSource};

const NPM_ENV: [(&str, &str); 5] = [
    ("LC_ALL", "C"),
    ("NO_COLOR", "1"),
    ("NPM_CONFIG_UPDATE_NOTIFIER", "false"),
    ("NPM_CONFIG_AUDIT", "false"),
    ("NPM_CONFIG_FUND", "false"),
];

pub trait NpmSource {
    fn check(&self) -> Result<Vec<UpdateItem>>;
}

pub struct NpmCli;

impl NpmSource for NpmCli {
    fn check(&self) -> Result<Vec<UpdateItem>> {
        let prefix = global_prefix()?;
        if !prefix_is_user_owned(&prefix, current_euid()) {
            bail!(
                "global prefix {} is not owned by the current user; system-wide packages are not updated here",
                prefix.display()
            );
        }

        let mut command = Command::new("npm");
        command
            .args(["outdated", "-g", "--json", "--depth=0"])
            .envs(NPM_ENV)
            // A tray check should not wait minutes on an unreachable registry.
            .env("NPM_CONFIG_FETCH_TIMEOUT", "30000")
            .env("NPM_CONFIG_FETCH_RETRIES", "0");
        let output = command.output().context("run npm outdated -g")?;

        // npm outdated exits 1 when it found updates and 0 when it did not.
        let code = output.status.code();
        if !output.status.success() && code != Some(1) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            if stderr.is_empty() {
                bail!("npm outdated -g failed");
            }
            bail!("npm outdated -g failed: {stderr}");
        }

        parse_outdated(&String::from_utf8_lossy(&output.stdout))
    }
}

/// True when a usable npm command is on PATH.
pub fn npm_available() -> bool {
    Command::new("npm")
        .arg("--version")
        .env("LC_ALL", "C")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The global npm prefix reported by `npm prefix -g`.
pub fn global_prefix() -> Result<PathBuf> {
    let output = Command::new("npm")
        .args(["prefix", "-g"])
        .envs(NPM_ENV)
        .output()
        .context("run npm prefix -g")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        bail!("npm prefix -g failed: {stderr}");
    }
    let prefix = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if prefix.is_empty() {
        bail!("npm prefix -g returned no path");
    }
    Ok(PathBuf::from(prefix))
}

/// True when the prefix is a directory owned and writable by `euid`. A
/// root-owned prefix such as `/usr` is skipped: global npm updates run as the
/// desktop user and never through the root helper.
pub fn prefix_is_user_owned(prefix: &Path, euid: u32) -> bool {
    let Ok(metadata) = fs::metadata(prefix) else {
        return false;
    };
    metadata.is_dir() && metadata.uid() == euid && metadata.mode() & 0o200 != 0
}

fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[derive(Debug, Deserialize)]
struct OutdatedEntry {
    #[serde(default)]
    current: Option<String>,
    #[serde(default)]
    wanted: Option<String>,
    #[serde(default)]
    latest: Option<String>,
}

/// Parse `npm outdated -g --json --depth=0` output. An empty object means
/// everything is current; a top-level `error` object is an error, not a
/// package named "error".
pub fn parse_outdated(output: &str) -> Result<Vec<UpdateItem>> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).context("parse npm outdated --json")?;
    let Some(entries) = value.as_object() else {
        bail!("unexpected npm outdated output");
    };
    if let Some(error) = entries.get("error") {
        let summary = error
            .get("summary")
            .and_then(|value| value.as_str())
            .unwrap_or("npm outdated failed");
        bail!("{summary}");
    }

    let mut items = Vec::new();
    for (name, value) in entries {
        let Ok(entry) = serde_json::from_value::<OutdatedEntry>(value.clone()) else {
            continue;
        };
        let current = entry.current.unwrap_or_default();
        let wanted = entry.wanted.unwrap_or_default();
        let latest = entry.latest.unwrap_or_default();
        if name.is_empty() || wanted.is_empty() || wanted == current {
            continue;
        }
        let summary = if !latest.is_empty() && latest != wanted {
            format!("Global npm package (latest {latest})")
        } else {
            "Global npm package".to_string()
        };

        items.push(UpdateItem {
            id: format!("npm:{name}"),
            source: UpdateSource::Npm,
            name: name.clone(),
            repo: "npm".to_string(),
            current_version: if current.is_empty() {
                "installed".to_string()
            } else {
                current
            },
            new_version: wanted,
            download_bytes: 0,
            installed_bytes: 0,
            summary,
            reboot_suggested: false,
            warning: None,
        });
    }

    items.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_outdated_packages() {
        let output = r#"{
            "typescript": {
                "current": "5.9.2",
                "wanted": "5.9.3",
                "latest": "6.0.0",
                "dependent": "global",
                "location": "/home/user/.npm-global/lib/node_modules/typescript"
            },
            "@tauri-apps/cli": {
                "current": "2.8.0",
                "wanted": "2.9.1",
                "latest": "2.9.1"
            }
        }"#;
        let items = parse_outdated(output).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "@tauri-apps/cli");
        assert_eq!(items[0].source, UpdateSource::Npm);
        assert_eq!(items[0].repo, "npm");
        assert_eq!(items[0].id, "npm:@tauri-apps/cli");
        assert_eq!(items[0].current_version, "2.8.0");
        assert_eq!(items[0].new_version, "2.9.1");
        assert_eq!(items[0].summary, "Global npm package");
        assert_eq!(items[1].name, "typescript");
        assert_eq!(items[1].new_version, "5.9.3");
        assert_eq!(items[1].summary, "Global npm package (latest 6.0.0)");
    }

    #[test]
    fn empty_and_current_output_have_no_updates() {
        assert!(parse_outdated("").unwrap().is_empty());
        assert!(parse_outdated("{}").unwrap().is_empty());
    }

    #[test]
    fn skips_entries_without_a_newer_wanted_version() {
        let output = r#"{
            "linked": { "current": "1.0.0", "wanted": "1.0.0", "latest": "2.0.0" },
            "missing": { "current": "1.0.0" }
        }"#;
        assert!(parse_outdated(output).unwrap().is_empty());
    }

    #[test]
    fn error_objects_are_errors() {
        let output = r#"{
            "error": {
                "code": "ENOTFOUND",
                "summary": "request to https://registry.npmjs.org failed"
            }
        }"#;
        let error = parse_outdated(output).unwrap_err().to_string();
        assert!(error.contains("registry.npmjs.org"));
        assert!(parse_outdated("not json").is_err());
        assert!(parse_outdated("[]").is_err());
    }

    #[test]
    fn prefix_must_be_owned_and_writable_by_the_user() {
        let prefix =
            std::env::temp_dir().join(format!("skemer-npm-prefix-test-{}", std::process::id()));
        fs::create_dir_all(&prefix).unwrap();

        assert!(prefix_is_user_owned(&prefix, current_euid()));
        assert!(!prefix_is_user_owned(&prefix, current_euid() + 1));
        assert!(!prefix_is_user_owned(
            &prefix.join("missing"),
            current_euid()
        ));

        fs::remove_dir_all(&prefix).unwrap();
    }

    #[test]
    #[ignore = "reads the host npm global prefix"]
    fn reads_the_host_npm_globals() {
        if !npm_available() {
            return;
        }
        match NpmCli.check() {
            Ok(items) => {
                eprintln!("{} npm global updates", items.len());
                for item in &items {
                    eprintln!(
                        "  {} {} -> {}",
                        item.name, item.current_version, item.new_version
                    );
                }
            }
            Err(error) => eprintln!("npm global check skipped: {error}"),
        }
    }
}
