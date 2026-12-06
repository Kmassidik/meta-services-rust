//! Exact `Origin` header validation (`scheme://host[:port]`).

use url::Url;

/// Exact origin extraction and comparison for CSRF protection on state-changing requests.
pub struct Origin;

impl Origin {
    /// Returns the lowercased `scheme://host[:port]` of a URL string, or `None` if invalid.
    pub fn of(url: &str) -> Option<String> {
        let (scheme, host, port) = parse_url_origin_parts(url)?;
        let port_suffix = port.map(|p| format!(":{p}")).unwrap_or_default();
        Some(format!("{scheme}://{host}{port_suffix}"))
    }

    /// True only when `header` is present and equals `expected`'s origin byte-for-byte (case-insensitively).
    pub fn matches(header: Option<&str>, expected: &str) -> bool {
        let Some(header) = header else {
            return false;
        };
        let Some(given) = Self::of(header) else {
            return false;
        };
        let Some(wanted) = Self::of(expected) else {
            return false;
        };
        given == wanted && header.to_ascii_lowercase() == given && header.len() == given.len()
    }
}

/// Parses `(scheme_lower, host_lower, explicit_port)` preserving explicit ports (even default ones like `:443`).
pub(crate) fn parse_url_origin_parts(raw: &str) -> Option<(String, String, Option<u16>)> {
    if raw.is_empty() || raw.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let scheme = parsed.scheme().to_ascii_lowercase();
    let explicit_port = extract_explicit_port(raw);
    Some((scheme, host, explicit_port.or_else(|| parsed.port())))
}

fn extract_explicit_port(raw: &str) -> Option<u16> {
    let (_, after_scheme) = raw.split_once("://")?;
    let authority_end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if host_port.starts_with('[') {
        let (_, tail) = host_port.split_once("]:")?;
        return tail.parse::<u16>().ok();
    }
    let (_, port_str) = host_port.rsplit_once(':')?;
    port_str.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_exact() {
        let expected = "http://localhost:9100";
        assert!(Origin::matches(Some("http://localhost:9100"), expected));
        assert!(Origin::matches(Some("HTTP://LocalHost:9100"), expected));
        let bad = [
            None,
            Some(""),
            Some("null"),
            Some("http://localhost:9101"),
            Some("http://localhost:9100.evil.com"),
            Some("http://localhost"),
            Some("https://localhost:9100"),
            Some("http://evil.com"),
            Some("http://localhost:9100/path"),
            Some("http://localhost:9100/"),
        ];
        for candidate in bad {
            assert!(!Origin::matches(candidate, expected), "{candidate:?}");
        }
    }

    #[test]
    fn origin_of_extracts_scheme_host_and_port() {
        assert_eq!(
            Origin::of("https://Panel.Example.com/api/v1"),
            Some("https://panel.example.com".to_string())
        );
        assert_eq!(
            Origin::of("http://127.0.0.1:9100/x"),
            Some("http://127.0.0.1:9100".to_string())
        );
        assert_eq!(Origin::of("not a url"), None);
    }
}
