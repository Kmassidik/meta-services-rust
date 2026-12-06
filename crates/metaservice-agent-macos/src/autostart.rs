//! macOS LaunchAgent plist generation (`~/Library/LaunchAgents/io.metaservice.agent.plist`).

use std::fs;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

pub const PLIST_LABEL: &str = "io.metaservice.agent";
pub const PLIST_FILENAME: &str = "io.metaservice.agent.plist";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutostartPlist {
    #[serde(rename = "Label")]
    pub label: String,
    #[serde(rename = "ProgramArguments")]
    pub program_arguments: Vec<String>,
    #[serde(rename = "RunAtLoad")]
    pub run_at_load: bool,
    #[serde(rename = "KeepAlive")]
    pub keep_alive: bool,
    #[serde(rename = "StandardOutPath")]
    pub standard_out_path: String,
    #[serde(rename = "StandardErrorPath")]
    pub standard_error_path: String,
}

impl AutostartPlist {
    pub fn build(binary_path: &Path, state_dir: &Path, listen_addr: &str) -> Self {
        let log_dir = state_dir.join("logs");
        Self {
            label: PLIST_LABEL.to_string(),
            program_arguments: vec![
                binary_path.display().to_string(),
                "run".to_string(),
                "--listen".to_string(),
                listen_addr.to_string(),
                "--state-dir".to_string(),
                state_dir.display().to_string(),
            ],
            run_at_load: true,
            keep_alive: true,
            standard_out_path: log_dir.join("agent.out.log").display().to_string(),
            standard_error_path: log_dir.join("agent.err.log").display().to_string(),
        }
    }

    pub fn to_xml_string(&self) -> Result<String, String> {
        let mut buf = Vec::new();
        plist::to_writer_xml(&mut buf, self)
            .map_err(|e| format!("encode plist xml: {e}"))?;
        String::from_utf8(buf).map_err(|e| format!("plist utf8: {e}"))
    }

    pub fn default_plist_path(home_dir: &Path) -> PathBuf {
        home_dir
            .join("Library")
            .join("LaunchAgents")
            .join(PLIST_FILENAME)
    }

    pub fn install(&self, plist_path: &Path) -> Result<(), String> {
        if let Some(parent) = plist_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create LaunchAgents dir: {e}"))?;
        }
        let xml = self.to_xml_string()?;
        fs::write(plist_path, xml)
            .map_err(|e| format!("write plist {}: {e}", plist_path.display()))
    }

    pub fn remove(plist_path: &Path) -> Result<bool, String> {
        if !plist_path.exists() {
            return Ok(false);
        }
        fs::remove_file(plist_path)
            .map_err(|e| format!("remove plist {}: {e}", plist_path.display()))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn renders_valid_launch_agent_plist_xml() {
        let p = AutostartPlist::build(
            Path::new("/usr/local/bin/metaservice-agent-macos"),
            Path::new("/Users/mac/.metaservice-agent"),
            "127.0.0.1:8788",
        );
        let xml = p.to_xml_string().expect("xml");
        assert!(xml.contains("io.metaservice.agent"));
        assert!(xml.contains("<key>RunAtLoad</key>"));
        assert!(xml.contains("<key>KeepAlive</key>"));
        assert!(xml.contains("127.0.0.1:8788"));
    }

    #[test]
    fn install_and_remove_plist_file() {
        let dir = TempDir::new().expect("tempdir");
        let plist_path = AutostartPlist::default_plist_path(dir.path());
        let p = AutostartPlist::build(
            Path::new("/bin/agent"),
            dir.path(),
            "127.0.0.1:8788",
        );
        p.install(&plist_path).expect("install");
        assert!(plist_path.exists());
        assert!(AutostartPlist::remove(&plist_path).expect("remove"));
        assert!(!plist_path.exists());
    }
}
