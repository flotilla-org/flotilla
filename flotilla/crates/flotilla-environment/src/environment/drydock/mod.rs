//! Provider-neutral Drydock adapter. The composition root owns drydock's
//! daemon; this adapter accepts the same ProviderApi for embedded and
//! socket-backed use.
//!
//! Drydock owns each vessel's connections (ADR 0070, drydock#132): the adapter
//! asks it for standing exposures and connects to the local sockets they give.
//! It never holds a vessel key, opens SSH or names a provider; of a reach it
//! reads only its kind, to know whether drydock relays the agent connection itself.
pub mod api;
mod connector;
mod crew_user;
mod exposures;
#[cfg(test)]
mod memory;
mod observations;
mod power;
mod room;
mod vessel_agent;
use super::{
    agent::{client::AgentLink, AgentRunner},
    vessel_ops::UnavailableAgent,
    *,
};
pub use api::ProviderApi;
use api::{self as wire, ApiError};
use flotilla_protocol::provider::{AgentConnectionReport, Room, RoomAsk, VesselAsk};
use flotilla_resources::HostImageAction;
use futures::StreamExt;
pub use observations::{Connection, Listing};
use power::DrydockPower;
use std::{collections::BTreeMap, sync::RwLock, time::Duration};

/// Where the guest's agent, lab service and users' homes are.
struct GuestLayout {
    /// The agent's socket.
    agent: PathBuf,
    /// The port the lab service's name answers on.
    lab_port: u16,
    /// Holds the homes made for users their image gives none.
    homes: PathBuf,
}

impl Default for GuestLayout {
    fn default() -> Self {
        Self { agent: "/run/drydock/agent.sock".into(), lab_port: 443, homes: "/home".into() }
    }
}
/// The lab service's name inside the guest.
const LAB_HOSTNAME: &str = "forgejo.lab.flotilla.work";
/// The name a vessel reaches flotillad's HTTP by.
const CONTROLLER_HOSTNAME: &str = "flotillad.internal";
const HOME: &str = "HOME";
/// How long one agent connection may take, the vessel's boot included.
const AGENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the stream is waited for to report what drydockd already answered that it did.
const REPORTED_WITHIN: Duration = Duration::from_secs(30);

/// How much of a device's memory a look at it asks for: enough to list what the card can do.
const LOOK_BYTES: u64 = 256 << 20;

/// What drydock last declared for this instance, with the versions it reported.
#[derive(Clone)]
struct Declared {
    declaration: wire::ProviderDeclaration,
    host_version: String,
    /// `None` when drydock does not list the instance's module among those it loads.
    module_version: Option<String>,
}

pub struct DrydockEnvironmentProvider {
    api: Arc<dyn ProviderApi>,
    link: Arc<dyn AgentLink>,
    instance: String,
    module: String,
    publication: Option<(tokio::sync::watch::Receiver<Option<String>>, String)>,
    lab_reach: Option<(String, u16)>,
    capture: Option<InstanceCapture>,
    guest: GuestLayout,
    agent_timeout: Duration,
    owner: Arc<()>,
    declared: RwLock<Option<Declared>>,
    provision_locks: std::sync::Mutex<HashMap<EnvironmentId, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    observations: std::sync::OnceLock<observations::Hub>,
    room: std::sync::OnceLock<room::Reports>,
    active: tokio::sync::Mutex<HashMap<EnvironmentId, std::sync::Weak<DrydockEnvironment>>>,
    resume_tokens: power::ResumeTokens,
    /// Held by a look at the instance's devices until its vessel is gone, and by work that asks
    /// for them as it is provisioned, so that no look has a crew refused.
    looking: Arc<tokio::sync::Mutex<()>>,
}
/// An item for each change of `watched` from now.
fn ticks<T: Send + Sync + 'static>(mut watched: tokio::sync::watch::Receiver<T>) -> futures::stream::BoxStream<'static, ()> {
    watched.mark_unchanged();
    futures::stream::unfold(watched, |mut watched| async move { watched.changed().await.ok().map(|()| ((), watched)) }).boxed()
}
impl DrydockEnvironmentProvider {
    /// The instance's events, followed from the first use.
    fn observations(&self) -> &observations::Hub {
        self.observations.get_or_init(|| observations::Hub::of(Connection::start(self.api.clone()), &self.instance))
    }
    /// An instance served by `api`, whose vessels' agents are reached through `link`.
    pub fn new(api: Arc<dyn ProviderApi>, link: Arc<dyn AgentLink>, instance: String, module: String) -> Self {
        Self {
            api,
            link,
            instance,
            module,
            publication: None,
            lab_reach: None,
            capture: None,
            guest: GuestLayout::default(),
            agent_timeout: AGENT_CONNECT_TIMEOUT,
            owner: Arc::new(()),
            declared: RwLock::new(None),
            provision_locks: Default::default(),
            observations: Default::default(),
            room: Default::default(),
            active: Default::default(),
            resume_tokens: Default::default(),
            looking: Default::default(),
        }
    }
    /// Hears of the instance on `connection`, which is to the drydockd that serves it, in place of one
    /// of its own.
    pub fn with_connection(mut self, connection: Arc<Connection>) -> Self {
        self.observations = observations::Hub::of(connection, &self.instance).into();
        self
    }
    /// Where the guest's agent listens, for a stand-in vessel that is not a
    /// drydock guest.
    pub fn with_guest_agent_socket(mut self, socket: PathBuf) -> Self {
        self.guest.agent = socket;
        self
    }
    /// The port the lab service's name answers on in the guest, for a
    /// stand-in vessel that is not a drydock guest.
    pub fn with_guest_lab_port(mut self, port: u16) -> Self {
        self.guest.lab_port = port;
        self
    }
    /// Where a user its image gives no home gets one, for a stand-in vessel that is not a
    /// drydock guest.
    pub fn with_guest_homes(mut self, homes: PathBuf) -> Self {
        self.guest.homes = homes;
        self
    }
    /// How long one agent connection may take, the vessel's boot included.
    pub fn with_agent_timeout(mut self, timeout: Duration) -> Self {
        self.agent_timeout = timeout;
        self
    }
    /// The drydockd serving this instance, by the publication its API is named by: its scope, which
    /// may become known later, and its name.
    pub fn with_publication(mut self, publication: Option<(tokio::sync::watch::Receiver<Option<String>>, String)>) -> Self {
        self.publication = publication;
        self
    }
    /// Runs this instance's vessels captured.
    pub fn with_capture(mut self, capture: Option<InstanceCapture>) -> Self {
        self.capture = capture;
        self
    }
    pub fn with_lab_reach(mut self, reach: Option<(String, u16)>) -> Self {
        self.lab_reach = reach;
        self
    }
    /// The instance as drydock declares it. A daemon reports an instance its
    /// host cannot serve with the reason, and conservative capabilities.
    async fn declaration(&self) -> Result<wire::ProviderDeclaration, ApiError> {
        let hello = self.api.hello().await?;
        if !hello.compatible {
            return Err(ApiError::Other("drydock protocol version mismatch".into()));
        }
        let declaration = match self.api.provider(&self.instance).await {
            Ok(declaration) => declaration,
            Err(error) if error.is_not_found() => return Err(ApiError::Other("instance absent from drydock".into())),
            Err(error) => return Err(error),
        };
        let module_version = hello.loadable_modules.iter().find(|m| m.name == declaration.module).map(|m| m.version.clone());
        *self.declared.write().expect("declaration lock") =
            Some(Declared { declaration: declaration.clone(), host_version: hello.host_version, module_version });
        Ok(declaration)
    }
    /// A handle for `environment`. A provisioned handle, which says what it `mounted`, gets an
    /// agent; an inventory handle has none.
    fn handle(
        &self,
        environment: wire::Environment,
        image: String,
        env: BTreeMap<String, String>,
        mounted: Option<Vec<String>>,
    ) -> Result<Arc<DrydockEnvironment>, String> {
        let label = environment.label.as_ref().ok_or("unlabelled backing cannot be adopted")?;
        let declared = self.declared.read().expect("declaration lock").clone().ok_or("drydock has not declared this instance")?;
        let capabilities = capabilities(&declared.declaration);
        let id = EnvironmentId::new(label.clone());
        let platform = environment.platform.ok_or("guest platform unknown in recorded drydock environment")?;
        let report = Arc::new(std::sync::Mutex::new(None));
        let exposures = exposures::Exposures { api: self.api.clone(), instance: self.instance.clone(), backing: environment.id.clone() };
        let agent = mounted.is_some().then(|| {
            let connector = connector::DrydockAgentConnector {
                link: self.link.clone(),
                exposures: exposures.clone(),
                module: self.module.clone(),
                socket: self.guest.agent.clone(),
                timeout: self.agent_timeout,
                platform: platform.clone(),
                report: report.clone(),
                relayed: Default::default(),
            };
            // Attach sockets are drydock's exposures, never this runner's forwards.
            Arc::new(AgentRunner::without_attach_forwards(Arc::new(connector)))
        });
        let switch = Arc::new(power::Switch::new(
            self.api.clone(),
            self.instance.clone(),
            environment.id.clone(),
            &declared.declaration.capabilities,
            self.resume_tokens.clone(),
        ));
        let power = DrydockPower::new(Arc::clone(&switch), &declared.declaration.capabilities, agent.clone()).map(Arc::new);
        let watched = id.clone();
        Ok(Arc::new(DrydockEnvironment {
            api: self.api.clone(),
            instance: self.instance.clone(),
            id,
            descriptor: flotilla_resources::EnvironmentProviderDescriptor {
                instance: self.instance.clone(),
                kind: self.kind(),
                image_digest: image.clone(),
                host_version: declared.host_version,
                module_version: declared.module_version,
                capabilities: capabilities.clone(),
                agent_connection: None,
                mounted: mounted.unwrap_or_default(),
            },
            watch: self.observations().watch(environment.id.clone(), watched),
            backing: environment.id,
            image: ImageId::new(image),
            env: RwLock::new(env),
            capabilities,
            exposures,
            created_for_setup: std::sync::atomic::AtomicBool::new(false),
            agent,
            switch,
            power,
            report,
            resources_unstated: Default::default(),
            look: Default::default(),
        }))
    }

    /// The backing `request` provisions for `id`, and whether it created it.
    async fn provision_backing(
        &self,
        id: &EnvironmentId,
        request: &wire::ProvisionRequest,
    ) -> Result<(bool, wire::Environment), EnvironmentProvisionError> {
        match self.api.provision(&self.instance, request).await {
            Ok(wire::Provisioned::Created(environment)) => Ok((true, environment)),
            Ok(wire::Provisioned::Existing(environment)) => Ok((false, environment)),
            // A backing this label names, whose key drydock does not hold (one an
            // earlier generation provisioned with its own key), keeps its work.
            Err(wire::ProvisionError { error: ApiError::Protocol { kind: wire::ProtocolErrorKind::Refused, reason, .. }, .. })
                if self.list_backings().await.is_ok_and(|backings| backings.iter().any(|b| &b.environment_id == id)) =>
            {
                Err(EnvironmentProvisionError::RetryAdoption(format!("drydock refused to adopt the existing backing: {reason}")))
            }
            // Drydock itself answered, of an environment it made.
            Err(error @ wire::ProvisionError { error: ApiError::Protocol { .. }, left: wire::Left::Made { .. } })
                if unanswered(&error.error) =>
            {
                Err(EnvironmentProvisionError::NotUp(error.to_string()))
            }
            Err(error) if matches!(error.error, ApiError::Protocol { kind: wire::ProtocolErrorKind::QuotaExhausted, .. }) => {
                Err(EnvironmentProvisionError::Held(error.to_string()))
            }
            Err(error) => Err(vessel_error(&error.error, error.to_string()).into()),
        }
    }

    /// Whom the vessel's processes run as, before any but the agent's own look-up runs: the
    /// `owner` of its mounts, or the user its image declares. A vessel on its host's own
    /// filesystem runs no image, and keeps its agent's user where that is unprivileged.
    async fn give_user(
        &self,
        handle: &DrydockEnvironment,
        agent: &Arc<AgentRunner>,
        owner: Option<flotilla_resources::EnvironmentUser>,
        image_user: Option<String>,
    ) -> Result<(), EnvironmentProvisionError> {
        if agent.user().is_some() {
            return Ok(());
        }
        let user = match owner {
            Some(owner) => owner,
            None if handle.capabilities.host_filesystem => return Ok(crew_user::unprivileged_agent(agent, &self.instance).await?),
            None => {
                let declared = match image_user {
                    Some(declared) => Some(declared),
                    // The row a provision found by its label may leave out what inspect reports.
                    None => self.api.inspect(&self.instance, &handle.backing).await?.image_user,
                };
                crew_user::declared(agent, handle.image.as_str(), &self.module, declared.as_deref()).await?
            }
        };
        agent.run_as(user);
        Ok(())
    }

    /// The `HOME` of the vessel's processes, given whom they run as; none for a vessel on its
    /// host's own filesystem, whose users' homes are the host's to give.
    async fn home(
        &self,
        handle: &DrydockEnvironment,
        agent: &Arc<AgentRunner>,
        chosen: Option<&str>,
    ) -> Result<Option<String>, VesselError> {
        match agent.user().filter(|_| !handle.capabilities.host_filesystem) {
            Some(user) => crew_user::home(agent, handle.image.as_str(), user, chosen, &self.guest.homes).await.map(Some),
            None => Ok(None),
        }
    }

    /// The lab service, reachable in the vessel where this instance reaches one.
    async fn expose_lab(&self, handle: &DrydockEnvironment) -> Result<(), EnvironmentProvisionError> {
        if let Some((hostname, port)) = &self.lab_reach {
            handle.exposures.outward("lab", lab_request(hostname, *port, self.guest.lab_port)?).await?;
        }
        Ok(())
    }

    /// Held through the complete guest setup of `id`. Different sandboxes must not wait for
    /// another guest's SSH readiness.
    fn set_up_lock(&self, id: &EnvironmentId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.provision_locks.lock().expect("provision locks");
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = locks.get(id).and_then(std::sync::Weak::upgrade).unwrap_or_else(|| Arc::new(tokio::sync::Mutex::new(())));
        locks.insert(id.clone(), Arc::downgrade(&lock));
        lock
    }

    /// Keeps `handle` as `id`'s, so a destroy by backing closes its agent.
    async fn hold(&self, id: EnvironmentId, handle: &Arc<DrydockEnvironment>) {
        let mut active = self.active.lock().await;
        active.retain(|_, handle| handle.strong_count() > 0);
        active.insert(id, Arc::downgrade(handle));
    }

    /// Bring the vessel to what this provision asks: its user and home, its environment, through
    /// the agent, and the lab service reachable. Each step is idempotent, so a
    /// retried provision runs it again; a lab exposure already standing is left as
    /// drydock keeps it. Tools and sockets are the vessel layer's.
    async fn set_up(
        &self,
        handle: &DrydockEnvironment,
        owner: Option<flotilla_resources::EnvironmentUser>,
        image_user: Option<String>,
    ) -> Result<(), EnvironmentProvisionError> {
        let agent = handle.agent.as_ref().ok_or("inventory handle has no vessel agent")?;
        self.give_user(handle, agent, owner, image_user).await?;
        let mut environment = handle.env.read().expect("environment").clone();
        if let Some(home) = self.home(handle, agent, environment.get(HOME).map(String::as_str)).await? {
            environment.insert(HOME.into(), home);
        }
        agent.configure_environment(environment).await?;
        self.expose_lab(handle).await?;
        Ok(own_dir(agent, &handle.capabilities.workspace_root, handle.capabilities.host_filesystem).await?)
    }
}

/// Makes `path` a directory of the vessel's user. An image may ship it as root's; a host's
/// directory is not the vessel's to take.
async fn own_dir(agent: &Arc<AgentRunner>, path: &Path, host_filesystem: bool) -> Result<(), VesselError> {
    ensure_directory(agent, path).await?;
    match host_filesystem {
        true => Ok(()),
        false => agent.own_directory(path).await,
    }
}

/// The lab service, reached from drydock's machine, at its own name inside the
/// guest. TLS stays end to end; the guest receives no reach credential.
fn lab_request(hostname: &str, port: u16, guest_port: u16) -> Result<wire::OutwardRequest, String> {
    if guest_port == 0 {
        return Err("lab service guest port must be nonzero".into());
    }
    Ok(wire::OutwardRequest {
        guest: wire::Guest::Name { name: LAB_HOSTNAME.into(), port: guest_port },
        destination: wire::OutwardDestination::Tcp(format!("{hostname}:{port}")),
    })
}

/// `mkdir -p`: a missing directory is created 0755; an existing one keeps its mode.
async fn ensure_directory(agent: &Arc<AgentRunner>, path: &Path) -> Result<(), VesselError> {
    match VesselAgent::stat(agent, path).await? {
        Some(EntryKind::Directory) => Ok(()),
        None => VesselAgent::create_dir(agent, path, 0o755).await,
        Some(_) => Err(format!("{} is not a directory", path.display()).into()),
    }
}
/// `mount` as drydock takes it.
fn mount(mount: &flotilla_resources::EnvironmentMount) -> wire::Mount {
    wire::Mount {
        storage: wire::Storage::HostPath { path: mount.source_path.clone() },
        target: mount.target_path.clone(),
        read_only: mount.mode == flotilla_resources::EnvironmentMountMode::Ro,
    }
}

/// What a vessel asks of the device `name` for `device_use`. A look asks for a little of it once
/// its total is known and the offer states how an amount is held; until then it takes the whole,
/// which is what finds the total. Work has the whole, by its amount where the instance holds one to
/// a limit, so that the vessel has that limit too.
fn device_request(offer: &wire::ProviderDeclaration, name: String, device_use: DeviceUse) -> wire::DeviceRequest {
    let total = offer.devices.iter().find(|device| device.name == name).and_then(|device| device.memory_bytes);
    let choices = offer.device_choices.as_ref();
    let hold = choices.filter(|choices| choices.overcommit.is_some()).and_then(|choices| choices.hold.as_ref()).map(|hold| hold.default);
    let memory_bytes = total.zip(hold).and_then(|(total, hold)| match device_use {
        DeviceUse::Look => Some(total.min(LOOK_BYTES)),
        DeviceUse::Work => (hold == wire::Hold::Limit).then_some(total),
    });
    wire::DeviceRequest { name, memory_bytes }
}

struct Prepared {
    prepared: wire::Prepared,
    spec: flotilla_resources::CloudSandboxEnvironmentSpec,
}
#[async_trait]
impl EnvironmentProvider for DrydockEnvironmentProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::new(EnvironmentClass::CloudSandbox, &self.module)
    }
    fn capabilities(&self) -> Option<ProviderCapabilities> {
        self.declared.read().expect("declaration lock").as_ref().map(|declared| capabilities(&declared.declaration))
    }
    fn drydock(&self) -> Option<flotilla_protocol::provider::PublicationId> {
        let (scope, name) = self.publication.as_ref()?;
        let scope = scope.borrow().clone()?;
        Some(flotilla_protocol::provider::PublicationId { scope, name: name.clone() })
    }
    fn capture(&self) -> Option<InstanceCapture> {
        self.capture.clone()
    }
    fn room_reports(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        Some(self.room.get_or_init(|| room::Reports::start(self.api.clone(), self.observations().connections())).subscribe())
    }
    fn offered_devices(&self) -> Option<Vec<String>> {
        let declared = self.declared.read().expect("declaration lock");
        Some(declared.as_ref()?.declaration.devices.iter().map(|device| device.name.clone()).collect())
    }
    async fn room(&self, ask: &RoomAsk) -> Room {
        let asked = async {
            // Asked for as a provision asks for them, which depends on the offer.
            let devices = std::iter::once(&ask.vessel).chain(&ask.beside).any(|vessel| !vessel.devices.is_empty());
            let offer = if devices { Some(self.declaration().await?) } else { None };
            let beside = |vessel: &VesselAsk| wire::Beside {
                size: wire::Size { cpus: f64::from(vessel.cpus), memory_bytes: vessel.memory_bytes, disk_bytes: vessel.disk_bytes },
                devices: offer
                    .iter()
                    .flat_map(|offer| vessel.devices.iter().map(|name| device_request(offer, name.clone(), DeviceUse::Work)))
                    .collect(),
            };
            let wire::Beside { size, devices } = beside(&ask.vessel);
            let request = wire::CanTakeRequest { size, devices, beside: ask.beside.iter().map(beside).collect() };
            self.api.can_take(&self.instance, &request).await
        };
        match asked.await {
            Ok(told) => room(told),
            Err(error) => Room::Unknown { reason: api_error(error) },
        }
    }
    async fn detect_readiness(&self) -> ProviderReadiness {
        match self.declaration().await {
            Ok(p) => readiness(p.readiness),
            Err(error) if unanswered(&error) => ProviderReadiness::Unknown { reason: api_error(error) },
            Err(error) => ProviderReadiness::MissingTool { reason: api_error(error) },
        }
    }
    async fn prepare(
        &self,
        spec: &flotilla_resources::EnvironmentSpec,
        opts: &PrepareOpts,
    ) -> Result<PreparedEnvironment, EnvironmentProvisionError> {
        if spec.docker.is_some() || spec.host_direct.is_some() {
            return Err("cloud sandbox must be the only environment input".into());
        }
        let platform = opts.platform.clone().unwrap_or_else(crate::guest_tools::linux_amd64);
        if platform != crate::guest_tools::linux_amd64() {
            return Err(format!("unsupported guest platform {platform}").into());
        }
        let spec = spec.cloud_sandbox.as_ref().ok_or("missing cloud sandbox input")?;
        if spec.size.cpus == 0 || spec.size.memory_bytes == 0 || spec.size.disk_bytes == Some(0) {
            return Err("cloud sandbox size must be positive".into());
        }
        if spec.lifetime_cap_seconds.is_some() {
            return Err("per-environment lifetime cap is unsupported by drydock; configure the module cap".into());
        }
        if !flotilla_resources::is_digest_pinned_reference(&spec.image) {
            return Err("cloud sandbox image must be pinned by sha256 digest".into());
        }
        let image_pull = match &opts.prepared_auth {
            Some(auth) => {
                let (username, secret) = auth.basic(&spec.image, HostImageAction::ImagePull)?;
                Some(wire::RegistryCredential { username, secret })
            }
            None => None,
        };
        let prepared = self
            .api
            .prepare(
                &self.instance,
                &wire::PrepareRequest {
                    platform: Some(platform.clone()),
                    // Temporary: the route should follow the image's disposition
                    // (flotilla-org/drydock#175); until then every image may be pushed
                    // to the provider's own registry.
                    route: None,
                    image_pull,
                    image_digest: spec.image.clone(),
                    tools_digest: self.link.tools_image()?,
                    size: size(&spec.size),
                },
            )
            .await?;
        if prepared.platform != platform {
            return Err(format!("unsupported guest platform {}", prepared.platform).into());
        }
        Ok(PreparedEnvironment::new(&self.owner, Prepared { prepared, spec: spec.clone() }))
    }
    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
        let prepared = prepared.get::<Prepared>(&self.owner)?;
        let lock = self.set_up_lock(&id);
        let _provision_guard = lock.lock().await;
        if !opts.provisioned_mounts.is_empty() {
            return Err("cloud sandbox does not support Shared material".into());
        }
        if !opts.tools.is_empty() {
            return Err("cloud sandbox tools are delivered by the vessel layer, through the agent".into());
        }
        let look = match opts.devices.is_empty() {
            true => None,
            false => Some(Arc::clone(&self.looking).lock_owned().await),
        };
        // The handle carries drydock's declaration (its capabilities and versions): read it for
        // this vessel rather than lean on an earlier readiness read.
        let offer = self.declaration().await?;
        let remaps_users = offer.capabilities.remaps_users;
        // Preserve HTTP's creation result: label-idempotent POST may adopt a
        // live backing after a restart. Only 201 grants setup rollback.
        let mut request = wire::ProvisionRequest {
            label: id.to_string(),
            prepared: prepared.prepared.clone(),
            size: size(&prepared.spec.size),
            egress: wire::EgressRequest::Open,
            // Drydock makes and holds the vessel's key under this label.
            ssh_public_key: None,
            mounts: prepared.spec.mounts.iter().map(mount).collect(),
            devices: opts.devices.into_iter().map(|name| device_request(&offer, name, opts.device_use)).collect(),
        };
        let (mut created, mut environment) = self.provision_backing(&id, &request).await?;
        // Nothing would answer in it.
        if created && matches!(environment.state, wire::Observation::Stopped { .. } | wire::Observation::Gone { .. }) {
            return Err(EnvironmentProvisionError::NotUp(format!("environment {} ended as it was made", environment.id)));
        }
        // One found by its label may be listed without its mounts, which its inspect states.
        if !request.mounts.is_empty() && environment.mounts.is_none() {
            environment = self.api.inspect(&self.instance, &environment.id).await?;
        }
        let owner = match crew_user::mounts_owner(remaps_users, prepared.spec.user, &request.mounts, &environment) {
            Ok(owner) => owner,
            // A vessel it cannot work in its mounts as their owner is made without them, and clones.
            Err(unmet) => {
                tracing::warn!(instance = %self.instance, environment = %id, %unmet, "host checkouts unmet; the vessel clones");
                request.mounts.clear();
                // No crew has worked in a vessel still being provisioned, so one an earlier try made
                // goes too, unless it was already made without them.
                if created || environment.mounts.as_ref().is_none_or(|mounts| !mounts.is_empty()) {
                    self.api.destroy(&self.instance, &environment.id).await?;
                    (created, environment) = self.provision_backing(&id, &request).await?;
                }
                None
            }
        };
        let look = look.filter(|_| opts.device_use == DeviceUse::Look);
        let mounted = request.mounts.iter().map(|mount| mount.target.clone()).collect();
        let image_user = environment.image_user.clone();
        let mut env = prepared.spec.env.clone();
        env.extend(opts.tokens);
        let active = self.active.lock().await.get(&id).and_then(std::sync::Weak::upgrade);
        if let Some(handle) = active {
            if handle.backing == environment.id && handle.image.as_str() == prepared.spec.image {
                handle.created_for_setup.store(false, std::sync::atomic::Ordering::Release);
                // Re-adoption must apply rotated tokens.
                *handle.env.write().expect("environment") = env;
                self.set_up(&handle, owner, image_user).await.map_err(retained)?;
                return Ok(handle);
            }
        }
        let handle = self.handle(environment, prepared.spec.image.clone(), env, Some(mounted))?;
        handle.created_for_setup.store(created, std::sync::atomic::Ordering::Release);
        *handle.look.lock().expect("look") = look;
        if let Err(cause) = self.set_up(&handle, owner, image_user).await {
            // Asked again, a vessel whose set-up got no answer is set up from where it was left.
            if !created || matches!(cause, EnvironmentProvisionError::Unanswered(_)) {
                return Err(retained(cause));
            }
            // One that ended under it refused nothing: another may be up, unless it ended by itself.
            let observed = handle.observe().await;
            let ended =
                matches!(observed.state, ObservationState::Stopped { .. } | ObservationState::Gone { .. }) && !observed.stopped_of_itself();
            let cause = match ended {
                true => EnvironmentProvisionError::Went(format!("environment {} ended as it was set up: {cause}", handle.backing)),
                false => cause,
            };
            return Err(match handle.destroy().await {
                Ok(()) => cause,
                Err(cleanup) => cause.said(|cause| format!("{cause}; destroy failed: {cleanup}")),
            });
        }
        self.hold(id, &handle).await;
        Ok(handle)
    }
    async fn adopt(
        &self,
        id: &EnvironmentId,
        spec: &flotilla_resources::EnvironmentSpec,
        launched: &flotilla_resources::environment_records::LaunchFacts,
    ) -> Result<EnvironmentHandle, String> {
        let lock = self.set_up_lock(id);
        let _guard = lock.lock().await;
        let spec = spec.cloud_sandbox.as_ref().ok_or("missing cloud sandbox input")?;
        let remaps_users = self.declaration().await.map_err(api_error)?.capabilities.remaps_users;
        let listed = self.api.list(&self.instance).await.map_err(api_error)?;
        let environment =
            listed.into_iter().find(|listed| listed.label.as_deref() == Some(id.as_str())).ok_or("drydock holds no such environment")?;
        // The mounts it was made with, which may be none of those it asked for.
        let mounted = launched.provider_descriptor.as_ref().map(|descriptor| descriptor.mounted.clone()).unwrap_or_default();
        let mounts = spec.mounts.iter().filter(|mount| mounted.contains(&mount.target_path)).map(mount).collect::<Vec<_>>();
        let asked = spec.user.filter(|_| spec.mounts.is_empty() || !mounts.is_empty());
        let owner = crew_user::mounts_owner(remaps_users, asked, &mounts, &environment)?;
        let image_user = environment.image_user.clone();
        let image = launched.image_ref.clone().unwrap_or_default();
        let handle = self.handle(environment, image, spec.env.clone(), Some(mounted))?;
        let agent = handle.agent.as_ref().ok_or("an adopted environment has a vessel agent")?;
        self.give_user(&handle, agent, owner, image_user).await.map_err(|error| error.to_string())?;
        let mut environment = spec.env.clone();
        // A crew already works here, so a home its spec names is not judged again.
        if !environment.contains_key(HOME) {
            environment.extend(self.home(&handle, agent, None).await?.map(|home| (HOME.to_owned(), home)));
        }
        agent.restore_environment(environment).await?;
        self.expose_lab(&handle).await.map_err(|error| error.to_string())?;
        self.hold(id.clone(), &handle).await;
        Ok(handle)
    }
    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        // Each handle carries drydock's declaration, read now rather than left empty.
        self.declaration().await.map_err(api_error)?;
        let items = self.api.list(&self.instance).await.map_err(api_error)?;
        items
            .into_iter()
            .filter(|e| e.label.is_some())
            .map(|e| self.handle(e, String::new(), BTreeMap::new(), None).map(|h| h as EnvironmentHandle))
            .collect()
    }
    fn inventory_is_shared(&self) -> bool {
        true
    }
    fn changes(&self) -> Option<super::EnvironmentChanges> {
        Some(self.observations().changes())
    }
    fn declarations(&self) -> Option<futures::stream::BoxStream<'static, ()>> {
        let declared = ticks(self.observations().declarations());
        // Which drydockd it is may become known later.
        Some(match &self.publication {
            Some((scope, _)) => futures::stream::select(declared, ticks(scope.clone())).boxed(),
            None => declared,
        })
    }
    async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
        Ok(self
            .api
            .list(&self.instance)
            .await
            .map_err(api_error)?
            .into_iter()
            .filter_map(|e| e.label.map(|label| EnvironmentBacking { environment_id: EnvironmentId::new(label), backing_id: e.id }))
            .collect())
    }
    async fn destroy(&self, backing_id: &str) -> Result<(), String> {
        for handle in self.active.lock().await.values().filter_map(std::sync::Weak::upgrade) {
            if handle.backing == backing_id {
                return handle.destroy().await;
            }
        }
        destroyed(self.api.destroy(&self.instance, backing_id).await)
    }
}
/// A destroy drydock answers with not found finds the environment already gone.
fn destroyed(result: Result<(), ApiError>) -> Result<(), String> {
    match result {
        Err(error) if error.is_not_found() => Ok(()),
        result => result.map_err(api_error),
    }
}
/// What the engine states of `backing`'s resources, unstated figures left absent. `at` is when it
/// came to its state.
fn resource_observation(backing: &str, resources: &wire::Resources, at: Option<&str>) -> flotilla_protocol::EnvironmentRuntimeObservation {
    let memory_limits = resources
        .memory_limit_bytes
        .zip(resources.swap_limit_bytes)
        .map(|(memory_bytes, swap_bytes)| flotilla_protocol::EnvironmentMemoryLimits { memory_bytes, swap_bytes });
    let exit_code = resources.exit_code.and_then(|code| i32::try_from(code).ok());
    let oomd_kill = resources.oomd_kill.as_ref().zip(exit_code).zip(at).map(|((evidence, exit_code), at)| {
        flotilla_protocol::EnvironmentTermination::builder()
            .exit_code(exit_code)
            .maybe_signal((129..=192).contains(&exit_code).then_some(exit_code - 128))
            // The engine's own word, which counts only the kernel's kills.
            .oom_killed(false)
            .cause(flotilla_protocol::EnvironmentExitCause::HostOomd)
            .finished_at(at.to_owned())
            .evidence(evidence.clone())
            .build()
    });
    flotilla_protocol::EnvironmentRuntimeObservation {
        configured_limits: resources
            .cpu_shares
            .and_then(|shares| usize::try_from(shares).ok())
            .map(|shares| flotilla_protocol::ConfiguredResourceLimits { cpu_shares: Some(shares), ..Default::default() }),
        container_id: Some(backing.to_owned()),
        started_at: None,
        memory_limit_bytes: resources.memory_limit_bytes.filter(|_| memory_limits.is_none()),
        memory_limits,
        memory_usage_bytes: resources.memory_bytes,
        memory_observed_at: resources.memory_bytes.map(|_| flotilla_resources::clock::now().to_rfc3339()),
        termination: oomd_kill,
        out_of_memory: resources.out_of_memory,
        exit_code: resources.exit_code,
    }
}
fn size(s: &flotilla_resources::CloudSandboxSize) -> wire::Size {
    wire::Size { cpus: f64::from(s.cpus), memory_bytes: s.memory_bytes, disk_bytes: s.disk_bytes }
}
/// What drydockd said, in its words.
fn room(told: wire::CanTake) -> Room {
    let reason = told.reason.unwrap_or_default();
    match told.answer {
        wire::Answer::Yes => Room::Yes,
        wire::Answer::No => Room::No { reason, lasting: told.lasting },
        wire::Answer::Unknown => Room::Unknown { reason },
    }
}
fn readiness(r: wire::Readiness) -> ProviderReadiness {
    match r {
        wire::Readiness::Ready => ProviderReadiness::Ready,
        wire::Readiness::MissingTool { reason } | wire::Readiness::VersionMismatch { reason } => ProviderReadiness::MissingTool { reason },
        wire::Readiness::MissingCredential { reason } => ProviderReadiness::MissingCredential { reason },
        wire::Readiness::Unknown { reason } => ProviderReadiness::Unknown { reason },
        wire::Readiness::ParentNotReady { parent, reason } => {
            ProviderReadiness::Unknown { reason: format!("parent {parent} not ready: {reason}") }
        }
    }
}
fn capabilities(declaration: &wire::ProviderDeclaration) -> ProviderCapabilities {
    let c = &declaration.capabilities;
    // Report only operations implemented by this adapter, even if a module
    // offers more. Tool delivery uses the native agent on every provision.
    ProviderCapabilities {
        // Flotilla's own choices, not drydock's: material arrives through the
        // vessel agent, and the checkout is cloned in the vessel.
        material_modes: vec![MaterialMode::Frozen, MaterialMode::Pushed],
        checkout_strategies: vec![CheckoutStrategy::CloneInVessel],
        workspace_root: c.workspace_root.clone().into(),
        reference_root: None,
        suspend_resume: power::keeps_memory(c),
        export: false,
        egress_route: match c.egress.as_ref().is_some_and(|egress| egress.routes.contains(&wire::EgressRoute::TransparentProxy)) {
            true => EgressRoute::TransparentProxy,
            false => EgressRoute::Open,
        },
        egress_enforcement: EgressEnforcement::Advisory,
        fallback_runner: c.fallback_runner,
        receives_host_tools: true,
        per_vessel: true,
        host_filesystem: c.host_filesystem,
        storage_host: declaration.storage_host.clone().filter(|_| c.storage.iter().any(|s| s.kind == wire::StorageKind::HostPath)),
    }
}
/// The pipeline defaults drydock-agent sets on every process it starts, over
/// its configured environment (drydock `crates/drydock-agent/src/process.rs`,
/// `Processes::spawn`).
const AGENT_PROCESS_DEFAULTS: &[&str] = &["CI", "GIT_TERMINAL_PROMPT", "NO_COLOR", "TERM", "PAGER", "GIT_PAGER", "DEBIAN_FRONTEND"];

struct DrydockEnvironment {
    api: Arc<dyn ProviderApi>,
    instance: String,
    id: EnvironmentId,
    backing: String,
    image: ImageId,
    env: RwLock<BTreeMap<String, String>>,
    capabilities: ProviderCapabilities,
    descriptor: flotilla_resources::EnvironmentProviderDescriptor,
    created_for_setup: std::sync::atomic::AtomicBool,
    /// The vessel's connections drydock keeps.
    exposures: exposures::Exposures,
    /// The vessel's agent, for a handle provisioned or adopted.
    agent: Option<Arc<AgentRunner>>,
    /// Stops and starts it, where the module does.
    switch: Arc<power::Switch>,
    /// Suspend and resume, where the module keeps memory.
    power: Option<Arc<DrydockPower>>,
    /// Where the agent's latest connection went: recorded and shown, never decided on.
    report: Arc<std::sync::Mutex<Option<AgentConnectionReport>>>,
    watch: observations::Watch,
    /// The connection to drydockd on which a running environment's inspect stated no resources:
    /// none are asked for again on it.
    resources_unstated: std::sync::Mutex<Option<u64>>,
    /// Kept by a vessel made to look at devices, for as long as it has them.
    look: std::sync::Mutex<Option<tokio::sync::OwnedMutexGuard<()>>>,
}
impl DrydockEnvironment {
    /// Whether drydock may state the environment's resources on this `connection`.
    fn may_state_resources(&self, connection: u64) -> bool {
        *self.resources_unstated.lock().expect("resources lock") != Some(connection)
    }
}
impl DrydockEnvironment {
    /// Waits until the stream reports a state that `is` so, or reports none: what reads it would take one from
    /// before the vessel was stopped or started for how it is now.
    async fn reported_as(&self, is: impl Fn(&ObservationState) -> bool) {
        let told = || async { self.watch.reported().as_ref().is_none_or(&is) };
        let _ = tokio::time::timeout(REPORTED_WITHIN, super::until_ended(self.watch.changes(), &self.id, told)).await;
    }
}

#[async_trait]
impl ProvisionedEnvironment for DrydockEnvironment {
    async fn detect_readiness(&self) -> ProviderReadiness {
        ProviderReadiness::Ready
    }
    fn created_for_setup(&self) -> bool {
        self.created_for_setup.load(std::sync::atomic::Ordering::Acquire)
    }

    fn backing_id(&self) -> &str {
        &self.backing
    }
    fn id(&self) -> &EnvironmentId {
        &self.id
    }
    fn image(&self) -> &ImageId {
        &self.image
    }
    fn local_image_id(&self) -> Option<&str> {
        self.image.as_str().rsplit_once('@').map(|(_, digest)| digest)
    }
    fn registry_digest(&self) -> Option<&str> {
        self.local_image_id().map(|_| self.image.as_str())
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities.clone()
    }
    fn provider_descriptor(&self) -> Option<flotilla_resources::EnvironmentProviderDescriptor> {
        let agent_connection = self.report.lock().expect("agent report").clone();
        Some(flotilla_resources::EnvironmentProviderDescriptor { agent_connection, ..self.descriptor.clone() })
    }

    async fn resources(&self) -> Option<flotilla_protocol::EnvironmentRuntimeObservation> {
        if !self.may_state_resources(self.watch.connection()) {
            return None;
        }
        let environment = self.api.inspect(&self.instance, &self.backing).await.ok()?;
        let resources = environment.resources.as_ref()?;
        Some(resource_observation(&self.backing, resources, environment.timestamp.as_deref()))
    }

    /// Its state as last reported, and what its engine states of its resources. The events that
    /// report the state carry no resources, so each observation inspects for them, as Docker's
    /// does, until one that states none for a running vessel has shown so; a new connection to
    /// drydockd, which may be another build, is asked again.
    async fn observe(&self) -> ProviderObservation {
        let connection = self.watch.connection();
        let cached = self.watch.reported();
        let inspected = match cached.is_none() || self.may_state_resources(connection) {
            true => Some(self.api.inspect(&self.instance, &self.backing).await),
            false => None,
        };
        let mut runtime = None;
        if let Some(Ok(environment)) = &inspected {
            match &environment.resources {
                Some(resources) => runtime = Some(resource_observation(&self.backing, resources, environment.timestamp.as_deref())),
                None if environment.state == wire::Observation::Running => {
                    *self.resources_unstated.lock().expect("resources lock") = Some(connection);
                }
                None => {}
            }
        }
        let state = match (cached, inspected) {
            (Some(state), _) => state,
            (None, Some(inspected)) => inspected_state(inspected),
            (None, None) => unreachable!("an uncached state is inspected"),
        };
        // Running backing plus a ready agent is the readiness contract. An agent
        // that does not answer is Unknown, never evidence that work is Gone.
        if let (ObservationState::Running, Some(agent)) = (&state, &self.agent) {
            if let Err(error) = VesselAgent::ready(agent).await {
                let state = ObservationState::Unknown { reason: UnknownReason::ProviderApiError { message: error.to_string() } };
                return ProviderObservation { runtime, ..ProviderObservation::new(state) };
            }
        }
        ProviderObservation { runtime, ..ProviderObservation::new(state) }
    }
    async fn ended(&self) {
        let has_ended = || async {
            let state = match self.watch.reported() {
                Some(state) => state,
                None => inspected_state(self.api.inspect(&self.instance, &self.backing).await),
            };
            matches!(state, ObservationState::Stopped { .. } | ObservationState::Gone { .. })
        };
        super::until_ended(self.watch.changes(), &self.id, has_ended).await
    }
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        let output = self.agent().run_command("env", &["-0"]).await?.into_result("env")?;
        let mut environment: HashMap<String, String> =
            output.split('\0').filter_map(|entry| entry.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned()))).collect();
        // #4173: the vessel's environment is the image's and provider's. The agent
        // sets its pipeline defaults on every process it starts, `env` included, and
        // they override its configuration; only the configuration states them. An
        // image's own value for one of these names is overridden the same way, so
        // this read cannot recover it: such a value is lost on a cloud vessel.
        let declared = self.env.read().expect("environment lock");
        for name in AGENT_PROCESS_DEFAULTS {
            match declared.get(*name) {
                Some(value) => environment.insert(name.to_string(), value.clone()),
                None => environment.remove(*name),
            };
        }
        Ok(environment)
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        match &self.agent {
            Some(agent) => agent.clone(),
            None => Arc::new(InventoryRunner),
        }
    }
    fn power(&self) -> Option<Arc<dyn super::power::VesselPower>> {
        self.power.clone().map(|power| power as Arc<dyn super::power::VesselPower>)
    }
    fn agent(&self) -> Arc<dyn VesselAgent> {
        match &self.agent {
            Some(agent) => Arc::new(vessel_agent::DrydockVesselAgent {
                runner: agent.clone(),
                exposures: self.exposures.clone(),
                host_filesystem: self.capabilities.host_filesystem,
            }),
            None => Arc::new(UnavailableAgent("inventory handle requires adoption before guest access".into())),
        }
    }
    async fn capture_egress(&self, capture: &EgressCapture) -> Result<(), VesselError> {
        let upstream = capture.upstream.to_str().ok_or("the proxy's socket path is not UTF-8")?.to_owned();
        let request = wire::EgressCaptureRequest {
            upstream: wire::EgressUpstream::Unix(upstream),
            ca_pem: capture.ca_pem.clone(),
            proxy_authorization: capture.proxy_authorization.clone(),
        };
        let captured = self.api.put_egress(&self.instance, &self.backing, &request).await?;
        match (captured.ready, captured.error) {
            (true, _) => Ok(()),
            (false, Some(error)) => Err(exposures::not_ready(&error).within("egress capture is not working")),
            (false, None) => Err(VesselError::Unanswered("egress capture is not working yet".into())),
        }
    }
    async fn start(&self) -> Result<(), String> {
        self.switch.resume().await?;
        self.reported_as(|state| *state == ObservationState::Running).await;
        Ok(())
    }
    async fn stop(&self) -> Result<(), String> {
        self.switch.suspend().await?;
        // The connection does not outlive the stop; the next use connects again.
        if let Some(agent) = &self.agent {
            agent.disconnect().await;
        }
        self.reported_as(|state| *state != ObservationState::Running).await;
        Ok(())
    }
    fn removal_command(&self) -> Option<String> {
        Some(format!("drydock destroy {} {}", self.instance, self.backing))
    }
    async fn destroy(&self) -> Result<(), String> {
        destroyed(self.api.destroy(&self.instance, &self.backing).await)?;
        self.look.lock().expect("look").take();
        if let Some(agent) = &self.agent {
            agent.close().await;
        }
        Ok(())
    }
}

/// The state an inspect of a backing says it is in.
fn inspected_state(inspected: Result<wire::Environment, ApiError>) -> ObservationState {
    match inspected {
        Ok(environment) => observation(environment.state),
        Err(error) if error.is_not_found() => ObservationState::Gone { cause: Some(GoneCause::MissingOnList) },
        Err(error) => ObservationState::Unknown { reason: UnknownReason::ProviderApiError { message: api_error(error) } },
    }
}
fn observation(o: wire::Observation) -> ObservationState {
    match o {
        wire::Observation::Running => ObservationState::Running,
        wire::Observation::Stopped { cause } => ObservationState::Stopped {
            cause: cause.map(|cause| match cause {
                wire::StopCause::SuspendedByRequest => StoppedCause::SuspendedByRequest,
                wire::StopCause::PausedByProvider => StoppedCause::PausedByProvider,
                wire::StopCause::GuestHalted => StoppedCause::GuestHalted,
            }),
        },
        wire::Observation::Gone { cause } => ObservationState::Gone {
            cause: cause.map(|cause| match cause {
                wire::GoneCause::LifetimeCapReached => GoneCause::LifetimeCapReached,
                wire::GoneCause::EvictedByProvider | wire::GoneCause::DestroyedAtProvider | wire::GoneCause::ParentGone { .. } => {
                    GoneCause::EvictedByProvider
                }
                wire::GoneCause::HostOutOfMemory => GoneCause::HostOutOfMemory,
                wire::GoneCause::VmmExited { code } => GoneCause::BackingExited { code },
                wire::GoneCause::GuestPoweredOff => GoneCause::GuestPoweredOff,
                wire::GoneCause::MissingOnList => GoneCause::MissingOnList,
                wire::GoneCause::DestroyedByRequest => GoneCause::DestroyedByRequest,
            }),
        },
        wire::Observation::Transitioning { .. } => {
            ObservationState::Unknown { reason: UnknownReason::ProviderApiError { message: "provider transitioning".into() } }
        }
        wire::Observation::Unknown { reason } => ObservationState::Unknown {
            reason: match reason {
                wire::UnknownReason::HostUnreachable => UnknownReason::HostUnreachable,
                wire::UnknownReason::GuestUnresponsive => UnknownReason::GuestUnresponsive,
                _ => UnknownReason::ProviderApiError { message: "provider state unknown".into() },
            },
        },
    }
}

#[cfg(test)]
mod tests;

// Inventory handles report observations without opening guest transports: adoption
// makes the runnable handle.
struct InventoryRunner;
#[async_trait]
impl CommandRunner for InventoryRunner {
    async fn run(&self, _: &str, _: &[&str], _: &Path, _: &flotilla_provider_runtime::ChannelLabel) -> Result<String, String> {
        Err("inventory handle requires adoption before guest execution".into())
    }
    async fn run_output(
        &self,
        _: &str,
        _: &[&str],
        _: &Path,
        _: &flotilla_provider_runtime::ChannelLabel,
    ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
        Err("inventory handle requires adoption before guest execution".into())
    }
    async fn same_filesystem(&self, _: &Path, _: &Path) -> Result<bool, String> {
        Err("cloud sandbox has no Shared material".into())
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// Whether a call that failed so may have been done all the same, or may be once it is asked again.
fn unanswered(error: &ApiError) -> bool {
    matches!(error, ApiError::Unanswered(_) | ApiError::Protocol { kind: wire::ProtocolErrorKind::Unavailable, .. })
}
/// `error`, described by `message`.
fn vessel_error(error: &ApiError, message: String) -> VesselError {
    match unanswered(error) {
        true => VesselError::Unanswered(message),
        false => VesselError::Refused(message),
    }
}
/// `cause`, of a set-up that failed on a backing kept for the next try.
fn retained(cause: EnvironmentProvisionError) -> EnvironmentProvisionError {
    match cause {
        EnvironmentProvisionError::Failed(cause) => EnvironmentProvisionError::RetryAdoption(cause),
        cause => cause,
    }
}
impl From<ApiError> for VesselError {
    fn from(error: ApiError) -> Self {
        vessel_error(&error, error.to_string())
    }
}
impl From<ApiError> for EnvironmentProvisionError {
    fn from(error: ApiError) -> Self {
        VesselError::from(error).into()
    }
}

/// Drydock masks credentials in the provider's explanation before it leaves
/// the host; without it an operator cannot tell a quota from a fault.
fn api_error(cause: ApiError) -> String {
    cause.to_string()
}
