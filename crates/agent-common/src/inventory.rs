//! Installed-package inventory for CVE matching (`/v1/inventory`).
//!
//! Collects, read-only:
//! - OS packages: `dpkg -l` on Linux, `brew list --versions` on macOS
//! - Rust dependencies: every `Cargo.lock` under the requested roots
//! - Node dependencies: every `package-lock.json` under the requested roots
//!
//! The parent matches this inventory against its CVE feeds; the helper never
//! fetches anything itself, so a machine without internet still reports.

use ms_core::command_runner::{CommandRunner, CommandSpec};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a single inventory command may run.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// `Cargo.lock` / `package-lock.json` search depth.
const SEARCH_DEPTH: usize = 4;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct InventoryPackage {
    /// Ecosystem key the parent matches on: `apt`, `brew`, `cargo`, `npm`.
    pub ecosystem: String,
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Inventory {
    pub os: String,
    pub packages: Vec<InventoryPackage>,
    /// Roots that were walked for lockfiles (for debugging a missed CVE).
    pub scanned_roots: Vec<String>,
}

fn push_packages(out: &mut Vec<InventoryPackage>, ecosystem: &str, output: &str) {
    for line in output.lines() {
        // dpkg -l: "ii  name  version  ..." — take columns 2 and 3.
        let mut parts = line.split_whitespace();
        let (Some(_status), Some(name), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if _status != "ii" || name.is_empty() || version.is_empty() {
            continue;
        }
        // Debian versions carry an epoch (`2:1.2.3`) and a revision (`1.2.3-4`);
        // CPE/GHSA ranges compare on the upstream version, so strip both.
        let upstream = version.split(':').next_back().unwrap_or(version);
        let upstream = upstream.split('-').next().unwrap_or(upstream);
        out.push(InventoryPackage { ecosystem: ecosystem.to_owned(), name: name.to_owned(), version: upstream.to_owned() });
    }
}

async fn run_text(executable: &Path, args: &[&str]) -> Option<String> {
    let spec = CommandSpec::new(executable, args, COMMAND_TIMEOUT);
    CommandRunner::run_async(&spec).await.ok().and_then(|bytes| String::from_utf8(bytes).ok())
}


/// Parses `brew list --versions` output: `name [version]` per line (installed deps may add more columns).
fn push_brew_packages(out: &mut Vec<InventoryPackage>, output: &str) {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(version)) = (parts.next(), parts.next()) else { continue };
        out.push(InventoryPackage { ecosystem: "brew".to_owned(), name: name.to_owned(), version: version.to_owned() });
    }
}

/// Collects OS packages for this host. Returns an empty list when the package
/// manager is missing (e.g. `brew` absent on a CI box).
pub async fn os_packages(os: &str) -> Vec<InventoryPackage> {
    let mut out = Vec::new();
    if os == "linux" {
        if let Some(output) = run_text(Path::new("/usr/bin/dpkg-query"), &["-W", "-f", "${Status} ${Package} ${Version}\n"]).await {
            push_packages(&mut out, "apt", &output);
        }
    } else if let Some(output) = run_text(Path::new("/opt/homebrew/bin/brew"), &["list", "--versions"]).await {
        push_brew_packages(&mut out, &output);
    }
    out
}

/// Directories skipped during lockfile discovery (build caches + macOS TCC-protected folders).
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "Library",
    "Pictures",
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Photos",
    "Applications",
    "Public",
];

/// Walks `root` up to `depth` levels collecting `Cargo.lock` and `package-lock.json`.
/// Sync on purpose: directory reads are cheap; async recursion needs boxing.
fn lockfiles_under(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if name == "Cargo.lock" || name == "package-lock.json" {
            out.push(path);
        } else if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
            && !name.starts_with('.')
            && !SKIP_DIRS.contains(&name)
        {
            lockfiles_under(&path, depth - 1, out);
        }
    }
}

/// One dependency row from a lockfile, already in ecosystem + name + version form.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LockRow {
    ecosystem: &'static str,
    name: String,
    version: String,
}

/// Parses a Cargo.lock into dependency rows. Cargo.lock v3 layout: repeated
/// `[[package]] name = "x" version = "y"` blocks.
fn parse_cargo_lock(content: &str, out: &mut Vec<LockRow>) {
    let mut name: Option<String> = None;
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("name = ") {
            name = Some(rest.trim_matches('"').to_owned());
        } else if let Some(rest) = line.strip_prefix("version = ") {
            if let Some(package_name) = name.take() {
                out.push(LockRow {
                    ecosystem: "cargo",
                    name: package_name,
                    version: rest.trim_matches('"').to_owned(),
                });
            }
        }
    }
}

/// Parses a package-lock.json v2/v3: the `packages` array with `name`,
/// `version` and `dependencies` entries keyed `"name@version"`.
fn parse_npm_lock(content: &str, out: &mut Vec<LockRow>) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_str(content).map_err(|e| e.to_string())?;
    if let Some(packages) = value.get("packages").and_then(|p| p.as_object()) {
        for (key, entry) in packages {
            // Keys look like "" (root), "node_modules/foo", "node_modules/@scope/foo".
            let Some(name_part) = key.rsplit("node_modules/").next() else { continue };
            if name_part.is_empty() {
                continue;
            }
            let version = entry.get("version").and_then(|v| v.as_str()).unwrap_or("");
            if version.is_empty() {
                continue;
            }
            out.push(LockRow { ecosystem: "npm", name: name_part.to_owned(), version: version.to_owned() });
        }
    }
    Ok(())
}

fn parse_lock_file(path: &Path, content: &str, out: &mut Vec<LockRow>) {
    match path.file_name().and_then(|n| n.to_str()) {
        Some("Cargo.lock") => parse_cargo_lock(content, out),
        Some("package-lock.json") => {
            if let Err(error) = parse_npm_lock(content, out) {
                eprintln!("inventory: skipping {}: {error}", path.display());
            }
        }
        _ => {}
    }
}

/// Collects the full inventory: OS packages plus every lockfile dependency under `roots`.
pub async fn collect(os: &str, roots: &[PathBuf]) -> Inventory {
    let mut packages = os_packages(os).await;
    let mut scanned_roots = Vec::new();
    let mut rows: Vec<LockRow> = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.display().to_string());
        let root_owned = root.clone();
        let found = match tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || {
                let mut found = Vec::new();
                lockfiles_under(&root_owned, SEARCH_DEPTH, &mut found);
                found
            }),
        )
        .await
        {
            Ok(Ok(paths)) => paths,
            _ => Vec::new(),
        };
        for path in found {
            let Ok(content) = tokio::fs::read_to_string(&path).await else { continue };
            parse_lock_file(&path, &content, &mut rows);
        }
    }
    // Deduplicate: one row per ecosystem+name+version.
    rows.sort();
    rows.dedup();
    for row in rows {
        packages.push(InventoryPackage {
            ecosystem: row.ecosystem.to_owned(),
            name: row.name,
            version: row.version,
        });
    }
    Inventory { os: os.to_owned(), packages, scanned_roots }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpkg_lines_keep_only_installed_rows_and_strip_epoch_revision() {
        let mut out = Vec::new();
        push_packages(&mut out, "apt", "ii  openssl 3.0.13-1ubuntu2\nii  curl 8.5.0\nrc  old-pkg 1.0\nii  libc6 2:2.39-0ubuntu8.3\n");
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].ecosystem, "apt");
        assert_eq!(out[0].name, "openssl");
        assert_eq!(out[0].version, "3.0.13"); // revision stripped
        assert_eq!(out[1].name, "curl");
        assert!(out[2].name == "libc6" && out[2].version == "2.39"); // epoch stripped
        // `rc` (removed-but-config) rows are skipped.
        assert!(!out.iter().any(|p| p.name == "old-pkg"));
    }

    #[test]
    fn brew_lines_map_name_and_version() {
        let mut out = Vec::new();
        push_brew_packages(&mut out, "openssl@3 3.3.1\ngit 2.45.0");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].ecosystem, "brew");
        assert_eq!(out[0].name, "openssl@3");
        assert_eq!(out[1].name, "git");
    }

    #[test]
    fn cargo_lock_blocks_become_rows() {
        let mut out = Vec::new();
        parse_cargo_lock("name = \"serde\"\nversion = \"1.0.210\"\n\nname = \"tokio\"\nversion = \"1.41.0\"\n", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].ecosystem, "cargo");
        assert_eq!((out[0].name.as_str(), out[0].version.as_str()), ("serde", "1.0.210"));
        assert_eq!((out[1].name.as_str(), out[1].version.as_str()), ("tokio", "1.41.0"));
    }

    #[test]
    fn npm_lock_packages_become_rows_and_root_is_skipped() {
        let mut out = Vec::new();
        let content = r#"{
          "packages": {
            "": { "name": "panel", "version": "1.0.0" },
            "node_modules/axios": { "version": "1.7.0" },
            "node_modules/@scope/lib": { "version": "2.0.0" }
          }
        }"#;
        parse_npm_lock(content, &mut out).expect("parse");
        out.sort();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].ecosystem, "npm");
        // Sorted order: '@' sorts before letters, so the scoped package comes first.
        assert_eq!(out[0].name, "@scope/lib");
        assert_eq!(out[1].name, "axios");
    }

    #[test]
    fn broken_npm_lock_reports_error_not_panic() {
        let mut out = Vec::new();
        assert!(parse_npm_lock("{ not json", &mut out).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn parse_output_ignores_unknown_files() {
        let mut out = Vec::new();
        parse_lock_file(Path::new("/x/README.md"), "name = \"x\"\nversion = \"1\"", &mut out);
        assert!(out.is_empty());
    }
}
