//! Path traversal guard and MIME content-type lookup for serving the static panel SPA (`StaticPath.swift`).

use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

fn static_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9._/-]{1,200}\z").expect("static path regex"))
}

/// Validates URL paths before mapping them onto the static SPA directory.
pub struct StaticPath;

impl StaticPath {
    pub const INDEX_FILE: &'static str = "index.html";

    pub fn clean(request_path: &str) -> Option<String> {
        if !request_path.starts_with('/') || !static_path_regex().is_match(request_path) {
            return None;
        }
        let relative = &request_path[1..];
        if relative.is_empty() {
            return Some(Self::INDEX_FILE.to_string());
        }
        let has_bad_segment = relative
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.'));
        if has_bad_segment {
            return None;
        }
        Some(relative.to_string())
    }

    pub fn is_hashed_asset(file: &str) -> bool {
        file.starts_with("assets/") || file.starts_with("fonts/")
    }

    pub fn content_type(file: &str) -> Option<&'static str> {
        let ext = Path::new(file).extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "html" => Some("text/html; charset=utf-8"),
            "js" | "mjs" => Some("text/javascript; charset=utf-8"),
            "css" => Some("text/css; charset=utf-8"),
            "svg" => Some("image/svg+xml"),
            "png" => Some("image/png"),
            "webp" => Some("image/webp"),
            "ico" => Some("image/x-icon"),
            "json" | "webmanifest" => Some("application/json"),
            "woff2" => Some("font/woff2"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_index_and_traversal_or_odd_paths_are_refused() {
        assert_eq!(StaticPath::clean("/").as_deref(), Some("index.html"));
        assert_eq!(
            StaticPath::clean("/assets/index-abc123.js").as_deref(),
            Some("assets/index-abc123.js")
        );
        assert_eq!(StaticPath::clean("/favicon.svg").as_deref(), Some("favicon.svg"));

        let long_path = format!("/{}", "a".repeat(300));
        for bad in [
            "",
            "index.html",
            "/../etc/passwd",
            "/assets/../../x",
            "/.env",
            "/assets/.hidden",
            "//etc/passwd",
            "/a//b",
            "/a/",
            "/a b",
            "/%2e%2e/x",
            "/a\\b",
            "/a\0b",
            long_path.as_str(),
            "/assets/x?y=1",
            "/assets/x#y",
            "/é",
        ] {
            assert_eq!(StaticPath::clean(bad), None, "{bad}");
        }
    }

    #[test]
    fn content_types_and_hashed_assets() {
        assert_eq!(StaticPath::content_type("a.js"), Some("text/javascript; charset=utf-8"));
        assert_eq!(StaticPath::content_type("a.CSS"), Some("text/css; charset=utf-8"));
        assert_eq!(StaticPath::content_type("assets/owl-hero-abc.webp"), Some("image/webp"));
        assert_eq!(StaticPath::content_type("a.exe"), None);
        assert_eq!(StaticPath::content_type("noextension"), None);
        assert!(StaticPath::is_hashed_asset("assets/a.js"));
        assert!(StaticPath::is_hashed_asset("fonts/inter.woff2"));
        assert!(!StaticPath::is_hashed_asset("index.html"));
    }
}
