//! Per-machine placement and chat settings store (`Installs/MachineSettingsStore.swift`).

use crate::db::{Database, DatabaseError, SqlValue};
use serde::{Deserialize, Serialize};

fn default_profile() -> String {
    "custom".to_owned()
}

fn default_true() -> bool {
    true
}

/// Operator-configured machine settings (`MachineSettings` in `RootCore/Installs/MachineSettings.swift`).
///
/// Accepts both `snake_case` (OpenAPI / Rust) and `camelCase` (legacy Swift `JSONEncoder` rows in `root.sqlite3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSettings {
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(
        default,
        alias = "ramReserveMb",
        skip_serializing_if = "Option::is_none"
    )]
    pub ram_reserve_mb: Option<i64>,
    #[serde(
        default,
        alias = "diskReserveGb",
        skip_serializing_if = "Option::is_none"
    )]
    pub disk_reserve_gb: Option<i64>,
    #[serde(
        default,
        alias = "ramAllowanceMb",
        skip_serializing_if = "Option::is_none"
    )]
    pub ram_allowance_mb: Option<i64>,
    #[serde(
        default,
        alias = "diskAllowanceGb",
        skip_serializing_if = "Option::is_none"
    )]
    pub disk_allowance_gb: Option<i64>,
    #[serde(default = "default_true", alias = "allowGpu")]
    pub allow_gpu: bool,
    #[serde(default, alias = "vmCpu", skip_serializing_if = "Option::is_none")]
    pub vm_cpu: Option<i64>,
    #[serde(default, alias = "vmRamMb", skip_serializing_if = "Option::is_none")]
    pub vm_ram_mb: Option<i64>,
    #[serde(default, alias = "vmDiskGb", skip_serializing_if = "Option::is_none")]
    pub vm_disk_gb: Option<i64>,
    #[serde(default, alias = "vmImage", skip_serializing_if = "Option::is_none")]
    pub vm_image: Option<String>,
    #[serde(
        default,
        alias = "vmMaxRunning",
        skip_serializing_if = "Option::is_none"
    )]
    pub vm_max_running: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdomain: Option<String>,
    #[serde(default, alias = "publicChat")]
    pub public_chat: bool,
    #[serde(default, alias = "aiModel", skip_serializing_if = "Option::is_none")]
    pub ai_model: Option<String>,
    #[serde(default, alias = "sshJump", skip_serializing_if = "Option::is_none")]
    pub ssh_jump: Option<String>,
}

impl Default for MachineSettings {
    fn default() -> Self {
        Self {
            profile: default_profile(),
            labels: Vec::new(),
            notes: String::new(),
            ram_reserve_mb: None,
            disk_reserve_gb: None,
            ram_allowance_mb: None,
            disk_allowance_gb: None,
            allow_gpu: true,
            vm_cpu: None,
            vm_ram_mb: None,
            vm_disk_gb: None,
            vm_image: None,
            vm_max_running: None,
            subdomain: None,
            public_chat: false,
            ai_model: None,
            ssh_jump: None,
        }
    }
}

impl MachineSettings {
    /// Returns `true` when `running` reaches or exceeds `vm_max_running`.
    pub fn is_full(&self, running: i64) -> bool {
        self.vm_max_running
            .map(|limit| running >= limit)
            .unwrap_or(false)
    }
}

/// JSON-backed per-machine settings store (`machine_settings` table).
#[derive(Debug, Clone)]
pub struct MachineSettingsStore {
    database: Database,
}

impl MachineSettingsStore {
    /// Creates a `MachineSettingsStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Saves or replaces `settings` for `machine`.
    pub fn save(&self, settings: &MachineSettings, machine: &str) -> Result<(), DatabaseError> {
        let json = serde_json::to_string(settings)?;
        self.database.execute(
            "INSERT OR REPLACE INTO machine_settings (machine, settings_json) VALUES (?, ?)",
            &[SqlValue::text(machine), SqlValue::Text(json)],
        )?;
        Ok(())
    }

    /// Reads the stored `MachineSettings` for `machine`, if present and valid JSON.
    pub fn get(&self, machine: &str) -> Result<Option<MachineSettings>, DatabaseError> {
        let rows = self.database.query(
            "SELECT settings_json FROM machine_settings WHERE machine = ?",
            &[SqlValue::text(machine)],
        )?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(serde_json::from_str::<MachineSettings>(row.string("settings_json")).ok())
    }

    /// Deletes stored settings for `machine`.
    pub fn remove(&self, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM machine_settings WHERE machine = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;

    #[test]
    fn settings_kept_replaced_removed_and_legacy_camel_case_decoded() {
        let db = Database::open_in_memory().expect("open db");
        Migrations::migrate(&db).expect("migrate");
        let store = MachineSettingsStore::new(&db);

        assert_eq!(store.get("mini").expect("empty"), None);

        let settings = MachineSettings {
            profile: "apple-silicon-mac".to_owned(),
            labels: vec!["office".to_owned()],
            notes: "it's \"quoted\"".to_owned(),
            ram_reserve_mb: Some(4096),
            vm_max_running: Some(3),
            subdomain: Some("mini".to_owned()),
            public_chat: true,
            ai_model: Some("m/x".to_owned()),
            ..MachineSettings::default()
        };
        store.save(&settings, "mini").expect("save");
        assert_eq!(store.get("mini").expect("get"), Some(settings));

        let custom = MachineSettings::default();
        store.save(&custom, "mini").expect("replace");
        assert_eq!(
            store.get("mini").expect("get replaced").map(|s| s.profile),
            Some("custom".to_owned())
        );

        // Verify legacy Swift camelCase settings_json reads back cleanly.
        db.execute(
            "INSERT OR REPLACE INTO machine_settings (machine, settings_json) VALUES (?, ?)",
            &[
                SqlValue::text("legacy"),
                SqlValue::text(
                    r#"{"profile":"gpu-box","labels":[],"notes":"","ramReserveMb":8192,"allowGpu":false,"publicChat":true}"#,
                ),
            ],
        )
        .expect("insert legacy");
        let legacy = store.get("legacy").expect("read legacy").expect("present");
        assert_eq!(legacy.ram_reserve_mb, Some(8192));
        assert!(!legacy.allow_gpu);
        assert!(legacy.public_chat);

        store.remove("mini").expect("remove");
        assert_eq!(store.get("mini").expect("gone"), None);
    }
}
