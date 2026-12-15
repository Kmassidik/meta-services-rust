//! macOS hardware & telemetry readers (Mach, sysctl, getifaddrs, SMC wall power, SoC power).
//!
//! Includes pure-Rust parsers and clean non-macOS fallbacks for cross-platform compilation.

use std::process::Command;
use regex::Regex;
use crate::models::{MemoryStats, NetInterfaceStats, SocPowerStats, StatsResponse, WallPowerStats};
use chrono::Utc;

pub const IOREG_BIN: &str = "/usr/sbin/ioreg";
pub const POWERMETRICS_BIN: &str = "/usr/bin/powermetrics";

/// Raw Mach VM page counters for `MemoryCalc` (BUGLOG 2026-12-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmPageCounts {
    pub page_size: u64,
    pub total_bytes: u64,
    pub free_pages: u64,
    pub inactive_pages: u64,
    pub speculative_pages: u64,
    pub purgeable_pages: u64,
    pub external_pages: u64,
}

/// Computes macOS memory stats without double-counting `inactive_pages` against `external_pages`:
/// - `free = (free_pages + speculative_pages) * page_size`
/// - `cached = (external_pages + purgeable_pages) * page_size` (reclaimable file-backed + purgeable)
/// - `used = total - free - cached` (matches macOS Activity Monitor: app anonymous + wired + compressed)
pub fn calculate_memory(counts: VmPageCounts) -> MemoryStats {
    let free_bytes = counts
        .free_pages
        .saturating_add(counts.speculative_pages)
        .saturating_mul(counts.page_size);
    let reclaimable_pages = counts
        .external_pages
        .saturating_add(counts.purgeable_pages);
    let cached_bytes = reclaimable_pages.saturating_mul(counts.page_size);
    let used_bytes = counts
        .total_bytes
        .saturating_sub(free_bytes)
        .saturating_sub(cached_bytes);
    let used_percent = if counts.total_bytes > 0 {
        (used_bytes as f64 / counts.total_bytes as f64) * 100.0
    } else {
        0.0
    };
    MemoryStats {
        total_bytes: counts.total_bytes,
        used_bytes,
        free_bytes,
        cached_bytes,
        used_percent,
    }
}

/// Parses `/usr/sbin/ioreg -r -k PowerTelemetryData -d 1` output.
/// Scales `SystemVoltageIn` (mV -> V: `/1000.0`), `SystemCurrentIn` (cA -> A: `/100.0`),
/// and `SystemPowerIn` (cW -> W: `/100.0`). Returns `None` if `volts <= 0.0`.
pub fn parse_smc_wall_telemetry(ioreg_output: &str) -> Option<WallPowerStats> {
    let raw_volts = extract_ioreg_number(ioreg_output, "SystemVoltageIn")?;
    let volts = raw_volts / 1000.0;
    if volts <= 0.0 {
        return None;
    }
    let raw_amps = extract_ioreg_number(ioreg_output, "SystemCurrentIn").unwrap_or(0.0);
    let raw_watts = extract_ioreg_number(ioreg_output, "SystemPowerIn").unwrap_or(0.0);
    Some(WallPowerStats {
        volts,
        amps: raw_amps / 100.0,
        watts: raw_watts / 100.0,
    })
}

fn extract_ioreg_number(text: &str, key: &str) -> Option<f64> {
    let pattern = format!(r#""{key}"\s*=\s*(-?\d+)"#);
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(text)?;
    caps.get(1)?.as_str().parse::<f64>().ok()
}

/// Parses `sudo -n /usr/bin/powermetrics -i 200 -n 1 --samplers cpu_power,gpu_power`.
/// Takes ONLY the first `GPU Power:` line (ignoring subsequent per-cluster/ANE lines).
pub fn parse_powermetrics_soc(output: &str) -> Option<SocPowerStats> {
    let mut cpu_watts: Option<f64> = None;
    let mut gpu_watts: Option<f64> = None;
    let mut package_watts: Option<f64> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if cpu_watts.is_none() && trimmed.starts_with("CPU Power:") {
            cpu_watts = parse_mw_to_watts(trimmed);
            continue;
        }
        if gpu_watts.is_none() && trimmed.starts_with("GPU Power:") {
            gpu_watts = parse_mw_to_watts(trimmed);
            continue;
        }
        if package_watts.is_none() && trimmed.starts_with("Combined Power") {
            package_watts = parse_mw_to_watts(trimmed);
        }
    }

    if cpu_watts.is_none() && gpu_watts.is_none() && package_watts.is_none() {
        return None;
    }
    Some(SocPowerStats {
        cpu_watts,
        gpu_watts,
        package_watts,
    })
}

fn parse_mw_to_watts(line: &str) -> Option<f64> {
    let re = Regex::new(r"([0-9]+(?:\.[0-9]+)?)\s*mW").ok()?;
    let caps = re.captures(line)?;
    let mw = caps.get(1)?.as_str().parse::<f64>().ok()?;
    Some(mw / 1000.0)
}

pub fn read_smc_wall_power() -> Option<WallPowerStats> {
    let out = Command::new(IOREG_BIN)
        .args(["-r", "-k", "PowerTelemetryData", "-d", "1"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_smc_wall_telemetry(&text)
}

pub fn read_soc_power() -> Option<SocPowerStats> {
    let out = Command::new("sudo")
        .args([
            "-n",
            POWERMETRICS_BIN,
            "-i",
            "200",
            "-n",
            "1",
            "--samplers",
            "cpu_power,gpu_power",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_powermetrics_soc(&text)
}

pub fn collect_stats() -> StatsResponse {
    StatsResponse {
        timestamp: Utc::now().to_rfc3339(),
        cpu_percent: read_cpu_percent(),
        memory: read_memory_stats(),
        wall_power: read_smc_wall_power(),
        soc_power: None, // Non-blocking default; powermetrics requires passwordless sudo
        network: read_network_stats(),
    }
}

pub fn read_cpu_brand() -> String {
    #[cfg(target_os = "macos")]
    {
        sysctl_string("machdep.cpu.brand_string").unwrap_or_else(|| "Apple Silicon".to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Unknown CPU".to_string()
    }
}

pub fn read_cpu_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
}

pub fn read_total_ram_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    {
        sysctl_u64("hw.memsize").unwrap_or(0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

#[cfg(target_os = "macos")]
fn read_cpu_percent() -> f64 {
    use mach2::kern_return::KERN_SUCCESS;
    use mach2::mach_init::mach_host_self;
    use mach2::mach_types::host_t;
    use mach2::message::mach_msg_type_number_t;
    use std::sync::Mutex;

    const HOST_CPU_LOAD_INFO: i32 = 3;
    static PREV_TICKS: Mutex<Option<[u32; 4]>> = Mutex::new(None);

    extern "C" {
        fn host_statistics(
            host_priv: host_t,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut mach_msg_type_number_t,
        ) -> i32;
    }

    let mut ticks = [0u32; 4]; // [user, system, idle, nice]
    let mut count: mach_msg_type_number_t = 4;
    let kr = unsafe {
        host_statistics(
            mach_host_self(),
            HOST_CPU_LOAD_INFO,
            ticks.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if kr != KERN_SUCCESS {
        return 0.0;
    }
    let mut guard = PREV_TICKS.lock().unwrap_or_else(|e| e.into_inner());
    let pct = if let Some(prev) = *guard {
        let d_user = ticks[0].wrapping_sub(prev[0]) as u64;
        let d_sys = ticks[1].wrapping_sub(prev[1]) as u64;
        let d_idle = ticks[2].wrapping_sub(prev[2]) as u64;
        let d_nice = ticks[3].wrapping_sub(prev[3]) as u64;
        let total = d_user + d_sys + d_idle + d_nice;
        if total > 0 {
            ((d_user + d_sys + d_nice) as f64 / total as f64) * 100.0
        } else {
            0.0
        }
    } else {
        0.0
    };
    *guard = Some(ticks);
    pct
}

#[cfg(not(target_os = "macos"))]
fn read_cpu_percent() -> f64 {
    0.0
}

#[cfg(target_os = "macos")]
fn read_memory_stats() -> MemoryStats {
    use mach2::kern_return::KERN_SUCCESS;
    use mach2::mach_init::mach_host_self;
    use mach2::mach_types::host_t;
    use mach2::message::mach_msg_type_number_t;
    use mach2::vm_statistics::vm_statistics64;

    const HOST_VM_INFO64: i32 = 4;
    extern "C" {
        fn host_statistics64(
            host_priv: host_t,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut mach_msg_type_number_t,
        ) -> i32;
    }

    let total_bytes = read_total_ram_bytes();
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    let mut vm_stat: vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count: mach_msg_type_number_t =
        (std::mem::size_of::<vm_statistics64>() / std::mem::size_of::<i32>()) as u32;
    let kr = unsafe {
        host_statistics64(
            mach_host_self(),
            HOST_VM_INFO64,
            (&mut vm_stat as *mut vm_statistics64).cast(),
            &mut count,
        )
    };
    if kr != KERN_SUCCESS {
        return MemoryStats {
            total_bytes,
            used_bytes: 0,
            free_bytes: total_bytes,
            cached_bytes: 0,
            used_percent: 0.0,
        };
    }
    calculate_memory(VmPageCounts {
        page_size,
        total_bytes,
        free_pages: vm_stat.free_count as u64,
        inactive_pages: vm_stat.inactive_count as u64,
        speculative_pages: vm_stat.speculative_count as u64,
        purgeable_pages: vm_stat.purgeable_count as u64,
        external_pages: vm_stat.external_page_count as u64,
    })
}

#[cfg(not(target_os = "macos"))]
fn read_memory_stats() -> MemoryStats {
    MemoryStats {
        total_bytes: 0,
        used_bytes: 0,
        free_bytes: 0,
        cached_bytes: 0,
        used_percent: 0.0,
    }
}

#[cfg(target_os = "macos")]
fn read_network_stats() -> Vec<NetInterfaceStats> {
    let mut result = Vec::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 {
        return result;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_data.is_null() {
            continue;
        }
        let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
        if family != libc::AF_LINK {
            continue;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let data = unsafe { &*(ifa.ifa_data as *const libc::if_data) };
        result.push(NetInterfaceStats {
            name,
            rx_bytes: data.ifi_ibytes as u64,
            tx_bytes: data.ifi_obytes as u64,
        });
    }
    unsafe { libc::freeifaddrs(addrs) };
    result
}

#[cfg(not(target_os = "macos"))]
fn read_network_stats() -> Vec<NetInterfaceStats> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn sysctl_u64(name: &str) -> Option<u64> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            (&mut val as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 { Some(val) } else { None }
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &str) -> Option<String> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut len: usize = 0;
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let rc2 = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc2 != 0 {
        return None;
    }
    if let Some(pos) = buf.iter().position(|&b| b == 0) {
        buf.truncate(pos);
    }
    String::from_utf8(buf).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_calc_matches_buglog_2026_12_03() {
        let m = calculate_memory(VmPageCounts {
            page_size: 16384,
            total_bytes: 16 * 1024 * 1024 * 1024,
            free_pages: 100_000,
            inactive_pages: 50_000,
            speculative_pages: 10_000,
            purgeable_pages: 5_000,
            external_pages: 35_000,
        });
        let expected_free = 100_000 * 16384;
        let expected_cached = (50_000 + 10_000 + 5_000 + 35_000) * 16384;
        assert_eq!(m.free_bytes, expected_free);
        assert_eq!(m.cached_bytes, expected_cached);
        assert_eq!(m.used_bytes, m.total_bytes - expected_free - expected_cached);
    }

    #[test]
    fn smc_wall_telemetry_scales_and_rejects_zero_volts() {
        let sample = r#"
            "PowerTelemetryData" = {
                "SystemVoltageIn" = 12150,
                "SystemCurrentIn" = 245,
                "SystemPowerIn" = 2975
            }
        "#;
        let p = parse_smc_wall_telemetry(sample).expect("should parse");
        assert!((p.volts - 12.15).abs() < 1e-6);
        assert!((p.amps - 2.45).abs() < 1e-6);
        assert!((p.watts - 29.75).abs() < 1e-6);

        let zero_v = r#""SystemVoltageIn" = 0, "SystemCurrentIn" = 100, "SystemPowerIn" = 100"#;
        assert!(parse_smc_wall_telemetry(zero_v).is_none());
    }

    #[test]
    fn powermetrics_takes_only_first_gpu_power_line() {
        let sample = "\
CPU Power: 4200 mW
GPU Power: 1850 mW
ANE Power: 120 mW
GPU Power: 9999 mW
Combined Power (CPU + GPU + ANE): 6170 mW
";
        let soc = parse_powermetrics_soc(sample).expect("should parse");
        assert!((soc.cpu_watts.unwrap() - 4.2).abs() < 1e-6);
        assert!((soc.gpu_watts.unwrap() - 1.85).abs() < 1e-6);
        assert!((soc.package_watts.unwrap() - 6.17).abs() < 1e-6);
    }
}
