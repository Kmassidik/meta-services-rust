//! Post-boot VM application catalog (`AppCatalog.swift`).

/// Catalog of assistant apps installed inside a plain VM after it boots.
pub struct AppCatalog;

impl AppCatalog {
    pub const NAMES: [&'static str; 2] = ["openclaw", "hermes"];
    pub const OLD_HELPER_REASON: &'static str = "Update the helper on this machine first";
    pub const OLD_HELPER_FAILURE: &'static str =
        "This machine's helper is too old for apps. Press Update helper in its Environment tab.";
    pub const CALL_SECONDS: u64 = 25 * 60;

    pub fn is_app(id: &str) -> bool {
        Self::NAMES.contains(&id)
    }
}
