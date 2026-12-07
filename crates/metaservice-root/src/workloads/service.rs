//! Workload placement, command dispatch, GPU booking, and command follower (`WorkloadService.swift`).

use crate::agent_client::{AgentCall, AgentClient, AgentReply};
use crate::apps::AppService;
use crate::external_services::ExternalServicesService;
use crate::http::ApiFailure;
use axum::http::StatusCode;
use ms_core::{Clock, Tokens};
use parking_lot::Mutex;
use root_core::{
    AppCatalog, Capabilities as CoreCapabilities, CpuSettings, CreateWorkloadOperatorRequest,
    GpuBookingRefusal, GpuRoom as CoreGpuRoom, HelperCreateBody, HelperImage, HelperImagesAnswer,
    ImageCatalog, JobState, MachineImagesReply, Placement, PlacementError, PlacementMachine,
    PlacementRefusal, PlacementWish,
};
use root_store::{
    AuditStore, CommandRow, CommandStore, GpuBooking, GpuBookingError, GpuBookingStore,
    GpuRoom as StoreGpuRoom, MachineError, MachineStore, MachineSummary, SshKeyStore,
    VmOriginInput, VmOriginKind, VmOriginStore,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const APP_PARAM: &str = "app";
pub(crate) const ORIGIN_AT_PARAM: &str = "origin_at";
const OFFLINE_STATE: &str = "offline";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadAction {
    Start,
    Stop,
    Delete,
}

impl WorkloadAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug)]
pub enum WorkloadError {
    Api(ApiFailure),
    Placement(PlacementRefusal),
    GpuBooking(GpuBookingRefusal),
}

impl From<ApiFailure> for WorkloadError {
    fn from(err: ApiFailure) -> Self {
        Self::Api(err)
    }
}

impl From<root_store::DatabaseError> for WorkloadError {
    fn from(err: root_store::DatabaseError) -> Self {
        Self::Api(ApiFailure::from(err))
    }
}

impl From<PlacementError> for WorkloadError {
    fn from(err: PlacementError) -> Self {
        match err {
            PlacementError::Placement(refusal) => Self::Placement(refusal),
            PlacementError::GpuBooking(refusal) => Self::GpuBooking(refusal),
        }
    }
}

pub struct WorkloadParts {
    pub machines: MachineStore,
    pub commands: CommandStore,
    pub audit: AuditStore,
    pub client: AgentClient,
    pub clock: Arc<dyn Clock>,
    pub ssh_keys: SshKeyStore,
    pub apps: AppService,
    pub gpu_bookings: GpuBookingStore,
    pub origins: VmOriginStore,
}

#[derive(Clone)]
pub struct WorkloadService {
    pub(crate) machines: MachineStore,
    pub(crate) commands: CommandStore,
    pub(crate) audit: AuditStore,
    pub(crate) client: AgentClient,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ssh_keys: SshKeyStore,
    pub(crate) apps: AppService,
    pub(crate) gpu_bookings: GpuBookingStore,
    pub(crate) origins: VmOriginStore,
    creating: Arc<Mutex<()>>,
    deleting: Arc<Mutex<()>>,
}

impl WorkloadService {
    pub fn new(parts: WorkloadParts) -> Self {
        Self {
            machines: parts.machines,
            commands: parts.commands,
            audit: parts.audit,
            client: parts.client,
            clock: parts.clock,
            ssh_keys: parts.ssh_keys,
            apps: parts.apps,
            gpu_bookings: parts.gpu_bookings,
            origins: parts.origins,
            creating: Arc::new(Mutex::new(())),
            deleting: Arc::new(Mutex::new(())),
        }
    }

    pub async fn create(
        &self,
        actor: &str,
        request: CreateWorkloadOperatorRequest,
        origin: VmOriginInput,
    ) -> Result<CommandRow, WorkloadError> {
        if AppCatalog::is_app(&request.bundle) {
            let now = self.clock.now_secs();
            let candidate = Placement::choose(&self.candidates(now)?, &wish_of(&request))?;
            self.require_app_available(&candidate, &request.bundle).await?;
        }
        let (machine, id) = self.reserve(actor, &request, &origin)?;
        let saved_default = self
            .machines
            .get(&machine, self.clock.now_secs())
            .ok()
            .and_then(|m| m.settings)
            .and_then(|s| s.vm_image);
        let body = HelperCreateBody::make(
            &id,
            &request,
            saved_default.as_deref(),
            ImageCatalog::entries(),
        );
        self.send(&id, &machine, "POST", "/v1/workloads", Some(Value::Object(body)), None).await
    }

    async fn require_app_available(&self, machine: &str, bundle: &str) -> Result<(), WorkloadError> {
        let call = AgentCall {
            timeout: Some(std::time::Duration::from_secs(10)),
            ..Default::default()
        };
        let answer = match self.client.call(machine, "GET", "/v1/images", call).await {
            Ok(reply) if reply.status == 404 => HelperImagesAnswer::OldHelper,
            Ok(reply) if reply.status == 200 => match HelperImage::parse(reply.json.as_ref()) {
                Some(images) => HelperImagesAnswer::Answered(images),
                None => HelperImagesAnswer::Unreachable,
            },
            _ => HelperImagesAnswer::Unreachable,
        };
        let merged = MachineImagesReply::merge(&answer, ImageCatalog::entries());
        let Some(entry) = merged.images.into_iter().find(|img| img.id == bundle) else {
            return Ok(());
        };
        if entry.available {
            return Ok(());
        }
        let reason = entry
            .reason
            .unwrap_or_else(|| "image is not available on this machine".to_owned());
        Err(WorkloadError::Api(ApiFailure::conflict("image_not_available", &reason)))
    }

    fn reserve(
        &self,
        actor: &str,
        request: &CreateWorkloadOperatorRequest,
        origin: &VmOriginInput,
    ) -> Result<(String, String), WorkloadError> {
        let _guard = self.creating.lock();
        let now = self.clock.now_secs();
        let machine = Placement::choose(&self.candidates(now)?, &wish_of(request))?;
        let id = new_command_id();
        let mut params = HashMap::new();
        params.insert("name".to_owned(), request.name.clone());
        params.insert("kind".to_owned(), request.kind.clone());
        params.insert("cpu".to_owned(), request.cpu.to_string());
        params.insert("ram_mb".to_owned(), request.ram_mb.to_string());
        params.insert("disk_gb".to_owned(), request.disk_gb.to_string());
        params.insert("gpu_mode".to_owned(), request.gpu_mode.clone());
        if AppCatalog::is_app(&request.bundle) {
            params.insert(APP_PARAM.to_owned(), request.bundle.clone());
        }
        params.extend(origin_to_params(origin));
        params.insert(ORIGIN_AT_PARAM.to_owned(), now.to_string());
        self.book_gpu(&machine, &id, request, now)?;
        if let Err(err) = self.commands.create(&id, &machine, None, "create", &params, actor, now) {
            let _ = self.gpu_bookings.release(&machine, &id);
            return Err(WorkloadError::from(err));
        }
        let detail = create_detail(request, &id);
        self.audit.record(actor, "workload.create", Some(&machine), &detail, now)?;
        Ok((machine, id))
    }

    fn book_gpu(
        &self,
        machine_id: &str,
        command_id: &str,
        request: &CreateWorkloadOperatorRequest,
        now: i64,
    ) -> Result<(), WorkloadError> {
        let Some(gb) = request.gpu_memory_gb else {
            return Ok(());
        };
        let machine = self.get_machine(machine_id, now)?;
        let room = self.gpu_room_store(&machine);
        match self.gpu_bookings.book(machine_id, command_id, gb, &room, now) {
            Ok(()) => Ok(()),
            Err(GpuBookingError::Refused(r)) => Err(WorkloadError::GpuBooking(GpuBookingRefusal {
                code: r.code,
                message: r.message,
                free_gb: r.free_gb,
            })),
            Err(GpuBookingError::Database(e)) => Err(WorkloadError::from(e)),
        }
    }

    pub async fn act(
        &self,
        actor: &str,
        machine: &str,
        workload: &str,
        action: WorkloadAction,
    ) -> Result<CommandRow, WorkloadError> {
        if action == WorkloadAction::Delete {
            let id = self.reserve_delete(actor, machine, workload)?;
            let path = format!("/v1/workloads/{workload}");
            return self.send(&id, machine, "DELETE", &path, None, Some(&id)).await;
        }
        let known = self.get_machine(machine, self.clock.now_secs())?;
        if !known.workloads.iter().any(|w| w.id == workload) {
            return Err(WorkloadError::Api(ApiFailure::not_found()));
        }
        let id = new_command_id();
        let now = self.clock.now_secs();
        self.commands.create(&id, machine, Some(workload), action.as_str(), &HashMap::new(), actor, now)?;
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        detail.insert("command".to_owned(), id.clone());
        self.audit.record(actor, &format!("workload.{}", action.as_str()), Some(machine), &detail, now)?;
        let path = format!("/v1/workloads/{workload}/{}", action.as_str());
        self.send(&id, machine, "POST", &path, None, Some(&id)).await
    }

    fn reserve_delete(&self, actor: &str, machine: &str, workload: &str) -> Result<String, WorkloadError> {
        let _guard = self.deleting.lock();
        if self.commands.unfinished_delete(machine, workload)?.is_some() {
            return Err(WorkloadError::Api(ApiFailure::conflict(
                "already_deleting",
                "This machine is already being deleted.",
            )));
        }
        let known = self.get_machine(machine, self.clock.now_secs())?;
        if !known.workloads.iter().any(|w| w.id == workload) {
            return Err(WorkloadError::Api(ApiFailure::not_found()));
        }
        let id = new_command_id();
        let now = self.clock.now_secs();
        self.commands.create(&id, machine, Some(workload), "delete", &HashMap::new(), actor, now)?;
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        detail.insert("command".to_owned(), id.clone());
        self.audit.record(actor, "workload.delete", Some(machine), &detail, now)?;
        Ok(id)
    }

    pub fn resume(&self) {
        let Ok(unfinished) = self.commands.unfinished() else {
            return;
        };
        for command in unfinished {
            if !ExternalServicesService::owns(&command) {
                self.follow(command.id, command.machine);
            }
        }
    }

    fn get_machine(&self, id: &str, now: i64) -> Result<MachineSummary, WorkloadError> {
        match self.machines.get(id, now) {
            Ok(m) => Ok(m),
            Err(MachineError::NotFound) => Err(WorkloadError::Api(ApiFailure::not_found())),
            Err(MachineError::Database(e)) => Err(WorkloadError::from(e)),
            Err(_) => Err(WorkloadError::Api(ApiFailure::internal())),
        }
    }

    fn candidates(&self, now: i64) -> Result<Vec<PlacementMachine>, WorkloadError> {
        let list = self.machines.list(now).map_err(|_| WorkloadError::Api(ApiFailure::internal()))?;
        let mut out = Vec::with_capacity(list.len());
        for m in list {
            let promised = self.commands.promised(&m.id).unwrap_or_default();
            let running = m.workloads.iter().filter(|w| matches!(w.state.as_str(), "running" | "provisioning")).count();
            let caps = to_core_caps(m.capabilities.as_ref());
            let at_max = m
                .settings
                .as_ref()
                .and_then(|s| s.vm_max_running)
                .is_some_and(|max| running as i64 >= max);
            let gpu_room = self.gpu_room_core(&m);
            out.push(PlacementMachine {
                id: m.id,
                online: m.state != OFFLINE_STATE,
                capabilities: caps,
                free_ram_mb: (m.free_ram_mb.unwrap_or(0) - promised.ram_mb).max(0),
                free_disk_gb: (m.free_disk_gb.unwrap_or(0) - promised.disk_gb).max(0),
                has_problems: !m.problems.is_empty(),
                at_max_vms: at_max,
                gpu_room,
            });
        }
        Ok(out)
    }

    fn gpu_room_store(&self, machine: &MachineSummary) -> StoreGpuRoom {
        let announces_limit = machine.capabilities.as_ref().map(|c| c.gpu_memory_limit).unwrap_or(false);
        let first_mb = machine.gpu.first().and_then(|g| g.memory_mb);
        let total_gb = GpuBooking::total_gb_from_first_memory_mb(first_mb);
        let booked_gb = self.gpu_bookings.total_booked(&machine.id).unwrap_or(0);
        StoreGpuRoom { announces_limit, total_gb, booked_gb }
    }

    fn gpu_room_core(&self, machine: &MachineSummary) -> CoreGpuRoom {
        let r = self.gpu_room_store(machine);
        CoreGpuRoom { announces_limit: r.announces_limit, total_gb: r.total_gb, booked_gb: r.booked_gb }
    }

    async fn send(
        &self,
        id: &str,
        machine: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        command_id: Option<&str>,
    ) -> Result<CommandRow, WorkloadError> {
        let call = AgentCall {
            body,
            command_id: command_id.map(str::to_owned),
            ..Default::default()
        };
        let reply = match self.client.call(machine, method, path, call).await {
            Ok(r) => r,
            Err(_) => {
                let mut res = HashMap::new();
                res.insert("error".to_owned(), "the machine could not be reached".to_owned());
                let _ = self.finish(id, JobState::FAILED, &res);
                return Err(WorkloadError::Api(ApiFailure::new(
                    StatusCode::BAD_GATEWAY,
                    "machine_unreachable",
                    "the machine could not be reached",
                )));
            }
        };
        if reply.status != 202 {
            return Err(self.refused(id, &reply)?);
        }
        self.commands.update(id, JobState::RUNNING, None, self.clock.now_secs())?;
        self.follow(id.to_owned(), machine.to_owned());
        self.commands.get(id)?.ok_or_else(|| WorkloadError::Api(ApiFailure::internal()))
    }

    fn refused(&self, id: &str, reply: &AgentReply) -> Result<WorkloadError, WorkloadError> {
        let err_obj = reply.json.as_ref().and_then(|v| v.get("error")).and_then(|e| e.as_object());
        let msg = err_obj
            .and_then(|o| o.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("the machine refused");
        let mut res = HashMap::new();
        res.insert("error".to_owned(), msg.to_owned());
        let _ = self.finish(id, JobState::FAILED, &res);
        if reply.status != 409 {
            return Ok(WorkloadError::Api(ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "machine_refused",
                "the machine refused the request",
            )));
        }
        let Some(obj) = err_obj else {
            return Ok(WorkloadError::Api(ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "machine_refused",
                "the machine refused the request",
            )));
        };
        let resource = obj.get("resource").and_then(|v| v.as_str());
        let needed = obj.get("needed").and_then(|v| v.as_i64());
        let free = obj.get("free").and_then(|v| v.as_i64());
        let (Some(resource), Some(needed), Some(free)) = (resource, needed, free) else {
            return Ok(WorkloadError::Api(ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "machine_refused",
                "the machine refused the request",
            )));
        };
        let code = obj.get("code").and_then(|v| v.as_str()).unwrap_or("not_enough_room");
        Ok(WorkloadError::Placement(PlacementRefusal {
            code: code.to_owned(),
            message: msg.to_owned(),
            resource: resource.to_owned(),
            needed,
            free,
        }))
    }
}

fn wish_of(req: &CreateWorkloadOperatorRequest) -> PlacementWish {
    PlacementWish {
        kind: req.kind.clone(),
        gpu_mode: req.gpu_mode.clone(),
        ram_mb: req.ram_mb,
        disk_gb: req.disk_gb,
        only_machine: req.machine.clone(),
        gpu_memory_gb: req.gpu_memory_gb,
        cpu_sockets: req.cpu_sockets,
        cpu_type: req.cpu_type.clone(),
        cpu_flags: req.cpu_flags.clone(),
        cpu_limit_percent: req.cpu_limit_percent,
    }
}

fn create_detail(req: &CreateWorkloadOperatorRequest, command: &str) -> HashMap<String, String> {
    let mut detail = HashMap::new();
    detail.insert("name".to_owned(), req.name.clone());
    detail.insert("command".to_owned(), command.to_owned());
    if let Some(gb) = req.gpu_memory_gb {
        detail.insert("gpu_memory_gb".to_owned(), gb.to_string());
    }
    if let Some(s) = req.cpu_sockets {
        detail.insert("cpu_sockets".to_owned(), s.to_string());
    }
    if let Some(t) = &req.cpu_type {
        detail.insert("cpu_type".to_owned(), t.clone());
    }
    if let Some(f) = &req.cpu_flags {
        detail.insert("cpu_flags".to_owned(), CpuSettings::flags_text(f));
    }
    if let Some(p) = req.cpu_limit_percent {
        detail.insert("cpu_limit_percent".to_owned(), p.to_string());
    }
    detail
}

fn to_core_caps(caps: Option<&root_store::Capabilities>) -> Option<CoreCapabilities> {
    let c = caps?;
    Some(CoreCapabilities {
        vm: c.vm,
        container: c.container,
        gpu_in_vm: c.gpu_in_vm,
        gpu_in_container: c.gpu_in_container,
        gpu_memory_limit: c.gpu_memory_limit,
        cpu_models: c.cpu_models.clone(),
        cpu_topology: c.cpu_topology,
        cpu_flags: c.cpu_flags.clone(),
        cpu_limit: c.cpu_limit,
        terminal: c.terminal,
        sandbox: c.sandbox,
        security: c.security,
    })
}

fn origin_to_params(origin: &VmOriginInput) -> HashMap<String, String> {
    let mut map = HashMap::new();
    map.insert("origin_kind".to_owned(), origin.kind.as_str().to_owned());
    map.insert("origin_actor".to_owned(), origin.actor.clone());
    if let Some(ip) = &origin.source_ip {
        map.insert("origin_source_ip".to_owned(), ip.clone());
    }
    map
}

pub(crate) fn origin_from_params(params: &HashMap<String, String>) -> Option<VmOriginInput> {
    let kind = VmOriginKind::from_raw(params.get("origin_kind")?)?;
    let actor = params.get("origin_actor")?.clone();
    Some(VmOriginInput {
        kind,
        actor,
        person_id: None,
        person_name: None,
        token_id: None,
        token_prefix: None,
        client_name: None,
        client_version: None,
        source_ip: params.get("origin_source_ip").cloned(),
        request_id: None,
    })
}

fn new_command_id() -> String {
    let suffix: String = Tokens::random_with_bytes(9)
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    format!("rc-{suffix}")
}
