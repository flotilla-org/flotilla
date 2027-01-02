//! Provider traits over a host's public API: the routes a client would use
//! against the server, each call carrying its credential as `Drydock-Credential`.
use super::module::*;
use crate::{
    api::ProviderApi,
    client::{Client, Error},
};
use async_trait::async_trait;
use drydock_protocol::*;
use std::sync::Arc;
// Keep the cause. A failed mutating call (`Gate::mutates`) uses `mutation`: its
// outcome is unknown. A malformed reply is a host defect, not an outage.
fn error(e: Error) -> ProtocolError {
    bridge(e, "provider host unavailable")
}
fn mutation(e: Error) -> ProtocolError {
    bridge(e, "provider host unavailable; operation outcome may be unknown")
}
fn bridge(e: Error, unavailable: &str) -> ProtocolError {
    match e {
        Error::Protocol(e) => e,
        Error::InvalidResponse(_) | Error::InvalidRequest(_) => {
            ProtocolError::Internal { reason: "provider host bridge failed".into(), provider_error: e.to_string() }
        }
        e => ProtocolError::Unavailable { reason: unavailable.into(), retry_after: None, provider_error: Some(e.to_string()) },
    }
}
struct RemoteModule {
    client: Client,
    module: LoadableModule,
}
/// The host's modules. Configuring one configures the host's provider of that
/// name, without the server-only credential key.
pub fn registry(client: Client, hello: &Hello) -> Registry {
    // The runtime owns each call's deadline; the host transport adds none.
    let client = client.with_request_timeout(std::time::Duration::MAX);
    hello
        .loadable_modules
        .iter()
        .map(|m| (m.name.clone(), Arc::new(RemoteModule { client: client.clone(), module: m.clone() }) as Arc<dyn Module>))
        .collect()
}
#[async_trait]
impl Module for RemoteModule {
    fn version(&self) -> &str {
        &self.module.version
    }
    fn smallest_size(&self) -> Size {
        self.module.smallest_size.clone()
    }
    fn takes_endpoint(&self) -> bool {
        self.module.takes_endpoint
    }
    fn recipe(&self) -> Option<Recipe> {
        self.module.recipe.clone()
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, _http: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let config = config.for_host();
        let patch = serde_json::json!({ "providers": { name: config } });
        self.client.configure(crate::api::ConfigUpdate::MergePatch(patch)).await.map_err(error)?;
        let declaration = self.client.provider(name).await.map_err(error)?;
        Ok(Arc::new(RemoteProvider {
            client: self.client.clone(),
            stated: std::sync::Mutex::new(Stated {
                readiness: declaration.readiness.clone(),
                capabilities: declaration.capabilities.clone(),
                devices: declaration.devices.clone(),
            }),
            declaration,
        }))
    }
}
struct RemoteProvider {
    client: Client,
    /// The host's first declaration, read only for what is fixed once
    /// configured: name, ports, ways in and limits.
    declaration: ProviderDeclaration,
    stated: std::sync::Mutex<Stated>,
}
/// What the host last declared, replaced whole: a provider is never ready
/// with the capabilities it had before.
struct Stated {
    readiness: Readiness,
    capabilities: Capabilities,
    devices: Vec<OfferedDevice>,
}
impl RemoteProvider {
    fn stated(&self) -> std::sync::MutexGuard<'_, Stated> {
        self.stated.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn host(&self, c: &Credentials) -> Client {
        self.client.clone().credentialed(c.token().cloned())
    }
    fn name(&self) -> &str {
        &self.declaration.provider
    }
}
#[async_trait]
impl Provider for RemoteProvider {
    fn capabilities(&self) -> Capabilities {
        self.stated().capabilities.clone()
    }
    fn ways_in(&self) -> Vec<WayIn> {
        // A host that declares none offers drydockd no way in.
        self.declaration.ways_in.clone().unwrap_or_default()
    }
    fn rate_limits(&self) -> Vec<RateLimit> {
        self.declaration.rate_limits.clone()
    }
    fn devices(&self) -> Vec<OfferedDevice> {
        self.stated().devices.clone()
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        self.declaration.time_limits.clone()
    }
    fn readiness(&self, c: &Credentials) -> Readiness {
        let readiness = self.stated().readiness.clone();
        if !matches!(readiness, Readiness::Ready | Readiness::MissingCredential { .. }) {
            return readiness;
        }
        // A host that reports a provider ready without having been given a credential
        // is one that needs none. Modules that need one must report MissingCredential until
        // it arrives, as the trait's default does; the mixed-config test in tests/local.rs pins that.
        if c.token().is_some() || matches!(readiness, Readiness::Ready) {
            Readiness::Ready
        } else {
            Readiness::MissingCredential { reason: "credential not delivered".into() }
        }
    }
    async fn refresh_readiness(&self, c: &Credentials) {
        let answer = self.host(c).provider(self.name()).await;
        let mut stated = self.stated();
        match answer {
            Ok(ProviderDeclaration { readiness, capabilities, devices, .. }) => *stated = Stated { readiness, capabilities, devices },
            Err(e) => stated.readiness = Readiness::Unknown { reason: format!("provider host unavailable: {e}") },
        }
    }
    fn operations(&self) -> Operations<'_> {
        let ports = &self.declaration.ports;
        Operations {
            exec: ports.exec.then_some(self),
            suspend_resume: ports.suspend_resume.then_some(self),
            pause: ports.pause.then_some(self),
            export: ports.export.then_some(self),
            usage: ports.usage.then_some(self),
            quota: ports.quota.then_some(self),
            files: ports.files.then_some(self),
            push_access: ports.push_access.then_some(self),
            // A webhook or feed way in is the declaration of this port.
            events: self
                .declaration
                .ways_in
                .iter()
                .flatten()
                .any(|w| matches!(w, WayIn::Webhook { .. } | WayIn::Feed { .. }))
                .then_some(self),
            feed: ports.feed.then_some(self),
            streams: ports.streams.then_some(self),
            mounts: self.declaration.capabilities.attaches_running().then_some(self),
            journal: ports.journal.then_some(self),
        }
    }
    async fn prepare(&self, request: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        self.host(c).prepare(self.name(), &request).await.map_err(mutation)
    }
    async fn provision(&self, request: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        self.host(c)
            .provision(self.name(), &request)
            .await
            .map_err(|failure| ProvisionFailure { error: mutation(failure.error), left: failure.left })
    }
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        self.host(c).list(self.name()).await.map_err(error)
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.host(c).inspect(self.name(), id).await.map_err(error)
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.host(c).destroy(self.name(), id).await.map_err(mutation)
    }
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
        self.host(c).reach(self.name(), id).await.map_err(error)
    }
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        self.host(c).relay(self.name(), id).await.map_err(error)
    }
}
#[async_trait]
impl Streams for RemoteProvider {
    async fn open(&self, endpoint: &Carried, c: &Credentials) -> Result<ByteStream> {
        self.host(c).stream(self.name(), endpoint).await.map_err(error)
    }
}
#[async_trait]
impl Mounts for RemoteProvider {
    async fn attach(&self, id: &str, mount: Mount, c: &Credentials) -> Result<bool> {
        let attached = self.host(c).attach(self.name(), id, &mount).await.map_err(mutation)?;
        Ok(matches!(attached, crate::api::Provisioned::Created(_)))
    }
    async fn detach(&self, id: &str, target: &str, c: &Credentials) -> Result<()> {
        self.host(c).detach(self.name(), id, target).await.map_err(mutation)
    }
}
#[async_trait]
impl Exec for RemoteProvider {
    async fn exec(&self, id: &str, request: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        self.host(c).exec(self.name(), id, &request).await.map_err(mutation)
    }
}
#[async_trait]
impl GuestFiles for RemoteProvider {
    async fn put(&self, id: &str, file: GuestFile, content: Content, c: &Credentials) -> Result<()> {
        self.host(c).put_file(self.name(), id, &file, content).await.map_err(mutation)
    }
}
#[async_trait]
impl PushAccessOperation for RemoteProvider {
    async fn push_access(&self, c: &Credentials) -> Result<PushAccess> {
        self.host(c).push_access(self.name()).await.map_err(error)
    }
}
#[async_trait]
impl VendorEvents for RemoteProvider {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        self.client.event(self.name(), &delivery).await.map_err(error)
    }
}
#[async_trait]
impl VendorFeed for RemoteProvider {
    async fn open(&self, c: &Credentials) -> Result<ByteStream> {
        self.host(c).feed(self.name()).await.map_err(error)
    }
}
#[async_trait]
impl Journal for RemoteProvider {
    async fn oomd_kill(&self, ended: &EndedUnit, c: &Credentials) -> Result<Option<String>> {
        self.host(c).oomd_kill(self.name(), ended).await.map_err(error)
    }
}
#[async_trait]
impl SuspendResume for RemoteProvider {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.host(c).suspend(self.name(), id).await.map_err(mutation)
    }
    async fn resume(&self, id: &str, token: ResumeToken, c: &Credentials) -> Result<()> {
        self.host(c).resume(self.name(), id, &token).await.map_err(mutation)
    }
}
#[async_trait]
impl Pause for RemoteProvider {
    async fn pause(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.host(c).pause(self.name(), id).await.map_err(mutation)
    }
}
#[async_trait]
impl ExportOperation for RemoteProvider {
    async fn export(&self, id: &str, c: &Credentials) -> Result<Export> {
        self.host(c).export(self.name(), id).await.map_err(mutation)
    }
}
#[async_trait]
impl UsageOperation for RemoteProvider {
    async fn usage(&self, period: Period, c: &Credentials) -> Result<Usage> {
        self.host(c).usage(self.name(), &period).await.map_err(error)
    }
}
#[async_trait]
impl QuotaOperation for RemoteProvider {
    async fn quota(&self, c: &Credentials) -> Result<Quota> {
        self.host(c).quota(self.name()).await.map_err(error)
    }
}
