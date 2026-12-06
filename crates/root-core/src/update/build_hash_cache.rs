//! Thread-safe SHA-256 cache for helper binaries keyed by `(size, modified)` (`BuildHashCache.swift`).

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;

const PIECE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone)]
struct CacheEntry {
    size: u64,
    modified: SystemTime,
    build: String,
}

#[derive(Debug, Default)]
struct CacheInner {
    entries: HashMap<String, CacheEntry>,
    computed: usize,
}

/// Caches lowercase-hex SHA-256 digests of helper binaries, re-hashing only when size or mtime changes.
#[derive(Debug, Default)]
pub struct BuildHashCache {
    inner: Mutex<CacheInner>,
}

impl BuildHashCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hashes_computed(&self) -> usize {
        self.inner.lock().expect("build hash cache lock").computed
    }

    pub fn build(&self, path: impl AsRef<Path>) -> Option<String> {
        let path_ref = path.as_ref();
        let key = path_ref.to_string_lossy().into_owned();
        let meta = fs::metadata(path_ref).ok()?;
        if !meta.is_file() {
            return None;
        }
        let size = meta.len();
        let modified = meta.modified().ok()?;
        {
            let guard = self.inner.lock().expect("build hash cache lock");
            if let Some(known) = guard.entries.get(&key) {
                if known.size == size && known.modified == modified {
                    return Some(known.build.clone());
                }
            }
        }
        let build = Self::sha256_file(path_ref)?;
        let mut guard = self.inner.lock().expect("build hash cache lock");
        guard.entries.insert(
            key,
            CacheEntry {
                size,
                modified,
                build: build.clone(),
            },
        );
        guard.computed += 1;
        Some(build)
    }

    pub fn sha256_file(path: &Path) -> Option<String> {
        let mut file = File::open(path).ok()?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; PIECE_BYTES];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Some(hex::encode(hasher.finalize()))
    }

    pub fn sha256_bytes(data: &[u8]) -> String {
        hex::encode(Sha256::digest(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn hashes_files_in_lowercase_hex_and_caches_until_size_or_mtime_changes() {
        let dir = tempdir().unwrap();
        let abc_path = dir.path().join("abc");
        fs::write(&abc_path, b"abc").unwrap();
        assert_eq!(
            BuildHashCache::new().build(&abc_path).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );

        let big_text = "metaservice".repeat(300_000);
        let big_path = dir.path().join("big");
        fs::write(&big_path, big_text.as_bytes()).unwrap();
        assert_eq!(
            BuildHashCache::new().build(&big_path).as_deref(),
            Some(BuildHashCache::sha256_bytes(big_text.as_bytes()).as_str())
        );

        assert_eq!(BuildHashCache::new().build(dir.path().join("missing")), None);
        assert_eq!(BuildHashCache::new().build(dir.path()), None);

        let cache = BuildHashCache::new();
        let prog = dir.path().join("prog");
        fs::write(&prog, b"aaaa").unwrap();
        let first = cache.build(&prog).unwrap();
        assert_eq!(cache.hashes_computed(), 1);
        assert_eq!(cache.build(&prog).as_deref(), Some(first.as_str()));
        assert_eq!(cache.hashes_computed(), 1);

        fs::write(&prog, b"second, longer").unwrap();
        let second = cache.build(&prog).unwrap();
        assert_ne!(second, first);
        assert_eq!(cache.hashes_computed(), 2);

        fs::write(&prog, b"bbbb").unwrap();
        let fourth_len = dir.path().join("same-size");
        fs::write(&fourth_len, b"aaaa").unwrap();
        let h1 = cache.build(&fourth_len).unwrap();
        assert_eq!(cache.hashes_computed(), 3);
        fs::write(&fourth_len, b"bbbb").unwrap();
        let f = File::options().write(true).open(&fourth_len).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        drop(f);
        let h2 = cache.build(&fourth_len).unwrap();
        assert_ne!(h1, h2);
        assert_eq!(cache.hashes_computed(), 4);
    }
}
