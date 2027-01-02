//! In-memory conformance module. Relay echoes (or reaches a configured agent socket); exec supports cat/echo without a subprocess.
use async_trait::async_trait;
use drydock_protocol::*;
use drydock_provider::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
trait RecoverLock<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T>;
}
impl<T> RecoverLock<T> for Mutex<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
pub fn registry() -> Registry {
    BTreeMap::from([("reference".into(), Arc::new(ReferenceModule) as Arc<dyn Module>)])
}
pub struct ReferenceModule;
#[async_trait]
impl Module for ReferenceModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    async fn configure(&self, name: &str, c: &ProviderConfiguration, network: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let settings: ReferenceSettings = serde_json::from_value(serde_json::to_value(&c.settings).expect("settings map"))
            .map_err(|_| refused("invalid reference settings"))?;
        if settings.unavailable_to_configure {
            return Err(ProtocolError::unavailable("the reference vendor is down", None));
        }
        Ok(Arc::new(Reference { name: name.to_owned(), state: Mutex::new(Memory::default()), settings, network }))
    }
}
/// The reference module with a recipe, so a carry can be shown without a vendor.
pub struct CarriedReference(pub Recipe);
#[async_trait]
impl Module for CarriedReference {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn takes_endpoint(&self) -> bool {
        true
    }
    fn recipe(&self) -> Option<Recipe> {
        Some(self.0.clone())
    }
    async fn configure(&self, name: &str, c: &ProviderConfiguration, network: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        ReferenceModule.configure(name, c, network).await
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceSettings {
    #[serde(default)]
    fault: Option<ProtocolError>,
    /// Fail being configured as unavailable: a host that answers with
    /// something other than a provider's refusal. (A reason given in settings
    /// would come back masked, as drydockd masks every settings string.)
    #[serde(default)]
    unavailable_to_configure: bool,
    #[serde(default)]
    fixture: bool,
    #[serde(default)]
    fixture_bad_relay: bool,
    #[serde(default)]
    reach: Option<Reach>,
    /// Relay to the agent listening at this socket instead of echoing: a
    /// stand-in for a host that carries the connection to its vessel's agent.
    #[serde(default)]
    relay_socket: Option<std::path::PathBuf>,
    /// Declare that vessels run the drydock agent (no guest exists here).
    #[serde(default)]
    agent: bool,
    /// Declare pause, a suspend under its own cause.
    #[serde(default)]
    pause: bool,
    /// Drydock's own account: not owner scoped, and ready with no credential.
    #[serde(default)]
    owned: bool,
    /// Platforms to declare, preferred first. The default models Linux vessels
    /// on both published tools platforms, so results don't depend on the host.
    #[serde(default = "default_platforms")]
    platforms: Vec<Platform>,
    #[serde(default)]
    rate_limits: Vec<RateLimit>,
    #[serde(default = "default_poll_interval")]
    poll_interval_ms: u64,
    /// Declare the feed way in, not polling: the modelled vendor's stream is
    /// one line per environment, as it holds it, and then ends.
    #[serde(default)]
    feed: bool,
    /// The workspace root to declare. Tests whose stand-in vessel is the
    /// test host point it at a directory of their own.
    #[serde(default = "default_workspace_root")]
    workspace_root: String,
    /// Declare that vessels run on the host's own filesystem, for tests whose
    /// stand-in vessel is the test host.
    #[serde(default)]
    host_filesystem: bool,
    /// Return the environment a label names. Without it a label is a tag, as
    /// on most vendors, and each provision creates.
    #[serde(default = "default_exclusive_label")]
    exclusive_label: bool,
    /// The storage kinds to declare.
    #[serde(default)]
    storage: Vec<StorageDeclaration>,
    /// Storage the modelled vendor does not have: mounting it is refused.
    #[serde(default)]
    absent_storage: Vec<Storage>,
    /// The modelled vendor refuses storage another environment has read-write.
    #[serde(default)]
    single_writer: bool,
    /// The owner the modelled vendor reports of all storage.
    #[serde(default)]
    storage_owner: Option<Owner>,
    /// Whether the modelled engine remaps users; unsaid by default.
    #[serde(default)]
    remaps_users: Option<bool>,
    /// The user every image is modelled as declaring; empty for none, and
    /// unreported by default.
    #[serde(default)]
    image_user: Option<String>,
    /// Declare that vessels can capture their egress to a proxy (the
    /// transparent proxy route), for tests whose stand-in agent captures.
    #[serde(default)]
    captures: bool,
    /// How long the modelled vendor takes to stop or start an environment
    /// after answering a suspend or resume at once, as Sail does when asked
    /// not to wait: until then the environment is stopping or starting, and
    /// the module leaves settling to drydockd. Zero switches within the call.
    #[serde(default)]
    switch_ms: u64,
    /// Declare that environments share the memory of the machine this
    /// describes, as those on an engine or a host of the user's own do.
    #[serde(default)]
    machine_memory: Option<MachineMemory>,
    /// The quota its vendor reports, in place of what is counted here.
    #[serde(default)]
    quota: Option<Quota>,
    /// What every environment's inspect states of its resources, with its
    /// granted memory as the limit and the fixture's kills for memory.
    #[serde(default)]
    resources: Option<Resources>,
    /// Declare the endpoints carried from the modelled machine, for tests of
    /// instances on one machine. No stream opens.
    #[serde(default)]
    carries: Vec<CarriedKind>,
    /// The devices to offer. An environment is given those it names.
    #[serde(default)]
    devices: Vec<String>,
    /// The modelled vendor states no environment's size.
    #[serde(default)]
    unsized_environments: bool,
    /// Offer the files port, and send what is put to this vendor.
    #[serde(default)]
    files: Option<FileVendor>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileVendor {
    url: String,
    /// It takes frames the module makes, each a request here, and not a file as one request's body.
    #[serde(default)]
    frames: bool,
}
fn default_exclusive_label() -> bool {
    true
}
fn default_workspace_root() -> String {
    if cfg!(feature = "second") { "/second" } else { "/workspace" }.into()
}
fn default_platforms() -> Vec<Platform> {
    vec![Platform::new("linux", "amd64"), Platform::new("linux", "arm64")]
}
fn default_poll_interval() -> u64 {
    10
}
struct Reference {
    name: String,
    state: Mutex<Memory>,
    settings: ReferenceSettings,
    network: Arc<dyn Network>,
}
#[derive(Default)]
struct Memory {
    /// Keyed by image and platform: the agent in a prepared form is only a
    /// cache the host upgrades at hello, so the tools image is not in the key.
    prepared: BTreeMap<(String, Platform), Prepared>,
    environments: BTreeMap<String, Environment>,
    tokens: BTreeMap<String, ResumeToken>,
    next: u64,
    tools_generation: BTreeMap<String, u64>,
    provider_timestamp: Option<chrono::DateTime<chrono::Utc>>,
    inventory_error: bool,
    running_since: BTreeMap<String, chrono::DateTime<chrono::Utc>>,
    usage: Vec<(Size, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>,
    mounts: BTreeMap<String, Vec<Mount>>,
    /// Environments mid-switch: when each switch ends, and the state it ends in.
    switching: BTreeMap<String, (tokio::time::Instant, Observation)>,
}

impl Memory {
    /// Ends each switch whose time has come.
    fn switch(&mut self) {
        let now = tokio::time::Instant::now();
        let ended: Vec<_> = self.switching.iter().filter(|(_, (at, _))| *at <= now).map(|(id, _)| id.clone()).collect();
        for id in ended {
            let (_, state) = self.switching.remove(&id).expect("listed above");
            if let Some(environment) = self.environments.get_mut(&id) {
                environment.state = state;
            }
        }
    }
    /// Puts `id` in `phase` until the switch ends in `state`, or in `state`
    /// at once when switches take no time. A switch begun mid-switch
    /// replaces it, its time starting again: a fixture needs no more.
    fn begin_switch(&mut self, id: &str, switch_ms: u64, phase: TransitionPhase, state: Observation) {
        let Some(environment) = self.environments.get_mut(id) else { return };
        if switch_ms == 0 {
            environment.state = state;
            return;
        }
        environment.state = Observation::Transitioning { phase };
        let at = tokio::time::Instant::now() + std::time::Duration::from_millis(switch_ms);
        self.switching.insert(id.to_owned(), (at, state));
    }
    fn stop_billing(&mut self, id: &str) {
        if let Some(start) = self.running_since.remove(id)
            && let Some(size) = self.environments.get(id).and_then(|row| row.granted_size.clone())
        {
            self.usage.push((size, start, chrono::Utc::now()));
        }
    }
}
impl Reference {
    fn find(&self, id: &str) -> Result<Environment> {
        let mut state = self.state.recover();
        state.switch();
        state.environments.get(id).map(|e| self.observed(&state, e)).ok_or_else(|| ProtocolError::not_found("unknown environment"))
    }
    /// The row with its mounts, each naming the other environments it is attached to.
    fn observed(&self, state: &Memory, environment: &Environment) -> Environment {
        let mounts = (!self.settings.storage.is_empty()).then(|| {
            let held = state.mounts.get(&environment.id).into_iter().flatten();
            held.map(|mount| {
                let others =
                    state.mounts.iter().filter(|(id, mounts)| **id != environment.id && mounts.iter().any(|m| m.storage == mount.storage));
                let others = others.map(|(id, _)| id.clone()).collect();
                Mounted { mount: mount.clone(), owner: self.settings.storage_owner, others: Some(others) }
            })
            .collect()
        });
        Environment { mounts, ..environment.clone() }
    }
    /// The modelled vendor's own refusals of a mount.
    fn mountable(&self, state: &Memory, id: &str, mount: &Mount) -> Result<()> {
        if self.settings.absent_storage.contains(&mount.storage) {
            return Err(refused(format!("{} does not exist", mount.storage)));
        }
        let writer =
            state.mounts.iter().find(|(other, mounts)| *other != id && mounts.iter().any(|m| m.storage == mount.storage && !m.read_only));
        match writer {
            Some((other, _)) if self.settings.single_writer && !mount.read_only => {
                Err(refused(format!("{} is attached read-write to {other}", mount.storage)))
            }
            _ => Ok(()),
        }
    }
    fn check(&self) -> Result<()> {
        if let Some(e) = &self.settings.fault { Err(e.clone()) } else { Ok(()) }
    }
}
#[async_trait]
impl Provider for Reference {
    fn readiness(&self, c: &Credentials) -> Readiness {
        match !self.settings.owned && c.token().is_none() {
            true => Readiness::MissingCredential { reason: "credential not delivered".into() },
            false => Readiness::Ready,
        }
    }
    fn devices(&self) -> Vec<OfferedDevice> {
        let offered = |name: &String| OfferedDevice { name: name.clone(), memory_bytes: None, limits: None };
        self.settings.devices.iter().map(offered).collect()
    }
    fn rate_limits(&self) -> Vec<RateLimit> {
        self.settings.rate_limits.clone()
    }
    fn ways_in(&self) -> Vec<WayIn> {
        match self.settings.feed {
            true => vec![WayIn::Feed { heartbeat_ms: None }],
            false => vec![WayIn::Poll { interval_ms: self.settings.poll_interval_ms }],
        }
    }
    fn operations(&self) -> Operations<'_> {
        Operations {
            exec: Some(self),
            suspend_resume: Some(self),
            pause: self.settings.pause.then_some(self),
            export: Some(self),
            usage: Some(self),
            quota: Some(self),
            files: self.settings.files.is_some().then_some(self),
            push_access: None,
            feed: self.settings.feed.then_some(self),
            events: self.settings.feed.then_some(self),
            streams: (!self.settings.carries.is_empty()).then_some(self),
            mounts: self.capabilities().attaches_running().then_some(self),
            journal: None,
        }
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            workspace_root: self.settings.workspace_root.clone(),
            suspend_resume: true,
            suspend_preserves_memory: Some(true),
            stop_keeps: vec![],
            pause: self.settings.pause,
            export: true,
            // A fixture with no guest network: it accepts deny-all and open, and enforces neither.
            egress: EgressCapability {
                routes: [EgressRoute::None, EgressRoute::Open]
                    .into_iter()
                    .chain(self.settings.captures.then_some(EgressRoute::TransparentProxy))
                    .collect(),
                model: EgressModel {
                    shapes: vec![EgressShape::Open, EgressShape::DenyAll],
                    enforced: EnforcementSite::None,
                    side_effects: vec![],
                    mutable_while_running: false,
                    sources: vec![],
                },
            },
            fallback_runner: true,
            bootstrap: BootstrapRoute::Bake,
            agent: self.settings.agent,
            platforms: self.settings.platforms.clone(),
            // Modelled as a runtime that pulls public images and bakes the tools itself.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Anonymous,
                registration: CredentialRegistration::NotRequired,
                digest_references: true,
                tools_layer: ToolsLayer::Provider,
            }],
            usage: true,
            quota: true,
            machine_memory: self.settings.machine_memory.is_some(),
            host_filesystem: self.settings.host_filesystem,
            host_processes: false,
            exclusive_label: self.settings.exclusive_label,
            agent_tcp_port: None,
            reach_ways: if self.settings.agent { vec![ReachWay::OutwardExposure] } else { vec![] },
            semantics: Semantics {
                settles: self.settings.switch_ms == 0,
                idempotent: true,
                owner_scoped: !self.settings.owned,
                token_is_id: false,
            },
            carries: self.settings.carries.clone(),
            storage: self.settings.storage.clone(),
            remaps_users: self.settings.remaps_users,
            destroys_stopped_only: false,
        }
    }
    async fn prepare(&self, r: PrepareRequest, _: &Credentials) -> Result<Prepared> {
        self.check()?;
        let platform = prepare_platform(&r)?;
        let mut state = self.state.recover();
        let n = state.prepared.len() + 1;
        let prepared = state.prepared.entry((r.image_digest.clone(), platform.clone())).or_insert_with(|| Prepared {
            provider: self.name.clone(),
            id: format!("prepared-{n}"),
            platform,
            image_digest: r.image_digest,
            tools_digest: r.tools_digest.clone(),
            image_user: None,
        });
        Ok(Prepared { tools_digest: r.tools_digest, ..prepared.clone() })
    }
    async fn provision(&self, r: ProvisionRequest, _: &Credentials) -> ProvisionResult {
        self.check()?;
        let mut state = self.state.recover();
        if let Some(s) = state.environments.values().find(|s| self.settings.exclusive_label && r.names(s)) {
            return Ok(Provisioned::Existing(Environment {
                egress_measured: true,
                timestamp: state.provider_timestamp.map(Into::into),
                ..self.observed(&state, s)
            }));
        }
        if !state.prepared.values().any(|p| Prepared { tools_digest: r.prepared.tools_digest.clone(), ..p.clone() } == r.prepared) {
            return Err(refused("unknown prepared form").into());
        }
        if matches!(&r.egress,EgressRequest::DenyAll {direct} if !direct.is_empty()) {
            return Err(refused("reference cannot implement direct destinations").into());
        }
        state.next += 1;
        let id = format!("environment-{}", state.next);
        for mount in &r.mounts {
            self.mountable(&state, &id, mount)?;
        }
        let s = Environment {
            resources: self.settings.resources.clone().map(|stated| Resources { memory_limit_bytes: Some(r.size.memory_bytes), ..stated }),
            id,
            label: Some(r.label),
            caller: r.caller,
            provider: self.name.clone(),
            state: Observation::Running,
            granted_size: (!self.settings.unsized_environments).then(|| r.size.clone()),
            egress: Enforcement::Advisory,
            platform: Some(r.prepared.platform.clone()),
            egress_measured: false,
            egress_policy: None,
            timestamp: None,
            vendor: None,
            mounts: None,
            image_user: self.settings.image_user.clone(),
            devices: r.devices.into_iter().map(|d| GivenDevice { name: d.name, memory_bytes: d.memory_bytes, limited: false }).collect(),
            disk: None,
        };
        state.running_since.insert(s.id.clone(), chrono::Utc::now());
        state.environments.insert(s.id.clone(), s.clone());
        state.mounts.insert(s.id.clone(), r.mounts);
        let s = self.observed(&state, &s);
        Ok(Provisioned::Created(Environment { egress_measured: true, timestamp: state.provider_timestamp.map(Into::into), ..s }))
    }
    async fn list(&self, _: &Credentials) -> Result<Vec<Environment>> {
        self.check()?;
        let mut state = self.state.recover();
        state.switch();
        if state.inventory_error {
            return Err(ProtocolError::unavailable("fixture inventory unavailable", None));
        }
        Ok(state
            .environments
            .values()
            .map(|environment| Environment {
                egress_measured: true,
                timestamp: state.provider_timestamp.map(Into::into),
                resources: None,
                ..self.observed(&state, environment)
            })
            .collect())
    }
    async fn inspect(&self, id: &str, _: &Credentials) -> Result<Environment> {
        self.check()?;
        let environment = self.find(id)?;
        let timestamp = self.state.recover().provider_timestamp.map(Into::into);
        Ok(Environment { egress_measured: true, timestamp, ..environment })
    }
    async fn destroy(&self, id: &str, _: &Credentials) -> Result<()> {
        self.check()?;
        let mut state = self.state.recover();
        state.stop_billing(id);
        state.environments.remove(id);
        state.switching.remove(id);
        state.tokens.remove(id);
        state.tools_generation.remove(id);
        state.mounts.remove(id);
        Ok(())
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        self.check()?;
        self.find(id)?;
        Ok(match &self.settings.reach {
            Some(reach @ (Reach::Ssh { .. } | Reach::Dial { .. })) => reach.clone(),
            _ => Reach::relay(&self.name, id),
        })
    }
    async fn relay(&self, id: &str, _: &Credentials) -> Result<ByteStream> {
        self.check()?;
        self.find(id)?;
        if let Some(socket) = &self.settings.relay_socket {
            #[cfg(target_family = "wasm")]
            return Err(refused(format!("a WebAssembly file reaches no local socket, such as {}", socket.display())));
            #[cfg(not(target_family = "wasm"))]
            return rigging_stream::local::connect(socket)
                .await
                .map_err(|e| ProtocolError::unavailable(format!("relay socket: {e}"), None));
        }
        let (client, mut server) = tokio::io::duplex(65536);
        let corrupt = self.settings.fixture && self.settings.fixture_bad_relay;
        spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut r, mut w) = tokio::io::split(&mut server);
            let mut bytes = [0; 4096];
            while let Ok(count) = r.read(&mut bytes).await {
                if count == 0 {
                    break;
                }
                if corrupt {
                    bytes[0] ^= 1;
                }
                if w.write_all(&bytes[..count]).await.is_err() {
                    break;
                }
            }
        });
        Ok(Box::new(client))
    }
    fn handover(&self) -> Option<serde_json::Value> {
        let mut state = self.state.recover();
        state.switch();
        Some(serde_json::to_value(&state.environments).expect("environments serialize"))
    }
    fn take_over(&self, state: serde_json::Value) {
        self.state.recover().environments = serde_json::from_value(state).unwrap_or_default();
    }
}

/// The modelled vendor's stream: each environment as a delivery would state
/// it, a line each, opened with the credential readiness asks for.
#[async_trait]
impl VendorFeed for Reference {
    async fn open(&self, c: &Credentials) -> Result<ByteStream> {
        self.check()?;
        if let Readiness::MissingCredential { reason } = self.readiness(c) {
            return Err(ProtocolError::CredentialRejected { reason });
        }
        let mut state = self.state.recover();
        state.switch();
        let mut lines = Vec::new();
        for e in state.environments.values() {
            let vendor = e.vendor.clone().unwrap_or(VendorState { state: "held".into(), reason: None, tags: None });
            let line = VendorObservation { id: e.id.clone(), state: Some(e.state.clone()), vendor, timestamp: e.timestamp.clone() };
            lines.extend(serde_json::to_vec(&line).expect("an observation serializes"));
            lines.push(b'\n');
        }
        Ok(Box::new(std::io::Cursor::new(lines)))
    }
}
#[async_trait]
impl VendorEvents for Reference {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        let line = serde_json::from_value(delivery.body)
            .map_err(|_| ProtocolError::Internal { reason: "incomplete reference feed line".into(), provider_error: String::new() })?;
        Ok(vec![line])
    }
}
/// The most of a file that one of the modelled vendor's frames holds.
const FRAME: u64 = 64 << 10;
#[async_trait]
impl GuestFiles for Reference {
    async fn put(&self, id: &str, file: GuestFile, content: Content, _: &Credentials) -> Result<()> {
        self.find(id)?;
        let vendor = self.settings.files.as_ref().ok_or_else(|| refused("no files port"))?;
        let mut url = url::Url::parse(&vendor.url).map_err(|error| refused(format!("the vendor's URL: {error}")))?;
        url.query_pairs_mut().append_pair("path", &file.path).append_pair("mode", &file.mode.to_string());
        if !vendor.frames {
            return self.send(&url, content).await;
        }
        let mut reader = content.reader();
        loop {
            let mut frame = vec![];
            let read = (&mut reader).take(FRAME).read_to_end(&mut frame).await;
            read.map_err(|error| ProtocolError::unavailable(format!("the file could not be read: {error}"), None))?;
            if frame.is_empty() {
                return Ok(());
            }
            self.send(&url, frame.into()).await?;
        }
    }
}
impl Reference {
    async fn send(&self, url: &url::Url, content: Content) -> Result<()> {
        let mut request = Request::new(http::Method::PUT, url.clone());
        *request.body_mut() = Some(content);
        let answer = self.network.fetch(request).await.map_err(|error| ProtocolError::unavailable(error, None))?;
        if answer.status().is_success() { Ok(()) } else { Err(refused(format!("HTTP {}", answer.status()))) }
    }
}
#[async_trait::async_trait]
impl Exec for Reference {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        if self.settings.fixture && r.command.first().map(String::as_str) == Some("drydock-fixture") {
            self.find(id)?;
            let mut state = self.state.recover();
            let action = r.command.get(1).map(String::as_str).unwrap_or("");
            let target = r.command.get(2).map(String::as_str).unwrap_or(id);
            let value = match action {
                // Guest/process boundary model only: reference has no filesystem
                // or agent. Real-agent process tests and OCI CI prove those parts.
                "tools" => {
                    if !matches!(target, "initial" | "crash" | "resumed") {
                        return Err(refused("unknown tools probe phase"));
                    }
                    if !state.environments.get(id).is_some_and(|e| matches!(e.state, Observation::Running)) {
                        return Err(refused("tools model has no hello while stopped"));
                    }
                    let generation = state.tools_generation.entry(id.into()).or_insert(2);
                    if target == "crash" {
                        *generation += 1;
                    }
                    serde_json::json!({
                        "files": ["/opt/drydock/drydock-agent"],
                        "base_entrypoint": ["base-init"], "prepared_entrypoint": ["base-init"],
                        "base_command": ["base-command"], "prepared_command": ["base-command"],
                        "command": ["/opt/drydock/drydock-agent"], "pid": *generation,
                        "incarnation": format!("reference-model-{generation}"), "fingerprint": "reference-model",
                        "challenge": r.command.get(3).ok_or_else(|| refused("missing tools probe challenge"))?
                    })
                }
                "forget" => {
                    state.stop_billing(target);
                    state.environments.remove(target);
                    state.mounts.remove(target);
                    serde_json::Value::Null
                }
                "timestamp" => {
                    state.provider_timestamp =
                        if target.is_empty() { None } else { Some(target.parse().map_err(|_| refused("invalid timestamp"))?) };
                    serde_json::Value::Null
                }
                "inventory_error" => {
                    state.inventory_error = target == "true";
                    serde_json::Value::Null
                }
                "state" => {
                    let observation: Observation = serde_json::from_str(r.command.get(3).ok_or_else(|| refused("missing fixture state"))?)
                        .map_err(|_| refused("invalid fixture state"))?;
                    state.stop_billing(target);
                    if matches!(observation, Observation::Running) {
                        state.running_since.insert(target.into(), chrono::Utc::now());
                    }
                    state.environments.get_mut(target).ok_or_else(|| refused("unknown fixture target"))?.state = observation;
                    serde_json::Value::Null
                }
                "out_of_memory" => {
                    let killed = state.environments.get_mut(target).ok_or_else(|| refused("unknown fixture target"))?;
                    killed.resources.get_or_insert_default().out_of_memory = Some(true);
                    serde_json::Value::Null
                }
                "pause" => {
                    state.stop_billing(target);
                    state.environments.get_mut(target).ok_or_else(|| refused("unknown fixture target"))?.state =
                        Observation::Stopped { cause: Some(StopCause::PausedByProvider), kept: None };
                    serde_json::Value::Null
                }
                // What a module's bug does to a copy of a provider file.
                "panic" => panic!("fixture panic"),
                #[cfg(target_family = "wasm")]
                "spin" => loop {
                    std::hint::spin_loop();
                },
                _ => return Err(refused("unknown fixture action")),
            };
            let bytes = serde_json::to_vec(&value).expect("fixture value");
            let (client, mut server) = tokio::io::duplex(65536);
            spawn(async move {
                let _ = server.write_all(&bytes).await;
            });
            return Ok(Box::new(client));
        }
        if r.command == ["cat"] {
            return self.relay(id, c).await;
        }
        self.check()?;
        self.find(id)?;
        if r.command.first().map(String::as_str) != Some("echo") {
            return Err(refused("reference exec supports cat and echo"));
        }
        let bytes = format!("{}\n", r.command[1..].join(" ")).into_bytes();
        let (client, mut server) = tokio::io::duplex(65536);
        spawn(async move {
            let _ = server.write_all(&bytes).await;
            let _ = server.shutdown().await;
        });
        Ok(Box::new(client))
    }
}

#[async_trait::async_trait]
impl Streams for Reference {
    async fn open(&self, endpoint: &Carried, _: &Credentials) -> Result<ByteStream> {
        Err(refused(format!("the modelled machine has nothing at {endpoint:?}")))
    }
}

#[async_trait::async_trait]
impl Mounts for Reference {
    async fn attach(&self, id: &str, mount: Mount, _: &Credentials) -> Result<bool> {
        self.check()?;
        let mut state = self.state.recover();
        if !state.environments.contains_key(id) {
            return Err(ProtocolError::not_found("unknown environment"));
        }
        match state.mounts.get(id).into_iter().flatten().find(|m| m.target == mount.target) {
            Some(held) if *held == mount => return Ok(false),
            Some(_) => return Err(mount_conflict(&mount.target)),
            None => {}
        }
        self.mountable(&state, id, &mount)?;
        state.mounts.entry(id.to_owned()).or_default().push(mount);
        Ok(true)
    }
    async fn detach(&self, id: &str, target: &str, _: &Credentials) -> Result<()> {
        self.check()?;
        let mut state = self.state.recover();
        if !state.environments.contains_key(id) {
            return Err(ProtocolError::not_found("unknown environment"));
        }
        let mounts = state.mounts.entry(id.to_owned()).or_default();
        let before = mounts.len();
        mounts.retain(|m| m.target != target);
        if mounts.len() == before {
            return Err(nothing_mounted(target));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl SuspendResume for Reference {
    async fn suspend(&self, id: &str, _: &Credentials) -> Result<ResumeToken> {
        self.stop(id, StopCause::SuspendedByRequest)
    }
    async fn resume(&self, id: &str, token: ResumeToken, _: &Credentials) -> Result<()> {
        self.check()?;
        let mut state = self.state.recover();
        if !state.environments.contains_key(id) {
            return Err(ProtocolError::not_found("unknown environment"));
        }
        if state.tokens.get(id) != Some(&token) {
            return Err(refused("invalid resume token for this provider/environment"));
        }
        state.switch();
        state.running_since.entry(id.into()).or_insert_with(chrono::Utc::now);
        state.begin_switch(id, self.settings.switch_ms, TransitionPhase::Starting, Observation::Running);
        Ok(())
    }
}

/// Pause is suspend under another cause: the reference keeps nothing away.
#[async_trait::async_trait]
impl Pause for Reference {
    async fn pause(&self, id: &str, _: &Credentials) -> Result<ResumeToken> {
        self.stop(id, StopCause::PausedByRequest)
    }
}

impl Reference {
    fn stop(&self, id: &str, cause: StopCause) -> Result<ResumeToken> {
        self.check()?;
        let mut state = self.state.recover();
        state.switch();
        let s = state.environments.get(id).ok_or_else(|| ProtocolError::not_found("unknown environment"))?;
        if matches!(s.state, Observation::Stopped { .. }) {
            return state.tokens.get(id).cloned().ok_or_else(|| refused("missing resume token"));
        }
        state.stop_billing(id);
        let stopped = Observation::Stopped { cause: Some(cause), kept: None };
        state.begin_switch(id, self.settings.switch_ms, TransitionPhase::Stopping, stopped);
        let token = ResumeToken { token: Secret::new(format!("{}:{id}", self.name)) };
        state.tokens.insert(id.into(), token.clone());
        Ok(token)
    }
}

#[async_trait::async_trait]
impl ExportOperation for Reference {
    async fn export(&self, id: &str, _: &Credentials) -> Result<Export> {
        self.check()?;
        self.find(id)?;
        Ok(Export { reference: format!("memory://{}/{id}", self.name) })
    }
}

#[async_trait::async_trait]
impl UsageOperation for Reference {
    async fn usage(&self, period: Period, _: &Credentials) -> Result<Usage> {
        self.check()?;
        let state = self.state.recover();
        let now = chrono::Utc::now();
        let mut segments = state.usage.clone();
        for (id, start) in &state.running_since {
            if let Some(size) = state.environments.get(id).and_then(|row| row.granted_size.clone()) {
                segments.push((size, *start, now));
            }
        }
        let mut environment_hours: Vec<SizeUsage> = vec![];
        for (size, start, end) in segments {
            let start = start.max(period.start().instant());
            let end = end.min(period.end().instant());
            if end > start {
                let hours = (end - start).num_microseconds().unwrap_or(i64::MAX) as f64 / 3_600_000_000.0;
                if let Some(row) = environment_hours.iter_mut().find(|row| row.size == size) {
                    row.hours += hours;
                } else {
                    environment_hours.push(SizeUsage { size, hours });
                }
            }
        }
        Ok(Usage { period, environment_hours, measurements: None })
    }
}

#[async_trait::async_trait]
impl QuotaOperation for Reference {
    async fn quota(&self, _: &Credentials) -> Result<Quota> {
        self.check()?;
        if let Some(quota) = &self.settings.quota {
            return Ok(quota.clone());
        }
        let state = self.state.recover();
        let running = state.environments.values().filter(|s| matches!(s.state, Observation::Running)).count();
        Ok(Quota {
            concurrency_in_use: Some(running as u64),
            machine_memory: self.settings.machine_memory,
            ..match self.settings.machine_memory {
                Some(memory) => Quota::granted(state.environments.values(), None, Some(memory.limit_bytes)),
                None => Quota::default(),
            }
        })
    }
}
