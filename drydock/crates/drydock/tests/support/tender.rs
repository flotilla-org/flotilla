//! Real Tender instances in the test's process, for drydockd to be published
//! by and called through.
use drydock::{client::Client, daemon::ProviderApi};
use rigging_http_client::{ChannelLabel, HttpClient, ReqwestHttpClient};
use std::time::Duration;
use tender::{
    api::{PeerRoute, TRUSTED, TrustedInstance},
    daemon::Paths,
};
use tender_client::TenderControl;
use tender_types::{Availability, PublicationId, Scope, api::PublicationEntry, paths};

const PATIENCE: Duration = Duration::from_secs(20);

pub fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    // Short, for the sockets under it.
    let dir = tempfile::Builder::new().prefix("dc-").tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}
pub async fn eventually<T, F: Future<Output = Option<T>>>(what: &str, mut check: impl FnMut() -> F) -> T {
    let polled = async {
        loop {
            if let Some(found) = check().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(PATIENCE, polled).await.unwrap_or_else(|_| panic!("{what}"))
}

/// A Tender instance, which outlives the drydockd it publishes.
pub struct Tender {
    pub paths: Paths,
    daemon: Option<tender::daemon::Daemon>,
    _dir: tempfile::TempDir,
}
impl Tender {
    pub async fn start() -> Self {
        let dir = private_dir();
        let at = |name: &str| dir.path().join(name);
        let paths = Paths { config: at("c"), state: at("s"), runtime: at("r") };
        let daemon = Some(tender::daemon::Daemon::start(paths.clone()).await.unwrap());
        Self { paths, daemon, _dir: dir }
    }
    /// A stopped daemon's aborted tasks hold its store's lock until they have
    /// unwound, which `shutdown` does not wait for; a process's exit ends them.
    pub async fn restart(&mut self) {
        self.daemon.take().unwrap().shutdown().await;
        let started = eventually("the stopped Tender lets go of its store", || async {
            match tender::daemon::Daemon::start(self.paths.clone()).await {
                Err(error) if error.get_ref().is_some_and(|e| matches!(e.downcast_ref(), Some(std::fs::TryLockError::WouldBlock))) => None,
                started => Some(started.unwrap()),
            }
        });
        self.daemon = Some(started.await);
    }
    pub fn instance(&self) -> tender::api::Instance {
        self.daemon.as_ref().unwrap().instance()
    }
    pub fn fingerprint(&self) -> String {
        self.instance().fingerprint.0
    }
    pub async fn trust(&self, other: &Self) {
        let instance = other.instance();
        let route = Some(PeerRoute { ssh: None, socket: instance.peer_socket });
        let member = TrustedInstance { key: instance.key, name: "peer".into(), route };
        let http = ReqwestHttpClient::local(&paths::control_socket(&self.paths.runtime)).unwrap();
        let mut request = reqwest::Request::new(reqwest::Method::POST, format!("http://tender{TRUSTED}").parse().unwrap());
        request.headers_mut().insert("content-type", "application/json".parse().unwrap());
        *request.body_mut() = Some(serde_json::to_vec(&member).unwrap().into());
        let answer = http.execute(request, &ChannelLabel::Default).await.unwrap();
        assert!(answer.status().is_success(), "{answer:?}");
    }
    /// The live publication of drydockd at `publisher`.
    pub async fn published(&self) -> Option<PublicationEntry> {
        let list = TenderControl::open(&self.paths.runtime).unwrap().publications().await.ok()?;
        list.publications.into_iter().find(|p| p.publication.availability == Availability::Available)
    }
    /// drydockd as this instance's machine reaches it: through the Binding of
    /// what `publisher` published.
    pub async fn client(&self, publisher: &Self) -> Client {
        let id = PublicationId { scope: Scope::instance(&publisher.instance().fingerprint), name: "drydock/api".into() };
        let client = Client::local(paths::binding_path(&self.paths.runtime, &id)).unwrap();
        eventually("drydockd answers through the Binding", || async { client.hello().await.ok() }).await;
        client
    }
}
impl Drop for Tender {
    /// Shut down before its directory goes, or it writes its files again.
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(daemon.shutdown()));
        }
    }
}
