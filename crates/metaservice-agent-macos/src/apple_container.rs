//! Container runtime abstraction: `AppleContainerEngine` and `SimulatedEngine`.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use chrono::Utc;
use parking_lot::RwLock;
use crate::models::{CreateWorkloadRequest, Workload};

pub const STOP_SIGNAL: &str = "SIGRTMIN+3";
pub const STOP_TIMEOUT_SECONDS: &str = "30";

pub trait ContainerEngine: Send + Sync {
    fn engine_name(&self) -> &'static str;
    fn system_status(&self) -> Result<String, String>;
    fn system_start(&self) -> Result<(), String>;
    fn list(&self) -> Result<Vec<Workload>, String>;
    fn inspect(&self, id: &str) -> Result<Workload, String>;
    fn create(&self, req: &CreateWorkloadRequest) -> Result<Workload, String>;
    fn start(&self, id: &str) -> Result<Workload, String>;
    fn stop(&self, id: &str) -> Result<Workload, String>;
    fn delete(&self, id: &str) -> Result<(), String>;
    fn export(&self, id: &str, output: &Path) -> Result<(), String>;
    fn exec_args(&self, id: &str, cmd: &[String]) -> Vec<String>;
}

/// Wraps Apple's `container` CLI (`run --detach`, `list --all --format json`, etc.).
pub struct AppleContainerEngine {
    bin: String,
}

impl AppleContainerEngine {
    pub fn new(bin: String) -> Self {
        Self { bin }
    }

    pub fn build_run_args(req: &CreateWorkloadRequest) -> Vec<String> {
        vec![
            "run".to_string(),
            "--detach".to_string(),
            "--name".to_string(),
            req.name.clone(),
            "--cpus".to_string(),
            req.cpu_cores.to_string(),
            "--memory".to_string(),
            format!("{}m", req.memory_mb),
            req.image.clone(),
        ]
    }

    pub fn build_stop_args(id: &str) -> Vec<String> {
        vec![
            "stop".to_string(),
            "--signal".to_string(),
            STOP_SIGNAL.to_string(),
            "--time".to_string(),
            STOP_TIMEOUT_SECONDS.to_string(),
            id.to_string(),
        ]
    }

    fn run_cli(&self, args: &[String]) -> Result<String, String> {
        let out = Command::new(&self.bin)
            .args(args)
            .output()
            .map_err(|e| format!("spawn {}: {e}", self.bin))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("container {:?} failed: {}", args, err.trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl ContainerEngine for AppleContainerEngine {
    fn engine_name(&self) -> &'static str {
        "apple-container"
    }

    fn system_status(&self) -> Result<String, String> {
        self.run_cli(&["system".into(), "status".into()])
    }

    fn system_start(&self) -> Result<(), String> {
        self.run_cli(&["system".into(), "start".into()]).map(|_| ())
    }

    fn list(&self) -> Result<Vec<Workload>, String> {
        let raw = self.run_cli(&[
            "list".into(),
            "--all".into(),
            "--format".into(),
            "json".into(),
        ])?;
        parse_apple_container_list(&raw)
    }

    fn inspect(&self, id: &str) -> Result<Workload, String> {
        let raw = self.run_cli(&["inspect".into(), id.into()])?;
        let mut list = parse_apple_container_list(&raw)?;
        list.pop().ok_or_else(|| format!("workload not found: {id}"))
    }

    fn create(&self, req: &CreateWorkloadRequest) -> Result<Workload, String> {
        let args = Self::build_run_args(req);
        let id = self.run_cli(&args)?.trim().to_string();
        let workload_id = if id.is_empty() { req.name.clone() } else { id };
        Ok(Workload {
            id: workload_id,
            name: req.name.clone(),
            image: req.image.clone(),
            status: "running".to_string(),
            cpu_cores: req.cpu_cores,
            memory_mb: req.memory_mb,
            disk_gb: req.disk_gb,
            created_at: Utc::now().to_rfc3339(),
            ip_address: None,
        })
    }

    fn start(&self, id: &str) -> Result<Workload, String> {
        self.run_cli(&["start".into(), id.into()])?;
        self.inspect(id)
    }

    fn stop(&self, id: &str) -> Result<Workload, String> {
        let args = Self::build_stop_args(id);
        self.run_cli(&args)?;
        self.inspect(id)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        self.run_cli(&["delete".into(), "--force".into(), id.into()])
            .map(|_| ())
    }

    fn export(&self, id: &str, output: &Path) -> Result<(), String> {
        self.run_cli(&[
            "export".into(),
            "--output".into(),
            output.display().to_string(),
            id.into(),
        ])
        .map(|_| ())
    }

    fn exec_args(&self, id: &str, cmd: &[String]) -> Vec<String> {
        let mut args = vec![
            self.bin.clone(),
            "exec".to_string(),
            "-it".to_string(),
            id.to_string(),
        ];
        args.extend(cmd.iter().cloned());
        args
    }
}

fn parse_apple_container_list(raw: &str) -> Result<Vec<Workload>, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("parse container json: {e}"))?;
    let items = match val {
        serde_json::Value::Array(arr) => arr,
        serde_json::Value::Object(_) => vec![val],
        _ => return Ok(Vec::new()),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .pointer("/configuration/id")
            .or_else(|| item.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let image = item
            .pointer("/configuration/image/reference")
            .or_else(|| item.get("image"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let status = item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("stopped")
            .to_string();
        out.push(Workload {
            id: id.clone(),
            name: id,
            image,
            status,
            cpu_cores: 2,
            memory_mb: 2048,
            disk_gb: 20,
            created_at: Utc::now().to_rfc3339(),
            ip_address: None,
        });
    }
    Ok(out)
}

/// In-memory simulated engine for `--engine simulated` testing.
#[derive(Default)]
pub struct SimulatedEngine {
    workloads: RwLock<HashMap<String, Workload>>,
}

impl SimulatedEngine {
    pub fn new() -> Self {
        Self::default()
    }
}

impl ContainerEngine for SimulatedEngine {
    fn engine_name(&self) -> &'static str {
        "simulated"
    }

    fn system_status(&self) -> Result<String, String> {
        Ok("running (simulated)".to_string())
    }

    fn system_start(&self) -> Result<(), String> {
        Ok(())
    }

    fn list(&self) -> Result<Vec<Workload>, String> {
        let map = self.workloads.read();
        let mut list: Vec<Workload> = map.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    fn inspect(&self, id: &str) -> Result<Workload, String> {
        self.workloads
            .read()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("workload not found: {id}"))
    }

    fn create(&self, req: &CreateWorkloadRequest) -> Result<Workload, String> {
        let mut map = self.workloads.write();
        if map.contains_key(&req.name) {
            return Err(format!("workload already exists: {}", req.name));
        }
        let w = Workload {
            id: req.name.clone(),
            name: req.name.clone(),
            image: req.image.clone(),
            status: "running".to_string(),
            cpu_cores: req.cpu_cores,
            memory_mb: req.memory_mb,
            disk_gb: req.disk_gb,
            created_at: Utc::now().to_rfc3339(),
            ip_address: Some("192.168.64.2".to_string()),
        };
        map.insert(w.id.clone(), w.clone());
        Ok(w)
    }

    fn start(&self, id: &str) -> Result<Workload, String> {
        let mut map = self.workloads.write();
        let w = map
            .get_mut(id)
            .ok_or_else(|| format!("workload not found: {id}"))?;
        w.status = "running".to_string();
        Ok(w.clone())
    }

    fn stop(&self, id: &str) -> Result<Workload, String> {
        let mut map = self.workloads.write();
        let w = map
            .get_mut(id)
            .ok_or_else(|| format!("workload not found: {id}"))?;
        w.status = "stopped".to_string();
        Ok(w.clone())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        let mut map = self.workloads.write();
        map.remove(id)
            .map(|_| ())
            .ok_or_else(|| format!("workload not found: {id}"))
    }

    fn export(&self, id: &str, output: &Path) -> Result<(), String> {
        let _ = self.inspect(id)?;
        std::fs::write(output, b"simulated-tar-export")
            .map_err(|e| format!("write export {}: {e}", output.display()))
    }

    fn exec_args(&self, id: &str, cmd: &[String]) -> Vec<String> {
        let mut args = vec!["simulated-exec".to_string(), id.to_string()];
        args.extend(cmd.iter().cloned());
        args
    }
}
