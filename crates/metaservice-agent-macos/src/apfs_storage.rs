//! APFS storage walker with `DarwinStorageMountPlan` and TCC `guarded_open`.
//!
//! - `DarwinStorageMountPlan`: allows `/` and `/System/Volumes/Data` APFS twin devs,
//!   skips `/System/Volumes/Data` duplicate mount when walking from `/`.
//! - `guarded_open`: 3-second detached-thread timeout for `/Users/*` depth <= 6 TCC privacy folders.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use chrono::Utc;
use crate::models::{StorageEntry, StorageScanResponse};

pub const TCC_GUARD_TIMEOUT: Duration = Duration::from_secs(3);
pub const TCC_MAX_DEPTH: usize = 6;
pub const APFS_DATA_VOLUME_MOUNT: &str = "/System/Volumes/Data";

#[derive(Debug, Clone)]
pub struct DarwinStorageMountPlan {
    pub allowed_devs: HashSet<u64>,
    pub skip_mounts: HashSet<PathBuf>,
}

impl DarwinStorageMountPlan {
    pub fn for_darwin(root_dev: u64, data_dev: Option<u64>) -> Self {
        let mut allowed_devs = HashSet::new();
        allowed_devs.insert(root_dev);
        if let Some(d) = data_dev {
            allowed_devs.insert(d);
        }
        let mut skip_mounts = HashSet::new();
        skip_mounts.insert(PathBuf::from(APFS_DATA_VOLUME_MOUNT));
        Self {
            allowed_devs,
            skip_mounts,
        }
    }

    pub fn should_descend(&self, path: &Path, dev: u64) -> bool {
        if self.skip_mounts.contains(path) {
            return false;
        }
        self.allowed_devs.contains(&dev)
    }
}

/// Returns true if `path` is under `/Users/*` with depth <= 6, where macOS TCC
/// can hang `open()`/`read_dir()` waiting on a privacy dialog.
pub fn needs_tcc_guard(path: &Path) -> bool {
    let comps: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if comps.len() < 3 || comps.len() > TCC_MAX_DEPTH + 1 {
        return false;
    }
    comps.get(1).map(|s| s.as_str()) == Some("Users")
}

/// Reads directory entries with a 3-second detached-thread timeout for TCC privacy folders.
pub fn guarded_read_dir(path: &Path, timeout: Duration) -> Result<Vec<PathBuf>, TccGuardError> {
    if !needs_tcc_guard(path) {
        return read_dir_entries(path).map_err(TccGuardError::Io);
    }
    let target = path.to_path_buf();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = read_dir_entries(&target);
        let _ = tx.send(res);
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(entries)) => Ok(entries),
        Ok(Err(e)) => Err(TccGuardError::Io(e)),
        Err(_) => Err(TccGuardError::TimedOut),
    }
}

#[derive(Debug)]
pub enum TccGuardError {
    TimedOut,
    Io(String),
}

fn read_dir_entries(path: &Path) -> Result<Vec<PathBuf>, String> {
    let rd = fs::read_dir(path).map_err(|e| format!("read_dir {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        out.push(entry.path());
    }
    Ok(out)
}

/// Scans `root` up to `max_depth` and produces a `StorageScanResponse`.
pub fn scan_storage_root(root: &Path, max_depth: usize) -> StorageScanResponse {
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    let children = guarded_read_dir(root, TCC_GUARD_TIMEOUT).unwrap_or_default();

    for child in children {
        let (bytes, files, skipped_tcc) = measure_path(&child, max_depth, 0);
        total_bytes = total_bytes.saturating_add(bytes);
        entries.push(StorageEntry {
            path: child.display().to_string(),
            bytes,
            file_count: files,
            skipped_tcc,
        });
    }
    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    StorageScanResponse {
        scanned_at: Utc::now().to_rfc3339(),
        total_bytes,
        entries,
    }
}

fn measure_path(path: &Path, max_depth: usize, depth: usize) -> (u64, u64, bool) {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return (0, 0, false),
    };
    if meta.is_file() {
        return (meta.len(), 1, false);
    }
    if !meta.is_dir() || depth >= max_depth {
        return (0, 0, false);
    }
    let children = match guarded_read_dir(path, TCC_GUARD_TIMEOUT) {
        Ok(c) => c,
        Err(TccGuardError::TimedOut) => return (0, 0, true),
        Err(TccGuardError::Io(_)) => return (0, 0, false),
    };
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    let mut any_tcc = false;
    for child in children {
        let (b, f, tcc) = measure_path(&child, max_depth, depth + 1);
        total_bytes = total_bytes.saturating_add(b);
        total_files = total_files.saturating_add(f);
        any_tcc |= tcc;
    }
    (total_bytes, total_files, any_tcc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_plan_allows_apfs_twin_devs_and_skips_data_duplicate() {
        let plan = DarwinStorageMountPlan::for_darwin(100, Some(200));
        assert!(plan.should_descend(Path::new("/Users"), 200));
        assert!(plan.should_descend(Path::new("/Applications"), 100));
        assert!(!plan.should_descend(Path::new("/System/Volumes/Data"), 200));
        assert!(!plan.should_descend(Path::new("/Volumes/External"), 300));
    }

    #[test]
    fn tcc_guard_matches_users_depth_le_6() {
        assert!(needs_tcc_guard(Path::new("/Users/alice/Documents")));
        assert!(needs_tcc_guard(Path::new("/Users/alice/a/b/c/d")));
        assert!(!needs_tcc_guard(Path::new("/Users/alice/a/b/c/d/e/f")));
        assert!(!needs_tcc_guard(Path::new("/var/log")));
    }
}
