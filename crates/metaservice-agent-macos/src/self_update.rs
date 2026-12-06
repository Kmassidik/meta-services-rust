//! macOS self-update validation and `launchctl bootout` -> `bootstrap` swap script.
//!
//! NEVER uses `launchctl kickstart -k` (macOS 27 Launch Constraint Violation).

use std::fs::File;
use std::io::Read;
use std::path::Path;
use sha2::{Digest, Sha256};

/// Mach-O 64-bit little-endian magic bytes (`0xCF 0xFA 0xED 0xFE`, i.e., `0xcffaedfe` BE).
pub const MACHO_64_MAGIC_BE: u32 = 0xCFFA_EDFE;
pub const LAUNCH_AGENT_LABEL: &str = "io.metaservice.agent";

/// Validates that `binary_path` starts with Mach-O 64-bit magic (`0xcffaedfe`)
/// and matches `expected_sha256_prefix` (case-insensitive hex prefix, >= 8 chars).
pub fn validate_macos_update_binary(
    binary_path: &Path,
    expected_sha256_prefix: &str,
) -> Result<String, String> {
    let prefix = expected_sha256_prefix.trim().to_ascii_lowercase();
    if prefix.len() < 8 {
        return Err("expected_sha256 prefix must be at least 8 hex chars".to_string());
    }

    let mut file = File::open(binary_path)
        .map_err(|e| format!("open update binary {}: {e}", binary_path.display()))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|e| format!("read magic bytes: {e}"))?;

    if u32::from_be_bytes(magic) != MACHO_64_MAGIC_BE {
        return Err(format!(
            "invalid Mach-O 64-bit magic: 0x{:08x} (expected 0x{:08x})",
            u32::from_be_bytes(magic),
            MACHO_64_MAGIC_BE
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(magic);
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("hash read: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hex::encode(hasher.finalize());
    if !digest.starts_with(&prefix) {
        return Err(format!(
            "sha256 mismatch: got {digest}, expected prefix {prefix}"
        ));
    }
    Ok(digest)
}

/// Renders the macOS swap script using `launchctl bootout` -> wait -> `launchctl bootstrap`.
/// Never uses `kickstart -k`.
pub fn render_swap_script(
    uid: u32,
    plist_path: &Path,
    current_bin: &Path,
    staged_bin: &Path,
) -> String {
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         PLIST=\"{plist}\"\n\
         CUR=\"{cur}\"\n\
         NEW=\"{new}\"\n\
         /bin/launchctl bootout gui/{uid} \"$PLIST\" || true\n\
         sleep 2\n\
         /bin/mv \"$NEW\" \"$CUR\"\n\
         /bin/chmod 0755 \"$CUR\"\n\
         /bin/launchctl bootstrap gui/{uid} \"$PLIST\"\n",
        uid = uid,
        plist = plist_path.display(),
        cur = current_bin.display(),
        new = staged_bin.display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;
    use std::io::Write;

    #[test]
    fn validates_macho64_magic_and_sha256_prefix() {
        let mut f = NamedTempFile::new().expect("temp bin");
        let mut data = MACHO_64_MAGIC_BE.to_be_bytes().to_vec();
        data.extend_from_slice(b"fake-macho-payload");
        f.write_all(&data).unwrap();

        let expected = hex::encode(Sha256::digest(&data));
        let got = validate_macos_update_binary(f.path(), &expected[..12]).expect("valid");
        assert_eq!(got, expected);

        assert!(validate_macos_update_binary(f.path(), "deadbeef0000").is_err());
    }

    #[test]
    fn rejects_non_macho_binary() {
        let mut f = NamedTempFile::new().expect("temp bin");
        f.write_all(b"\x7fELFnot-a-macho").unwrap();
        assert!(validate_macos_update_binary(f.path(), "00000000").is_err());
    }

    #[test]
    fn swap_script_uses_bootout_and_bootstrap_never_kickstart() {
        let script = render_swap_script(
            501,
            Path::new("/Users/mac/Library/LaunchAgents/io.metaservice.agent.plist"),
            Path::new("/usr/local/bin/metaservice-agent-macos"),
            Path::new("/tmp/metaservice-agent-macos.new"),
        );
        assert!(script.contains("launchctl bootout gui/501"));
        assert!(script.contains("launchctl bootstrap gui/501"));
        assert!(!script.contains("kickstart"));
    }
}
