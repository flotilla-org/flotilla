//! drydockd on a socket over a real host, for tests of its API.
#![allow(dead_code)]
use crate::tender_support::{Tender, eventually, private_dir};
use drydock::{
    HostConnection,
    client::{Client, Error},
    config::Config,
    daemon::{Daemon, HostOption, ProviderApi, Seams},
};
use drydock_protocol::*;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::oneshot;

struct Digests;
#[async_trait::async_trait]
impl drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, Error> {
        Ok(image.into())
    }
}
/// The agent build put in a vessel that takes one: no vessel here can run it.
pub const BUILD: &[u8] = b"agent";
struct Build;
#[async_trait::async_trait]
impl drydock::daemon::AgentBuilds for Build {
    async fn build(&self, _: &Platform) -> Result<Vec<u8>, String> {
        Ok(BUILD.into())
    }
}
/// drydockd on a socket, over a host that outlives it, as vendors do.
pub struct Drydock {
    pub config: String,
    host: PathBuf,
    pub socket: PathBuf,
    tender: Result<PathBuf, String>,
    serving: Option<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)>,
    pub dir: tempfile::TempDir,
}
impl Drydock {
    pub async fn start(config: &str, tender: Option<&Tender>) -> Self {
        Self::start_with(config, tender, Default::default()).await
    }
    /// As [`start`](Self::start), over a host that also loads `modules`.
    pub async fn start_with(config: &str, tender: Option<&Tender>, modules: drydock_host::module::Registry) -> Self {
        let dir = private_dir();
        let host = dir.path().join("host.sock");
        let mut registry = drydock_host::reference::registry();
        let recipe = Recipe {
            service: service::Service { program: "engine".into(), ..Default::default() },
            requires: vec![],
            endpoint: Carried::Unix("/run/engine.sock".into()),
        };
        registry.insert("docker_engine".into(), Arc::new(drydock_host::docker_engine::DockerEngineModule::default()));
        registry.insert("engine".into(), Arc::new(drydock_host::reference::CarriedReference(recipe)));
        registry.extend(modules);
        let (served, at) = (drydock_host::Host::new(registry), host.clone());
        tokio::spawn(async move { served.serve_unix(at, std::future::pending()).await.unwrap() });
        let answering = Client::local(&host).unwrap();
        eventually("the host answers", || async { answering.hello().await.ok() }).await;
        let tender = tender.map(|t| t.paths.runtime.clone()).ok_or_else(|| "no Tender in this test".to_owned());
        let mut drydock = Self { config: config.into(), host, socket: dir.path().join("d.sock"), tender, serving: None, dir };
        drydock.serve().await;
        drydock
    }
    pub async fn serve(&mut self) {
        let run = self.dir.path().join("run");
        let connection = HostConnection::ExternalUnix { path: self.host.clone() };
        let option = HostOption { optional: false, name: "rust".into(), connection };
        let seams = Seams { tender: self.tender.clone(), builds: Arc::new(Build), ..Seams::new(Arc::new(Digests)) };
        let config = Config::parse(&self.config).unwrap();
        let daemon = Daemon::start_with_seams(config, &run, run.join("keys"), vec![option], seams).await.unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let socket = self.socket.clone();
        let task = tokio::spawn(async move {
            let stopped = async move { drop(stopped.await) };
            daemon.serve(&socket, stopped).await.unwrap();
        });
        self.serving = Some((stop, task));
        let client = self.local();
        eventually("drydockd answers", || async { client.hello().await.ok() }).await;
    }
    pub async fn stop(&mut self) {
        let (stop, task) = self.serving.take().unwrap();
        stop.send(()).unwrap();
        task.await.unwrap();
    }
    pub fn local(&self) -> Client {
        Client::local(&self.socket).unwrap()
    }
    /// The vendor's own side: a request drydockd never saw.
    pub fn vendor(&self) -> Client {
        Client::local(&self.host).unwrap()
    }
}
