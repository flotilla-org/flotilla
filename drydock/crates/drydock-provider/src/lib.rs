//! The Rust provider interface, for a provider compiled into `drydock-host` and for one it loads from
//! a file, so it builds for WASM too. Shared methods permit independent concurrent calls.
mod chunks;
mod content;
pub mod egress;
mod network;
use async_trait::async_trait;
pub use bytes::Bytes;
pub use chunks::chunks;
pub use content::*;
use drydock_protocol::*;
pub use network::*;
pub use rigging_stream::ByteStream;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
/// Errors are serialized to authenticated host clients, including snapshot readers.
/// The main server masks configured credential values in public diagnostics.
/// Credentials, tokens and reach recipes still use Secret fields.
pub type Result<T> = std::result::Result<T, ProtocolError>;
/// Runs `task` beside the call that starts it: how a provider keeps a stream going after it has
/// answered. The task ends itself when its stream's far end is dropped.
pub fn spawn(task: impl Future<Output = ()> + Send + 'static) {
    #[cfg(not(target_family = "wasm"))]
    tokio::spawn(task);
    #[cfg(target_family = "wasm")]
    rigging_part_wasm::guest::spawn(task);
}
/// A provision's result: a failure says what it left at the vendor.
pub type ProvisionResult = std::result::Result<Provisioned, ProvisionFailure>;
pub fn refused(reason: impl Into<String>) -> ProtocolError {
    ProtocolError::Refused { reason: reason.into() }
}
/// The platform a module prepares for. The server resolves it from the request
/// and the module's declared platforms before calling `prepare`.
pub fn prepare_platform(request: &PrepareRequest) -> Result<Platform> {
    request.platform.clone().ok_or_else(|| refused("prepare reached the module without a resolved platform"))
}
/// A requested platform, or the first declared one, provided it is declared.
pub fn resolve_platform(requested: Option<Platform>, declared: &[Platform]) -> Result<Platform> {
    let offered = || declared.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    let unsupported = |platform: Platform, reason: String| ProtocolError::ImageRefused {
        reason,
        refusal: ImageRefusal::UnsupportedPlatform { platform },
    };
    match requested {
        None => declared.first().cloned().ok_or_else(|| refused("provider declares no platforms it can run")),
        Some(platform) if declared.contains(&platform) => Ok(platform),
        Some(platform) if declared.is_empty() => {
            Err(unsupported(platform.clone(), format!("provider cannot run {platform}: it declares no platforms")))
        }
        Some(platform) => Err(unsupported(platform.clone(), format!("provider cannot run {platform}; it offers {}", offered()))),
    }
}
/// The image route a module prepares by. The host resolves it from the request
/// and the module's declared routes before calling `prepare`.
pub fn prepare_route(request: &PrepareRequest) -> Result<ImageRouteKind> {
    request.route.ok_or_else(|| refused("prepare reached the module without a resolved image route"))
}
/// A requested image route, or the first declared one, provided it is declared.
pub fn resolve_route(requested: Option<ImageRouteKind>, declared: &[ImageRoute]) -> Result<ImageRouteKind> {
    match requested {
        None => declared.first().map(ImageRoute::kind).ok_or_else(|| refused("provider declares no image routes")),
        Some(route) if declared.iter().any(|d| d.kind() == route) => Ok(route),
        Some(route) => Err(refused(format!(
            "provider has no {route} image route; it offers {}",
            declared.iter().map(|d| d.kind().to_string()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// A mount, refused unless the module's declared storage takes its kind at
/// `at`, read-only too when it asks for that.
pub fn check_mount(capabilities: &Capabilities, mount: &Mount, at: Attach) -> Result<()> {
    let kind = mount.storage.kind();
    let declared = capabilities.storage(kind).ok_or_else(|| refused(format!("{kind} storage: the provider mounts none")))?;
    if !declared.attach.contains(&at) {
        let when = match at {
            Attach::Provision => "in a provision",
            Attach::Running => "to a running environment",
        };
        return Err(refused(format!("{kind} storage: the provider cannot attach it {when}")));
    }
    if mount.read_only && !declared.read_only {
        return Err(refused(format!("{kind} storage: the provider cannot mount it read-only")));
    }
    Ok(())
}

/// Modules always receive a declared platform and image route: the requested
/// ones, or the first of each. Both the server and hosts resolve them.
pub async fn prepare_for_platform(p: &dyn Provider, mut r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
    let capabilities = p.capabilities();
    let platform = resolve_platform(r.platform.take(), &capabilities.platforms)?;
    r.route = Some(resolve_route(r.route.take(), &capabilities.image_routes)?);
    r.platform = Some(platform.clone());
    let prepared = p.prepare(r, c).await?;
    // The prepared form names what was built; a different platform is a module bug.
    if prepared.platform != platform {
        return Err(ProtocolError::Internal {
            reason: format!("module prepared {} for a {platform} request", prepared.platform),
            provider_error: String::new(),
        });
    }
    Ok(prepared)
}

/// Factories are transactional: do not spawn observers or publish before commit.
/// Modules are stateless translators; the server owns observation. No module retries.
#[async_trait]
pub trait Module: Send + Sync {
    /// Modules override this when their minimum differs from one CPU/GiB.
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: 1 << 30, disk_bytes: Some(1 << 30) }
    }
    fn version(&self) -> &str;
    /// Whether instances can be given their endpoint as
    /// [`ProviderConfiguration::endpoint`], and so have a parent.
    fn takes_endpoint(&self) -> bool {
        false
    }
    /// How the module's engine starts in a parent environment.
    fn recipe(&self) -> Option<Recipe> {
        None
    }
    /// Cancelled when the host stops. Dropping the future must release uncommitted
    /// resources; factories must yield while waiting on external work.
    async fn configure(&self, name: &str, config: &ProviderConfiguration, network: Arc<dyn Network>) -> Result<Arc<dyn Provider>>;
}
/// The credential for one call: the request's `Drydock-Credential`, if any.
#[derive(Clone, Default)]
pub struct Credentials(Option<Secret>);
impl Credentials {
    pub fn new(value: Option<Secret>) -> Self {
        Self(value)
    }
    pub fn token(&self) -> Option<&Secret> {
        self.0.as_ref()
    }
}
/// Created versus Existing preserves the public 201/200 distinction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Provisioned<T = Environment> {
    Created(T),
    Existing(T),
}
impl<T> Provisioned<T> {
    pub fn new(created: bool, row: T) -> Self {
        if created { Self::Created(row) } else { Self::Existing(row) }
    }
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Provisioned<U> {
        match self {
            Self::Created(row) => Provisioned::Created(f(row)),
            Self::Existing(row) => Provisioned::Existing(f(row)),
        }
    }
    pub fn into_inner(self) -> T {
        let (Self::Created(row) | Self::Existing(row)) = self;
        row
    }
}
/// No host-side provider lock. Implementations own any internal synchronization.
/// Capability declarations are stable, but for what the provider's engine or
/// machine states of itself (its platforms, its workspace root, whether it
/// remaps users): the server reads those after each refresh of readiness, so a
/// module that reports itself ready must state them as they are now. The
/// server gates optional calls in one place; optional ports are stable for the configured lifetime. Omit unsupported ports.
#[async_trait]
pub trait Provider: Send + Sync {
    fn operations(&self) -> Operations<'_> {
        Operations::default()
    }
    fn capabilities(&self) -> Capabilities;
    /// The ways the vendor offers to hear about environments. A webhook way
    /// needs the [`VendorEvents`] port.
    fn ways_in(&self) -> Vec<WayIn>;
    fn readiness(&self, c: &Credentials) -> Readiness {
        if c.token().is_some() { Readiness::Ready } else { Readiness::MissingCredential { reason: "credential not delivered".into() } }
    }
    /// Refresh transport-backed readiness facts before server admission. Local
    /// providers already expose current facts synchronously through readiness().
    async fn refresh_readiness(&self, _c: &Credentials) {}
    fn rate_limits(&self) -> Vec<RateLimit> {
        vec![]
    }
    /// The devices it can lend, as its engine lists them; read after each
    /// refresh of readiness, as the capabilities are.
    fn devices(&self) -> Vec<OfferedDevice> {
        vec![]
    }
    /// How long the module's settings let an operation's own long step take: a
    /// pull, a build, a create. The server allows for the short calls around
    /// it, and at least [`LONG_OPERATION_SECONDS`]. Fixed once configured.
    fn time_limits(&self) -> Vec<TimeLimit> {
        vec![]
    }
    /// On [`BootstrapRoute::Bake`], append this build's tools image under
    /// /opt/drydock, preserving the base's entrypoint, command and init; on
    /// Upload, make the base image alone available. Record the provider's
    /// prepared form using the module's key (the base image, the platform and
    /// provider prepare-time constraints, never the tools image). The
    /// request's platform is resolved and declared; build for it (see
    /// [`prepare_platform`]) and return it in the prepared form.
    /// See ci/tools-image/README.md for the full prepare/start outcome contract.
    async fn prepare(&self, request: PrepareRequest, c: &Credentials) -> Result<Prepared>;
    /// drydockd hands over deny-all destinations in normal form: host names
    /// lowercase with no final dot, an IPv4 literal host as its /32 CIDR, and
    /// IPv4 CIDRs with their host bits cleared. A step that fails after the
    /// vendor made the environment leaves it as it is and names it in the
    /// failure; the vendor's create call fails as
    /// [`ProvisionFailure::creating`].
    async fn provision(&self, request: ProvisionRequest, c: &Credentials) -> ProvisionResult;
    /// A row becoming running emits a Running event carrying its granted_size
    /// when stated; a row without one emits Running with no size.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>>;
    /// A failed guest probe still returns the environment, with egress_measured false.
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment>;
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()>;
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach>;
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream>;
    /// What another copy of this provider must know to serve one relay or feed, when it is loaded
    /// from a file as WebAssembly: a provider that keeps environments itself, not a vendor,
    /// says what it keeps. No credential is in it.
    fn handover(&self) -> Option<serde_json::Value> {
        None
    }
    /// Takes what [`Self::handover`] answered elsewhere, before any call.
    fn take_over(&self, _state: serde_json::Value) {}
}
pub type Registry = BTreeMap<String, Arc<dyn Module>>;

/// Borrowed optional ports; calls retain shared-reference concurrency.
#[derive(Default)]
pub struct Operations<'a> {
    pub exec: Option<&'a dyn Exec>,
    pub suspend_resume: Option<&'a dyn SuspendResume>,
    /// Present exactly when the capabilities declare `pause`.
    pub pause: Option<&'a dyn Pause>,
    pub export: Option<&'a dyn ExportOperation>,
    pub usage: Option<&'a dyn UsageOperation>,
    pub quota: Option<&'a dyn QuotaOperation>,
    pub files: Option<&'a dyn GuestFiles>,
    pub push_access: Option<&'a dyn PushAccessOperation>,
    pub events: Option<&'a dyn VendorEvents>,
    /// Present exactly when the ways in declare [`WayIn::Feed`]; the feed's
    /// lines are read through `events`.
    pub feed: Option<&'a dyn VendorFeed>,
    pub streams: Option<&'a dyn Streams>,
    /// Present exactly when some declared storage kind attaches while running.
    pub mounts: Option<&'a dyn Mounts>,
    pub journal: Option<&'a dyn Journal>,
}
/// Reads the journal of the provider's machine, for its own environments and
/// those of the instances it is the parent of.
#[async_trait]
pub trait Journal: Send + Sync {
    /// The journal's words that systemd-oomd killed `ended`; none when it
    /// says no such thing.
    async fn oomd_kill(&self, ended: &EndedUnit, c: &Credentials) -> Result<Option<String>>;
}
/// Attaches storage to a running environment and detaches it. Detaching
/// never deletes the storage.
#[async_trait]
pub trait Mounts: Send + Sync {
    /// False when the same mount is already at its target; a different mount
    /// there is a conflict.
    async fn attach(&self, id: &str, mount: Mount, c: &Credentials) -> Result<bool>;
    /// Not found, as [`Missing::Mount`], when nothing is mounted at `target`.
    async fn detach(&self, id: &str, target: &str, c: &Credentials) -> Result<()>;
}
pub fn mount_conflict(target: &str) -> ProtocolError {
    ProtocolError::Conflict { reason: format!("another mount is at {target}") }
}
pub fn nothing_mounted(target: &str) -> ProtocolError {
    ProtocolError::NotFound { reason: format!("nothing is mounted at {target}"), missing: Some(Missing::Mount) }
}
/// Opens streams to endpoints on the provider's machine, for the instances it
/// is the parent of. An endpoint of a form not in [`Capabilities::carries`],
/// or one the provider cannot open, is refused.
#[async_trait]
pub trait Streams: Send + Sync {
    async fn open(&self, endpoint: &Carried, c: &Credentials) -> Result<ByteStream>;
}
/// Reads the vendor's own event deliveries.
#[async_trait]
pub trait VendorEvents: Send + Sync {
    /// What one delivery says: each environment it is about, in the vendor's
    /// state. A delivery about nothing drydock follows says nothing.
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>>;
}
/// Opens the vendor's own event stream, the [`WayIn::Feed`] way in.
#[async_trait]
pub trait VendorFeed: Send + Sync {
    /// The vendor's stream, its bytes as the vendor sends them: one JSON
    /// value per line, each read by [`VendorEvents::event`]. Answers once the
    /// vendor has accepted the stream. drydockd reads it, lists, and opens it
    /// again when it ends; the module never reopens it.
    async fn open(&self, c: &Credentials) -> Result<ByteStream>;
}
#[async_trait]
pub trait Exec: Send + Sync {
    async fn exec(&self, id: &str, request: ExecRequest, c: &Credentials) -> Result<ByteStream>;
}
/// Writes files into a guest through the provider's own file API. On
/// [`BootstrapRoute::Upload`] drydockd puts the agent in each vessel this way
/// and starts it through [`Exec`]; such a module starts no agent itself.
#[async_trait]
pub trait GuestFiles: Send + Sync {
    /// Write `content` at `file.path` with `file.mode`, making its parents and
    /// replacing what is there. The file is complete, and has its mode, only
    /// when this returns: callers rely on neither before. Give `content` to a
    /// request as its body, or read it in pieces: never hold all of it.
    async fn put(&self, id: &str, file: GuestFile, content: Content, c: &Credentials) -> Result<()>;
}
/// Mints push access to the provider's own registry, where drydockd copies
/// an image for the [`ImageRoute::ProviderPush`] route.
#[async_trait]
pub trait PushAccessOperation: Send + Sync {
    async fn push_access(&self, c: &Credentials) -> Result<PushAccess>;
}
#[async_trait]
pub trait SuspendResume: Send + Sync {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken>;
    async fn resume(&self, id: &str, token: ResumeToken, c: &Credentials) -> Result<()>;
}
/// Pauses an environment where it runs, keeping its memory resident. The
/// token it returns resumes it through [`SuspendResume::resume`], which
/// continues a paused environment as well as a suspended one.
#[async_trait]
pub trait Pause: Send + Sync {
    async fn pause(&self, id: &str, c: &Credentials) -> Result<ResumeToken>;
}
#[async_trait]
pub trait ExportOperation: Send + Sync {
    async fn export(&self, id: &str, c: &Credentials) -> Result<Export>;
}
#[async_trait]
pub trait UsageOperation: Send + Sync {
    async fn usage(&self, period: Period, c: &Credentials) -> Result<Usage>;
}
#[async_trait]
pub trait QuotaOperation: Send + Sync {
    async fn quota(&self, c: &Credentials) -> Result<Quota>;
}

impl From<Operations<'_>> for Ports {
    fn from(p: Operations<'_>) -> Self {
        Self {
            exec: p.exec.is_some(),
            suspend_resume: p.suspend_resume.is_some(),
            pause: p.pause.is_some(),
            export: p.export.is_some(),
            usage: p.usage.is_some(),
            quota: p.quota.is_some(),
            files: p.files.is_some(),
            push_access: p.push_access.is_some(),
            feed: p.feed.is_some(),
            streams: p.streams.is_some(),
            journal: p.journal.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Omitted means the first declared platform; an undeclared one is refused
    // with the typed unsupported-platform code, naming what the provider offers.
    #[test]
    fn platform_resolution() {
        let amd = Platform::new("linux", "amd64");
        let arm = Platform::new("linux", "arm64");
        let declared = [arm.clone(), amd.clone()];
        assert_eq!(resolve_platform(None, &declared).unwrap(), arm);
        assert_eq!(resolve_platform(Some(amd.clone()), &declared).unwrap(), amd);
        let unsupported = |e: ProtocolError| match e {
            ProtocolError::ImageRefused { refusal: ImageRefusal::UnsupportedPlatform { platform }, reason } => (platform, reason),
            other => panic!("{other:?}"),
        };
        let s390x = Platform::new("linux", "s390x");
        let (platform, reason) = unsupported(resolve_platform(Some(s390x.clone()), &declared).unwrap_err());
        assert_eq!(platform, s390x);
        assert!(reason.contains("linux/arm64, linux/amd64"), "{reason}");
        assert!(matches!(resolve_platform(None, &[]), Err(ProtocolError::Refused { .. })));
        assert_eq!(unsupported(resolve_platform(Some(amd.clone()), &[]).unwrap_err()).0, amd);
        assert!(prepare_platform(&request(None, None)).is_err());
    }
    // Image routes resolve like platforms: omitted means the first declared
    // route, any declared route is honoured, and an undeclared one is refused.
    #[test]
    fn route_resolution() {
        let push = ImageRoute::ProviderPush {
            protocol: PushProtocol::OciDistribution,
            credential_lifetime_seconds: None,
            tools_layer: ToolsLayer::Host,
            max_image_bytes: None,
            chunk_bytes: None,
        };
        let pull = ImageRoute::RegistryPull {
            auth: RegistryAuthKind::Basic,
            registration: CredentialRegistration::ProviderApi,
            digest_references: true,
            tools_layer: ToolsLayer::Provider,
        };
        let declared = [push, pull];
        assert_eq!(resolve_route(None, &declared).unwrap(), ImageRouteKind::ProviderPush);
        assert_eq!(resolve_route(Some(ImageRouteKind::RegistryPull), &declared).unwrap(), ImageRouteKind::RegistryPull);
        assert!(matches!(resolve_route(Some(ImageRouteKind::RemoteBuild), &declared), Err(ProtocolError::Refused { .. })));
        assert!(matches!(resolve_route(None, &[]), Err(ProtocolError::Refused { .. })));
        assert!(prepare_route(&request(Some(Platform::new("linux", "amd64")), None)).is_err());
    }
    fn request(platform: Option<Platform>, route: Option<ImageRouteKind>) -> PrepareRequest {
        PrepareRequest {
            platform,
            route,
            image_pull: None,
            size: Size { cpus: 1.0, memory_bytes: 1, disk_bytes: Some(1) },
            image_digest: "i".into(),
            tools_digest: "t".into(),
        }
    }
}
