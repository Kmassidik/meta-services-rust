//! Helper `/v1/stats` payload parsing and strict sanitization (`RootCore/Monitor/MachineStats*.swift`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_PROCESSES: usize = 15;
pub const MAX_CORES: usize = 1024;
pub const MAX_DISKS: usize = 16;
pub const MAX_GPUS: usize = 8;
pub const MAX_GPU_PROGRAMS: usize = 8;
pub const MAX_TEXT_CHARS: usize = 64;
pub const MAX_MOUNT_CHARS: usize = 128;
pub const MAX_FS_CHARS: usize = 32;
pub const MAX_INTERFACE_CHARS: usize = 32;
pub const MAX_TIME_CHARS: usize = 32;
pub const MAX_STATS_BYTES: usize = 64 * 1024;
pub const MAX_CLUSTERS: usize = 8;
pub const MAX_THREADS: i64 = 1_000_000;
pub const MAX_PROCESS_COUNT: i64 = 4_194_304;
pub const MAX_COUNTER: i64 = 1_i64 << 53;
pub const MAX_MEGAHERTZ: f64 = 20_000.0;
pub const MIN_CELSIUS: f64 = 1.0;
pub const MAX_CELSIUS: f64 = 150.0;
pub const MAX_WATTS: f64 = 2000.0;
pub const MAX_VOLTAGE: f64 = 5.0;
pub const MAX_AMPERES: f64 = 500.0;
pub const MAX_FAN_PERCENT: f64 = 100.0;
pub const MAX_INPUT_VOLTAGE: f64 = 300.0;
pub const MAX_INPUT_AMPERES: f64 = 20.0;
pub const MAX_INPUT_WATTS: f64 = 2000.0;
pub const UNKNOWN_GPU_VENDOR: &str = "unknown";
const GPU_VENDORS: &[&str] = &["nvidia", "amd", "apple", "intel", "unknown"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsParseError {
    TooBig,
    NotAnAnswer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Load {
    pub one: Option<f64>,
    pub five: Option<f64>,
    pub fifteen: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CpuBreakdown {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nice: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iowait: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub irq: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub softirq: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steal: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuCluster {
    pub name: String,
    pub logical: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuFrequency {
    pub average: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskIo {
    pub read_bytes_per_second: f64,
    pub write_bytes_per_second: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuStats {
    pub core_count: i64,
    pub total_percent: Option<f64>,
    pub cores_percent: Option<Vec<f64>>,
    pub load: Load,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_cores: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_of: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clusters: Option<Vec<CpuCluster>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breakdown: Option<CpuBreakdown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_mhz: Option<CpuFrequency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_celsius: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryStats {
    pub total_bytes: i64,
    pub used_bytes: i64,
    pub cached_bytes: i64,
    pub free_bytes: i64,
    pub swap_total_bytes: i64,
    pub swap_used_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskStats {
    pub mount: String,
    pub name: String,
    pub fs: String,
    pub total_bytes: i64,
    pub used_bytes: i64,
    pub free_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkStats {
    pub received_total_bytes: i64,
    pub sent_total_bytes: i64,
    pub received_bytes_per_second: Option<f64>,
    pub sent_bytes_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors_in_total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors_out_total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drops_in_total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drops_out_total: Option<i64>,
    #[serde(default, deserialize_with = "lossy_opt_string", skip_serializing_if = "Option::is_none")]
    pub primary_interface: Option<String>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub primary_received_bytes_per_second: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub primary_sent_bytes_per_second: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuProgram {
    pub name: String,
    pub memory_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuStats {
    pub name: String,
    pub utilization_percent: Option<f64>,
    pub memory_used_bytes: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub temperature_celsius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_limit_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_mhz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes: Option<Vec<GpuProgram>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessStats {
    pub pid: i64,
    pub name: String,
    pub user: String,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineStats {
    pub taken_at: String,
    pub measuring: bool,
    pub uptime_seconds: i64,
    pub cpu: CpuStats,
    pub memory: MemoryStats,
    pub disks: Vec<DiskStats>,
    pub network: NetworkStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_io: Option<DiskIo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<Vec<GpuStats>>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub cpu_power_watts: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub gpu_power_watts: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub ane_power_watts: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub cpu_core_voltage: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub cpu_core_current: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub input_voltage: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub input_current: Option<f64>,
    #[serde(default, deserialize_with = "lossy_opt_f64", skip_serializing_if = "Option::is_none")]
    pub input_watts: Option<f64>,
    pub processes: Vec<ProcessStats>,
}

fn lossy_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_f64())
}

fn lossy_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().map(ToOwned::to_owned))
}

pub fn parse_machine_stats(bytes: &[u8]) -> Result<MachineStats, StatsParseError> {
    if bytes.len() > MAX_STATS_BYTES {
        return Err(StatsParseError::TooBig);
    }
    let raw: MachineStats = serde_json::from_slice(bytes).map_err(|_| StatsParseError::NotAnAnswer)?;
    Ok(sanitize_stats(raw))
}

fn cut(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn clamp_percent(value: Option<f64>) -> Option<f64> {
    value.map(|v| if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 })
}

fn clamp_rate(value: Option<f64>) -> Option<f64> {
    value.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
}

fn range_opt(value: Option<f64>, lo: f64, hi: f64) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= lo && *v <= hi)
}

fn rate_opt(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

fn count_opt(value: Option<i64>, lo: i64, hi: i64) -> Option<i64> {
    value.filter(|v| *v >= lo && *v <= hi)
}

fn interface_name(value: Option<String>) -> Option<String> {
    let name = cut(&value?, MAX_INTERFACE_CHARS);
    if name.is_empty() {
        return None;
    }
    let valid = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    valid.then_some(name)
}

fn sanitize_breakdown(b: CpuBreakdown) -> Option<CpuBreakdown> {
    let kept = CpuBreakdown {
        user: range_opt(b.user, 0.0, 100.0),
        system: range_opt(b.system, 0.0, 100.0),
        nice: range_opt(b.nice, 0.0, 100.0),
        idle: range_opt(b.idle, 0.0, 100.0),
        iowait: range_opt(b.iowait, 0.0, 100.0),
        irq: range_opt(b.irq, 0.0, 100.0),
        softirq: range_opt(b.softirq, 0.0, 100.0),
        steal: range_opt(b.steal, 0.0, 100.0),
    };
    (kept != CpuBreakdown::default()).then_some(kept)
}

fn sanitize_cpu(cpu: CpuStats) -> CpuStats {
    let logical = cpu.core_count.clamp(1, MAX_CORES as i64);
    let cores_percent = cpu.cores_percent.map(|list| {
        list.into_iter()
            .take(MAX_CORES)
            .map(|v| clamp_percent(Some(v)).unwrap_or(0.0))
            .collect()
    });
    let core_of = cpu.core_of.filter(|list| {
        list.len() == logical as usize && list.iter().all(|c| *c >= 0 && *c < logical)
    });
    let clusters: Vec<CpuCluster> = cpu
        .clusters
        .unwrap_or_default()
        .into_iter()
        .take(MAX_CLUSTERS)
        .filter(|c| c.logical >= 1 && c.logical <= logical)
        .map(|c| CpuCluster { name: cut(&c.name, MAX_TEXT_CHARS), logical: c.logical })
        .collect();
    let frequency_mhz = cpu.frequency_mhz.filter(|f| {
        f.average.is_finite()
            && f.max.is_finite()
            && f.average > 0.0
            && f.max > 0.0
            && f.average <= MAX_MEGAHERTZ
            && f.max <= MAX_MEGAHERTZ
    });
    CpuStats {
        core_count: logical,
        total_percent: clamp_percent(cpu.total_percent),
        cores_percent,
        load: Load {
            one: clamp_rate(cpu.load.one),
            five: clamp_rate(cpu.load.five),
            fifteen: clamp_rate(cpu.load.fifteen),
        },
        physical_cores: count_opt(cpu.physical_cores, 1, logical),
        core_of,
        clusters: (!clusters.is_empty()).then_some(clusters),
        breakdown: cpu.breakdown.and_then(sanitize_breakdown),
        frequency_mhz,
        temperature_celsius: range_opt(cpu.temperature_celsius, MIN_CELSIUS, MAX_CELSIUS),
    }
}

fn sanitize_gpu(gpu: GpuStats) -> GpuStats {
    let vendor = gpu.vendor.map(|v| {
        if GPU_VENDORS.contains(&v.as_str()) { v } else { UNKNOWN_GPU_VENDOR.to_owned() }
    });
    let processes = gpu.processes.map(|list| {
        list.into_iter()
            .take(MAX_GPU_PROGRAMS)
            .filter_map(|p| {
                let mem = count_opt(Some(p.memory_bytes), 0, MAX_COUNTER)?;
                Some(GpuProgram { name: cut(&p.name, MAX_TEXT_CHARS), memory_bytes: mem })
            })
            .collect()
    });
    GpuStats {
        name: cut(&gpu.name, MAX_TEXT_CHARS),
        utilization_percent: range_opt(gpu.utilization_percent, 0.0, 100.0),
        memory_used_bytes: count_opt(gpu.memory_used_bytes, 0, MAX_COUNTER),
        memory_total_bytes: count_opt(gpu.memory_total_bytes, 0, MAX_COUNTER),
        temperature_celsius: range_opt(gpu.temperature_celsius, MIN_CELSIUS, MAX_CELSIUS),
        vendor,
        power_watts: range_opt(gpu.power_watts, 0.0, MAX_WATTS),
        power_limit_watts: range_opt(gpu.power_limit_watts, 0.0, MAX_WATTS),
        fan_percent: range_opt(gpu.fan_percent, 0.0, MAX_FAN_PERCENT),
        clock_mhz: range_opt(gpu.clock_mhz, 1.0, MAX_MEGAHERTZ),
        processes,
    }
}

pub fn sanitize_stats(raw: MachineStats) -> MachineStats {
    let gpus = raw
        .gpus
        .filter(|list| !list.is_empty())
        .map(|list| list.into_iter().take(MAX_GPUS).map(sanitize_gpu).collect());
    let disk_io = raw.disk_io.and_then(|io| {
        Some(DiskIo {
            read_bytes_per_second: rate_opt(Some(io.read_bytes_per_second))?,
            write_bytes_per_second: rate_opt(Some(io.write_bytes_per_second))?,
        })
    });
    MachineStats {
        taken_at: cut(&raw.taken_at, MAX_TIME_CHARS),
        measuring: raw.measuring,
        uptime_seconds: raw.uptime_seconds.max(0),
        cpu: sanitize_cpu(raw.cpu),
        memory: MemoryStats {
            total_bytes: raw.memory.total_bytes.max(0),
            used_bytes: raw.memory.used_bytes.max(0),
            cached_bytes: raw.memory.cached_bytes.max(0),
            free_bytes: raw.memory.free_bytes.max(0),
            swap_total_bytes: raw.memory.swap_total_bytes.max(0),
            swap_used_bytes: raw.memory.swap_used_bytes.max(0),
        },
        disks: raw
            .disks
            .into_iter()
            .take(MAX_DISKS)
            .map(|d| DiskStats {
                mount: cut(&d.mount, MAX_MOUNT_CHARS),
                name: cut(&d.name, MAX_TEXT_CHARS),
                fs: cut(&d.fs, MAX_FS_CHARS),
                total_bytes: d.total_bytes.max(0),
                used_bytes: d.used_bytes.max(0),
                free_bytes: d.free_bytes.max(0),
            })
            .collect(),
        network: NetworkStats {
            received_total_bytes: raw.network.received_total_bytes.max(0),
            sent_total_bytes: raw.network.sent_total_bytes.max(0),
            received_bytes_per_second: clamp_rate(raw.network.received_bytes_per_second),
            sent_bytes_per_second: clamp_rate(raw.network.sent_bytes_per_second),
            errors_in_total: count_opt(raw.network.errors_in_total, 0, MAX_COUNTER),
            errors_out_total: count_opt(raw.network.errors_out_total, 0, MAX_COUNTER),
            drops_in_total: count_opt(raw.network.drops_in_total, 0, MAX_COUNTER),
            drops_out_total: count_opt(raw.network.drops_out_total, 0, MAX_COUNTER),
            primary_interface: interface_name(raw.network.primary_interface),
            primary_received_bytes_per_second: rate_opt(raw.network.primary_received_bytes_per_second),
            primary_sent_bytes_per_second: rate_opt(raw.network.primary_sent_bytes_per_second),
        },
        disk_io,
        process_count: count_opt(raw.process_count, 0, MAX_PROCESS_COUNT),
        gpus,
        power_watts: range_opt(raw.power_watts, 0.0, MAX_WATTS),
        cpu_power_watts: range_opt(raw.cpu_power_watts, 0.0, MAX_WATTS),
        gpu_power_watts: range_opt(raw.gpu_power_watts, 0.0, MAX_WATTS),
        ane_power_watts: range_opt(raw.ane_power_watts, 0.0, MAX_WATTS),
        cpu_core_voltage: range_opt(raw.cpu_core_voltage, 0.0, MAX_VOLTAGE),
        cpu_core_current: range_opt(raw.cpu_core_current, 0.0, MAX_AMPERES),
        input_voltage: range_opt(raw.input_voltage, 0.0, MAX_INPUT_VOLTAGE),
        input_current: range_opt(raw.input_current, 0.0, MAX_INPUT_AMPERES),
        input_watts: range_opt(raw.input_watts, 0.0, MAX_INPUT_WATTS),
        processes: raw
            .processes
            .into_iter()
            .take(MAX_PROCESSES)
            .map(|p| ProcessStats {
                pid: p.pid.max(0),
                name: cut(&p.name, MAX_TEXT_CHARS),
                user: cut(&p.user, MAX_TEXT_CHARS),
                cpu_percent: clamp_rate(p.cpu_percent),
                memory_bytes: p.memory_bytes.max(0),
                threads: count_opt(p.threads, 1, MAX_THREADS),
            })
            .collect(),
    }
}
