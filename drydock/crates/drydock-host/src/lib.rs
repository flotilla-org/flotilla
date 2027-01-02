//! Thin Rust module loader serving the public API. Common policy lives in drydock::runtime.
pub mod daytona;
pub mod docker_engine;
pub mod docker_sandboxes;
pub mod e2b;
#[cfg(target_os = "linux")]
pub mod firecracker;
/// Linux guests as Hyper-V VMs; the module itself is Windows only.
pub mod hyperv;
pub mod kit;
pub use drydock_provider as module;
/// Host-direct vessels on this machine: a Unix process tree and its scope.
#[cfg(unix)]
pub mod local;
pub use drydock_oci as oci;
pub mod archil;
pub use drydock_reference as reference;
pub mod parts;
pub mod runtime;
pub mod sail;
pub use drydock_sprites as sprites;
/// Host-direct vessels over OpenSSH, which forwards the agent's Unix socket.
#[cfg(unix)]
pub mod ssh_host;
pub mod tensorlake;
pub mod vm;
use axum::Router;
use drydock_client::{
    Error,
    api::{ConfigUpdate, ProviderApi, router},
};
use drydock_network::HostNetwork;
use drydock_protocol::*;
use module::*;

use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::{RwLock, watch};
struct Binding {
    config: ProviderConfiguration,
    /// The provider file's digest, when it runs from one.
    file: Option<[u8; 32]>,
    provider: Arc<dyn Provider>,
}
/// Loads modules and serves their providers through the public API. Every call
/// uses only the credential its request carries; the host holds none.
#[derive(Clone)]
pub struct Host {
    registry: Arc<Registry>,
    bindings: Arc<RwLock<BTreeMap<String, Binding>>>,
    configuring: Arc<tokio::sync::Mutex<()>>,
    stopping: watch::Sender<bool>,
    credentials: Credentials,
    files: Arc<parts::Files>,
}
/// What the log says once a server is bound, and so takes connections.
pub const SERVING: &str = "serving";
impl Host {
    pub fn new(registry: Registry) -> Self {
        Self {
            registry: Arc::new(registry),
            bindings: Arc::default(),
            configuring: Arc::default(),
            stopping: watch::channel(false).0,
            credentials: Credentials::default(),
            files: Arc::default(),
        }
    }
    /// Also runs providers from the files in a folder.
    pub fn with_files(self, folders: parts::Folders) -> Self {
        Self { files: Arc::new(parts::Files::new(folders)), ..self }
    }
    async fn instance(&self, name: &str) -> Result<Arc<dyn Provider>> {
        let bindings = self.bindings.read().await;
        bindings.get(name).map(|b| b.provider.clone()).ok_or_else(ProtocolError::unknown_provider)
    }
    /// Declarations refresh readiness, which can be a provider network call, so
    /// they never run under the bindings lock.
    async fn declaration(&self, name: String, config: ProviderConfiguration, p: Arc<dyn Provider>) -> ProviderDeclaration {
        p.refresh_readiness(&self.credentials).await;
        // Readiness first: a refresh in between then never shows a provider
        // ready with the capabilities it had before.
        let readiness = p.readiness(&self.credentials);
        ProviderDeclaration {
            provider: name,
            module: config.module,
            capabilities: p.capabilities(),
            readiness,
            rate_limits: p.rate_limits(),
            time_limits: p.time_limits(),
            ports: p.operations().into(),
            ways_in: Some(p.ways_in()),
            endpoint: None,
            parent: None,
            storage_host: config.storage_host,
            devices: p.devices(),
            device_choices: None,
            overcommit: None,
        }
    }
    async fn bindings(&self) -> Vec<(String, ProviderConfiguration, Arc<dyn Provider>)> {
        let bindings = self.bindings.read().await;
        bindings.iter().map(|(name, b)| (name.clone(), b.config.clone(), b.provider.clone())).collect()
    }

    pub fn router(&self) -> Router {
        router(Arc::new(self.clone()), self.stopping.subscribe())
    }
    /// The supervisor owns the private 0700 directory; the socket is 0600.
    #[cfg(unix)]
    pub async fn serve_unix<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        path: impl AsRef<std::path::Path>,
        shutdown: F,
    ) -> std::io::Result<()> {
        use rigging_http_serve::{Caller, UnixServer};
        let stopping = self.stopping.clone();
        let server = UnixServer::bind(path, 0o600).await?;
        tracing::info!("{SERVING}");
        server
            .serve(self.router(), Caller::<()>::Unix, async move {
                shutdown.await;
                stopping.send_replace(true);
            })
            .await
    }
    /// A named pipe only this account can open (rigging's Local Endpoint):
    /// the pipe's access control is the caller check.
    #[cfg(windows)]
    pub async fn serve_pipe<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        name: impl AsRef<std::path::Path>,
        shutdown: F,
    ) -> std::io::Result<()> {
        let stopping = self.stopping.clone();
        let server = rigging_http_serve::PipeServer::bind(name)?;
        tracing::info!("{SERVING}");
        server
            .serve(self.router(), rigging_http_serve::Caller::<()>::Custom(()), async move {
                shutdown.await;
                stopping.send_replace(true);
            })
            .await
    }
    #[cfg(unix)]
    pub async fn serve_tcp<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        address: std::net::SocketAddr,
        token_file: impl AsRef<std::path::Path>,
        shutdown: F,
    ) -> std::io::Result<()> {
        let server = rigging_http_serve::TcpServer::bind(address, token_file).await?;
        self.serve_bound_tcp(server, shutdown).await
    }
    #[cfg(unix)]
    /// Serve an already-bound Rigging listener, e.g. to discover a port-0 address
    /// without dropping and racing to rebind the port. Authentication stays shared.
    pub async fn serve_bound_tcp<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        server: rigging_http_serve::TcpServer,
        shutdown: F,
    ) -> std::io::Result<()> {
        tracing::info!("{SERVING}");
        // The host protocol specifies bearer auth, so disallow rigging's optional cookie mode.
        use axum::{
            extract::Request,
            http::{StatusCode, header},
            middleware::{self, Next},
            response::IntoResponse,
        };
        let router = self.router().layer(middleware::from_fn(|req: Request, next: Next| async move {
            if req.headers().contains_key(header::AUTHORIZATION) { next.run(req).await } else { StatusCode::UNAUTHORIZED.into_response() }
        }));
        let stopping = self.stopping.clone();
        server
            .serve::<(), _>(router, async move {
                shutdown.await;
                stopping.send_replace(true);
            })
            .await
    }
}
fn port<T: ?Sized>(port: Option<&T>) -> Result<&T> {
    port.ok_or_else(|| refused("operation port unavailable"))
}
#[async_trait::async_trait]
impl ProviderApi for Host {
    async fn hello(&self) -> ApiResult<Hello> {
        Ok(Hello {
            protocol_version: PROTOCOL_VERSION.into(),
            host_version: env!("CARGO_PKG_VERSION").into(),
            loadable_modules: self
                .registry
                .iter()
                .map(|(name, m)| LoadableModule {
                    name: name.clone(),
                    version: m.version().into(),
                    smallest_size: m.smallest_size(),
                    takes_endpoint: m.takes_endpoint(),
                    recipe: m.recipe(),
                })
                .collect(),
            publication: None,
            tells_declarations: false,
        })
    }
    /// Unchanged entries keep their provider, and with it any in-memory state.
    /// An entry whose provider file has changed is a changed one: new calls go
    /// to the new version, and what is open finishes in the old.
    /// The whole document is built before any of it applies.
    async fn configure(&self, update: ConfigUpdate) -> ApiResult<()> {
        let _guard = self.configuring.lock().await;
        let current =
            Configuration { providers: self.bindings.read().await.iter().map(|(name, b)| (name.clone(), b.config.clone())).collect() };
        let document = update.apply(&current)?;
        let mut bindings = BTreeMap::new();
        for (name, config) in document.providers {
            if config.credential.is_some() || config.parent.is_some() {
                return Err(refused("credential and parent are server-only configuration keys").into());
            }
            let file = self.files.read(&config.run).await?;
            let digest = file.as_ref().map(|file| file.digest);
            let same = |b: &&Binding| b.config == config && b.file == digest;
            let existing = self.bindings.read().await.get(&name).filter(same).map(|b| b.provider.clone());
            let module = self.registry.get(&config.module).ok_or_else(|| refused("unknown module"))?;
            let provider = match (existing, file) {
                (Some(provider), _) => provider,
                (None, Some(file)) => Arc::new(self.files.load(&name, &config, file).await?),
                (None, None) => {
                    let network = HostNetwork::new().map_err(|error| refused(format!("invalid HTTP transport configuration: {error}")))?;
                    module.configure(&name, &config, Arc::new(network)).await?
                }
            };
            bindings.insert(name, Binding { config, file: digest, provider });
        }
        *self.bindings.write().await = bindings;
        Ok(())
    }
    async fn providers(&self) -> ApiResult<Vec<ProviderDeclaration>> {
        let bindings = self.bindings().await;
        Ok(futures::future::join_all(bindings.into_iter().map(|(name, config, p)| self.declaration(name, config, p))).await)
    }
    async fn provider(&self, p: &str) -> ApiResult<ProviderDeclaration> {
        let binding = self.bindings().await.into_iter().find(|(name, ..)| name == p);
        let (name, config, provider) = binding.ok_or_else(ProtocolError::unknown_provider)?;
        Ok(self.declaration(name, config, provider).await)
    }
    async fn prepare(&self, p: &str, r: &PrepareRequest) -> ApiResult<Prepared> {
        Ok(prepare_for_platform(&*self.instance(p).await?, r.clone(), &self.credentials).await?)
    }
    async fn provision(
        &self,
        p: &str,
        r: &ProvisionRequest,
    ) -> std::result::Result<Provisioned<Environment>, drydock_client::ProvisionError> {
        Ok(self.instance(p).await?.provision(r.clone(), &self.credentials).await?)
    }
    async fn list(&self, p: &str) -> ApiResult<Vec<Environment>> {
        Ok(self.instance(p).await?.list(&self.credentials).await?)
    }
    async fn inspect(&self, p: &str, id: &str) -> ApiResult<Environment> {
        Ok(self.instance(p).await?.inspect(id, &self.credentials).await?)
    }
    async fn destroy(&self, p: &str, id: &str) -> ApiResult<()> {
        Ok(self.instance(p).await?.destroy(id, &self.credentials).await?)
    }
    async fn reach(&self, p: &str, id: &str) -> ApiResult<Reach> {
        Ok(self.instance(p).await?.reach(id, &self.credentials).await?)
    }
    async fn suspend(&self, p: &str, id: &str) -> ApiResult<ResumeToken> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().suspend_resume)?.suspend(id, &self.credentials).await?)
    }
    async fn pause(&self, p: &str, id: &str) -> ApiResult<ResumeToken> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().pause)?.pause(id, &self.credentials).await?)
    }
    async fn resume(&self, p: &str, id: &str, token: &ResumeToken) -> ApiResult<()> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().suspend_resume)?.resume(id, token.clone(), &self.credentials).await?)
    }
    async fn export(&self, p: &str, id: &str) -> ApiResult<Export> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().export)?.export(id, &self.credentials).await?)
    }
    async fn quota(&self, p: &str) -> ApiResult<Quota> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().quota)?.quota(&self.credentials).await?)
    }
    async fn usage(&self, p: &str, period: &Period) -> ApiResult<Usage> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().usage)?.usage(period.clone(), &self.credentials).await?)
    }
    async fn relay(&self, p: &str, id: &str) -> ApiResult<ByteStream> {
        Ok(self.instance(p).await?.relay(id, &self.credentials).await?)
    }
    async fn exec(&self, p: &str, id: &str, command: &ExecRequest) -> ApiResult<ByteStream> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().exec)?.exec(id, command.clone(), &self.credentials).await?)
    }
    async fn attach(&self, p: &str, id: &str, mount: &Mount) -> ApiResult<Provisioned<Mount>> {
        let provider = self.instance(p).await?;
        let attached = port(provider.operations().mounts)?.attach(id, mount.clone(), &self.credentials).await?;
        Ok(Provisioned::new(attached, mount.clone()))
    }
    async fn detach(&self, p: &str, id: &str, target: &str) -> ApiResult<()> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().mounts)?.detach(id, target, &self.credentials).await?)
    }
    async fn stream(&self, p: &str, endpoint: &Carried) -> ApiResult<ByteStream> {
        let provider = self.instance(p).await?;
        if !provider.capabilities().carries.contains(&endpoint.kind()) {
            return Err(refused(format!("{p} carries no {} endpoints", endpoint.kind())).into());
        }
        Ok(port(provider.operations().streams)?.open(endpoint, &self.credentials).await?)
    }
    async fn put_file(&self, p: &str, id: &str, file: &GuestFile, content: Content) -> ApiResult<()> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().files)?.put(id, file.clone(), content, &self.credentials).await?)
    }
    async fn push_access(&self, p: &str) -> ApiResult<PushAccess> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().push_access)?.push_access(&self.credentials).await?)
    }
    async fn event(&self, p: &str, delivery: &VendorDelivery) -> ApiResult<Vec<VendorObservation>> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().events)?.event(delivery.clone()).await?)
    }
    async fn feed(&self, p: &str) -> ApiResult<ByteStream> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().feed)?.open(&self.credentials).await?)
    }
    async fn oomd_kill(&self, p: &str, ended: &EndedUnit) -> ApiResult<Option<String>> {
        let provider = self.instance(p).await?;
        Ok(port(provider.operations().journal)?.oomd_kill(ended, &self.credentials).await?)
    }
    fn with_credential(&self, credential: Secret) -> Arc<dyn ProviderApi> {
        Arc::new(Self { credentials: Credentials::new(Some(credential)), ..self.clone() })
    }
}
type ApiResult<T> = std::result::Result<T, Error>;
