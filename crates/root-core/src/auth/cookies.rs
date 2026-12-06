//! Strict HTTP Cookie header reader and `Set-Cookie` builder.

/// Cookie parsing and formatting rules. Duplicate cookie names are rejected.
pub struct Cookies;

impl Cookies {
    /// Returns the cookie value when `name` appears exactly once; `None` if missing or repeated.
    pub fn value(name: &str, header: Option<&str>) -> Option<String> {
        let raw = header?;
        let found: Vec<&str> = raw
            .split(';')
            .filter(|part| !part.is_empty())
            .filter_map(|part| {
                let (key, val) = part.trim().split_once('=')?;
                (key == name).then_some(val)
            })
            .collect();
        if found.len() != 1 {
            return None;
        }
        Some(found[0].to_string())
    }

    pub fn set(name: &str, value: &str, max_age: i64, secure: bool, same_site: &str) -> String {
        let flags = if secure { "; Secure" } else { "" };
        format!("{name}={value}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={max_age}{flags}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_refuse_repeats() {
        assert_eq!(Cookies::value("s", Some("a=1; s=xyz; b=2")), Some("xyz".to_string()));
        assert_eq!(Cookies::value("s", Some("s=one; s=two")), None);
        assert_eq!(Cookies::value("s", None), None);
        assert_eq!(Cookies::value("s", Some("other=1")), None);
    }

    #[test]
    fn cookie_flags() {
        let line = Cookies::set("n", "v", 60, true, "Strict");
        for part in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/", "Max-Age=60"] {
            assert!(line.contains(part), "{part}");
        }
        assert!(!Cookies::set("n", "v", 60, false, "Lax").contains("Secure"));
    }
}
