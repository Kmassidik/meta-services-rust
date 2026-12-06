//! Shared MetaService primitives (Phase 1 target).

/// Contract version reported on `X-MetaService-Contract` headers.
pub const CONTRACT_VERSION: &str = "1.3.0";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_version_matches_openapi() {
        assert_eq!(CONTRACT_VERSION, "1.3.0");
    }
}
