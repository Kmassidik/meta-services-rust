//! Pure MetaService Parent domain rules (Phase 2 & 3 target).

pub use ms_core::CONTRACT_VERSION;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reexports_contract_version() {
        assert_eq!(CONTRACT_VERSION, "1.3.0");
    }
}
