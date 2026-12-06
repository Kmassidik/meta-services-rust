//! SSH keypair store (`RemoteKeyStore`) and remote-installed machine store (`RemoteMachineStore`)
//! (`Remote/RemoteKeyStore.swift` + `Remote/RemoteMachineStore.swift`).

use crate::db::{Database, DatabaseError, Row, SqlValue};
use serde::{Deserialize, Serialize};

/// Sealed SSH keypair owned by the Parent (`RemoteKey` in `RemoteKeyStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteKey {
    pub name: String,
    pub public_key: String,
    pub private_sealed: String,
}

/// Store for Parent-generated SSH keys (`remote_keys` table).
#[derive(Debug, Clone)]
pub struct RemoteKeyStore {
    database: Database,
}

impl RemoteKeyStore {
    /// Creates a `RemoteKeyStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Reads a key by `name`, if present.
    pub fn get(&self, name: &str) -> Result<Option<RemoteKey>, DatabaseError> {
        let rows = self.database.query(
            "SELECT name, public_key, private_sealed FROM remote_keys WHERE name = ?",
            &[SqlValue::text(name)],
        )?;
        Ok(rows.first().map(|row| RemoteKey {
            name: row.string_owned("name"),
            public_key: row.string_owned("public_key"),
            private_sealed: row.string_owned("private_sealed"),
        }))
    }

    /// Stores `key` only when `name` has no existing row (`INSERT OR IGNORE`), so concurrent callers
    /// never overwrite a key already trusted by a target machine.
    pub fn add_if_missing(&self, key: &RemoteKey, now: i64) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT OR IGNORE INTO remote_keys (name, public_key, private_sealed, created_at) VALUES (?, ?, ?, ?)",
            &[
                SqlValue::text(&key.name),
                SqlValue::text(&key.public_key),
                SqlValue::text(&key.private_sealed),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Deletes a key by `name`.
    pub fn remove(&self, name: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM remote_keys WHERE name = ?",
            &[SqlValue::text(name)],
        )?;
        Ok(())
    }
}

/// Re-check SSH connection target extracted from a stored [`RemoteMachine`] (`StoredMachine` in `RemoteLoginTarget.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredMachine {
    pub host: String,
    pub port: i64,
    pub user: String,
    pub fingerprint: String,
}

/// Installation record for a machine added over SSH (`RemoteMachine` in `RemoteMachineStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMachine {
    pub machine: String,
    pub host: String,
    pub ssh_port: i64,
    pub ssh_user: String,
    pub fingerprint: String,
    pub level: String,
    pub box_dir: String,
    pub ssh_directory: String,
    pub agent_port: i64,
    pub engine: String,
    pub key_name: Option<String>,
    pub key_file: Option<String>,
    pub key_marker: Option<String>,
    pub key_file_created: bool,
    pub ssh_dir_created: bool,
}

/// Store for SSH-installed machines (`remote_machines` table).
#[derive(Debug, Clone)]
pub struct RemoteMachineStore {
    database: Database,
}

impl RemoteMachineStore {
    /// Creates a `RemoteMachineStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Inserts or replaces a [`RemoteMachine`] record.
    pub fn save(&self, record: &RemoteMachine, now: i64) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT OR REPLACE INTO remote_machines \
             (machine, host, ssh_port, ssh_user, fingerprint, level, box, ssh_dir, agent_port, engine, \
              key_name, key_file, key_marker, key_file_created, ssh_dir_created, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::text(&record.machine),
                SqlValue::text(&record.host),
                SqlValue::Int(record.ssh_port),
                SqlValue::text(&record.ssh_user),
                SqlValue::text(&record.fingerprint),
                SqlValue::text(&record.level),
                SqlValue::text(&record.box_dir),
                SqlValue::text(&record.ssh_directory),
                SqlValue::Int(record.agent_port),
                SqlValue::text(&record.engine),
                SqlValue::opt_text(record.key_name.as_deref()),
                SqlValue::opt_text(record.key_file.as_deref()),
                SqlValue::opt_text(record.key_marker.as_deref()),
                SqlValue::Int(i64::from(record.key_file_created)),
                SqlValue::Int(i64::from(record.ssh_dir_created)),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Reads one [`RemoteMachine`] by `machine` id.
    pub fn get(&self, machine: &str) -> Result<Option<RemoteMachine>, DatabaseError> {
        let rows = self.database.query(
            "SELECT * FROM remote_machines WHERE machine = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(rows.first().map(remote_machine_from_row))
    }

    /// Lists all [`RemoteMachine`] rows ordered by `machine`.
    pub fn all(&self) -> Result<Vec<RemoteMachine>, DatabaseError> {
        let rows = self
            .database
            .query("SELECT * FROM remote_machines ORDER BY machine", &[])?;
        Ok(rows.iter().map(remote_machine_from_row).collect())
    }

    /// Projects the SSH login target (`host`, `port`, `user`, `fingerprint`) for re-checking `machine`.
    pub fn stored(&self, machine: &str) -> Result<Option<StoredMachine>, DatabaseError> {
        Ok(self.get(machine)?.map(|rec| StoredMachine {
            host: rec.host,
            port: rec.ssh_port,
            user: rec.ssh_user,
            fingerprint: rec.fingerprint,
        }))
    }

    /// Removes the record for `machine`.
    pub fn remove(&self, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM remote_machines WHERE machine = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(())
    }
}

fn remote_machine_from_row(row: &Row) -> RemoteMachine {
    RemoteMachine {
        machine: row.string_owned("machine"),
        host: row.string_owned("host"),
        ssh_port: row.int("ssh_port"),
        ssh_user: row.string_owned("ssh_user"),
        fingerprint: row.string_owned("fingerprint"),
        level: row.string_owned("level"),
        box_dir: row.string_owned("box"),
        ssh_directory: row.string_owned("ssh_dir"),
        agent_port: row.int("agent_port"),
        engine: row.string_owned("engine"),
        key_name: row.optional_string("key_name"),
        key_file: row.optional_string("key_file"),
        key_marker: row.optional_string("key_marker"),
        key_file_created: row.int("key_file_created") == 1,
        ssh_dir_created: row.int("ssh_dir_created") == 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;

    const NOW: i64 = 1_800_000_000;

    fn setup() -> Database {
        let db = Database::open_in_memory().expect("open db");
        Migrations::migrate(&db).expect("migrate");
        db
    }

    fn sample_machine() -> RemoteMachine {
        RemoteMachine {
            machine: "office-mini".to_owned(),
            host: "192.168.100.50".to_owned(),
            ssh_port: 22,
            ssh_user: "kurnia".to_owned(),
            fingerprint: "SHA256:abc".to_owned(),
            level: "folder".to_owned(),
            box_dir: "/Users/kurnia/metaservice-box".to_owned(),
            ssh_directory: "/Users/kurnia/.ssh".to_owned(),
            agent_port: 9101,
            engine: "apple".to_owned(),
            key_name: Some("machine:office-mini".to_owned()),
            key_file: Some("/Users/kurnia/.ssh/authorized_keys".to_owned()),
            key_marker: Some("metaservice-office-mini".to_owned()),
            key_file_created: false,
            ssh_dir_created: true,
        }
    }

    #[test]
    fn remote_keys_kept_never_replaced_and_removed() {
        let db = setup();
        let keys = RemoteKeyStore::new(&db);
        assert_eq!(keys.get("parent").expect("missing"), None);

        let first = RemoteKey {
            name: "parent".to_owned(),
            public_key: "ssh-ed25519 AAAA parent".to_owned(),
            private_sealed: "sealed-1".to_owned(),
        };
        keys.add_if_missing(&first, NOW).expect("add first");
        assert_eq!(keys.get("parent").expect("get"), Some(first.clone()));

        let second = RemoteKey {
            name: "parent".to_owned(),
            public_key: "second".to_owned(),
            private_sealed: "sealed-2".to_owned(),
        };
        keys.add_if_missing(&second, NOW).expect("ignore duplicate");
        assert_eq!(keys.get("parent").expect("still first"), Some(first));

        keys.remove("parent").expect("remove");
        assert_eq!(keys.get("parent").expect("after remove"), None);
        keys.remove("parent").expect("idempotent remove");
    }

    #[test]
    fn remote_machines_with_and_without_key_and_stored_projection() {
        let db = setup();
        let store = RemoteMachineStore::new(&db);
        let mini = sample_machine();
        store.save(&mini, NOW).expect("save mini");
        assert_eq!(store.get("office-mini").expect("get"), Some(mini.clone()));
        assert_eq!(store.all().expect("all"), vec![mini]);
        assert_eq!(
            store.stored("office-mini").expect("stored"),
            Some(StoredMachine {
                host: "192.168.100.50".to_owned(),
                port: 22,
                user: "kurnia".to_owned(),
                fingerprint: "SHA256:abc".to_owned(),
            })
        );

        let plain = RemoteMachine {
            machine: "plain".to_owned(),
            host: "10.0.0.5".to_owned(),
            ssh_port: 2222,
            ssh_user: "u".to_owned(),
            fingerprint: "SHA256:x".to_owned(),
            level: "folder".to_owned(),
            box_dir: "/b".to_owned(),
            ssh_directory: "/s".to_owned(),
            agent_port: 9111,
            engine: "incus".to_owned(),
            key_name: None,
            key_file: None,
            key_marker: None,
            key_file_created: false,
            ssh_dir_created: false,
        };
        store.save(&plain, NOW).expect("save plain");
        assert_eq!(store.get("plain").expect("get plain"), Some(plain));

        assert_eq!(store.get("nobody").expect("unknown"), None);
        assert_eq!(store.stored("nobody").expect("unknown stored"), None);

        store.remove("office-mini").expect("remove");
        store.remove("office-mini").expect("remove again");
        assert_eq!(store.get("office-mini").expect("removed"), None);
    }
}
