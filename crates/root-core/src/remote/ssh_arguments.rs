//! The command lines of the ssh program, built in one place.
//! Never through a shell, never with a password in them.

use super::remote_target::RemoteTarget;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshAuth {
    /// The password comes from an askpass helper, never from the command line.
    Password,
    /// The parent's own key file.
    Key { path: String },
}

pub struct SshArguments;

impl SshArguments {
    pub const CONNECT_SECONDS: i64 = 10;
    /// A user name that does not exist anywhere, so the probe never looks like a try at a real account.
    pub const PROBE_USER: &'static str = "metaservice-probe";

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// `ssh ... user@host command...`: one login that runs one command.
    /// With `reverse_port`, the other computer's `127.0.0.1:<port>` leads back to the parent's listener.
    pub fn login(target: &RemoteTarget, auth: &SshAuth, known_hosts: &str, command: &[String], reverse_port: Option<i64>) -> Vec<String> {
        let mut args = Self::common(target, auth, known_hosts);
        args.extend(Self::reverse(reverse_port));
        args.push("--".into());
        args.push(format!("{}@{}", target.user, target.host));
        args.extend_from_slice(command);
        args
    }

    fn reverse(port: Option<i64>) -> Vec<String> {
        let Some(port) = port else { return Vec::new() };
        vec!["-o".into(), "ExitOnForwardFailure=yes".into(), "-R".into(), format!("127.0.0.1:{port}:127.0.0.1:{port}")]
    }

    /// Best-effort reverse tunnel for the enroll step: a stale session may still
    /// hold the listen port on the target, and the helper makes its own tunnel
    /// later, so a failed forward must not abort the install.
    pub fn login_lenient(target: &RemoteTarget, auth: &SshAuth, known_hosts: &str, command: &[String], reverse_port: Option<i64>) -> Vec<String> {
        let mut args = Self::common(target, auth, known_hosts);
        if let Some(port) = reverse_port {
            args.extend(vec!["-o".into(), "ExitOnForwardFailure=no".into(), "-R".into(), format!("127.0.0.1:{port}:127.0.0.1:{port}")]);
        }
        args.push("--".into());
        args.push(format!("{}@{}", target.user, target.host));
        args.extend_from_slice(command);
        args
    }

    /// Asks which logins a computer accepts, without trying any. The host key is not trusted by this.
    pub fn methods_probe(target: &RemoteTarget) -> Vec<String> {
        let mut args = Self::strings(&["-F", "/dev/null", "-p"]);
        args.push(target.port.to_string());
        args.extend(Self::strings(&[
            "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "GlobalKnownHostsFile=/dev/null",
        ]));
        args.push("-o".into());
        args.push(format!("ConnectTimeout={}", Self::CONNECT_SECONDS));
        args.extend(Self::strings(&[
            "-o", "BatchMode=yes", "-o", "PreferredAuthentications=none", "-o", "PubkeyAuthentication=no", "-o", "LogLevel=ERROR", "--",
        ]));
        args.push(format!("{}@{}", Self::PROBE_USER, target.host));
        args.push("true".into());
        args
    }

    /// `ssh -N -L local:127.0.0.1:remote user@host`, and with `reverse_port` the way back to the parent.
    pub fn tunnel(target: &RemoteTarget, key_path: &str, known_hosts: &str, local_port: i64, remote_port: i64, reverse_port: Option<i64>) -> Vec<String> {
        let auth = SshAuth::Key { path: key_path.to_string() };
        let mut args = Self::common(target, &auth, known_hosts);
        // A dropped tunnel flaps the machine's online status in the panel;
        // tolerate short network hiccups instead of killing the session.
        args.extend(Self::strings(&["-o", "ServerAliveCountMax=6"]));
        args.extend(Self::reverse(reverse_port));
        args.extend(Self::strings(&["-N", "-o", "ExitOnForwardFailure=yes", "-L"]));
        args.push(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"));
        args.push("--".into());
        args.push(format!("{}@{}", target.user, target.host));
        args
    }

    pub fn common(target: &RemoteTarget, auth: &SshAuth, known_hosts: &str) -> Vec<String> {
        // -F /dev/null: the operator's own ssh configuration must never change what the parent does.
        let mut args = Self::strings(&["-F", "/dev/null", "-p"]);
        args.push(target.port.to_string());
        args.extend(Self::strings(&["-o", "StrictHostKeyChecking=yes", "-o"]));
        args.push(format!("UserKnownHostsFile={known_hosts}"));
        args.extend(Self::strings(&["-o", "GlobalKnownHostsFile=/dev/null", "-o"]));
        args.push(format!("ConnectTimeout={}", Self::CONNECT_SECONDS));
        args.extend(Self::strings(&[
            "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=2", "-o", "ForwardAgent=no", "-o", "ForwardX11=no",
            "-o", "ControlMaster=no", "-o", "LogLevel=ERROR",
        ]));
        match auth {
            SshAuth::Password => args.extend(Self::strings(&[
                "-o", "BatchMode=no", "-o", "PubkeyAuthentication=no", "-o", "PreferredAuthentications=password,keyboard-interactive",
                "-o", "NumberOfPasswordPrompts=1",
            ])),
            SshAuth::Key { path } => {
                args.extend(Self::strings(&["-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes", "-o", "PasswordAuthentication=no", "-i"]));
                args.push(path.clone());
            }
        }
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> RemoteTarget {
        RemoteTarget::new("192.168.100.40", Some(2222), "kurnia").unwrap()
    }

    fn cmd(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn after(args: &[String], flag: &str) -> String {
        let i = args.iter().position(|a| a == flag).unwrap();
        args[i + 1].clone()
    }

    #[test]
    fn a_password_login_has_no_password_in_it_and_asks_for_one_prompt() {
        let a = SshArguments::login(&target(), &SshAuth::Password, "/state/ssh/known_hosts", &cmd(&["sh", "-s"]), None);
        assert!(a.contains(&"NumberOfPasswordPrompts=1".to_string()));
        assert!(a.contains(&"PubkeyAuthentication=no".to_string()));
        assert!(!a.iter().any(|x| x.to_lowercase().contains("password=") || x.to_lowercase().contains("sshpass")));
        assert_eq!(&a[a.len() - 3..], &cmd(&["kurnia@192.168.100.40", "sh", "-s"])[..]);
    }

    #[test]
    fn the_destination_comes_after_two_dashes() {
        let a = SshArguments::login(&target(), &SshAuth::Password, "/k", &cmd(&["sh", "-s"]), None);
        let dashes = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(a[dashes + 1], "kurnia@192.168.100.40");
        assert_eq!(a.iter().filter(|x| *x == "--").count(), 1);
    }

    #[test]
    fn a_key_login_uses_only_that_key_and_no_password() {
        let auth = SshAuth::Key { path: "/state/ssh/parent".into() };
        let a = SshArguments::login(&target(), &auth, "/k", &cmd(&["true"]), None);
        for needed in ["IdentitiesOnly=yes", "BatchMode=yes", "PasswordAuthentication=no"] {
            assert!(a.contains(&needed.to_string()), "{needed}");
        }
        assert_eq!(after(&a, "-i"), "/state/ssh/parent");
    }

    #[test]
    fn every_login_pins_the_host_key_and_switches_off_forwarding_and_sharing() {
        for auth in [SshAuth::Password, SshAuth::Key { path: "/k".into() }] {
            let a = SshArguments::login(&target(), &auth, "/state/known", &cmd(&["true"]), None);
            for r in ["StrictHostKeyChecking=yes", "UserKnownHostsFile=/state/known", "GlobalKnownHostsFile=/dev/null", "ForwardAgent=no", "ForwardX11=no", "ControlMaster=no", "ConnectTimeout=10"] {
                assert!(a.contains(&r.to_string()), "{r}");
            }
            assert_eq!(after(&a, "-p"), "2222");
        }
    }

    #[test]
    fn the_users_own_ssh_config_is_ignored() {
        let a = SshArguments::login(&target(), &SshAuth::Password, "/k", &cmd(&["true"]), None);
        assert_eq!(&a[..2], &cmd(&["-F", "/dev/null"])[..]);
    }

    #[test]
    fn the_way_back_is_one_loopback_port_and_nothing_else() {
        let login = SshArguments::login(&target(), &SshAuth::Password, "/k", &cmd(&["sh", "-s"]), Some(9102));
        assert_eq!(after(&login, "-R"), "127.0.0.1:9102:127.0.0.1:9102");
        assert!(login.contains(&"ExitOnForwardFailure=yes".to_string()));
        assert_eq!(login.iter().filter(|x| *x == "-R").count(), 1);
        assert!(!SshArguments::login(&target(), &SshAuth::Password, "/k", &cmd(&["true"]), None).contains(&"-R".to_string()));
        let tunnel = SshArguments::tunnel(&target(), "/k", "/kh", 54001, 9101, Some(9102));
        assert_eq!(after(&tunnel, "-R"), "127.0.0.1:9102:127.0.0.1:9102");
        assert_eq!(tunnel.last().unwrap(), "kurnia@192.168.100.40");
    }

    #[test]
    fn enroll_keeps_going_when_the_reverse_port_is_already_taken() {
        let a = SshArguments::login_lenient(&target(), &SshAuth::Password, "/k", &cmd(&["sh", "-s"]), Some(9102));
        assert_eq!(after(&a, "-R"), "127.0.0.1:9102:127.0.0.1:9102");
        assert!(a.contains(&"ExitOnForwardFailure=no".to_string()));
        assert!(!a.contains(&"ExitOnForwardFailure=yes".to_string()));
        let plain = SshArguments::login_lenient(&target(), &SshAuth::Password, "/k", &cmd(&["true"]), None);
        assert!(!plain.contains(&"-R".to_string()));
        assert!(!plain.contains(&"ExitOnForwardFailure".to_string()));
    }

    #[test]
    fn a_tunnel_forwards_one_local_loopback_port_to_the_agents_loopback_port() {
        let a = SshArguments::tunnel(&target(), "/k", "/kh", 54001, 9101, None);
        assert_eq!(after(&a, "-L"), "127.0.0.1:54001:127.0.0.1:9101");
        assert!(a.contains(&"-N".to_string()));
        assert!(a.contains(&"ExitOnForwardFailure=yes".to_string()));
        assert_eq!(a.last().unwrap(), "kurnia@192.168.100.40");
        assert!(!a.contains(&"-R".to_string()));
    }

    #[test]
    fn the_methods_probe_trusts_nothing_and_uses_a_made_up_user() {
        let a = SshArguments::methods_probe(&target());
        assert!(a.contains(&"PreferredAuthentications=none".to_string()));
        assert_eq!(&a[a.len() - 2..], &cmd(&["metaservice-probe@192.168.100.40", "true"])[..]);
    }
}
