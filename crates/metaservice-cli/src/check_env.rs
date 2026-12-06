//! `metaservice-cli check-env`: validates `.env` permissions, required tokens, ports,
//! and Cloudflare remote-access variable consistency without ever printing secret values.
use std::collections::HashMap;
use std::path::Path;

pub const DEFAULT_ENV_FILE: &str = ".env";
pub const MIN_SETUP_TOKEN_LEN: usize = 16;
pub const FORBIDDEN_TUNNEL_VAR: &str = "CLOUDFLARE_TUNNEL_ID";
pub const CLOUDFLARE_VARS: &[&str] = &[
    "CLOUDFLARE_API_TOKEN",
    "CLOUDFLARE_ACCOUNT_ID",
    "CLOUDFLARE_ZONE_ID",
    "REMOTE_HOSTNAME",
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub errors: Vec<String>,
    pub checked_keys: usize,
}

impl CheckReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Parse `.env` text into key-value pairs. Ignores blank lines and `#` comments.
pub fn parse_env_text(text: &str) -> Result<HashMap<String, String>, String> {
    let mut map = HashMap::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some((key, raw_val)) = line.split_once('=') else {
            return Err(format!("line {}: expected KEY=VALUE", idx + 1));
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("line {}: invalid variable name", idx + 1));
        }
        map.insert(key.to_string(), unquote(raw_val.trim()));
    }
    Ok(map)
}

fn unquote(val: &str) -> String {
    if val.len() >= 2 && ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\''))) {
        return val[1..val.len() - 1].to_string();
    }
    val.to_string()
}

/// Validate `.env` file on disk (mode 0600 + all value rules). Never leaks secret values.
pub fn check_env_file(path: &Path) -> CheckReport {
    let mut report = CheckReport::default();
    if let Err(err) = check_file_mode(path) {
        report.errors.push(err);
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(format!("cannot read {}: {e}", path.display()));
            return report;
        }
    };
    let vars = match parse_env_text(&text) {
        Ok(v) => v,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    };
    report.checked_keys = vars.len();
    validate_vars(&vars, &mut report.errors);
    report
}

#[cfg(unix)]
fn check_file_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let mode = meta.permissions().mode() & 0o777;
    if mode != 0o600 {
        return Err(format!("{} has mode {:04o}; expected 0600", path.display(), mode));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_file_mode(_path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn validate_vars(vars: &HashMap<String, String>, errors: &mut Vec<String>) {
    check_setup_token(vars, errors);
    check_forbidden_vars(vars, errors);
    check_ports(vars, errors);
    check_cloudflare_group(vars, errors);
}

fn check_setup_token(vars: &HashMap<String, String>, errors: &mut Vec<String>) {
    match vars.get("ROOT_SETUP_TOKEN") {
        None => errors.push("ROOT_SETUP_TOKEN is missing".into()),
        Some(v) if v.len() < MIN_SETUP_TOKEN_LEN => {
            errors.push(format!("ROOT_SETUP_TOKEN must be at least {MIN_SETUP_TOKEN_LEN} characters"));
        }
        Some(_) => {}
    }
}

fn check_forbidden_vars(vars: &HashMap<String, String>, errors: &mut Vec<String>) {
    if vars.contains_key(FORBIDDEN_TUNNEL_VAR) {
        errors.push(format!(
            "{FORBIDDEN_TUNNEL_VAR} is forbidden (never share or touch Ruvio's tunnel)"
        ));
    }
}

fn check_ports(vars: &HashMap<String, String>, errors: &mut Vec<String>) {
    for (key, val) in vars {
        if !key.ends_with("_PORT") || val.is_empty() {
            continue;
        }
        let valid = val.parse::<u16>().map(|p| p >= 1).unwrap_or(false);
        if !valid {
            errors.push(format!("{key} must be a valid port in 1..=65535"));
        }
    }
}

fn check_cloudflare_group(vars: &HashMap<String, String>, errors: &mut Vec<String>) {
    let present: Vec<&str> = CLOUDFLARE_VARS
        .iter()
        .copied()
        .filter(|k| vars.get(*k).map(|v| !v.is_empty()).unwrap_or(false))
        .collect();
    if present.is_empty() || present.len() == CLOUDFLARE_VARS.len() {
        return;
    }
    let missing: Vec<&str> = CLOUDFLARE_VARS
        .iter()
        .copied()
        .filter(|k| !present.contains(k))
        .collect();
    errors.push(format!(
        "Cloudflare remote vars must be all-or-nothing; missing: {}",
        missing.join(", ")
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_env(dir: &Path, content: &str, mode: u32) -> std::path::PathBuf {
        let path = dir.join(".env");
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn accepts_valid_env_with_0600_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_env(dir.path(), "ROOT_SETUP_TOKEN=super-secret-token-1234\nROOT_PORT=9102\n", 0o600);
        let report = check_env_file(&path);
        assert!(report.is_ok(), "{:?}", report.errors);
        assert_eq!(report.checked_keys, 2);
    }

    #[test]
    fn rejects_non_0600_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_env(dir.path(), "ROOT_SETUP_TOKEN=super-secret-token-1234\n", 0o644);
        let report = check_env_file(&path);
        assert!(!report.is_ok());
        assert!(report.errors.iter().any(|e| e.contains("0600")));
    }

    #[test]
    fn rejects_short_setup_token_without_leaking_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_env(dir.path(), "ROOT_SETUP_TOKEN=short_secret_9\n", 0o600);
        let report = check_env_file(&path);
        assert!(!report.is_ok());
        let joined = report.errors.join("\n");
        assert!(joined.contains("ROOT_SETUP_TOKEN"));
        assert!(!joined.contains("short_secret_9"), "must not leak secret value");
    }

    #[test]
    fn rejects_invalid_ports() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_env(dir.path(), "ROOT_SETUP_TOKEN=super-secret-token-1234\nROOT_PORT=0\nHELPER_PORT=70000\n", 0o600);
        let report = check_env_file(&path);
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors.iter().any(|e| e.contains("ROOT_PORT")));
        assert!(report.errors.iter().any(|e| e.contains("HELPER_PORT")));
    }

    #[test]
    fn rejects_cloudflare_tunnel_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_env(dir.path(), "ROOT_SETUP_TOKEN=super-secret-token-1234\nCLOUDFLARE_TUNNEL_ID=ruvio-tunnel-123\n", 0o600);
        let report = check_env_file(&path);
        assert!(!report.is_ok());
        let joined = report.errors.join("\n");
        assert!(joined.contains("CLOUDFLARE_TUNNEL_ID"));
        assert!(!joined.contains("ruvio-tunnel-123"));
    }

    #[test]
    fn enforces_all_or_nothing_cloudflare_vars() {
        let dir = tempfile::tempdir().unwrap();
        let partial = write_env(dir.path(), "ROOT_SETUP_TOKEN=super-secret-token-1234\nCLOUDFLARE_API_TOKEN=tok-secret-xyz\n", 0o600);
        let report = check_env_file(&partial);
        assert!(!report.is_ok());
        let joined = report.errors.join("\n");
        assert!(joined.contains("CLOUDFLARE_ACCOUNT_ID"));
        assert!(!joined.contains("tok-secret-xyz"));

        let complete = write_env(
            dir.path(),
            "ROOT_SETUP_TOKEN=super-secret-token-1234\nCLOUDFLARE_API_TOKEN=tok\nCLOUDFLARE_ACCOUNT_ID=acc\nCLOUDFLARE_ZONE_ID=zone\nREMOTE_HOSTNAME=meta.example.com\n",
            0o600,
        );
        let report2 = check_env_file(&complete);
        assert!(report2.is_ok(), "{:?}", report2.errors);
    }
}
