//! Supervisor detection (`systemd`, `launchd` `bootout`/`bootstrap`, or `start.sh`) for helper updates (`HelperUpdateOwner.swift`).

/// Shell functions embedded into `HelperUpdateScript` so replacement and rollback share one process owner.
pub struct HelperUpdateOwner;

impl HelperUpdateOwner {
    pub const UNIT_NAME: &'static str = "metaservice-agent.service";
    pub const LAUNCH_AGENT_LABEL: &'static str = "io.metaservice.agent";
    pub const LAUNCHD_UNLOAD_SECONDS: u32 = 20;
    pub const LAUNCHD_LOAD_PAUSES: &'static str = "1 2 4 8";
    pub const EFFECTIVE_MARKER: &'static str = r#""effective":true"#;

    pub fn lines() -> String {
        format!(
            r#"export XDG_RUNTIME_DIR="${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"
export DBUS_SESSION_BUS_ADDRESS="${{DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}}"
owner=script
if [ "$(uname -s)" = Darwin ]; then
  launchctl print "gui/$(id -u)/{label}" >/dev/null 2>&1 && owner=launchd
else
  ./bin/metaservice-agent autostart status --box "$box" 2>/dev/null | grep -q '{marker}' && owner=systemd
fi
halt() {{
  [ "$owner" != systemd ] || systemctl --user stop {unit} >/dev/null 2>&1 || true
  [ ! -x ./stop.sh ] || sh ./stop.sh
  if command -v lsof >/dev/null 2>&1; then
    for orphan in $(lsof -nP -iTCP:"$port" -sTCP:LISTEN -t 2>/dev/null); do
      kill "$orphan" 2>/dev/null || true
    done
  fi
}}
launchd_start() {{
  uid=$(id -u); target="gui/$uid/{label}"; plist="$HOME/Library/LaunchAgents/{label}.plist"
  [ -f "$plist" ] || {{ launchctl kickstart -k "$target" >/dev/null 2>&1; return; }}
  launchctl bootout "$target" >/dev/null 2>&1 || true
  gone=0
  while launchctl print "$target" >/dev/null 2>&1 && [ "$gone" -lt {unload} ]; do sleep 1; gone=$((gone + 1)); done
  for pause in {pauses}; do
    launchctl bootstrap "gui/$uid" "$plist" >/dev/null 2>&1 && break
    sleep "$pause"
  done
  launchctl print "$target" >/dev/null 2>&1 || launchctl load -w "$plist" >/dev/null 2>&1 || true
  launchctl print "$target" >/dev/null 2>&1 || launchctl kickstart -k "$target" >/dev/null 2>&1 || true
}}
launch() {{
  [ "$owner" != systemd ] || {{ systemctl --user restart {unit} >/dev/null 2>&1; return; }}
  [ "$owner" != launchd ] || {{ launchd_start; return; }}
  sh ./start.sh >/dev/null 2>&1 || true
}}"#,
            label = Self::LAUNCH_AGENT_LABEL,
            marker = Self::EFFECTIVE_MARKER,
            unit = Self::UNIT_NAME,
            unload = Self::LAUNCHD_UNLOAD_SECONDS,
            pauses = Self::LAUNCHD_LOAD_PAUSES,
        )
    }
}

#[cfg(all(test, unix))]
#[path = "helper_update_owner_tests.rs"]
mod tests;
