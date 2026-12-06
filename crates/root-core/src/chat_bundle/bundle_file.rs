//! Chat bundle archive filename validation and numeric semver comparison (`BundleFile.swift`).

use regex::Regex;
use std::sync::OnceLock;

fn bundle_file_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\Ametaservice-chat-(\d{1,4}\.\d{1,4}\.\d{1,4})-(noarch|(?:macos|linux)-(?:arm64|aarch64|x86_64))\.tar\.gz\z",
        )
        .expect("bundle file regex")
    })
}

/// Parsed chat bundle archive name: `metaservice-chat-<version>-<platform>.tar.gz`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    pub version: String,
    pub platform: String,
}

impl BundleFile {
    pub fn parse(file_name: &str) -> Option<Self> {
        let caps = bundle_file_regex().captures(file_name)?;
        Some(Self {
            version: caps.get(1)?.as_str().to_string(),
            platform: caps.get(2)?.as_str().to_string(),
        })
    }

    pub fn file_name(version: &str, platform: &str) -> String {
        format!("metaservice-chat-{version}-{platform}.tar.gz")
    }

    pub fn is_older(first: &str, second: &str) -> bool {
        let a: Vec<u32> = first.split('.').filter_map(|p| p.parse().ok()).collect();
        let b: Vec<u32> = second.split('.').filter_map(|p| p.parse().ok()).collect();
        a < b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_and_bad_bundle_names() {
        assert_eq!(
            BundleFile::parse("metaservice-chat-0.1.0-noarch.tar.gz"),
            Some(BundleFile {
                version: "0.1.0".into(),
                platform: "noarch".into()
            })
        );
        assert_eq!(
            BundleFile::parse("metaservice-chat-12.3.45-linux-aarch64.tar.gz")
                .unwrap()
                .platform,
            "linux-aarch64"
        );
        assert_eq!(
            BundleFile::parse("metaservice-chat-1.0.0-macos-arm64.tar.gz")
                .unwrap()
                .version,
            "1.0.0"
        );
        assert_eq!(
            BundleFile::file_name("1.2.3", "noarch"),
            "metaservice-chat-1.2.3-noarch.tar.gz"
        );

        for bad in [
            "",
            "metaservice-chat-1.0-noarch.tar.gz",
            "metaservice-chat-1.0.0-noarch.tgz",
            "metaservice-chat-1.0.0-windows-x86_64.tar.gz",
            "../metaservice-chat-1.0.0-noarch.tar.gz",
            "metaservice-chat-1.0.0-noarch.tar.gz/x",
            "x-metaservice-chat-1.0.0-noarch.tar.gz",
            "metaservice-chat-1.0.0-noarch.tar.gz ",
            "metaservice-chat-1.0.0-noarch.tar.gz\n",
            "metaservice-chat-v1.0.0-noarch.tar.gz",
            "metaservice-chat-1.0.0;reboot-noarch.tar.gz",
            "metaservice-chat-99999.0.0-noarch.tar.gz",
        ] {
            assert_eq!(BundleFile::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn version_order_is_numeric_not_lexical() {
        assert!(BundleFile::is_older("1.2.0", "1.10.0"));
        assert!(BundleFile::is_older("0.9.9", "1.0.0"));
        assert!(!BundleFile::is_older("1.0.0", "1.0.0"));
        assert!(!BundleFile::is_older("2.0.0", "1.99.99"));
    }
}
