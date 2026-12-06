use crate::update::{BuildHashCache, HelperUpdateScript};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

struct TestRig {
    dir: TempDir,
    box_dir: PathBuf,
    fakes_dir: PathBuf,
}

impl TestRig {
    fn setup() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let box_dir = dir.path().join("box");
        let fakes_dir = dir.path().join("fakes");
        for sub in [
            box_dir.join("bin"),
            box_dir.join("state"),
            box_dir.join("logs"),
            fakes_dir.clone(),
        ] {
            fs::create_dir_all(sub).unwrap();
        }
        let spawn = "/bin/sleep 30 >/dev/null 2>&1 </dev/null & echo $! > state/agent.pid; echo $! >> spawned";
        write_file(&box_dir, "manifest.json", r#"{"made_by":"metaservice"}"#, false);
        write_file(&box_dir, "bin/metaservice-agent", &program("OLD"), true);
        write_file(
            &box_dir,
            "stop.sh",
            "#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\nif [ -f state/agent.pid ]; then kill \"$(cat state/agent.pid)\" 2>/dev/null; rm -f state/agent.pid; fi\n",
            true,
        );
        write_file(
            &box_dir,
            "start.sh",
            &format!("#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\necho start.sh >> calls.log\n{spawn}\n"),
            true,
        );
        write_file(&fakes_dir, "sleep", "#!/bin/sh\nexit 0\n", true);
        write_file(&fakes_dir, "uname", "#!/bin/sh\necho \"$FAKE_OS\"\n", true);
        write_file(
            &fakes_dir,
            "curl",
            "#!/bin/sh\ngrep -q BROKEN bin/metaservice-agent && echo 000 || echo 200\n",
            true,
        );
        write_file(
            &fakes_dir,
            "systemctl",
            &format!(
                "#!/bin/sh\nshift\necho \"systemctl $*\" >> calls.log\ncase \"$1\" in\n  stop) [ ! -f state/agent.pid ] || kill \"$(cat state/agent.pid)\" 2>/dev/null; rm -f state/agent.pid ;;\n  restart) [ ! -f state/agent.pid ] || kill \"$(cat state/agent.pid)\" 2>/dev/null; {spawn} ;;\nesac\n"
            ),
            true,
        );
        write_file(
            &fakes_dir,
            "launchctl",
            &format!(
                "#!/bin/sh\necho \"launchctl $*\" >> calls.log\ncase \"$1\" in\n  print) [ \"$FAKE_LAUNCHD\" = 1 ] && [ ! -f launchd.unloaded ] ;;\n  bootout) touch launchd.unloaded; [ ! -f state/agent.pid ] || kill \"$(cat state/agent.pid)\" 2>/dev/null ;;\n  bootstrap|load) rm -f launchd.unloaded; {spawn} ;;\n  kickstart) [ ! -f state/agent.pid ] || kill \"$(cat state/agent.pid)\" 2>/dev/null; {spawn} ;;\nesac\n"
            ),
            true,
        );
        let rig = Self {
            dir,
            box_dir,
            fakes_dir,
        };
        let _ = rig.run_shell(&format!("cd '{}' && {spawn}", rig.box_dir.display()), "Linux", false, None);
        rig
    }

    fn run_shell(&self, script: &str, os: &str, launchd: bool, stdin_text: Option<&str>) -> String {
        let path_env = format!("{}:/usr/bin:/bin", self.fakes_dir.display());
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env("PATH", path_env)
            .env("HOME", self.dir.path())
            .env("FAKE_OS", os)
            .env("FAKE_LAUNCHD", if launchd { "1" } else { "0" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            if let Some(body) = stdin_text {
                let _ = stdin.write_all(body.as_bytes());
            }
        }
        let output = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn update(&self, new_text: &str, os: &str, launchd: bool, plist: bool) -> &'static str {
        let agents = self.dir.path().join("Library/LaunchAgents");
        fs::create_dir_all(&agents).unwrap();
        if launchd && plist {
            fs::write(agents.join("io.metaservice.agent.plist"), "<plist/>").unwrap();
        }
        let expected = BuildHashCache::sha256_bytes(new_text.as_bytes());
        let script = HelperUpdateScript::make(&self.box_dir.to_string_lossy(), 9, &expected).unwrap();
        let out = self.run_shell(&script, os, launchd, Some(new_text));
        HelperUpdateScript::code(&out)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.box_dir.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn live_helpers(&self) -> usize {
        let spawned = fs::read_to_string(self.box_dir.join("spawned")).unwrap_or_default();
        spawned
            .lines()
            .filter(|pid| {
                self.run_shell(&format!("kill -0 {pid} 2>/dev/null && echo y"), "Linux", false, None)
                    .contains('y')
            })
            .count()
    }

    fn installed(&self) -> String {
        fs::read_to_string(self.box_dir.join("bin/metaservice-agent")).unwrap()
    }
}

impl Drop for TestRig {
    fn drop(&mut self) {
        let spawned = fs::read_to_string(self.box_dir.join("spawned")).unwrap_or_default();
        for pid in spawned.lines() {
            let _ = Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("kill {pid} 2>/dev/null; true"))
                .status();
        }
    }
}

fn program(tag: &str) -> String {
    format!(
        "#!/bin/sh\n# {tag}\n[ \"$1\" != autostart ] || {{ [ ! -f .effective ] || echo '{{\"effective\":true}}'; }}\n"
    )
}

fn write_file(folder: &Path, rel: &str, text: &str, executable: bool) {
    let path = folder.join(rel);
    fs::write(&path, text).unwrap();
    if executable {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn linux_systemd_and_script_owners_and_rollbacks() {
    let rig = TestRig::setup();
    write_file(&rig.box_dir, ".effective", "", false);
    assert_eq!(rig.update(&program("NEW"), "Linux", false, false), "updated");
    assert!(rig.calls().contains(&"systemctl restart metaservice-agent.service".into()));
    assert!(!rig.calls().contains(&"start.sh".into()));
    assert_eq!(rig.live_helpers(), 1);
    assert!(rig.installed().contains("NEW"));

    let rig_plain = TestRig::setup();
    assert_eq!(rig_plain.update(&program("NEW"), "Linux", false, false), "updated");
    assert!(rig_plain.calls().contains(&"start.sh".into()));
    assert_eq!(rig_plain.live_helpers(), 1);

    let rig_rb = TestRig::setup();
    write_file(&rig_rb.box_dir, ".effective", "", false);
    assert_eq!(rig_rb.update(&program("BROKEN"), "Linux", false, false), "rolled_back");
    assert_eq!(
        rig_rb
            .calls()
            .iter()
            .filter(|c| *c == "systemctl restart metaservice-agent.service")
            .count(),
        2
    );
    assert!(rig_rb.installed().contains("OLD"));
    assert_eq!(rig_rb.live_helpers(), 1);
}

#[test]
fn mac_launchd_bootout_bootstrap_rollback_and_fallbacks() {
    let rig = TestRig::setup();
    assert_eq!(rig.update(&program("NEW"), "Darwin", true, true), "updated");
    assert!(rig.calls().iter().any(|c| c.starts_with("launchctl bootout gui/")));
    assert!(rig.calls().iter().any(|c| c.starts_with("launchctl bootstrap gui/")));
    assert!(!rig.calls().iter().any(|c| c.starts_with("launchctl kickstart")));
    assert_eq!(rig.live_helpers(), 1);

    let rig_rb = TestRig::setup();
    assert_eq!(rig_rb.update(&program("BROKEN"), "Darwin", true, true), "rolled_back");
    assert_eq!(
        rig_rb
            .calls()
            .iter()
            .filter(|c| c.starts_with("launchctl bootstrap gui/"))
            .count(),
        2
    );
    assert!(rig_rb.installed().contains("OLD"));
    assert_eq!(rig_rb.live_helpers(), 1);

    let rig_no_plist = TestRig::setup();
    assert_eq!(rig_no_plist.update(&program("NEW"), "Darwin", true, false), "updated");
    assert!(rig_no_plist.calls().iter().any(|c| c.starts_with("launchctl kickstart -k gui/")));

    let rig_no_launchd = TestRig::setup();
    assert_eq!(rig_no_launchd.update(&program("NEW"), "Darwin", false, false), "updated");
    assert!(rig_no_launchd.calls().contains(&"start.sh".into()));
}
