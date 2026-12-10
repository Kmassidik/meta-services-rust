//! Remote install orchestration (`Root/Remote/RemoteInstallService.swift`):
//! `plan`, single-flight `ri-*` job, idempotent resume, step-by-step execution, and rollback.

use crate::agent_client::AgentClient;
use crate::config::RootConfig;
use crate::remote::agent_builds::AgentBuilds;
use crate::remote::service::RemoteService;
use crate::remote::ssh_process::{RemoteSsh, SshCredentials, SshResult};
use crate::remote::tunnels::TunnelSupervisor;
use crate::remote::RemoteFailure;
use ms_core::Clock;
use parking_lot::Mutex;
use rand::RngCore;
use root_core::installs::{InstallState, InstallStep};
use root_core::remote::helper_autostart::HelperAutostart;
use root_core::remote::install_plan::{InstallPlan, PlannedStep};
use root_core::remote::plan_scripts::{BeforeFacts, PlanScripts, RemovedKey};
use root_core::remote::remote_install_options::{RemoteInstallError, RemoteInstallOptions};
use root_core::remote::remote_requests::{InstallChoices, PlanRequest, RemoteAddRequest};
use root_core::remote::remote_target::RemoteTarget;
use root_core::Shell;
use root_store::{
    iso_utc, AuditStore, ChatAccessStore, EnrollmentStore, MachineSettingsStore, MachineStore,
    RemoteKey, RemoteMachine, RemoteMachineStore,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const STEP_TIMEOUT: Duration = Duration::from_secs(60);
const SEND_TIMEOUT: Duration = Duration::from_secs(300);
const ONLINE_POLL_SECONDS: usize = 120;
const TUNNEL_WAIT_SECONDS: u64 = 20;

const DEFAULT_STEPS: [(&str, &str); 5] = [
    ("check", "Check the computer again"),
    ("folder", "Make the box folder"),
    ("agent", "Copy the MetaService program"),
    ("enroll", "Enroll it with the parent"),
    ("start", "Start the program"),
];

#[derive(Debug, Clone, Serialize)]
pub struct PlanStepView {
    pub id: String,
    pub label: String,
    pub changes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanPreview {
    pub box_dir: String,
    pub level: String,
    pub steps: Vec<PlanStepView>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallJob {
    pub id: String,
    pub name: String,
    pub state: InstallState,
    pub steps: Vec<InstallStep>,
    pub error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug)]
pub struct InstallFailure(pub String);

#[derive(Default)]
struct JobState {
    jobs: HashMap<String, InstallJob>,
    active: Option<String>,
}

struct InstallContext {
    target: RemoteTarget,
    credentials: SshCredentials,
    plan: InstallPlan,
    before: BeforeFacts,
    fingerprint: String,
    binary_path: PathBuf,
    binary_size: usize,
    binary_sha256: String,
    token: String,
    address: String,
}

#[derive(Default)]
struct Added {
    box_started: bool,
    key: Option<RemoteKey>,
    recorded: bool,
}

pub struct RemoteInstallParts {
    pub config: RootConfig,
    pub clock: Arc<dyn Clock>,
    pub ssh: Arc<RemoteSsh>,
    pub machines: MachineStore,
    pub enrollments: EnrollmentStore,
    pub audit: AuditStore,
    pub remote_machines: RemoteMachineStore,
    pub settings: MachineSettingsStore,
    pub chat_access: ChatAccessStore,
    pub tunnels: Arc<TunnelSupervisor>,
    pub client: AgentClient,
}

pub struct RemoteInstallService {
    pub parts: RemoteInstallParts,
    state: Mutex<JobState>,
}

impl RemoteInstallService {
    pub fn new(parts: RemoteInstallParts) -> Self {
        Self {
            parts,
            state: Mutex::new(JobState::default()),
        }
    }

    pub fn job(&self, id: &str) -> Option<InstallJob> {
        self.state.lock().jobs.get(id).cloned()
    }

    pub fn plan(&self, request: &PlanRequest) -> Result<PlanPreview, RemoteFailure> {
        let target = RemoteTarget::new(&request.host, None, "probe")
            .map_err(|_| RemoteFailure::BadOptions("the host is not valid".to_owned()))?;
        let address = self.parts.ssh.allowed_address(&target)?;
        let plan = make_plan(
            &request.choices,
            &request.home,
            request.is_mac,
            &self.parts.ssh.parent_url(),
            self.parts.ssh.reverse_port(&address),
            &self.parts.config,
            None,
        )?;
        Ok(PlanPreview {
            box_dir: plan.options.box_dir.clone(),
            level: plan.options.level.raw_value().to_owned(),
            steps: plan
                .steps
                .into_iter()
                .map(|s| PlanStepView {
                    id: s.id,
                    label: s.label,
                    changes: s.changes,
                })
                .collect(),
            notes: vec![
                "Nothing that already exists on that computer is modified or removed.".to_owned(),
                "If any step fails, everything added so far is taken away again.".to_owned(),
            ],
        })
    }

    pub fn start(
        self: &Arc<Self>,
        request: RemoteAddRequest,
        actor: &str,
    ) -> Result<String, RemoteFailure> {
        let name = request.choices.name.clone();
        if let Some(resumed) = self.resume_existing(&request, actor)? {
            return Ok(resumed);
        }
        let now = self.parts.clock.now_secs();
        if self.parts.machines.get(&name, now).is_ok()
            || self.parts.remote_machines.get(&name).ok().flatten().is_some()
        {
            return Err(RemoteFailure::MachineExists);
        }

        let id = new_install_id();
        let mut steps: Vec<InstallStep> = DEFAULT_STEPS
            .iter()
            .map(|(sid, label)| InstallStep::new(*sid, *label))
            .collect();
        if request.choices.install_key {
            steps.push(InstallStep::new("key", "Allow the parent's tunnel"));
        }
        steps.push(InstallStep::new("manifest", "Write the record"));
        if request.choices.install_key {
            steps.push(InstallStep::new("tunnel", "Open the tunnel to it"));
        }
        steps.push(InstallStep::new(
            "online",
            "Wait for the machine and its first disk map",
        ));

        {
            let mut guard = self.state.lock();
            if guard.active.is_some() {
                return Err(RemoteFailure::InstallRunning);
            }
            guard.active = Some(id.clone());
            guard.jobs.insert(
                id.clone(),
                InstallJob {
                    id: id.clone(),
                    name: name.clone(),
                    state: InstallState::Running,
                    steps,
                    error: None,
                    warning: None,
                },
            );
        }

        let target_label = format!(
            "{}@{}:{}",
            request.login.target.user, request.login.target.host, request.login.target.port
        );
        let mut detail = HashMap::new();
        detail.insert("machine".to_owned(), name);
        let _ = self.parts.audit.record(
            actor,
            "remote.install",
            Some(&target_label),
            &detail,
            now,
        );

        let svc = Arc::clone(self);
        let job_id = id.clone();
        tokio::spawn(async move {
            svc.run(&job_id, request).await;
        });
        Ok(id)
    }

    fn resume_existing(
        self: &Arc<Self>,
        request: &RemoteAddRequest,
        actor: &str,
    ) -> Result<Option<String>, RemoteFailure> {
        let name = &request.choices.name;
        let now = self.parts.clock.now_secs();
        let Some(existing) = self.parts.remote_machines.get(name).ok().flatten() else {
            return Ok(None);
        };
        if existing.host != request.login.target.host
            || existing.ssh_user != request.login.target.user
            || Some(existing.box_dir.as_str()) != request.choices.box_dir.as_deref()
            || self.parts.machines.get(name, now).is_err()
        {
            return Ok(None);
        }
        let id = new_install_id();
        {
            let mut guard = self.state.lock();
            if guard.active.is_some() {
                return Err(RemoteFailure::InstallRunning);
            }
            guard.active = Some(id.clone());
            guard.jobs.insert(
                id.clone(),
                InstallJob {
                    id: id.clone(),
                    name: name.clone(),
                    state: InstallState::Running,
                    steps: vec![InstallStep::new(
                        "online",
                        "Wait for the machine and its first disk map",
                    )],
                    error: None,
                    warning: None,
                },
            );
        }
        let target_label = format!(
            "{}@{}:{}",
            request.login.target.user, request.login.target.host, request.login.target.port
        );
        let mut detail = HashMap::new();
        detail.insert("machine".to_owned(), name.clone());
        let _ = self.parts.audit.record(
            actor,
            "remote.install_resume",
            Some(&target_label),
            &detail,
            now,
        );
        let svc = Arc::clone(self);
        let job_id = id.clone();
        let machine_name = name.clone();
        tokio::spawn(async move {
            svc.mark(&job_id, "online", InstallState::Running, None);
            match svc.wait_until_online(&machine_name).await {
                Ok(detail) => {
                    svc.mark(&job_id, "online", InstallState::Done, Some(detail));
                    svc.finish(&job_id, InstallState::Done, None);
                }
                Err(err) => {
                    svc.mark(&job_id, "online", InstallState::Failed, Some(err.0.clone()));
                    svc.finish(&job_id, InstallState::Failed, Some(err.0));
                }
            }
        });
        Ok(Some(id))
    }

    async fn run(&self, id: &str, request: RemoteAddRequest) {
        let mut added = Added::default();
        self.mark(id, "check", InstallState::Running, None);
        let ctx = match self.check(&request).await {
            Ok((detail, ctx)) => {
                self.mark(id, "check", InstallState::Done, Some(detail));
                ctx
            }
            Err(err) => {
                self.mark(id, "check", InstallState::Failed, Some(err.0.clone()));
                self.finish(id, InstallState::Failed, Some(err.0));
                return;
            }
        };

        let outcome = self.carry_out_and_finish(id, &ctx, &request, &mut added).await;
        match outcome {
            Ok(()) => self.finish(id, InstallState::Done, None),
            Err(err) => {
                let undone = self.roll_back(&ctx, &request.choices.name, &added).await;
                self.finish(id, InstallState::Failed, Some(format!("{}{undone}", err.0)));
            }
        }
    }

    async fn carry_out_and_finish(
        &self,
        id: &str,
        ctx: &InstallContext,
        request: &RemoteAddRequest,
        added: &mut Added,
    ) -> Result<(), InstallFailure> {
        let options = &ctx.plan.options;
        for planned in &ctx.plan.steps {
            let step_id = planned.id.as_str();
            self.mark(id, step_id, InstallState::Running, None);
            let res = match step_id {
                "folder" => {
                    added.box_started = true;
                    self.run_script(planned, ctx, None)
                        .await
                        .map(|_| format!("Made {}", options.box_dir))
                }
                "agent" => self.send_program(ctx).await,
                "enroll" => {
                    self.run_script(planned, ctx, None).await?;
                    if let Ok(json) = serde_json::to_value(&options.settings) {
                        if let Ok(stored) = serde_json::from_value(json) {
                            let _ = self.parts.settings.save(&stored, &options.name);
                        }
                    }
                    Ok(format!("Enrolled as {}", options.name))
                }
                "start" => self.start_program(planned, ctx).await,
                "key" => {
                    let key = self.add_key(planned, ctx).await?;
                    added.key = Some(key);
                    Ok(format!(
                        "Added one line, marked {}",
                        PlanScripts::key_marker(&options.name)
                    ))
                }
                _ => {
                    self.run_script(planned, ctx, None).await?;
                    self.record_machine(ctx, added.key.as_ref())?;
                    added.recorded = true;
                    Ok(format!("Wrote {}/manifest.json", options.box_dir))
                }
            };
            match res {
                Ok(detail) => self.mark(id, step_id, InstallState::Done, Some(detail)),
                Err(err) => {
                    self.mark(id, step_id, InstallState::Failed, Some(err.0.clone()));
                    return Err(err);
                }
            }
        }

        if added.key.is_some() {
            self.mark(id, "tunnel", InstallState::Running, None);
            match self.open_tunnel(&request.choices.name).await {
                Ok(detail) => self.mark(id, "tunnel", InstallState::Done, Some(detail)),
                Err(err) => {
                    self.mark(id, "tunnel", InstallState::Failed, Some(err.0.clone()));
                    return Err(err);
                }
            }
        }

        self.mark(id, "online", InstallState::Running, None);
        match self.wait_until_online(&request.choices.name).await {
            Ok(detail) => {
                self.mark(id, "online", InstallState::Done, Some(detail));
                Ok(())
            }
            Err(err) => {
                self.mark(id, "online", InstallState::Failed, Some(err.0.clone()));
                Err(err)
            }
        }
    }

    async fn check(&self, request: &RemoteAddRequest) -> Result<(String, InstallContext), InstallFailure> {
        let login = &request.login;
        let target = &login.target;
        let address = self.parts.ssh.allowed_address(target).map_err(explain_remote)?;
        self.parts.ssh.allow_try(target).map_err(explain_remote)?;
        let (line, fingerprint) = self.parts.ssh.scan_key(target).await.map_err(explain_remote)?;
        if fingerprint != login.fingerprint {
            return Err(explain_remote(RemoteFailure::FingerprintMismatch));
        }
        self.parts.ssh.trust(&line).map_err(explain_remote)?;
        let credentials = self.parts.ssh.credentials(&login.login).await.map_err(explain_remote)?;
        let facts = RemoteService::read_facts(&self.parts.ssh, target, &credentials)
            .await
            .map_err(explain_remote)?;
        let url = self.parts.ssh.parent_url();
        let reverse_port = self.parts.ssh.reverse_port(&address);
        let builds = AgentBuilds::available(&self.parts.config);
        let build_keys: BTreeSet<String> = builds.keys().cloned().collect();
        let verification = RemoteService::build_result(&target.host, &fingerprint, &facts, &url, &build_keys);
        if !verification.can_add {
            let reason = verification
                .requirements
                .iter()
                .find(|r| !r.ok)
                .map(|r| r.detail.as_str())
                .unwrap_or("see Connect");
            return Err(InstallFailure(format!(
                "the computer no longer passes the check: {reason}"
            )));
        }
        let agent_key = facts.agent_build();
        let binary_path = builds
            .get(&agent_key)
            .cloned()
            .ok_or_else(|| InstallFailure(format!("there is no MetaService program for {agent_key}")))?;
        let content = fs::read(&binary_path)
            .map_err(|_| InstallFailure(format!("cannot read MetaService program for {agent_key}")))?;
        let plan = make_plan(
            &request.choices,
            &facts.home,
            facts.is_mac(),
            &url,
            reverse_port,
            &self.parts.config,
            Some(content.len() as u64),
        )
        .map_err(explain_remote)?;

        let before = self.preflight(&plan.options, target, &credentials).await?;
        if before.earlier_box_is_ours {
            let key = RemovedKey {
                file: format!("{}/authorized_keys", plan.options.ssh_directory),
                marker: PlanScripts::key_marker(&plan.options.name),
                file_created: false,
                directory_created: false,
            };
            let script = PlanScripts::remove_script(&plan.options.box_dir, Some(&key), false);
            let res = self
                .parts
                .ssh
                .run(&script, target, &credentials, STEP_TIMEOUT, None)
                .await
                .map_err(explain_remote)?;
            require_ok(&res, "replacing the earlier install")?;
        }

        let arrival = self.parts.ssh.arrival_address(&address);
        let (token, _) = self
            .parts
            .enrollments
            .create(&plan.options.name, arrival.as_deref(), self.parts.clock.now_secs())
            .map_err(|e| InstallFailure(format!("could not create enrollment: {e}")))?;
        let sha = hex::encode(Sha256::digest(&content));
        let detail = format!("{}. The box goes to {}.", verification.system, plan.options.box_dir);
        Ok((
            detail,
            InstallContext {
                target: target.clone(),
                credentials,
                plan,
                before,
                fingerprint,
                binary_path,
                binary_size: content.len(),
                binary_sha256: sha,
                token,
                address,
            },
        ))
    }

    async fn preflight(
        &self,
        options: &RemoteInstallOptions,
        target: &RemoteTarget,
        credentials: &SshCredentials,
    ) -> Result<BeforeFacts, InstallFailure> {
        let res = self
            .parts
            .ssh
            .run(&PlanScripts::before_script(options), target, credentials, STEP_TIMEOUT, None)
            .await
            .map_err(explain_remote)?;
        require_ok(&res, "the check before the install")?;
        Ok(BeforeFacts::parse(&res.output))
    }

    async fn run_script(
        &self,
        planned: &PlannedStep,
        ctx: &InstallContext,
        key_line: Option<&str>,
    ) -> Result<(), InstallFailure> {
        let manifest = PlanScripts::manifest(
            &ctx.plan.options,
            &iso_utc(self.parts.clock.now_secs()),
            &ctx.before,
        );
        let script = PlanScripts::script(
            &planned.operations,
            Some(&ctx.token),
            key_line,
            Some(&manifest),
        )
        .map_err(|_| InstallFailure(format!("could not build script for {}", planned.label)))?;
        let reverse_port = if planned.id == "enroll" {
            ctx.plan.options.reverse_port
        } else {
            None
        };
        let res = if planned.id == "enroll" {
            self.parts
                .ssh
                .run_lenient(&script, &ctx.target, &ctx.credentials, STEP_TIMEOUT, reverse_port)
                .await
        } else {
            self.parts
                .ssh
                .run(&script, &ctx.target, &ctx.credentials, STEP_TIMEOUT, reverse_port)
                .await
        }
        .map_err(explain_remote)?;
        require_ok(&res, &planned.label)
    }

    async fn send_program(&self, ctx: &InstallContext) -> Result<String, InstallFailure> {
        let remote = format!("{}/bin/{}", ctx.plan.options.box_dir, InstallPlan::PROGRAM_NAME);
        let sent = self
            .parts
            .ssh
            .send_file(&ctx.binary_path, &remote, &ctx.target, &ctx.credentials, SEND_TIMEOUT)
            .await
            .map_err(explain_remote)?;
        require_ok(&sent, "copying the program")?;
        let q = Shell::quote(&remote);
        let check_cmd = format!(
            "umask 077; chmod 700 {q}; if command -v shasum >/dev/null 2>&1; then shasum -a 256 {q}; else sha256sum {q}; fi\n"
        );
        let checked = self
            .parts
            .ssh
            .run(&check_cmd, &ctx.target, &ctx.credentials, STEP_TIMEOUT, None)
            .await
            .map_err(explain_remote)?;
        require_ok(&checked, "checking the program")?;
        if checked.output.split_whitespace().next() != Some(ctx.binary_sha256.as_str()) {
            return Err(InstallFailure(
                "the program that arrived is not the one that was sent (its checksum is different)".to_owned(),
            ));
        }
        Ok(format!(
            "Copied {} MB; the checksum matches.",
            ctx.binary_size / 1_048_576
        ))
    }

    async fn start_program(
        &self,
        planned: &PlannedStep,
        ctx: &InstallContext,
    ) -> Result<String, InstallFailure> {
        self.run_script(planned, ctx, None).await?;
        let qbox = Shell::quote(&ctx.plan.options.box_dir);
        let alive = format!(
            "cd {qbox} && sleep 2 && if kill -0 \"$(cat state/agent.pid)\" 2>/dev/null; then echo alive; else echo dead; tail -n 5 logs/agent.log; fi\n"
        );
        let res = self
            .parts
            .ssh
            .run(&alive, &ctx.target, &ctx.credentials, STEP_TIMEOUT, None)
            .await
            .map_err(explain_remote)?;
        if !res.output.starts_with("alive") {
            let tail = res.output.strip_prefix("dead").unwrap_or(&res.output).trim();
            return Err(InstallFailure(format!(
                "the program stopped right after it started: {tail}"
            )));
        }
        let auto = self
            .parts
            .ssh
            .run(
                &HelperAutostart::install_script(&ctx.plan.options.box_dir),
                &ctx.target,
                &ctx.credentials,
                STEP_TIMEOUT,
                None,
            )
            .await
            .map_err(explain_remote)?;
        let answer = HelperAutostart::result(&auto.output);
        let sentence = HelperAutostart::install_sentence(
            answer,
            HelperAutostart::is_mac(&auto.output),
            &ctx.target.user,
        );
        Ok(format!(
            "Running; it listens only on 127.0.0.1:{} of that computer. {sentence}",
            ctx.plan.options.agent_port
        ))
    }

    async fn add_key(
        &self,
        planned: &PlannedStep,
        ctx: &InstallContext,
    ) -> Result<RemoteKey, InstallFailure> {
        let key = self
            .parts
            .ssh
            .machine_key(&ctx.plan.options.name)
            .map_err(explain_remote)?;
        let line = PlanScripts::key_line(&key.public_key, &ctx.plan.options);
        self.run_script(planned, ctx, Some(&line)).await?;
        Ok(key)
    }

    fn record_machine(&self, ctx: &InstallContext, key: Option<&RemoteKey>) -> Result<(), InstallFailure> {
        let options = &ctx.plan.options;
        let record = RemoteMachine {
            machine: options.name.clone(),
            host: ctx.target.host.clone(),
            ssh_port: ctx.target.port,
            ssh_user: ctx.target.user.clone(),
            fingerprint: ctx.fingerprint.clone(),
            level: options.level.raw_value().to_owned(),
            box_dir: options.box_dir.clone(),
            ssh_directory: options.ssh_directory.clone(),
            agent_port: options.agent_port,
            engine: options.engine.clone(),
            key_name: key.map(|k| k.name.clone()),
            key_file: key.map(|_| format!("{}/authorized_keys", options.ssh_directory)),
            key_marker: key.map(|_| PlanScripts::key_marker(&options.name)),
            key_file_created: key.is_some() && !ctx.before.key_file_existed,
            ssh_dir_created: key.is_some() && !ctx.before.ssh_dir_existed,
        };
        self.parts
            .remote_machines
            .save(&record, self.parts.clock.now_secs())
            .map_err(|e| InstallFailure(format!("could not record machine: {e}")))?;
        let _ = self.parts.machines.set_ip(&options.name, &ctx.address);
        Ok(())
    }

    async fn open_tunnel(&self, name: &str) -> Result<String, InstallFailure> {
        let record = self
            .parts
            .remote_machines
            .get(name)
            .ok()
            .flatten()
            .ok_or_else(|| InstallFailure("the machine was not recorded".to_owned()))?;
        let agent_port = record.agent_port;
        self.parts.tunnels.ensure(record);
        if !self
            .parts
            .tunnels
            .wait_until_connected(name, TUNNEL_WAIT_SECONDS)
            .await
        {
            return Err(InstallFailure(
                "MetaService was installed, but the tunnel to it did not open. Check that SSH to that computer still works, or remove the machine and try again.".to_owned(),
            ));
        }
        Ok(format!(
            "Open: commands for this machine go through an SSH tunnel to 127.0.0.1:{agent_port} there."
        ))
    }

    async fn wait_until_online(&self, name: &str) -> Result<String, InstallFailure> {
        for _ in 0..ONLINE_POLL_SECONDS {
            if let Ok(machine) = self.parts.machines.get(name, self.parts.clock.now_secs()) {
                if machine.state != "offline" {
                    return Ok("The machine reported in.".to_owned());
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Err(InstallFailure(format!(
            "MetaService was installed, but the machine did not report in within {ONLINE_POLL_SECONDS} seconds. Look at logs/agent.log in its box, or remove the machine and try again."
        )))
    }

    async fn roll_back(&self, ctx: &InstallContext, name: &str, added: &Added) -> String {
        if !added.box_started || added.recorded {
            return String::new();
        }
        let options = &ctx.plan.options;
        let _ = self.parts.machines.remove(name);
        let _ = self.parts.settings.remove(name);
        let key = added.key.as_ref().map(|_| RemovedKey {
            file: format!("{}/authorized_keys", options.ssh_directory),
            marker: PlanScripts::key_marker(name),
            file_created: !ctx.before.key_file_existed,
            directory_created: !ctx.before.ssh_dir_existed,
        });
        let script = PlanScripts::remove_script(&options.box_dir, key.as_ref(), true);
        let ok = self
            .parts
            .ssh
            .run(&script, &ctx.target, &ctx.credentials, STEP_TIMEOUT, None)
            .await
            .is_ok_and(|r| r.status == 0);
        if !ok {
            return format!(
                " Taking back what was added did not work: remove the folder {} on that computer by hand.",
                options.box_dir
            );
        }
        let _ = self.parts.ssh.machine_key_remove(name).await;
        " Everything that was added has been taken away again.".to_owned()
    }

    fn mark(&self, id: &str, step_id: &str, state: InstallState, detail: Option<String>) {
        let mut guard = self.state.lock();
        let Some(job) = guard.jobs.get_mut(id) else {
            return;
        };
        if let Some(step) = job.steps.iter_mut().find(|s| s.id == step_id) {
            step.state = state;
            step.detail = detail;
        }
    }

    fn finish(&self, id: &str, state: InstallState, error: Option<String>) {
        let mut guard = self.state.lock();
        if let Some(job) = guard.jobs.get_mut(id) {
            job.state = state;
            job.error = error;
        }
        guard.active = None;
    }
}

fn make_plan(
    choices: &InstallChoices,
    home: &str,
    is_mac: bool,
    root_url: &str,
    reverse_port: Option<i64>,
    config: &RootConfig,
    binary_size: Option<u64>,
) -> Result<InstallPlan, RemoteFailure> {
    let engine = config
        .remote_engine
        .as_deref()
        .unwrap_or(if is_mac { "apple" } else { "incus" });
    let mut options = choices.options(home, engine, root_url).map_err(|e| match e {
        RemoteInstallError::NotAvailable(why) => RemoteFailure::BadOptions(why),
        _ => RemoteFailure::BadOptions("the name, a path or the port is not valid".to_owned()),
    })?;
    options.reverse_port = reverse_port;
    InstallPlan::make(options, binary_size).map_err(|e| match e {
        RemoteInstallError::NotAvailable(why) => RemoteFailure::BadOptions(why),
        _ => RemoteFailure::BadOptions("the name, a path or the port is not valid".to_owned()),
    })
}

fn require_ok(result: &SshResult, what: &str) -> Result<(), InstallFailure> {
    if result.status == 0 {
        return Ok(());
    }
    if let Some(line) = result.output.lines().find(|l| l.starts_with("ms-error:")) {
        return Err(InstallFailure(
            line.trim_start_matches("ms-error:").trim().to_owned(),
        ));
    }
    let failure = RemoteFailure::from_ssh(&result.errors, result.status, None);
    if !matches!(failure, RemoteFailure::NoAnswer) {
        return Err(explain_remote(failure));
    }
    let tail: String = result.errors.chars().rev().take(200).collect::<String>().chars().rev().collect();
    Err(InstallFailure(format!("{what} did not work: {}", tail.trim())))
}

fn explain_remote(failure: RemoteFailure) -> InstallFailure {
    InstallFailure(failure.api().message)
}

fn new_install_id() -> String {
    let mut bytes = [0u8; 5];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("ri-{}", hex::encode(bytes))
}
