//! `metaservice-cli bundle-chat`: deterministic USTAR `.tar.gz` builder + SHA-256 checksum.
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use tar::Header;

pub const DEFAULT_BUNDLE_SRC: &str = "bundles/chat";
pub const DEFAULT_BUNDLE_OUT: &str = "state/bundles";
pub const DETERMINISTIC_MTIME: u64 = 946_684_800; // 2000-01-01T00:00:00Z
pub const DETERMINISTIC_UID: u64 = 0;
pub const DETERMINISTIC_GID: u64 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleResult {
    pub archive_path: PathBuf,
    pub sha256_path: PathBuf,
    pub sha256_hex: String,
    pub file_count: usize,
}

/// Build a deterministic `.tar.gz` archive from `src_dir` into `out_dir/<name>.tar.gz`
/// and write `<name>.tar.gz.sha256`.
pub fn build_bundle(src_dir: &Path, out_dir: &Path, bundle_name: &str) -> Result<BundleResult, String> {
    if !src_dir.is_dir() {
        return Err(format!("source directory does not exist: {}", src_dir.display()));
    }
    let mut files = Vec::new();
    collect_files(src_dir, src_dir, &mut files)?;
    files.sort();
    if files.is_empty() {
        return Err(format!("source directory is empty: {}", src_dir.display()));
    }

    fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let archive_name = format!("{bundle_name}.tar.gz");
    let archive_path = out_dir.join(&archive_name);
    let sha256_path = out_dir.join(format!("{archive_name}.sha256"));

    let mut gz_bytes = Vec::new();
    {
        let encoder = GzEncoder::new(&mut gz_bytes, Compression::best());
        let mut builder = tar::Builder::new(encoder);
        for rel in &files {
            append_deterministic_file(&mut builder, src_dir, rel)?;
        }
        let encoder = builder.into_inner().map_err(|e| format!("tar finish failed: {e}"))?;
        encoder.finish().map_err(|e| format!("gzip finish failed: {e}"))?;
    }

    fs::write(&archive_path, &gz_bytes).map_err(|e| format!("cannot write {}: {e}", archive_path.display()))?;
    let sha256_hex = hex::encode(Sha256::digest(&gz_bytes));
    let checksum_line = format!("{sha256_hex}  {archive_name}\n");
    fs::write(&sha256_path, checksum_line).map_err(|e| format!("cannot write {}: {e}", sha256_path.display()))?;

    Ok(BundleResult {
        archive_path,
        sha256_path,
        sha256_hex,
        file_count: files.len(),
    })
}

fn collect_files(root: &Path, current: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(current).map_err(|e| format!("cannot read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
            continue;
        }
        if path.is_file() {
            let rel = path.strip_prefix(root).map_err(|e| format!("strip_prefix: {e}"))?;
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

fn append_deterministic_file<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    rel: &Path,
) -> Result<(), String> {
    let full = root.join(rel);
    let meta = fs::metadata(&full).map_err(|e| format!("metadata {}: {e}", full.display()))?;
    let mut header = Header::new_ustar();
    header.set_size(meta.len());
    header.set_mtime(DETERMINISTIC_MTIME);
    header.set_uid(DETERMINISTIC_UID);
    header.set_gid(DETERMINISTIC_GID);
    header.set_mode(normalized_mode(&meta));
    let _ = header.set_username("");
    let _ = header.set_groupname("");
    header.set_cksum();

    let mut file = File::open(&full).map_err(|e| format!("open {}: {e}", full.display()))?;
    builder
        .append_data(&mut header, rel, &mut file)
        .map_err(|e| format!("append {}: {e}", rel.display()))
}

#[cfg(unix)]
fn normalized_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 { 0o755 } else { 0o644 }
}

#[cfg(not(unix))]
fn normalized_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use tar::Archive;

    #[test]
    fn produces_byte_identical_archives_and_valid_sha256() {
        let src = tempfile::tempdir().unwrap();
        let out1 = tempfile::tempdir().unwrap();
        let out2 = tempfile::tempdir().unwrap();
        fs::create_dir_all(src.path().join("sub")).unwrap();
        fs::write(src.path().join("b.txt"), b"hello").unwrap();
        fs::write(src.path().join("sub/a.txt"), b"world").unwrap();

        let r1 = build_bundle(src.path(), out1.path(), "chat").unwrap();
        let r2 = build_bundle(src.path(), out2.path(), "chat").unwrap();

        assert_eq!(r1.sha256_hex, r2.sha256_hex);
        assert_eq!(r1.file_count, 2);
        assert_eq!(fs::read(&r1.archive_path).unwrap(), fs::read(&r2.archive_path).unwrap());
        let sum_text = fs::read_to_string(&r1.sha256_path).unwrap();
        assert_eq!(sum_text, format!("{}  chat.tar.gz\n", r1.sha256_hex));
    }

    #[test]
    fn sets_deterministic_ustar_header_fields() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        fs::write(src.path().join("app.txt"), b"data").unwrap();
        let res = build_bundle(src.path(), out.path(), "chat").unwrap();

        let file = File::open(&res.archive_path).unwrap();
        let mut archive = Archive::new(GzDecoder::new(file));
        let entries: Vec<_> = archive.entries().unwrap().map(|e| e.unwrap()).collect();
        assert_eq!(entries.len(), 1);
        let h = entries[0].header();
        assert_eq!(h.mtime().unwrap(), DETERMINISTIC_MTIME);
        assert_eq!(h.uid().unwrap(), DETERMINISTIC_UID);
        assert_eq!(h.gid().unwrap(), DETERMINISTIC_GID);
    }

    #[test]
    fn rejects_empty_or_missing_source() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(build_bundle(src.path(), out.path(), "chat").is_err());
        assert!(build_bundle(&src.path().join("missing"), out.path(), "chat").is_err());
    }
}
