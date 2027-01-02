mod bindings;
mod callers;
mod config;
mod control;
mod events;
mod hub;
mod joining;

use std::{
    collections::{BTreeMap, BTreeSet},
    io, mem,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};
#[cfg(unix)]
use std::{
    fs::{self, DirBuilder, Permissions},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
};

#[cfg(unix)]
use libc::geteuid;
use muster::Unsigned;
use rand_core::{OsRng, RngCore};
#[cfg(windows)]
use rigging_http_serve::PipeServer;
#[cfg(unix)]
use rigging_http_serve::UnixServer;
use rigging_paths::PathPolicy;
use rigging_process::{EnvVars, ProcessEnvVars};
use rigging_stream::local;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
#[cfg(windows)]
use tokio::signal::windows::{ctrl_close, ctrl_shutdown};
use tokio::{
    io::copy_bidirectional,
    select,
    signal::ctrl_c,
    spawn,
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

pub use self::config::{Config, ConfiguredGrant, ConfiguredPublication, TrustedFile};
use self::{
    bindings::{BINDING_GRACE, Bindings, Endpoints},
    callers::{Callers, Entry, can_name},
    events::Snapshot,
    hub::{Attendance, Hubs, NotLetBack},
};
#[cfg(target_os = "linux")]
use crate::runtime::BootClock;
#[cfg(not(target_os = "linux"))]
use crate::runtime::ProcessClock;
use crate::{
    Availability, ByteStream, Error, Fingerprint, Grant, Incoming, Label, Lease, Publication, PublicationId, PublishRequest, Scope,
    Session, Tender, Unnamed,
    api::{
        BindingEntry, Caller, DeviceSignature, Instance, PeerStatus, PublicationEntry, PublicationList, PublishEndpoint, RouteStatus,
        SetAudience, SetHub, SignDevice, TrustedInstance, TrustedMember,
    },
    memory::MemoryTender,
    paths,
    protection::{Carried, Protection},
    runtime::Clock,
    ssh::{Identity, Server, check_route},
    until,
};

const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(10);
/// An unavailable own publication's endpoint is first probed again after
/// this, doubling to [`RECOVERY_LONGEST`]: a local socket cannot tell the
/// daemon it answers again.
const RECOVERY_FIRST: Duration = Duration::from_millis(100);
const RECOVERY_LONGEST: Duration = Duration::from_secs(8);
/// Opens a stream tries before the endpoint counts as gone, so a service
/// restarting or briefly slow does not make its publication flap.
const OPEN_ATTEMPTS: u32 = 3;
const OPEN_RETRY: Duration = Duration::from_millis(200);

/// The account's directories. Configuration and state follow `rigging-paths`
/// (`TENDER_ROOT`, then XDG); Local Endpoints live in the runtime directory,
/// which on Windows is a prefix of pipe names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub config: PathBuf,
    pub state: PathBuf,
    pub runtime: PathBuf,
}

impl Paths {
    /// Configuration and state follow `rigging-paths`; the runtime directory
    /// is [`paths::runtime_dir`], which every client uses too.
    pub fn from_env(env: &dyn EnvVars) -> Result<Self, String> {
        let policy = PathPolicy::from_env("tender", env)?;
        let runtime = paths::runtime_dir(env)?;
        Ok(Self { config: policy.config_dir, state: policy.state_dir, runtime })
    }

    pub fn control_socket(&self) -> PathBuf {
        paths::control_socket(&self.runtime)
    }

    pub fn peer_socket(&self) -> PathBuf {
        paths::peer_socket(&self.runtime)
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    /// Configuration, not state: people may edit it while the daemon is
    /// stopped, as they would `authorized_keys`, and the daemon rewrites it
    /// when the group changes through the control API.
    pub fn trusted_file(&self) -> PathBuf {
        self.config.join("trusted.toml")
    }
}

/// Create a directory owned by this user with mode 0700, or check an existing one.
#[cfg(unix)]
fn private_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no preconditions.
    if !metadata.is_dir() || metadata.uid() != unsafe { geteuid() } {
        return Err(io::Error::other(format!("{} must be a directory owned by this user", path.display())));
    }
    if metadata.mode() & 0o077 != 0 {
        fs::set_permissions(path, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Create a directory, which inherits its access from its parent, as one in
/// the user's profile is the user's own.
#[cfg(windows)]
fn private_directory(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// What a runtime directory's path is too long for among the names this
/// instance makes in it.
fn no_room(runtime: &Path) -> Vec<&'static str> {
    let mut lacking = Vec::new();
    if can_name(runtime) == Err(Unnamed::NoRoom) {
        lacking.push("no caller can be named, so services that need their callers named are refused");
    }
    // The name every Binding too long to be readable has.
    let hashed = PublicationId::new("vessel/x", "x".repeat(paths::MAX_ENDPOINT));
    if paths::binding_path(runtime, &hashed).as_os_str().len() > paths::MAX_ENDPOINT {
        lacking.push("Bindings with long names cannot be placed");
    }
    lacking
}

pub struct Daemon {
    inner: Arc<Inner>,
    /// Dropped as the daemon stops, which ends every event feed.
    stopping: Option<watch::Sender<()>>,
    stop_control: Option<oneshot::Sender<()>>,
    control: JoinHandle<io::Result<()>>,
    maintenance: JoinHandle<()>,
}

pub(crate) struct Inner {
    paths: Paths,
    /// Changes at every start, so a publisher sees that its API
    /// publications were withdrawn and publishes them again.
    epoch: String,
    identity: Identity,
    session: Session,
    server: Server,
    state: Mutex<State>,
    /// The environment of the account whose Tender this is: its home, its name
    /// and where `tender` is installed. `None` inside another program, which
    /// is never joined by invite.
    account: Option<Box<dyn EnvVars>>,
    /// Held across a change to the messages kept.
    joining: Mutex<()>,
    endpoints: Endpoints,
    bindings: Bindings,
    hub: Attendance,
    callers: Callers,
    /// Told when a publication is reserved because its endpoint did not
    /// answer, so maintenance starts probing it.
    reserved: watch::Sender<()>,
    /// Closed when the daemon stops.
    stopped: watch::Receiver<()>,
}

struct State {
    trusted: Vec<TrustedInstance>,
    grants: Vec<ConfiguredGrant>,
    local: BTreeMap<PublicationId, Local>,
}

/// A publication of this instance's own, from a local socket. One reserved
/// while its endpoint did not answer has no pump.
struct Local {
    lease: Lease,
    request: PublishEndpoint,
    pump: Option<JoinHandle<()>>,
}

impl Drop for Local {
    fn drop(&mut self) {
        if let Some(pump) = &self.pump {
            pump.abort();
        }
    }
}

impl Daemon {
    /// A daemon inside another program: it touches nothing of the account's
    /// beyond `paths`.
    pub async fn start(paths: Paths) -> io::Result<Self> {
        Self::start_for(paths, None).await
    }

    async fn start_for(paths: Paths, account: Option<Box<dyn EnvVars>>) -> io::Result<Self> {
        for directory in [&paths.config, &paths.state] {
            private_directory(directory)?;
        }
        // Pipes have no directory to make.
        #[cfg(unix)]
        private_directory(&paths.runtime)?;
        // Said at the start, not at the first connection that needs the room,
        // and before the daemon's own sockets, which a longer one still can't hold.
        for lacking in no_room(&paths.runtime) {
            tracing::warn!(runtime = %paths.runtime.display(), "the path of the runtime directory is too long: {lacking}. Set a shorter XDG_RUNTIME_DIR, or move TENDER_ROOT where that is set");
        }
        let config = Config::load(&paths.config_file())?;
        let trusted = TrustedFile::load(&paths.trusted_file())?;
        for member in &trusted.instances {
            member.key.fingerprint().ok_or_else(|| io::Error::other(format!("invalid key in trusted group: {}", member.key.0)))?;
        }
        let server = Server::open(paths.peer_socket(), &paths.state, clock()?)?;
        let identity = server.identity().clone();
        let fingerprint = identity.fingerprint();
        let session = Session { caller: fingerprint.clone(), pinned_host: fingerprint.clone(), via: None };
        #[cfg(unix)]
        let control = UnixServer::bind(paths.control_socket(), 0o600).await?;
        #[cfg(windows)]
        let control = PipeServer::bind(paths.control_socket())?;
        let state = State { trusted: trusted.instances, grants: config.grants, local: BTreeMap::new() };
        apply_trust(&server.policy, &fingerprint, &state).map_err(io::Error::other)?;
        let endpoints = Endpoints::default();
        let own = server.policy.watch(&session).await.map_err(io::Error::other)?;
        let grace = config.binding_grace_seconds.map_or(BINDING_GRACE, Duration::from_secs);
        let hubs = Hubs::new(identity.clone());
        let bindings = Bindings::start(
            &paths.runtime,
            identity.clone(),
            server.policy.clone(),
            server.links().clone(),
            endpoints.clone(),
            own,
            grace,
            hubs.clone(),
        )?;
        bindings.trust(state.trusted.clone());
        let callers = Callers::start(&paths.runtime)?;
        let mut epoch = [0; 16];
        OsRng.fill_bytes(&mut epoch);
        // Followed from before the configured publications go out, so
        // maintenance hears of any that went out reserved.
        let leases = server.policy.lease_changes();
        let (reserving, reserved) = watch::channel(());
        let (stopping, stopped) = watch::channel(());
        let (take, mut taken) = mpsc::unbounded_channel();
        let hub = Attendance::start(&paths.state, hubs, take);
        let inner = Arc::new(Inner {
            paths,
            epoch: epoch.iter().map(|byte| format!("{byte:02x}")).collect(),
            identity,
            session,
            server,
            state: Mutex::new(state),
            account,
            joining: Mutex::new(()),
            endpoints,
            bindings,
            hub,
            callers,
            reserved: reserving,
            stopped,
        });
        let (configured, relative): (Vec<_>, Vec<_>) = config
            .publications
            .into_iter()
            .map(|configured| inner.configured(configured))
            .partition(|request| request.endpoint.is_absolute());
        for request in relative {
            tracing::warn!(id = %request.id, endpoint = %request.endpoint.display(), "configured endpoint is not an absolute path");
        }
        inner.withdraw_unconfigured(&configured.iter().map(|request| request.id.clone()).collect()).await;
        for request in configured {
            if let Err(error) = inner.publish(request.clone()).await {
                tracing::warn!(id = %request.id, %error, "configured publication refused");
            }
        }
        let (stop_control, stopped) = oneshot::channel();
        let router = control::router(inner.clone());
        let stopped = async {
            let _ = stopped.await;
        };
        #[cfg(unix)]
        let control = spawn(control.serve(router, rigging_http_serve::Caller::<()>::Unix, stopped));
        #[cfg(windows)]
        let control = spawn(control.serve(router, rigging_http_serve::Caller::<()>::Custom(()), stopped));
        let serving = Arc::downgrade(&inner);
        // Ends with the hub's side of it, which goes with the daemon.
        spawn(async move {
            while let Some(stream) = taken.recv().await {
                let Some(inner) = serving.upgrade() else { return };
                inner.server.serve(stream, Carried::hub());
            }
        });
        let maintenance = spawn(maintain(Arc::downgrade(&inner), leases, reserved));
        Ok(Self { inner, stopping: Some(stopping), stop_control: Some(stop_control), control, maintenance })
    }

    pub fn instance(&self) -> Instance {
        self.inner.instance()
    }

    /// Stop serving. Publications become unavailable; the next start
    /// publishes the configured ones again and withdraws the rest. Once this
    /// returns, another may start on the same paths.
    pub async fn shutdown(mut self) {
        // Event feeds end first: the control server waits for open responses.
        self.stopping.take();
        if let Some(stop) = self.stop_control.take() {
            let _ = stop.send(());
        }
        let _ = (&mut self.control).await;
        self.maintenance.abort();
        let _ = (&mut self.maintenance).await;
        let store = self.inner.server.store();
        drop(self);
        // The tasks just aborted hold the store until they have unwound.
        if let Some(mut store) = store {
            while store.changed().await.is_ok() {}
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.maintenance.abort();
        self.control.abort();
    }
}

#[cfg(target_os = "linux")]
fn clock() -> io::Result<Arc<dyn Clock>> {
    Ok(Arc::new(BootClock::new()?))
}

#[cfg(not(target_os = "linux"))]
fn clock() -> io::Result<Arc<dyn Clock>> {
    Ok(Arc::new(ProcessClock::default()))
}

/// Trusted Group members may browse and connect, hold links here and relay
/// callers to this instance, and a request naming no audience reaches them
/// and this instance itself, whose Bindings include its own publications.
/// Configured grants admit their grantees for the same group; grants no
/// longer configured are revoked.
fn apply_trust(policy: &MemoryTender, own: &Fingerprint, state: &State) -> Result<(), Error> {
    let members: BTreeSet<Fingerprint> = state.trusted.iter().filter_map(|member| member.key.fingerprint()).collect();
    policy.set_intermediaries(members.clone())?;
    let mut group = members;
    group.insert(own.clone());
    policy.set_access(group.clone())?;
    policy.set_trusted_group(group.clone())?;
    for stale in policy.grants() {
        if !state.grants.iter().any(|grant| grant.grantee == stale.grantee && grant.scope == stale.scope) {
            policy.revoke(&stale.grantee, &stale.scope)?;
        }
    }
    for grant in &state.grants {
        policy.grant(Grant {
            grantee: grant.grantee.clone(),
            scope: grant.scope.clone(),
            audience_ceiling: group.clone(),
            expires_at: u64::MAX,
        })?;
    }
    Ok(())
}

impl Inner {
    fn apply_trust(&self, state: &State) -> Result<(), Error> {
        apply_trust(self.policy(), self.fingerprint(), state)?;
        let members: BTreeSet<_> = state.trusted.iter().filter_map(|member| member.key.fingerprint()).collect();
        self.server.links().retain(|peer| members.contains(peer));
        self.bindings.trust(state.trusted.clone());
        Ok(())
    }

    pub(crate) fn routes(&self) -> Vec<RouteStatus> {
        self.server.links().routes()
    }

    pub(crate) fn bindings(&self) -> Vec<BindingEntry> {
        self.bindings.bindings()
    }

    pub(crate) fn peers(&self) -> Vec<PeerStatus> {
        self.bindings.peers()
    }

    pub(crate) fn caller(&self, socket: &Path) -> Option<Caller> {
        self.callers.get(socket)
    }

    /// Everything the event feed reports. Hosted publications are read
    /// under the state lock, so a publish is seen with its endpoint.
    async fn snapshot(&self) -> Snapshot {
        let publications = self.publications().await.publications;
        Snapshot {
            peers: self.peers().into_iter().map(|peer| (peer.fingerprint.clone(), peer)).collect(),
            publications: publications.into_iter().map(|entry| (entry.publication.id.clone(), entry)).collect(),
            bindings: self.bindings().into_iter().map(|binding| (binding.publication.clone(), binding)).collect(),
        }
    }

    fn policy(&self) -> &MemoryTender {
        &self.server.policy
    }

    fn fingerprint(&self) -> &Fingerprint {
        &self.session.caller
    }

    pub(crate) fn instance(&self) -> Instance {
        Instance { key: self.identity.public_key(), fingerprint: self.fingerprint().clone(), peer_socket: self.paths.peer_socket() }
    }

    /// Signs a Muster device's first change, or its offer of itself, with this instance's key. What
    /// it signs is worked out again from what was read, never taken as it came, so nothing but
    /// those two can be signed, and only for a device that says this key is its own.
    pub(crate) fn sign_device(&self, request: &SignDevice) -> Result<DeviceSignature, NotSigned> {
        let payload = unhex(&request.payload).ok_or_else(|| NotSigned::Refused("the payload is not lowercase hex".into()))?;
        let (draft, device) =
            Unsigned::of_device(&request.payload_type, &payload).map_err(|refusal| NotSigned::Refused(refusal.to_string()))?;
        let key = self.identity.public_key();
        let own = format!("ed25519:{}", key.0);
        if !device.seen_as.iter().any(|seen| seen.as_str() == own) {
            return Err(NotSigned::NotListed);
        }
        let signature = self.identity.sign_device(&draft).iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(DeviceSignature { key, signature })
    }

    fn configured(&self, configured: ConfiguredPublication) -> PublishEndpoint {
        PublishEndpoint {
            id: PublicationId { scope: configured.scope.map_or_else(|| Scope::instance(self.fingerprint()), Scope), name: configured.name },
            label: Label(configured.label),
            display: configured.display,
            endpoint: configured.endpoint,
            audience: configured.audience,
            needs_caller: false,
        }
    }

    /// The endpoint is probed first, outside the state lock, so a slow
    /// endpoint never holds up other control requests. One that does not
    /// answer is reserved, unavailable, until maintenance sees it answer. So
    /// is one that needs its callers named while they can't be, saying why.
    pub(crate) async fn publish(&self, request: PublishEndpoint) -> Result<Publication, Error> {
        let live = reachable(&request.endpoint).await;
        let id = request.id.clone();
        self.publish_locked(&mut *self.state.lock().await, request, live).await?;
        self.policy().publications().into_iter().find(|publication| publication.id == id).ok_or(Error::Unavailable)
    }

    async fn publish_locked(&self, state: &mut State, request: PublishEndpoint, live: bool) -> Result<Lease, Error> {
        let claim = PublishRequest {
            id: request.id.clone(),
            label: request.label.clone(),
            display: request.display.clone(),
            audience: request.audience.clone(),
        };
        let unnamed = self.unnamed(&request);
        if let Some(cause) = unnamed {
            tracing::warn!(id = %request.id, "refusing every connection to a service that needs its callers named: {cause}");
        }
        let open = live && unnamed.is_none();
        let (lease, pump) = if open {
            let published = self.policy().publish(&self.session, claim).await?;
            let lease = published.lease;
            let endpoint = request.endpoint.clone();
            let carrier = Carrier {
                endpoint,
                callers: self.callers.clone(),
                needs_caller: request.needs_caller,
                policy: self.policy().clone(),
                session: self.session.clone(),
                lease: lease.clone(),
                stopped: self.stopped.clone(),
            };
            let pump = pump(published.incoming, carrier);
            (lease, Some(spawn(pump)))
        } else {
            (self.policy().reserve(&self.session, claim, unnamed)?, None)
        };
        // Only an accepted publication's socket reaches the Binder, so a
        // refused one never redirects the incumbent's Binding.
        self.endpoints.lock().expect("endpoints lock").insert(request.id.clone(), (lease.generation, request.endpoint.clone()));
        self.bindings.endpoints_changed();
        // Replacing an earlier Local drops it, which stops its pump; its
        // streams already open keep running on their own tasks.
        state.local.insert(request.id.clone(), Local { lease: lease.clone(), request, pump });
        if !open {
            self.reserved.send_replace(());
        }
        Ok(lease)
    }

    /// Why the callers of a service that needs them named can't be.
    fn unnamed(&self, request: &PublishEndpoint) -> Option<Unnamed> {
        request.needs_caller.then(|| self.callers.named().err()).flatten()
    }

    /// At start: the publications this instance made earlier and no longer
    /// configures are withdrawn, API ones included, which do not persist.
    async fn withdraw_unconfigured(&self, configured: &BTreeSet<PublicationId>) {
        let own = self.policy().publications().into_iter().filter(|publication| {
            &publication.publisher == self.fingerprint()
                && publication.availability != Availability::Withdrawn
                && !configured.contains(&publication.id)
        });
        for publication in own.collect::<Vec<_>>() {
            if let Err(error) = self.policy().withdraw(&self.session, &self.lease(&publication)).await {
                tracing::warn!(id = %publication.id, %error, "withdrawing an earlier publication failed");
            }
        }
    }

    /// Any publication this instance published, from the API or from
    /// configuration, before or since a restart. One another publisher has
    /// taken over is reported as denied, not withdrawn on its behalf.
    pub(crate) async fn withdraw(&self, id: &PublicationId) -> Result<(), Error> {
        let mut state = self.state.lock().await;
        let publication = self.own(&mut state, id)?;
        if publication.availability != Availability::Withdrawn {
            self.policy().withdraw(&self.session, &self.lease(&publication)).await?;
        }
        state.local.remove(id);
        Ok(())
    }

    /// The new audience also goes to the request that publishes again once a
    /// lost endpoint answers, so a recovery never restores the earlier one.
    pub(crate) async fn set_audience(&self, SetAudience { id, audience }: SetAudience) -> Result<Publication, Error> {
        let mut state = self.state.lock().await;
        let lease = self.lease(&self.own(&mut state, &id)?);
        self.policy().set_audience(&self.session, &lease, audience.clone())?;
        if let Some(local) = state.local.get_mut(&id) {
            local.request.audience = Some(audience);
        }
        self.own(&mut state, &id)
    }

    /// The authority's record of a publication of this instance's own,
    /// forgetting the local side of one that has gone or been taken over.
    fn own(&self, state: &mut State, id: &PublicationId) -> Result<Publication, Error> {
        let current = self.policy().publications().into_iter().find(|publication| &publication.id == id);
        let refused = match current {
            Some(publication) if &publication.publisher == self.fingerprint() => return Ok(publication),
            Some(_) => Error::Denied,
            None => Error::UnknownPublication,
        };
        state.local.remove(id);
        Err(refused)
    }

    fn lease(&self, publication: &Publication) -> Lease {
        Lease { id: publication.id.clone(), generation: publication.generation, publisher: publication.publisher.clone() }
    }

    pub(crate) async fn publications(&self) -> PublicationList {
        let state = self.state.lock().await;
        let publications = self
            .policy()
            .publications()
            .into_iter()
            .map(|publication| {
                let local = state.local.get(&publication.id).filter(|local| local.lease.generation == publication.generation);
                PublicationEntry {
                    endpoint: local.map(|local| local.request.endpoint.clone()),
                    requested_audience: local.and_then(|local| local.request.audience.clone()),
                    needs_caller: local.is_some_and(|local| local.request.needs_caller),
                    publication,
                }
            })
            .collect();
        PublicationList { epoch: self.epoch.clone(), publications }
    }

    pub(crate) async fn trusted(&self) -> Vec<TrustedMember> {
        let state = self.state.lock().await;
        state
            .trusted
            .iter()
            .filter_map(|instance| Some(TrustedMember { fingerprint: instance.key.fingerprint()?, instance: instance.clone() }))
            .collect()
    }

    /// Adding a member already present replaces its name and route.
    pub(crate) async fn trust(&self, instance: TrustedInstance) -> Result<TrustedMember, TrustError> {
        self.trust_locked(&mut *self.state.lock().await, instance)
    }

    fn trust_locked(&self, state: &mut State, instance: TrustedInstance) -> Result<TrustedMember, TrustError> {
        let fingerprint = instance.key.fingerprint().ok_or(TrustError::InvalidKey)?;
        if &fingerprint == self.fingerprint() {
            return Err(TrustError::OwnKey);
        }
        if let Some(route) = &instance.route {
            check_route(route).map_err(TrustError::InvalidRoute)?;
        }
        let mut trusted = state.trusted.clone();
        trusted.retain(|member| member.key != instance.key);
        trusted.push(instance.clone());
        self.change_trust(state, trusted)?;
        Ok(TrustedMember { fingerprint, instance })
    }

    fn untrust_locked(&self, state: &mut State, fingerprint: &Fingerprint) -> Result<(), TrustError> {
        let mut trusted = state.trusted.clone();
        trusted.retain(|member| member.key.fingerprint().as_ref() != Some(fingerprint));
        if trusted.len() == state.trusted.len() {
            return Err(TrustError::NotMember);
        }
        self.change_trust(state, trusted)
    }

    /// Apply, then persist; a failure at either step restores the previous
    /// group in the authority, and the file is only ever written whole.
    fn change_trust(&self, state: &mut State, trusted: Vec<TrustedInstance>) -> Result<(), TrustError> {
        let previous = mem::replace(&mut state.trusted, trusted);
        let applied = self
            .apply_trust(state)
            .map_err(TrustError::Tender)
            .and_then(|()| TrustedFile { instances: state.trusted.clone() }.save(&self.paths.trusted_file()).map_err(TrustError::Storage));
        if applied.is_err() {
            state.trusted = previous;
            if let Err(error) = self.apply_trust(state) {
                tracing::warn!(%error, "restoring the previous Trusted Group failed");
            }
            // A save can fail with the new file already in place.
            if let Err(error) = (TrustedFile { instances: state.trusted.clone() }.save(&self.paths.trusted_file())) {
                tracing::warn!(%error, "saving the previous Trusted Group again failed");
            }
        }
        applied
    }

    /// A list that doesn't have this instance among its homes is not one that it may speak for.
    pub(crate) fn set_hub(&self, set: SetHub) -> Result<(), NotSet> {
        if !set.members.homes.contains(self.fingerprint()) {
            return Err(NotSet::NotAHome);
        }
        self.hub.set(set).map_err(NotSet::Storage)
    }

    pub(crate) async fn trusted_count(&self) -> usize {
        self.state.lock().await.trusted.len()
    }

    /// Republish an own publication once its endpoint answers again, and
    /// forget one that another publisher has taken over or that has gone.
    /// The authority is read under the state lock, so a publish cannot land
    /// between the two; endpoints are probed outside it. True while an own
    /// publication is still waiting for its endpoint. One refused as its
    /// callers can't be named waits for nothing.
    async fn maintain(&self) -> bool {
        let mut waiting = false;
        let mut recovering = Vec::new();
        {
            let mut state = self.state.lock().await;
            let records: BTreeMap<_, _> =
                self.policy().publications().into_iter().map(|publication| (publication.id.clone(), publication)).collect();
            state.local.retain(|id, local| {
                let ours = records.get(id).filter(|record| {
                    &record.publisher == self.fingerprint()
                        && record.generation == local.lease.generation
                        && record.availability != Availability::Withdrawn
                });
                if let Some(record) = ours
                    && record.availability == Availability::Unavailable
                    // Nothing ends that refusal while this runs.
                    && record.unnamed.is_none()
                {
                    recovering.push((local.lease.clone(), local.request.endpoint.clone()));
                }
                ours.is_some()
            });
        }
        for (lease, endpoint) in recovering {
            if !reachable(&endpoint).await {
                waiting = true;
                continue;
            }
            let mut state = self.state.lock().await;
            // Read only now: its audience may have changed during the probe.
            let Some(request) = state.local.get(&lease.id).filter(|local| local.lease == lease).map(|local| local.request.clone()) else {
                continue;
            };
            let id = lease.id;
            if let Err(error) = self.publish_locked(&mut state, request, true).await {
                tracing::warn!(%id, %error, "republishing a recovered endpoint failed");
                waiting = true;
            }
        }
        waiting
    }
}

/// Why this instance's hub was not set.
#[derive(Debug)]
pub(crate) enum NotSet {
    NotAHome,
    Storage(io::Error),
}

/// Why this instance did not sign for a Muster device.
#[derive(Debug)]
pub(crate) enum NotSigned {
    /// It is neither a device's first change nor a device's offer, or it breaks Muster's rules.
    Refused(String),
    NotListed,
}

/// The bytes of lowercase hex.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f').then(|| char::from(byte).to_digit(16)).flatten();
    let pairs = text.as_bytes().chunks(2).map(|pair| match pair {
        [high, low] => u8::try_from(digit(*high)? << 4 | digit(*low)?).ok(),
        _ => None,
    });
    pairs.collect()
}

#[derive(Debug)]
pub(crate) enum TrustError {
    InvalidKey,
    OwnKey,
    InvalidRoute(String),
    NotMember,
    Storage(io::Error),
    /// The instance is not trusted, but its line is still in this file.
    LineStays(PathBuf, io::Error),
    Tender(Error),
}

/// Maintains when the authority's live leases change, which is how an own
/// publication becomes unavailable, is withdrawn or is taken over, and when
/// one is reserved without a live endpoint. While an own publication waits
/// for its endpoint, it probes the endpoint again with backoff.
async fn maintain(maintained: Weak<Inner>, mut leases: watch::Receiver<()>, mut reserved: watch::Receiver<()>) {
    let mut delay = RECOVERY_FIRST;
    let mut probe = None;
    loop {
        select! {
            changed = leases.changed() => if changed.is_err() { break },
            changed = reserved.changed() => if changed.is_err() { break },
            () = until(probe) => {}
        }
        let Some(inner) = maintained.upgrade() else { break };
        if inner.maintain().await {
            probe = Some(Instant::now() + delay);
            delay = (delay * 2).min(RECOVERY_LONGEST);
        } else {
            probe = None;
            delay = RECOVERY_FIRST;
        }
    }
}

async fn reachable(endpoint: &Path) -> bool {
    matches!(timeout(ENDPOINT_TIMEOUT, local::connect(endpoint)).await, Ok(Ok(_)))
}

/// What carries a publication's streams to its local endpoint.
#[derive(Clone)]
struct Carrier {
    endpoint: PathBuf,
    callers: Callers,
    needs_caller: bool,
    policy: MemoryTender,
    session: Session,
    lease: Lease,
    /// Closed when the daemon stops.
    stopped: watch::Receiver<()>,
}

/// Carry each accepted stream to the local endpoint, on a task that ends with
/// the stream or the daemon, whichever is first.
async fn pump(mut incoming: mpsc::UnboundedReceiver<Incoming>, carrier: Carrier) {
    while let Some(incoming) = incoming.recv().await {
        let carrier = carrier.clone();
        let mut stopped = carrier.stopped.clone();
        spawn(async move {
            select! {
                () = carrier.carry(incoming) => {}
                _ = stopped.changed() => {}
            }
        });
    }
}

impl Carrier {
    /// From a client socket that names its caller for as long as it is open.
    /// A failed open marks the publication unavailable; maintenance publishes
    /// it again once it answers.
    async fn carry(self, Incoming { caller, via, carried, mut stream }: Incoming) {
        let protection = Some(Protection::arriving(&self.policy.host(), &caller, via.as_ref(), carried));
        let caller = Caller { instance: caller, via, publication: self.lease.id.clone(), protection };
        match open(&self.callers, &self.endpoint, caller, self.needs_caller).await {
            Some((mut service, entry)) => {
                let _ = copy_bidirectional(&mut stream, &mut service).await;
                // Forgotten before the daemon closes its end of the connection.
                drop(entry);
            }
            None => {
                let _ = self.policy.disconnect(&self.session, &self.lease).await;
            }
        }
    }
}

async fn open(callers: &Callers, endpoint: &Path, caller: Caller, needs_caller: bool) -> Option<(ByteStream, Option<Entry>)> {
    for attempt in 0..OPEN_ATTEMPTS {
        if attempt > 0 {
            sleep(OPEN_RETRY * attempt).await;
        }
        if let Ok(Ok(service)) = timeout(ENDPOINT_TIMEOUT, callers.connect(endpoint, caller.clone(), needs_caller)).await {
            return Some(service);
        }
    }
    None
}

/// Serve until SIGINT or SIGTERM, or on Windows until Ctrl+C, the console
/// closes or the system shuts down.
pub async fn serve(paths: Paths) -> io::Result<()> {
    let daemon = Daemon::start_for(paths, Some(Box::new(ProcessEnvVars))).await?;
    let instance = daemon.instance();
    tracing::info!(fingerprint = %instance.fingerprint.0, peer = %instance.peer_socket.display(), "tender serving");
    #[cfg(unix)]
    {
        let mut terminate = signal(SignalKind::terminate())?;
        select! {
            _ = ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        let (mut close, mut shutdown) = (ctrl_close()?, ctrl_shutdown()?);
        select! {
            _ = ctrl_c() => {}
            _ = close.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
    daemon.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use rigging_stream::local::LocalListener;
    use tempfile::{Builder, TempDir};

    use super::*;
    use crate::Label;

    struct Root(PathBuf);

    impl EnvVars for Root {
        fn get(&self, key: &str) -> Option<String> {
            (key == "TENDER_ROOT").then(|| self.0.to_string_lossy().into_owned())
        }
    }

    /// A daemon's directories under a root of its own, as `TENDER_ROOT` gives.
    fn root() -> (TempDir, Paths) {
        let mut builder = Builder::new();
        builder.prefix("td-");
        #[cfg(unix)]
        builder.permissions(Permissions::from_mode(0o700));
        let root = builder.tempdir().expect("root");
        let paths = Paths::from_env(&Root(root.path().to_owned())).expect("paths");
        (root, paths)
    }

    /// A Local Endpoint for a service of the test's own, below the root's runtime.
    fn endpoint(paths: &Paths) -> PathBuf {
        paths.runtime.join("service")
    }

    // A publish that lands while maintenance waits for the state lock survives
    // it: maintenance compares against the authority as of holding the lock.
    #[tokio::test]
    async fn maintenance_keeps_a_concurrent_publish() {
        let (_root, paths) = root();
        let endpoint = endpoint(&paths);
        let daemon = Daemon::start(paths).await.expect("start");
        let _listener = LocalListener::bind(&endpoint).expect("service");
        let id = PublicationId::new("vessel/scope", "service");
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label("echo".into()),
            display: String::new(),
            endpoint,
            audience: None,
            needs_caller: false,
        };
        let inner = daemon.inner.clone();
        let mut state = inner.state.lock().await;
        let maintaining = spawn({
            let inner = inner.clone();
            async move { inner.maintain().await }
        });
        sleep(Duration::from_millis(50)).await;
        inner.publish_locked(&mut state, request, true).await.expect("publish");
        drop(state);
        maintaining.await.expect("maintain");
        assert!(inner.state.lock().await.local.contains_key(&id), "maintenance dropped a publish it raced");
        drop(inner);
        daemon.shutdown().await;
    }

    // A publication reserved because its endpoint did not answer goes live
    // once the endpoint answers, with nothing else happening, within the
    // longest probe backoff.
    #[tokio::test(start_paused = true)]
    async fn reserved_publication_goes_live_once_its_endpoint_answers() {
        let (_root, paths) = root();
        let endpoint = endpoint(&paths);
        let daemon = Daemon::start(paths).await.expect("start");
        let id = PublicationId::new("vessel/scope", "service");
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label("echo".into()),
            display: String::new(),
            endpoint: endpoint.clone(),
            audience: None,
            needs_caller: false,
        };
        let reserved = daemon.inner.publish(request).await.expect("reserve");
        assert_eq!(reserved.availability, Availability::Unavailable);
        let mut watch = daemon.inner.policy().watch(&daemon.inner.session).await.expect("watch");

        // Probes that find nothing back off to the longest delay.
        sleep(RECOVERY_LONGEST * 4).await;
        let _listener = LocalListener::bind(&endpoint).expect("service");
        let answered = Instant::now();
        let live = |snapshot: &[Publication]| {
            snapshot.iter().any(|publication| publication.id == id && publication.availability == Availability::Available)
        };
        timeout(RECOVERY_LONGEST * 2, async { while !live(&watch.recv().await.expect("watch open")) {} })
            .await
            .expect("published again once the endpoint answers");
        assert!(answered.elapsed() <= RECOVERY_LONGEST, "probed within the longest backoff, after {:?}", answered.elapsed());
        daemon.shutdown().await;
    }

    // Each name the daemon makes is checked for at the longest runtime
    // directory that holds it, and one byte past that.
    #[cfg(unix)]
    #[test]
    fn a_start_says_what_the_runtime_directory_has_no_room_for() {
        let lacking = |length: usize| {
            let said = no_room(Path::new(&format!("/{}", "r".repeat(length - 1))));
            (said.iter().any(|said| said.contains("no caller can be named")), said.iter().any(|said| said.contains("Bindings")))
        };
        assert_eq!([67, 68, 84, 85].map(lacking), [(false, false), (false, true), (false, true), (true, true)]);
    }
}
