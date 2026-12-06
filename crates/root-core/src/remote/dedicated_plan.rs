//! Level 2 on Linux: a user of its own (`metaservice`), the folder `/opt/metaservice` and one
//! hardened systemd service. Needs admin rights (sudo). Only adds: a user, a folder, a unit file.

use super::install_plan::{copy_agent_sentence, put_file, PlanSource, PlannedStep, RemoteOperation};
use super::plan_scripts::PlanScripts;
use super::remote_install_options::RemoteInstallOptions;
use crate::strict::Shell;

pub struct DedicatedPlan;

const TASKS_LIMIT: u32 = 512;
const PROGRAM: &str = "metaservice-agent";

fn admin(command: String) -> RemoteOperation {
    RemoteOperation::RunAsAdmin { command }
}

impl DedicatedPlan {
    pub const USER: &'static str = "metaservice";
    pub const BOX: &'static str = "/opt/metaservice";
    pub const SERVICE: &'static str = "metaservice-agent";
    pub const UNIT_FILE: &'static str = "/etc/systemd/system/metaservice-agent.service";

    pub fn make(options: &RemoteInstallOptions, agent_size: Option<u64>) -> Vec<PlannedStep> {
        vec![Self::account(), Self::folder(), Self::agent(agent_size), Self::enroll(options), Self::unit(options), Self::start()]
    }

    /// The service file. It writes only inside the box, cannot gain privileges, and has the allowance as a real memory cap.
    pub fn unit_text(options: &RemoteInstallOptions) -> String {
        let program = format!("{}/bin/{PROGRAM}", Self::BOX);
        let mut words = vec![program];
        words.extend(PlanScripts::run_arguments(options, Some(Self::BOX)));
        let command = words.iter().map(|word| Shell::quote(word)).collect::<Vec<_>>().join(" ");
        let memory = options.settings.ram_allowance_mb.map(|mb| format!("MemoryMax={mb}M\n")).unwrap_or_default();
        let (user, box_dir) = (Self::USER, Self::BOX);
        format!(
            "[Unit]\nDescription=MetaService Agent (made by the parent)\nAfter=network-online.target\n\n[Service]\nUser={user}\nExecStart={command}\nRestart=on-failure\nNoNewPrivileges=yes\nProtectSystem=strict\nProtectHome=yes\nPrivateTmp=yes\nReadWritePaths={box_dir}\nTasksMax={TASKS_LIMIT}\n{memory}\n[Install]\nWantedBy=multi-user.target\n"
        )
    }

    /// Refuses a computer that already has the user or the folder. Exit 20 means "already there".
    pub fn before_script() -> String {
        let (user, box_dir, unit) = (Self::USER, Self::BOX, Self::UNIT_FILE);
        format!(
            "set -u\nif id -u {user} >/dev/null 2>&1; then echo \"ms-error: the user {user} already exists, so nothing was changed\"; exit 20; fi\nif [ -e {box_dir} ]; then echo \"ms-error: {box_dir} already exists, so nothing was changed\"; exit 20; fi\nif [ -e {unit} ]; then echo \"ms-error: the service file already exists, so nothing was changed\"; exit 20; fi\necho ok\n"
        )
    }

    /// Takes it away again: service, unit file, user, folder. It refuses a folder that has no MetaService record.
    pub fn remove_script() -> String {
        let (user, box_dir, unit, service, made_by) = (Self::USER, Self::BOX, Self::UNIT_FILE, Self::SERVICE, PlanScripts::MADE_BY);
        format!(
            "set -u\nif ! grep -q '\"made_by\":\"{made_by}\"' {box_dir}/manifest.json 2>/dev/null; then echo \"ms-error: that is not a MetaService box, so nothing was removed\"; exit 30; fi\nsystemctl disable --now {service} 2>/dev/null || true\nrm -f {unit}\nsystemctl daemon-reload\nuserdel {user} 2>/dev/null || true\nrm -rf -- {box_dir}\necho removed\n"
        )
    }

    fn account() -> PlannedStep {
        let (user, box_dir) = (Self::USER, Self::BOX);
        PlannedStep::new(
            "user",
            "Make the MetaService user",
            vec![format!("Create the system user {user}: no password, no login shell, no sudo. It owns only {box_dir}.")],
            vec![admin(format!("useradd --system --home-dir {box_dir} --no-create-home --shell /usr/sbin/nologin {user}"))],
        )
    }

    fn folder() -> PlannedStep {
        let (user, box_dir) = (Self::USER, Self::BOX);
        PlannedStep::new(
            "folder",
            "Make the box folder",
            vec![format!("Create the folder {box_dir} (with bin, state and logs inside), owned by {user}. It is new.")],
            vec![admin(format!("install -d -o {user} -g {user} -m 700 {box_dir} {box_dir}/bin {box_dir}/state {box_dir}/logs"))],
        )
    }

    fn agent(size: Option<u64>) -> PlannedStep {
        let (user, box_dir) = (Self::USER, Self::BOX);
        let operations = vec![
            put_file(format!("{box_dir}/bin/{PROGRAM}"), "700", PlanSource::AgentBinary),
            admin(format!("chown {user}:{user} {box_dir}/bin/{PROGRAM}")),
        ];
        PlannedStep::new("agent", "Copy the MetaService program", vec![copy_agent_sentence(box_dir, size)], operations)
    }

    fn enroll(options: &RemoteInstallOptions) -> PlannedStep {
        let (user, box_dir) = (Self::USER, Self::BOX);
        let staged = format!("/tmp/metaservice-enroll-{}.token", options.name);
        let operations = vec![
            put_file(staged.clone(), "600", PlanSource::EnrollToken),
            admin(format!("install -o {user} -g {user} -m 600 {staged} {box_dir}/state/enroll.token && rm -f {staged}")),
            admin(format!("runuser -u {user} -- {}", PlanScripts::enroll_command(options, Some(box_dir)))),
            admin(format!("rm -f {box_dir}/state/enroll.token")),
        ];
        let changes = vec![format!("Introduce it to the parent at {} with a one-time token that is used once and then deleted.", options.root_url)];
        PlannedStep::new("enroll", "Enroll it with the parent", changes, operations)
    }

    fn unit(options: &RemoteInstallOptions) -> PlannedStep {
        let (user, box_dir, unit) = (Self::USER, Self::BOX, Self::UNIT_FILE);
        PlannedStep::new(
            "unit",
            "Write the service file",
            vec![format!("Create {unit}: one new service that runs as {user}, may write only inside {box_dir}, and cannot gain privileges.")],
            vec![put_file(unit.to_string(), "644", PlanSource::Text(Self::unit_text(options)))],
        )
    }

    fn start() -> PlannedStep {
        let service = Self::SERVICE;
        PlannedStep::new(
            "start",
            "Start the service",
            vec![format!("Start {service} now and at every boot. It listens only on 127.0.0.1 of that computer.")],
            vec![admin(format!("systemctl daemon-reload && systemctl enable --now {service}"))],
        )
    }
}

#[cfg(test)]
#[path = "dedicated_plan_tests.rs"]
mod tests;
