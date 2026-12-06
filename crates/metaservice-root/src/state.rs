//! Shared services: what every route group reads. Other modules compose on top of this.

use crate::agent_client::AgentClient;
use crate::bundle_service::{BundleInstaller, NoopBundleInstaller};
use crate::config::RootConfig;
use crate::helper_update::HelperUpdateService;
use crate::join_share::JoinShareHub;
use crate::remote::install_service::RemoteInstallParts;
use crate::remote::{
    AgentBuildOffers, RemoteFixService, RemoteInstallService, RemoteService, RemoteSsh, SshBins,
    SshHelperUpdater, TunnelPorts, TunnelSupervisor,
};
use crate::setup_gate::SetupGate;
use crate::ssh_key_service::SshKeyService;
use ms_core::{Clock, SecretBox, Throttle};
use root_store::{
    AdminStore, AuditStore, BundleStore, ChatAccessStore, CommandStore, Database, EnrollmentStore,
    MachineSettingsStore, MachineStore, NotificationStore, RemoteKeyStore, RemoteMachineStore,
    SessionStore, SshKeyStore, VmOriginStore,
};
use std::path::PathBuf;
use std::sync::Arc;

pub const SECRET_KEY_FILE: &str = "secret.key";
const DEFAULT_BUNDLE_DIR: &str = "state/bundles";

pub struct Services {
    pub config: RootConfig,
    pub database: Database,
    pub security_database: Database,
    pub secret_box: Arc<SecretBox>,
    pub clock: Arc<dyn Clock>,
    pub throttle: Throttle,
    pub setup_gate: SetupGate,
    pub admin: AdminStore,
    pub sessions: SessionStore,
    pub audit: AuditStore,
    pub machines: MachineStore,
    pub remote_machines: RemoteMachineStore,
    pub commands: CommandStore,
    pub notifications: NotificationStore,
    pub origins: VmOriginStore,
    pub bundles: BundleStore,
    pub chat_access: ChatAccessStore,
    pub machine_settings: MachineSettingsStore,
    pub agent_client: AgentClient,
    pub bundle_installer: Arc<dyn BundleInstaller>,
    pub helper_update: HelperUpdateService,
    pub ssh_keys: SshKeyService,
    pub join_share: JoinShareHub,
    pub remote_ssh: Arc<RemoteSsh>,
    pub tunnel_ports: Arc<TunnelPorts>,
    pub tunnels: Arc<TunnelSupervisor>,
    pub remote: RemoteService,
    pub remote_fix: RemoteFixService,
    pub remote_installs: Arc<RemoteInstallService>,
}

pub type AppState = Arc<Services>;

impl Services {
    /// Builds the services from already-opened (and migrated) databases.
    pub fn new(
        config: RootConfig,
        database: Database,
        security_database: Database,
        secret_box: SecretBox,
        clock: Arc<dyn Clock>,
        setup_gate: SetupGate,
    ) -> Self {
        Self::new_with_ssh_bins(
            config,
            database,
            security_database,
            secret_box,
            clock,
            setup_gate,
            SshBins::default(),
        )
    }

    /// Builds the services with custom SSH binary paths (used by tests with shim scripts).
    pub fn new_with_ssh_bins(
        config: RootConfig,
        database: Database,
        security_database: Database,
        secret_box: SecretBox,
        clock: Arc<dyn Clock>,
        setup_gate: SetupGate,
        ssh_bins: SshBins,
    ) -> Self {
        let secret_box = Arc::new(secret_box);
        let throttle = Throttle::with_clock(clock.clone());
        let admin = AdminStore::new(database.clone());
        let sessions = SessionStore::new(database.clone());
        let audit = AuditStore::new(database.clone());
        let machines = MachineStore::new(database.clone());
        let enrollments = EnrollmentStore::new(database.clone());
        let remote_keys = RemoteKeyStore::new(database.clone());
        let remote_machines = RemoteMachineStore::new(database.clone());
        let commands = CommandStore::new(database.clone());
        let notifications = NotificationStore::new(database.clone());
        let signer_box = secret_box.clone();
        let origins = VmOriginStore::new(database.clone(), move |text| {
            signer_box.signature(text, "vm-origin")
        });
        let bundle_dir = config
            .bundle_directory
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_BUNDLE_DIR));
        let bundles = BundleStore::new(database.clone(), bundle_dir);
        let chat_access = ChatAccessStore::new(database.clone());
        let machine_settings = MachineSettingsStore::new(database.clone());
        let ssh_key_store = SshKeyStore::new(database.clone());

        let tunnel_ports = Arc::new(TunnelPorts::new());
        let agent_client = AgentClient::new(
            machines.clone(),
            secret_box.clone(),
            tunnel_ports.clone(),
        );
        let remote_ssh = Arc::new(RemoteSsh::with_bins(
            config.clone(),
            clock.clone(),
            remote_keys,
            secret_box.clone(),
            Throttle::with_clock(clock.clone()),
            ssh_bins,
        ));
        let tunnels = Arc::new(TunnelSupervisor::new(
            remote_ssh.clone(),
            remote_machines.clone(),
            tunnel_ports.clone(),
            clock.clone(),
        ));
        let remote = RemoteService::new(
            remote_ssh.clone(),
            config.clone(),
            audit.clone(),
            clock.clone(),
            remote_machines.clone(),
        );
        let remote_fix = RemoteFixService::new(
            remote_ssh.clone(),
            config.clone(),
            audit.clone(),
            clock.clone(),
            remote_machines.clone(),
        );
        let remote_installs = Arc::new(RemoteInstallService::new(RemoteInstallParts {
            config: config.clone(),
            clock: clock.clone(),
            ssh: remote_ssh.clone(),
            machines: machines.clone(),
            enrollments,
            audit: audit.clone(),
            remote_machines: remote_machines.clone(),
            settings: machine_settings.clone(),
            chat_access: chat_access.clone(),
            tunnels: tunnels.clone(),
            client: agent_client.clone(),
        }));

        let helper_update = HelperUpdateService::new(
            clock.clone(),
            machines.clone(),
            remote_machines.clone(),
            commands.clone(),
            audit.clone(),
            Throttle::with_clock(clock.clone()),
            agent_client.clone(),
            Arc::new(AgentBuildOffers::new(config.clone())),
            Arc::new(SshHelperUpdater::new(remote_ssh.clone())),
        );
        let ssh_keys = SshKeyService::new(
            machines.clone(),
            remote_machines.clone(),
            ssh_key_store,
            audit.clone(),
            agent_client.clone(),
            clock.clone(),
        );
        let join_share = JoinShareHub::new(
            config.join_share_admin_url.clone(),
            config.join_share_admin_key_file.clone(),
        );

        Self {
            config,
            database,
            security_database,
            secret_box,
            clock,
            throttle,
            setup_gate,
            admin,
            sessions,
            audit,
            machines,
            remote_machines,
            commands,
            notifications,
            origins,
            bundles,
            chat_access,
            machine_settings,
            agent_client,
            bundle_installer: Arc::new(NoopBundleInstaller),
            helper_update,
            ssh_keys,
            join_share,
            remote_ssh,
            tunnel_ports,
            tunnels,
            remote,
            remote_fix,
            remote_installs,
        }
    }

    pub fn now(&self) -> i64 {
        self.clock.now_secs()
    }
}
