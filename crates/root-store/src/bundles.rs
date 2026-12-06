//! Chat bundle tarball registry & pinning (`BundleStore`) and sealed chat access keys (`ChatAccessStore`)
//! (`ChatBundle/BundleStore.swift` + `RootCore/ChatBundle/BundleFile.swift`).

use crate::db::{Database, DatabaseError, SqlValue};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use thiserror::Error;

const PREVIOUS_PIN_HISTORY_LIMIT: i64 = 20;

fn bundle_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"^metaservice-chat-(\d{1,4}\.\d{1,4}\.\d{1,4})-(noarch|(?:macos|linux)-(?:arm64|aarch64|x86_64))\.tar\.gz$",
        )
        .expect("static bundle filename regex")
    })
}

/// Parsed chat bundle filename (`metaservice-chat-<version>-<platform>.tar.gz`, `BundleFile.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    pub version: String,
    pub platform: String,
}

impl BundleFile {
    /// Parses a bundle filename if it matches the strict pattern.
    pub fn parse(file_name: &str) -> Option<Self> {
        let caps = bundle_regex().captures(file_name)?;
        Some(Self {
            version: caps.get(1)?.as_str().to_owned(),
            platform: caps.get(2)?.as_str().to_owned(),
        })
    }

    /// Formats a canonical bundle filename.
    pub fn file_name(version: &str, platform: &str) -> String {
        format!("metaservice-chat-{version}-{platform}.tar.gz")
    }

    /// Returns `true` when `first` is a strictly older semver than `second`.
    pub fn is_older(first: &str, second: &str) -> bool {
        let a: Vec<u32> = first
            .split('.')
            .filter_map(|p| p.parse::<u32>().ok())
            .collect();
        let b: Vec<u32> = second
            .split('.')
            .filter_map(|p| p.parse::<u32>().ok())
            .collect();
        a < b
    }
}

/// One registered bundle row (`BundleRow` in `BundleStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleRow {
    pub version: String,
    pub platform: String,
    pub sha256: String,
    pub size: i64,
    pub pinned: bool,
}

/// Overview of built bundles and current/previous pins (`BundleOverview` in `BundleStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleOverview {
    pub bundles: Vec<BundleRow>,
    pub pinned: Option<String>,
    pub previous: Option<String>,
}

/// Errors returned by [`BundleStore`] pin and rollback operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BundleError {
    #[error("unknown bundle version")]
    UnknownVersion,
    #[error("nothing to roll back to")]
    NothingToRollBackTo,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

/// Local folder-backed chat bundle registry and pin store (`bundles` + `bundle_pins`).
#[derive(Debug, Clone)]
pub struct BundleStore {
    database: Database,
    pub directory: PathBuf,
}

impl BundleStore {
    /// Maximum allowed bundle size (`64 MiB`).
    pub const MAX_BYTES: u64 = 64 * 1_024 * 1_024;
    /// Streaming SHA-256 read chunk size (`1 MiB`).
    pub const CHUNK_BYTES: usize = 1 << 20;

    /// Creates a `BundleStore` scanning `directory`.
    pub fn new(database: impl Into<Database>, directory: impl Into<PathBuf>) -> Self {
        Self {
            database: database.into(),
            directory: directory.into(),
        }
    }

    /// Scans `directory`, hashing new or size-changed valid bundle tarballs in 1 MiB chunks and
    /// removing database rows whose files disappeared.
    pub fn rescan(&self, now: i64) -> Result<(), DatabaseError> {
        ensure_bundle_dir(&self.directory);
        let names = valid_dir_entries(&self.directory);
        let known_rows = self
            .database
            .query("SELECT file, size FROM bundles", &[])?;
        let known: HashMap<String, i64> = known_rows
            .iter()
            .map(|r| (r.string_owned("file"), r.int("size")))
            .collect();
        for name in &names {
            self.register_entry(name, &known, now)?;
        }
        let present: HashSet<&str> = names.iter().map(String::as_str).collect();
        for gone in known.keys().filter(|k| !present.contains(k.as_str())) {
            self.database
                .execute("DELETE FROM bundles WHERE file = ?", &[SqlValue::text(gone)])?;
        }
        Ok(())
    }

    /// Rescans and returns all bundles sorted newest-version first (then ascending platform),
    /// along with `pinned` and `previous`.
    pub fn overview(&self, now: i64) -> Result<BundleOverview, DatabaseError> {
        self.rescan(now)?;
        let pinned_version = self.pinned()?;
        let mut bundles: Vec<BundleRow> = self
            .database
            .query("SELECT version, platform, sha256, size FROM bundles", &[])?
            .iter()
            .map(|r| {
                let version = r.string_owned("version");
                let pinned = pinned_version.as_deref() == Some(version.as_str());
                BundleRow {
                    version,
                    platform: r.string_owned("platform"),
                    sha256: r.string_owned("sha256"),
                    size: r.int("size"),
                    pinned,
                }
            })
            .collect();
        bundles.sort_by(|a, b| {
            if BundleFile::is_older(&b.version, &a.version) {
                return std::cmp::Ordering::Less;
            }
            if BundleFile::is_older(&a.version, &b.version) {
                return std::cmp::Ordering::Greater;
            }
            a.platform.cmp(&b.platform)
        });
        Ok(BundleOverview {
            bundles,
            pinned: pinned_version,
            previous: self.previous()?,
        })
    }

    /// Finds `(sha256, full_path)` for `(version, platform)`.
    pub fn find(
        &self,
        version: &str,
        platform: &str,
    ) -> Result<Option<(String, PathBuf)>, DatabaseError> {
        let rows = self.database.query(
            "SELECT sha256, file FROM bundles WHERE version = ? AND platform = ?",
            &[SqlValue::text(version), SqlValue::text(platform)],
        )?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(Some((
            row.string_owned("sha256"),
            self.directory.join(row.string("file")),
        )))
    }

    /// Returns the currently pinned bundle version, if any.
    pub fn pinned(&self) -> Result<Option<String>, DatabaseError> {
        let rows = self.database.query(
            "SELECT version FROM bundle_pins ORDER BY id DESC LIMIT 1",
            &[],
        )?;
        Ok(rows.first().map(|r| r.string_owned("version")))
    }

    /// Returns the distinct version pinned immediately before `pinned()`, searching the last 20 pins.
    pub fn previous(&self) -> Result<Option<String>, DatabaseError> {
        let current = self.pinned()?;
        let rows = self.database.query(
            "SELECT version FROM bundle_pins ORDER BY id DESC LIMIT ?",
            &[SqlValue::Int(PREVIOUS_PIN_HISTORY_LIMIT)],
        )?;
        Ok(rows
            .iter()
            .map(|r| r.string_owned("version"))
            .find(|v| Some(v.as_str()) != current.as_deref()))
    }

    /// Rescans and pins `version` if at least one platform tarball exists for `version`.
    pub fn pin(&self, version: &str, actor: &str, now: i64) -> Result<(), BundleError> {
        self.rescan(now)?;
        let found = self.database.query(
            "SELECT 1 AS found FROM bundles WHERE version = ?",
            &[SqlValue::text(version)],
        )?;
        if found.is_empty() {
            return Err(BundleError::UnknownVersion);
        }
        self.database.execute(
            "INSERT INTO bundle_pins (version, pinned_at, actor) VALUES (?, ?, ?)",
            &[
                SqlValue::text(version),
                SqlValue::Int(now),
                SqlValue::text(actor),
            ],
        )?;
        Ok(())
    }

    /// Auto-pins the sole built version on startup when nothing is pinned yet and exactly 1 version exists.
    pub fn pin_the_only_built_version(
        &self,
        actor: &str,
        now: i64,
    ) -> Result<Option<String>, BundleError> {
        self.rescan(now)?;
        if self.pinned()?.is_some() {
            return Ok(None);
        }
        let versions: HashSet<String> = self
            .database
            .query("SELECT version FROM bundles", &[])?
            .iter()
            .map(|r| r.string_owned("version"))
            .collect();
        if versions.len() != 1 {
            return Ok(None);
        }
        let Some(only) = versions.into_iter().next() else {
            return Ok(None);
        };
        self.pin(&only, actor, now)?;
        Ok(Some(only))
    }

    /// Rolls back to [`BundleStore::previous`], returning the newly pinned version.
    pub fn rollback(&self, actor: &str, now: i64) -> Result<String, BundleError> {
        let Some(target) = self.previous()? else {
            return Err(BundleError::NothingToRollBackTo);
        };
        self.pin(&target, actor, now)?;
        Ok(target)
    }

    fn register_entry(
        &self,
        name: &str,
        known: &HashMap<String, i64>,
        now: i64,
    ) -> Result<(), DatabaseError> {
        let Some(parsed) = BundleFile::parse(name) else {
            return Ok(());
        };
        let path = self.directory.join(name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return Ok(());
        };
        if !meta.file_type().is_file() {
            return Ok(());
        }
        let byte_len = meta.len();
        if byte_len == 0 || byte_len > Self::MAX_BYTES {
            return Ok(());
        }
        let size = byte_len as i64;
        if known.get(name) == Some(&size) {
            return Ok(());
        }
        let Some(digest) = sha256_file(&path) else {
            return Ok(());
        };
        self.database.execute(
            "INSERT OR REPLACE INTO bundles (version, platform, sha256, size, file, added_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::Text(parsed.version),
                SqlValue::Text(parsed.platform),
                SqlValue::Text(digest),
                SqlValue::Int(size),
                SqlValue::text(name),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }
}

fn ensure_bundle_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    }
    #[cfg(not(unix))]
    {
        let _ = fs::create_dir_all(dir);
    }
}

fn valid_dir_entries(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| BundleFile::parse(name).is_some())
        .collect()
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BundleStore::CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

/// Sealed chat access keys keyed by `"<machine>"` or `"<machine>/<workload>"` (`ChatAccessStore`).
#[derive(Debug, Clone)]
pub struct ChatAccessStore {
    database: Database,
}

impl ChatAccessStore {
    /// Creates a `ChatAccessStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Stores or replaces `(sealed_key, port)` for `target`.
    pub fn set(
        &self,
        target: &str,
        sealed_key: &str,
        port: i64,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT OR REPLACE INTO chat_access (target, key_sealed, port, updated_at) VALUES (?, ?, ?, ?)",
            &[
                SqlValue::text(target),
                SqlValue::text(sealed_key),
                SqlValue::Int(port),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Reads `(sealed_key, port)` for `target`.
    pub fn get(&self, target: &str) -> Result<Option<(String, i64)>, DatabaseError> {
        let rows = self.database.query(
            "SELECT key_sealed, port FROM chat_access WHERE target = ?",
            &[SqlValue::text(target)],
        )?;
        Ok(rows
            .first()
            .map(|r| (r.string_owned("key_sealed"), r.int("port"))))
    }

    /// Lists every `(target, sealed_key)` row.
    pub fn all(&self) -> Result<Vec<(String, String)>, DatabaseError> {
        let rows = self
            .database
            .query("SELECT target, key_sealed FROM chat_access", &[])?;
        Ok(rows
            .iter()
            .map(|r| (r.string_owned("target"), r.string_owned("key_sealed")))
            .collect())
    }

    /// Removes `target` and any child workload keys (`LIKE '<escaped>/%' ESCAPE '\'`).
    pub fn remove(&self, target: &str) -> Result<(), DatabaseError> {
        let pattern = format!("{}/%", escape_backslash_like(target));
        self.database.execute(
            "DELETE FROM chat_access WHERE target = ? OR target LIKE ? ESCAPE '\\'",
            &[SqlValue::text(target), SqlValue::Text(pattern)],
        )?;
        Ok(())
    }
}

fn escape_backslash_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
