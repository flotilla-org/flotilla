//! The reference module on the upload route. Its vessels' files and processes
//! are modelled as far as drydockd's bootstrap uses them: an executable is
//! there from the moment its upload begins, and starts only once it is whole.
use drydock_host::module::{ByteStream, Credentials, Exec, GuestFiles, HttpClient, Module, Operations, Provider, ProvisionResult, Result};
use drydock_protocol::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct Uploads {
    /// Each vessel's agent executable: whether its upload has ended.
    agents: Arc<Mutex<BTreeMap<String, bool>>>,
    /// Has a permit once the first upload has begun.
    pub begun: Arc<Semaphore>,
    /// The first upload ends once this has a permit.
    pub release: Arc<Semaphore>,
}
impl Default for Uploads {
    fn default() -> Self {
        Self { agents: Default::default(), begun: Arc::new(Semaphore::new(0)), release: Arc::new(Semaphore::new(0)) }
    }
}
struct Uploading {
    inner: Arc<dyn Provider>,
    uploads: Uploads,
}
#[async_trait::async_trait]
impl Module for Uploads {
    fn version(&self) -> &str {
        "test"
    }
    async fn configure(&self, name: &str, c: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
        let inner = drydock_host::reference::ReferenceModule.configure(name, c, http).await?;
        Ok(Arc::new(Uploading { inner, uploads: self.clone() }))
    }
}
#[async_trait::async_trait]
impl GuestFiles for Uploading {
    async fn put(&self, id: &str, _: GuestFile, _: bytes::Bytes, _: &Credentials) -> Result<()> {
        let first = {
            let mut agents = self.uploads.agents.lock().unwrap();
            agents.insert(id.into(), false);
            agents.len() == 1
        };
        if first {
            self.uploads.begun.add_permits(1);
            self.uploads.release.acquire().await.unwrap().forget();
        }
        self.uploads.agents.lock().unwrap().insert(id.into(), true);
        Ok(())
    }
}
#[async_trait::async_trait]
impl Exec for Uploading {
    async fn exec(&self, id: &str, r: ExecRequest, _: &Credentials) -> Result<ByteStream> {
        let agent = self.uploads.agents.lock().unwrap().get(id).copied();
        let failed = |exit_code, output: &str| {
            Err(ProtocolError::CommandFailed { reason: "guest command failed".into(), exit_code, output: Secret::new(output) })
        };
        let printed: &[u8] = match (r.command[0].as_str(), agent) {
            // The look for an agent.
            ("sh", None) => b"",
            ("sh", Some(_)) => b"present\n",
            // Its start.
            (_, None) => return failed(127, "no such file or directory"),
            (_, Some(false)) => return failed(126, "text file busy"),
            (_, Some(true)) => b"",
        };
        Ok(Box::new(tokio::io::join(printed, tokio::io::sink())))
    }
}
#[async_trait::async_trait]
impl Provider for Uploading {
    fn operations(&self) -> Operations<'_> {
        Operations { exec: Some(self), files: Some(self), ..self.inner.operations() }
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { bootstrap: BootstrapRoute::Upload, ..self.inner.capabilities() }
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.inner.ways_in()
    }
    fn readiness(&self, c: &Credentials) -> Readiness {
        self.inner.readiness(c)
    }
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        self.inner.prepare(r, c).await
    }
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        self.inner.provision(r, c).await
    }
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        self.inner.list(c).await
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.inner.inspect(id, c).await
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.inner.destroy(id, c).await
    }
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
        self.inner.reach(id, c).await
    }
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        self.inner.relay(id, c).await
    }
}
