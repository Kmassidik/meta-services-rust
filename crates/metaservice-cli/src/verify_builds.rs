//! `metaservice-cli verify-builds`: verifies ELF / Mach-O / PE binary magic headers
//! and writes or validates `SHA256SUMS`.
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_BUILDS_DIR: &str = "state/agent-builds";
pub const CHECKSUM_FILE: &str = "SHA256SUMS";

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const PE_MAGIC: [u8; 2] = [b'M', b'Z'];
const MACHO_MAGICS: [[u8; 4]; 6] = [
    [0xfe, 0xed, 0xfa, 0xce],
    [0xce, 0xfa, 0xed, 0xfe],
    [0xfe, 0xed, 0xfa, 0xcf],
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xca, 0xfe, 0xba, 0xbe],
    [0xbe, 0xba, 0xfe, 0xca],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryFormat {
    Elf,
    MachO,
    Pe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub files_checked: usize,
    pub wrote_checksums: bool,
}

pub fn detect_format(bytes: &[u8]) -> Option<BinaryFormat> {
    if bytes.len() >= 4 && bytes[..4] == ELF_MAGIC {
        return Some(BinaryFormat::Elf);
    }
    if bytes.len() >= 4 && MACHO_MAGICS.iter().any(|m| bytes[..4] == *m) {
        return Some(BinaryFormat::MachO);
    }
    if bytes.len() >= 2 && bytes[..2] == PE_MAGIC {
        return Some(BinaryFormat::Pe);
    }
    None
}

/// Verify all binaries in `dir` have valid ELF/Mach-O/PE headers, then either write
/// `SHA256SUMS` (if `write_sums` or if `SHA256SUMS` is absent) or verify against it.
pub fn verify_builds(dir: &Path, write_sums: bool) -> Result<VerifyReport, String> {
    if !dir.is_dir() {
        return Err(format!("builds directory does not exist: {}", dir.display()));
    }
    let mut actual: BTreeMap<String, String> = BTreeMap::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == CHECKSUM_FILE || name.starts_with('.') {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {name}: {e}"))?;
        if detect_format(&bytes).is_none() {
            return Err(format!("{name}: unrecognized binary magic header (expected ELF, Mach-O, or PE)"));
        }
        actual.insert(name, hex::encode(Sha256::digest(&bytes)));
    }
    if actual.is_empty() {
        return Err(format!("no build artifacts found in {}", dir.display()));
    }

    let sums_path = dir.join(CHECKSUM_FILE);
    if write_sums || !sums_path.exists() {
        let mut out = String::new();
        for (name, hash) in &actual {
            out.push_str(&format!("{hash}  {name}\n"));
        }
        fs::write(&sums_path, out).map_err(|e| format!("cannot write {CHECKSUM_FILE}: {e}"))?;
        return Ok(VerifyReport { files_checked: actual.len(), wrote_checksums: true });
    }

    verify_against_file(&sums_path, &actual)?;
    Ok(VerifyReport { files_checked: actual.len(), wrote_checksums: false })
}

fn verify_against_file(sums_path: &Path, actual: &BTreeMap<String, String>) -> Result<(), String> {
    let text = fs::read_to_string(sums_path).map_err(|e| format!("cannot read {CHECKSUM_FILE}: {e}"))?;
    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((hash, name)) = line.split_once("  ") else {
            return Err(format!("{CHECKSUM_FILE} line {}: invalid format", idx + 1));
        };
        expected.insert(name.trim().to_string(), hash.trim().to_lowercase());
    }
    for (name, hash) in actual {
        let Some(exp) = expected.get(name) else {
            return Err(format!("{name}: missing from {CHECKSUM_FILE}"));
        };
        if exp != hash {
            return Err(format!("{name}: SHA-256 mismatch"));
        }
    }
    for name in expected.keys() {
        if !actual.contains_key(name) {
            return Err(format!("{name}: listed in {CHECKSUM_FILE} but missing on disk"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_elf_macho_and_pe_headers() {
        assert_eq!(detect_format(&[0x7f, b'E', b'L', b'F', 0, 0]), Some(BinaryFormat::Elf));
        assert_eq!(detect_format(&[0xcf, 0xfa, 0xed, 0xfe, 0, 0]), Some(BinaryFormat::MachO));
        assert_eq!(detect_format(&[b'M', b'Z', 0x90, 0x00]), Some(BinaryFormat::Pe));
        assert_eq!(detect_format(b"#!/bin/sh\n"), None);
    }

    #[test]
    fn writes_and_verifies_sha256sums() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("agent-linux"), &[0x7f, b'E', b'L', b'F', 1, 2, 3]).unwrap();
        fs::write(dir.path().join("agent-mac"), &[0xcf, 0xfa, 0xed, 0xfe, 4, 5, 6]).unwrap();
        fs::write(dir.path().join("agent-win.exe"), &[b'M', b'Z', 7, 8]).unwrap();

        let first = verify_builds(dir.path(), false).unwrap();
        assert_eq!(first.files_checked, 3);
        assert!(first.wrote_checksums);

        let second = verify_builds(dir.path(), false).unwrap();
        assert_eq!(second.files_checked, 3);
        assert!(!second.wrote_checksums);

        // Tamper with a binary -> must fail checksum verification
        fs::write(dir.path().join("agent-linux"), &[0x7f, b'E', b'L', b'F', 9, 9, 9]).unwrap();
        let err = verify_builds(dir.path(), false).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"));
    }

    #[test]
    fn rejects_non_binary_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("not-a-bin"), b"plain text").unwrap();
        let err = verify_builds(dir.path(), false).unwrap_err();
        assert!(err.contains("unrecognized binary magic"));
    }
}
