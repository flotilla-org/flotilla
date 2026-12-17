//! The account's Tender instance as flotillad's publishers share it: its control API, the
//! host condition saying it cannot be reached, and a watch on its control socket appearing or
//! going. A Tender restart withdraws every API publication, so each publisher passes again when
//! the watch fires.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use flotilla_provider_runtime::{http_channel_label, HttpClient, ReqwestHttpClient};
use flotilla_resources::{ConditionValue, HostCondition};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use reqwest::{header, Method, Request, StatusCode, Url};
use rigging_http_wire::Encoding;
use serde::{de::DeserializeOwned, Serialize};
use tender_types::{
    api::{
        caller_path, BindingEntry, Caller, ErrorBody, Instance, PublicationList, PublishEndpoint, TrustedMember, BINDINGS, IDENTITY,
        PUBLICATIONS, PUBLISH, TRUSTED, WITHDRAW,
    },
    paths::control_socket,
    Publication, PublicationId, Scope,
};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::health::RuntimeHealth;

/// The host condition saying why nothing is published, present only while Tender is unreachable.
pub(super) const TENDER_CONDITION_TYPE: &str = "Tender";

/// Where this daemon's account runs Tender, and the host's diagnostics its absence is reported to.
pub(super) struct TenderLink {
    /// The Tender runtime directory of this daemon's account, or why there is none.
    runtime: Result<PathBuf, String>,
    health: RuntimeHealth,
}

impl TenderLink {
    pub(super) fn new(runtime: Result<PathBuf, String>, health: RuntimeHealth) -> Self {
        Self { runtime, health }
    }

    /// Wakes `wake` whenever Tender's control socket may have appeared or gone; none when the
    /// account has no runtime directory.
    pub(super) fn watch(&self, wake: mpsc::UnboundedSender<()>) -> Option<TenderWatch> {
        self.runtime.as_ref().ok().map(|runtime| TenderWatch::new(runtime.clone(), wake))
    }

    /// The control API, this instance's own scope and its publications.
    pub(super) async fn listing(&self) -> Result<(TenderControl, Scope, PublicationList), String> {
        let runtime = self.runtime.as_ref().map_err(|reason| format!("no Tender runtime directory: {reason}"))?;
        let control = TenderControl::open(runtime)?;
        let unreachable = |error: ControlError| format!("{}: {error}", control_socket(runtime).display());
        let instance = control.identity().await.map_err(unreachable)?;
        let listing = control.publications().await.map_err(unreachable)?;
        Ok((control, Scope::instance(&instance.fingerprint), listing))
    }

    pub(super) fn unreachable(&self, reason: String) {
        let message = format!("no Tender instance reachable, so nothing is published through it: {reason}");
        let mut failures = self.health.failures.lock().expect("runtime health lock poisoned");
        if failures.get(TENDER_CONDITION_TYPE).is_some_and(|held| held.message == message) {
            return;
        }
        warn!(%reason, "no Tender instance reachable; nothing is published through it");
        let condition = HostCondition::builder()
            .condition_type(TENDER_CONDITION_TYPE)
            .value(ConditionValue::False)
            .reason("TenderUnreachable")
            .message(message)
            .observed_at(flotilla_resources::clock::now())
            // Vessels run and attach through flotilla without it.
            .blocks_readiness(false)
            .blocks_forge_observation(false)
            .build();
        failures.insert(TENDER_CONDITION_TYPE.to_owned(), condition);
        drop(failures);
        self.health.heartbeat_now.notify_one();
    }

    pub(super) fn reachable(&self) {
        if self.health.failures.lock().expect("runtime health lock poisoned").remove(TENDER_CONDITION_TYPE).is_some() {
            info!("a Tender instance answers again; publishing");
            self.health.heartbeat_now.notify_one();
        }
    }
}

/// Tender's runtime directory, watched for its control socket appearing or going: a Tender that
/// starts binds it afresh, under a new epoch. Its parent is watched while it does not exist.
pub(super) struct TenderWatch {
    runtime: PathBuf,
    watcher: Option<RecommendedWatcher>,
    watching: Option<PathBuf>,
}

impl TenderWatch {
    pub(super) fn new(runtime: PathBuf, wake: mpsc::UnboundedSender<()>) -> Self {
        let (directory, control) = (runtime.clone(), control_socket(&runtime));
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // An error may hide a change, so it wakes a pass too; reading the directory changes nothing.
            let changed = |event: notify::Event| {
                !matches!(event.kind, EventKind::Access(_)) && event.paths.iter().any(|path| *path == directory || *path == control)
            };
            if event.map_or(true, changed) {
                let _ = wake.send(());
            }
        });
        let watcher = watcher.inspect_err(|error| warn!(%error, "not watching for Tender; only launch changes publish")).ok();
        Self { runtime, watcher, watching: None }
    }

    pub(super) fn arm(&mut self) {
        let target = if self.runtime.is_dir() { Some(self.runtime.as_path()) } else { self.runtime.parent() };
        let (Some(watcher), Some(target)) = (self.watcher.as_mut(), target) else { return };
        if self.watching.as_deref() == Some(target) {
            return;
        }
        if let Some(watching) = self.watching.take() {
            let _ = watcher.unwatch(&watching);
        }
        match watcher.watch(target, RecursiveMode::NonRecursive) {
            Ok(()) => self.watching = Some(target.to_path_buf()),
            Err(error) => warn!(directory = %target.display(), %error, "not watching for Tender; only launch changes publish"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ControlError {
    Unreachable(String),
    Refused { status: StatusCode, code: String, message: String },
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(reason) => f.write_str(reason),
            Self::Refused { status, code, message } => write!(f, "{status} {code}: {message}"),
        }
    }
}

/// Tender's control API on its control socket.
pub(crate) struct TenderControl(ReqwestHttpClient);

impl TenderControl {
    pub(crate) fn open(runtime: &Path) -> Result<Self, String> {
        ReqwestHttpClient::local(&control_socket(runtime)).map(Self)
    }

    pub(super) async fn identity(&self) -> Result<Instance, ControlError> {
        self.call(Method::GET, IDENTITY, None::<&()>).await
    }

    pub(super) async fn publications(&self) -> Result<PublicationList, ControlError> {
        self.call(Method::GET, PUBLICATIONS, None::<&()>).await
    }

    /// This machine's Bindings, as this instance lists them.
    pub(super) async fn bindings(&self) -> Result<Vec<BindingEntry>, ControlError> {
        self.call(Method::GET, BINDINGS, None::<&()>).await
    }

    /// The members of this instance's Trusted Group, by the names it gave them.
    pub(crate) async fn trusted(&self) -> Result<Vec<TrustedMember>, ControlError> {
        self.call(Method::GET, TRUSTED, None::<&()>).await
    }

    /// Who is behind the open connection Tender made from client socket `socket` to an endpoint
    /// this instance publishes; none when Tender made no such connection, or it has closed.
    pub(crate) async fn caller(&self, socket: &Path) -> Result<Option<Caller>, ControlError> {
        match self.call(Method::GET, &caller_path(socket), None::<&()>).await {
            Err(ControlError::Refused { status: StatusCode::NOT_FOUND, .. }) => Ok(None),
            answered => answered.map(Some),
        }
    }

    pub(super) async fn publish(&self, request: &PublishEndpoint) -> Result<Publication, ControlError> {
        self.call(Method::POST, PUBLISH, Some(request)).await
    }

    pub(super) async fn withdraw(&self, id: &PublicationId) -> Result<(), ControlError> {
        self.call(Method::POST, WITHDRAW, Some(id)).await
    }

    async fn call<R: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<R, ControlError> {
        // Tender is another process: the runtime waits on it as its own work, so a paused test
        // clock does not run past a deadline set around the call, such as a front-door call's
        // while it finds the home's Binding (#4861).
        let _busy = rigging_process::busy::busy();
        let encoding = Encoding::Json;
        let url = Url::parse(&format!("http://tender{path}")).map_err(|error| ControlError::Unreachable(error.to_string()))?;
        let mut request = Request::new(method.clone(), url);
        request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static(encoding.content_type()));
        if let Some(body) = body {
            let bytes = encoding.encode(body).map_err(ControlError::Unreachable)?;
            request.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static(encoding.content_type()));
            *request.body_mut() = Some(bytes.into());
        }
        let response = self.0.execute(request, &http_channel_label(method.as_str(), path)).await.map_err(ControlError::Unreachable)?;
        let status = response.status();
        if status.is_success() {
            return serde_json::from_slice(response.body())
                .map_err(|error| ControlError::Unreachable(format!("unexpected answer from Tender: {error}")));
        }
        let ErrorBody { code, message } = serde_json::from_slice(response.body()).unwrap_or_else(|_| ErrorBody {
            code: status.as_str().to_owned(),
            message: String::from_utf8_lossy(response.body()).into_owned(),
        });
        Err(ControlError::Refused { status, code, message })
    }
}
