//! `MachineStore` SQLite operations (`Machines/MachineStore.swift`).

use super::{
    clean_cpu_text, AgentEndpoint, Capabilities, GpuInfo, HardwareReport, HeartbeatRequest,
    MachineError, MachineStates, MachineSummary, WorkloadAppSummary, WorkloadReport,
    WorkloadSummary,
};
use crate::apps::AppStateStore;
use crate::audit::iso_utc;
use crate::bundles::ChatAccessStore;
use crate::db::{Database, DatabaseError, Row, SqlValue};
use crate::enrollments::comparable_machine_name;
use crate::gpu_booking::{GpuBooking, GpuBookingStore, GpuBookingSummary};
use crate::machine_settings::MachineSettingsStore;
use crate::origins::{VmCreatedBy, VmOriginStore};
use crate::ssh_keys::SshKeyStore;
use serde::{Deserialize, Serialize};

const MACHINE_SELECT: &str =
    "SELECT id, name, ip, os, arch, cpu_cores, cpu_model, hardware_json, ram_total_mb, disk_total_gb, \
     free_ram_mb, free_disk_gb, gpu_json, capabilities_json, problems_json, agent_version, engine_json, \
     agent_build, sandbox_json, bundle_version, last_seen FROM machines";

/// Full 25-column `machines` + 15-column `workloads` store (`Machines/MachineStore.swift`).
#[derive(Debug, Clone)]
pub struct MachineStore {
    database: Database,
    origins: Option<VmOriginStore>,
    observing_since: Option<i64>,
}

impl MachineStore {
    /// Creates a `MachineStore` without origin lookup or startup observation window.
    pub fn new(database: impl Into<Database>) -> Self {
        Self::with_options(database, None, None)
    }

    /// Creates a `MachineStore` with optional [`VmOriginStore`] and startup `observing_since` epoch.
    pub fn with_options(
        database: impl Into<Database>,
        origins: Option<VmOriginStore>,
        observing_since: Option<i64>,
    ) -> Self {
        Self {
            database: database.into(),
            origins,
            observing_since,
        }
    }

    /// Enrolls a new machine (`id = name`), mapping unique constraint errors to [`MachineError::Exists`].
    pub fn enroll(
        &self,
        name: &str,
        token_hash: &str,
        command_token_sealed: &str,
        ip: Option<&str>,
        now: i64,
    ) -> Result<(), MachineError> {
        let res = self.database.execute(
            "INSERT INTO machines (id, name, ip, token_hash, command_token_sealed, enrolled_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::text(name),
                SqlValue::text(name),
                SqlValue::opt_text(ip),
                SqlValue::text(token_hash),
                SqlValue::text(command_token_sealed),
                SqlValue::Int(now),
            ],
        );
        match res {
            Ok(_) => Ok(()),
            Err(err) if err.is_constraint() => Err(MachineError::Exists),
            Err(err) => Err(MachineError::Database(err)),
        }
    }

    /// Updates `machines.ip` directly (used for SSH-tunneled helpers).
    pub fn set_ip(&self, id: &str, ip: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "UPDATE machines SET ip = ? WHERE id = ?",
            &[SqlValue::text(ip), SqlValue::text(id)],
        )?;
        Ok(())
    }

    /// Returns the machine `id` matching `token_hash`, if any.
    pub fn authenticate(&self, token_hash: &str) -> Result<Option<String>, DatabaseError> {
        let rows = self.database.query(
            "SELECT id FROM machines WHERE token_hash = ?",
            &[SqlValue::text(token_hash)],
        )?;
        Ok(rows.first().map(|r| r.string_owned("id")))
    }

    /// Reads the helper HTTP [`AgentEndpoint`] for `id`, or `None` if `ip` / `command_token_sealed` is unset.
    pub fn endpoint(&self, id: &str) -> Result<Option<AgentEndpoint>, DatabaseError> {
        let rows = self.database.query(
            "SELECT ip, agent_port, command_token_sealed FROM machines WHERE id = ?",
            &[SqlValue::text(id)],
        )?;
        let Some(row) = rows.first() else { return Ok(None) };
        let Some(ip) = row.optional_string("ip") else { return Ok(None) };
        let Some(sealed_command_token) = row.optional_string("command_token_sealed") else {
            return Ok(None);
        };
        Ok(Some(AgentEndpoint {
            ip,
            port: row.int("agent_port"),
            sealed_command_token,
        }))
    }

    /// Renames `machines.name` (keeping `id`), enforcing Unicode NFC case-insensitive uniqueness.
    pub fn rename(&self, id: &str, to_name: &str) -> Result<(), MachineError> {
        self.database.try_transaction(|_conn| {
            let wanted = comparable_machine_name(to_name);
            let others = self.database.query(
                "SELECT name FROM machines WHERE id != ?",
                &[SqlValue::text(id)],
            )?;
            if others
                .iter()
                .any(|r| comparable_machine_name(r.string("name")) == wanted)
            {
                return Err(MachineError::Exists);
            }
            let changed = match self.database.execute(
                "UPDATE machines SET name = ? WHERE id = ?",
                &[SqlValue::text(to_name), SqlValue::text(id)],
            ) {
                Ok(n) => n,
                Err(err) if err.is_constraint() => return Err(MachineError::Exists),
                Err(err) => return Err(MachineError::Database(err)),
            };
            if changed != 1 {
                return Err(MachineError::NotFound);
            }
            Ok(())
        })
    }

    /// Removes `id` from `machines` (cascading `workloads` and `commands`) and cleans up
    /// `SshKeyStore`, `AppStateStore`, `GpuBookingStore`, and `ChatAccessStore`.
    pub fn remove(&self, id: &str) -> Result<(), MachineError> {
        self.database.try_transaction(|_conn| {
            let removed = self
                .database
                .execute("DELETE FROM machines WHERE id = ?", &[SqlValue::text(id)])?;
            if removed != 1 {
                return Err(MachineError::NotFound);
            }
            SshKeyStore::new(&self.database).forget_machine(id)?;
            AppStateStore::new(&self.database).forget_machine(id)?;
            GpuBookingStore::new(&self.database).release_machine(id)?;
            ChatAccessStore::new(&self.database).remove(id)?;
            Ok(())
        })
    }

    /// Stores helper facts and wholesale-replaces `workloads` for `machine_id` inside one transaction.
    pub fn record_heartbeat(
        &self,
        machine_id: &str,
        request: &HeartbeatRequest,
        ip: Option<&str>,
        now: i64,
    ) -> Result<(), DatabaseError> {
        let facts = &request.facts;
        let cpu_model = facts.cpu_model.as_deref().and_then(clean_cpu_text);
        let hardware = facts.hardware.as_ref().and_then(HardwareReport::sanitized);
        let hardware_json = opt_json(&hardware)?;
        let gpu_json = serde_json::to_string(&facts.gpu)?;
        let caps_json = serde_json::to_string(&facts.capabilities)?;
        let problems_json = serde_json::to_string(&facts.problems)?;
        let engine_json = opt_json(&facts.engine)?;
        let sandbox = if facts.capabilities.sandbox {
            facts.sandbox.as_ref()
        } else {
            None
        };
        let sandbox_json = opt_json(&sandbox)?;

        self.database.transaction(|_conn| {
            self.database.execute(
                "UPDATE machines SET ip = COALESCE(?, ip), os = ?, arch = ?, cpu_cores = ?, cpu_model = ?, \
                 hardware_json = ?, ram_total_mb = ?, disk_total_gb = ?, free_ram_mb = ?, free_disk_gb = ?, \
                 gpu_json = ?, capabilities_json = ?, problems_json = ?, bundle_version = ?, last_seen = ?, \
                 agent_port = COALESCE(?, agent_port), agent_version = ?, engine_json = ?, agent_build = ?, sandbox_json = ? \
                 WHERE id = ?",
                &[
                    SqlValue::opt_text(ip),
                    SqlValue::text(&facts.os),
                    SqlValue::text(&facts.arch),
                    SqlValue::Int(facts.cpu_cores),
                    SqlValue::opt_text(cpu_model),
                    SqlValue::opt_text(hardware_json),
                    SqlValue::Int(facts.ram_total_mb),
                    SqlValue::Int(facts.disk_total_gb),
                    SqlValue::Int(facts.free_ram_mb),
                    SqlValue::Int(facts.free_disk_gb),
                    SqlValue::Text(gpu_json),
                    SqlValue::Text(caps_json),
                    SqlValue::Text(problems_json),
                    SqlValue::opt_text(request.bundle_version.as_deref()),
                    SqlValue::Int(now),
                    SqlValue::opt_int(request.agent_port),
                    SqlValue::opt_text(facts.agent_version.as_deref()),
                    SqlValue::opt_text(engine_json),
                    SqlValue::opt_text(facts.agent_build.as_deref()),
                    SqlValue::opt_text(sandbox_json),
                    SqlValue::text(machine_id),
                ],
            )?;
            self.replace_workloads(machine_id, &request.workloads, now)?;
            Ok(())
        })
    }

    /// Lists all machines ordered by `name`.
    pub fn list(&self, now: i64) -> Result<Vec<MachineSummary>, DatabaseError> {
        let sql = format!("{MACHINE_SELECT} ORDER BY name");
        let rows = self.database.query(&sql, &[])?;
        rows.iter().map(|r| self.build_summary(r, now)).collect()
    }

    /// Reads one [`MachineSummary`] by `id`.
    /// The sealed command token for a machine, when the row carries one.
    pub fn command_token(&self, id: &str) -> Result<Option<String>, DatabaseError> {
        let rows = self.database.query(
            "SELECT command_token_sealed FROM machines WHERE id = ?",
            &[SqlValue::text(id)],
        )?;
        Ok(rows.first().and_then(|row| row.optional_string("command_token_sealed")))
    }

    pub fn get(&self, id: &str, now: i64) -> Result<MachineSummary, MachineError> {
        let sql = format!("{MACHINE_SELECT} WHERE id = ?");
        let rows = self.database.query(&sql, &[SqlValue::text(id)])?;
        let Some(row) = rows.first() else {
            return Err(MachineError::NotFound);
        };
        Ok(self.build_summary(row, now)?)
    }

    fn replace_workloads(
        &self,
        machine_id: &str,
        reports: &[WorkloadReport],
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workloads WHERE machine_id = ?",
            &[SqlValue::text(machine_id)],
        )?;
        for item in reports {
            let reason = if matches!(item.state.as_str(), "stopped" | "failed") {
                item.stopped_reason.as_ref()
            } else {
                None
            };
            let reason_json = opt_json(&reason)?;
            self.database.execute(
                "INSERT INTO workloads (id, machine_id, name, kind, state, cpu, ram_mb, disk_gb, gpu_mode, \
                 address, bundle_version, updated_at, stopped_reason_json, init_mode, gpu_memory_gb) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::text(&item.id),
                    SqlValue::text(machine_id),
                    SqlValue::text(&item.name),
                    SqlValue::text(&item.kind),
                    SqlValue::text(&item.state),
                    SqlValue::Int(item.cpu),
                    SqlValue::Int(item.ram_mb),
                    SqlValue::Int(item.disk_gb),
                    SqlValue::text(&item.gpu_mode),
                    SqlValue::opt_text(item.address.as_deref()),
                    SqlValue::opt_text(item.bundle_version.as_deref()),
                    SqlValue::Int(now),
                    SqlValue::opt_text(reason_json),
                    SqlValue::opt_text(item.init_mode.as_deref()),
                    SqlValue::opt_int(item.gpu_memory_gb),
                ],
            )?;
        }
        Ok(())
    }

    fn build_summary(&self, row: &Row, now: i64) -> Result<MachineSummary, DatabaseError> {
        let id = row.string_owned("id");
        let workloads = self.workload_summaries(&id, now)?;
        let last_seen_secs = row.optional_int("last_seen");
        let wl_states: Vec<&str> = workloads.iter().map(|w| w.state.as_str()).collect();
        let state = MachineStates::derive(last_seen_secs, now, &wl_states);
        let state_pending = self
            .observing_since
            .map(|obs| MachineStates::state_pending(last_seen_secs, now, obs, state))
            .unwrap_or(false);
        let gpu: Vec<GpuInfo> = serde_json::from_str(row.string("gpu_json")).unwrap_or_default();
        let capabilities: Option<Capabilities> =
            serde_json::from_str(row.string("capabilities_json")).ok();
        let gpu_booking = self.gpu_booking_summary(&id, &gpu, capabilities.as_ref())?;
        Ok(MachineSummary {
            name: row.string_owned("name"),
            ip: row.optional_string("ip"),
            os: row.optional_string("os"),
            arch: row.optional_string("arch"),
            cpu_cores: row.optional_int("cpu_cores"),
            cpu_model: row.optional_string("cpu_model"),
            hardware: decode_opt(row, "hardware_json"),
            ram_total_mb: row.optional_int("ram_total_mb"),
            disk_total_gb: row.optional_int("disk_total_gb"),
            free_ram_mb: row.optional_int("free_ram_mb"),
            free_disk_gb: row.optional_int("free_disk_gb"),
            gpu,
            capabilities,
            settings: MachineSettingsStore::new(&self.database).get(&id).ok().flatten(),
            problems: serde_json::from_str(row.string("problems_json")).unwrap_or_default(),
            agent_version: row.optional_string("agent_version"),
            agent_build: row.optional_string("agent_build"),
            engine: decode_opt(row, "engine_json"),
            sandbox: decode_opt(row, "sandbox_json"),
            bundle_version: row.optional_string("bundle_version"),
            state: state.to_owned(),
            state_pending,
            last_seen: last_seen_secs.map(iso_utc),
            workloads,
            gpu_booking,
            id,
        })
    }

    fn gpu_booking_summary(
        &self,
        machine_id: &str,
        gpu: &[GpuInfo],
        capabilities: Option<&Capabilities>,
    ) -> Result<Option<GpuBookingSummary>, DatabaseError> {
        let Some(caps) = capabilities else { return Ok(None) };
        if !caps.gpu_in_container {
            return Ok(None);
        }
        let total = GpuBooking::total_gb_from_first_memory_mb(gpu.first().and_then(|g| g.memory_mb));
        let booked = GpuBookingStore::new(&self.database).booked_gb(machine_id)?;
        Ok(GpuBooking::summary(total, booked))
    }

    fn workload_summaries(
        &self,
        machine_id: &str,
        now: i64,
    ) -> Result<Vec<WorkloadSummary>, DatabaseError> {
        let apps = AppStateStore::new(&self.database).records(machine_id)?;
        let bookings = GpuBookingStore::new(&self.database).bookings(machine_id)?;
        let creators = self
            .origins
            .as_ref()
            .map(|o| o.created_by(machine_id).unwrap_or_default());
        let rows = self.database.query(
            "SELECT id, name, kind, state, cpu, ram_mb, disk_gb, gpu_mode, address, bundle_version, \
             stopped_reason_json, init_mode, gpu_memory_gb FROM workloads WHERE machine_id = ? ORDER BY name",
            &[SqlValue::text(machine_id)],
        )?;
        Ok(rows
            .iter()
            .map(|r| {
                let wl_id = r.string_owned("id");
                let app = apps
                    .get(&wl_id)
                    .map(|rec| WorkloadAppSummary::from(rec.at_time(now)));
                let gpu_memory_gb = bookings
                    .get(&wl_id)
                    .copied()
                    .or_else(|| r.optional_int("gpu_memory_gb"));
                let created_by = creators
                    .as_ref()
                    .map(|map| map.get(&wl_id).cloned().unwrap_or_else(VmCreatedBy::unknown));
                WorkloadSummary {
                    id: wl_id,
                    name: r.string_owned("name"),
                    kind: r.string_owned("kind"),
                    state: r.string_owned("state"),
                    cpu: r.int("cpu"),
                    ram_mb: r.int("ram_mb"),
                    disk_gb: r.int("disk_gb"),
                    gpu_mode: r.string_owned("gpu_mode"),
                    address: r.optional_string("address"),
                    bundle_version: r.optional_string("bundle_version"),
                    stopped_reason: decode_opt(r, "stopped_reason_json"),
                    init_mode: r.optional_string("init_mode"),
                    app,
                    gpu_memory_gb,
                    created_by,
                }
            })
            .collect())
    }
}

fn opt_json<T: Serialize>(value: &Option<T>) -> Result<Option<String>, DatabaseError> {
    match value {
        Some(v) => Ok(Some(serde_json::to_string(v)?)),
        None => Ok(None),
    }
}

fn decode_opt<T: for<'de> Deserialize<'de>>(row: &Row, col: &str) -> Option<T> {
    let text = row.optional_string(col)?;
    serde_json::from_str::<T>(&text).ok()
}
