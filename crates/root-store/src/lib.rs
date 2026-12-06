//! MetaService Parent SQLite storage layer (Phase 1 target).

/// Latest schema version in `root.sqlite3`.
pub const ROOT_SCHEMA_VERSION: i64 = 36;

/// Latest schema version in `security.sqlite3`.
pub const SECURITY_SCHEMA_VERSION: i64 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_versions_match_production() {
        assert_eq!(ROOT_SCHEMA_VERSION, 36);
        assert_eq!(SECURITY_SCHEMA_VERSION, 2);
    }
}
