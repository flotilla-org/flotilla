//! Server-owned provider policy, shared by the embedded and standalone Daemon.
//! `Runtime` implements `ProviderApi` once, in `operations`; the public HTTP
//! router and the Daemon call it in process. Providers in other processes are
//! reached through the policy-free trait adapter in `remote`.
pub use drydock_provider as module;
mod diagnostics;
mod events;
mod evidence;
mod feed;
mod instance;
mod observer;
mod operations;
pub(crate) mod relay;
pub(crate) mod remote;
mod semantics;
#[cfg(test)]
mod tests;
use diagnostics::*;
use drydock_protocol::*;
pub use events::EVENT_HISTORY_CAPACITY;
use events::*;
use evidence::*;
use instance::*;
use module::{Credentials, Provider, Registry, Result, refused};
pub(crate) use semantics::Labels;
use semantics::Observed;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, RwLock, watch};

trait RecoverLock<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T>;
}
impl<T> RecoverLock<T> for Mutex<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Default, Clone)]
struct Loaded {
    providers: BTreeMap<String, Arc<Instance>>,
}
#[derive(Clone)]
pub struct Runtime {
    diagnostic_secrets: Arc<Mutex<DiagnosticSecrets>>,
    registry: Arc<Mutex<Registry>>,
    request_timeout: std::time::Duration,
    config: Arc<RwLock<Loaded>>,
    configuring: Arc<AsyncMutex<()>>,
    events: EventLog,
    stopping: watch::Sender<bool>,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// A request's credential, used instead of the held one; never stored.
    credential: Option<Secret>,
    /// Where relay cursors are kept across restarts.
    state: Option<std::path::PathBuf>,
}
impl Runtime {
    pub fn new(registry: Registry) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            registry: Arc::new(Mutex::new(registry)),
            request_timeout: std::time::Duration::from_secs(30),
            diagnostic_secrets: Arc::default(),
            config: Arc::new(RwLock::new(Loaded::default())),
            configuring: Arc::new(AsyncMutex::new(())),
            events: EventLog {
                log: Arc::new(Mutex::new(Log {
                    serial: 0,
                    inventories: BTreeMap::new(),
                    records: VecDeque::new(),
                    epoch: format!(
                        "{}-{}",
                        std::process::id(),
                        chrono::Utc::now().timestamp_nanos_opt().expect("current time fits nanoseconds")
                    ),
                })),
                changed,
            },
            stopping: watch::channel(false).0,
            tasks: Arc::new(Mutex::new(vec![])),
            credential: None,
            state: None,
        }
    }
    /// Keep relay cursors in `directory`, so a restart resumes where the last run stopped.
    pub fn with_state_directory(mut self, directory: std::path::PathBuf) -> Self {
        self.state = Some(directory);
        self
    }
    /// Deadline for ordinary provider calls; the long operations get their [`time_limit`].
    /// It never bounds provider polling or subscription lifetime.
    pub fn with_request_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = timeout;
        self
    }
    /// This runtime, calling providers with `credential` instead of the held one.
    pub fn credentialed(&self, credential: Option<Secret>) -> Self {
        Self { credential, ..self.clone() }
    }
    pub fn shutdown<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        signal: F,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let host = self.clone();
        async move {
            signal.await;
            host.stopping.send_replace(true);
            // Configuration never holds the task registry across vendor awaits.
            // Signalling first prevents any later observer registration.
            let tasks = std::mem::take(&mut *host.tasks.recover());
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            for mut task in tasks {
                if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
                    task.abort();
                    tracing::warn!(
                        route = "shutdown",
                        "observer exceeded grace period; aborted without waiting, non-yielding work may remain"
                    );
                    // Abort is cooperative: never await a task that may not yield.
                }
            }
            host.config.write().await.providers.clear();
        }
    }
    async fn instance(&self, name: &str) -> Result<Arc<Instance>> {
        self.config.read().await.providers.get(name).cloned().ok_or_else(ProtocolError::unknown_provider)
    }
    /// Who `id` was made for, from the rows held of `name`'s environments;
    /// none when they hold no such row.
    pub(crate) async fn made_for(&self, name: &str, id: &str) -> Option<Option<Caller>> {
        Some(self.instance(name).await.ok()?.observed.held(id)?.caller)
    }
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stopping.subscribe()
    }
}

impl Runtime {
    pub async fn configure(&self, update: crate::api::ConfigUpdate) -> Result<()> {
        let mut stopping = self.stopping.subscribe();
        let _transaction = tokio::select! {
            biased;
            _ = stopping.wait_for(|stopped| *stopped) => return Err(ProtocolError::unavailable("host stopping", None)),
            guard = self.configuring.lock() => guard,
        };
        if *self.stopping.borrow() {
            return Err(ProtocolError::unavailable("host stopping", None));
        }
        let registry = self.registry.recover().clone();
        let mut config = self.config.read().await.clone();
        let current = Configuration { providers: config.providers.iter().map(|(name, i)| (name.clone(), i.config.clone())).collect() };
        let request = update.apply(&current)?;
        // Exact repeats preserve resources and delivered credentials. Changes to live providers
        // are refused: silently replacing one would lose in-memory reference resources.
        for (name, p) in &request.providers {
            if name.is_empty() || !registry.contains_key(&p.module) {
                return Err(refused("invalid provider name or unregistered module"));
            }
            if config.providers.get(name).is_some_and(|old| old.config != *p) {
                return Err(refused("cannot replace a configured provider; restart host"));
            }
        }
        if config.providers.keys().any(|name| !request.providers.contains_key(name)) {
            return Err(refused("cannot remove a configured provider; restart host"));
        }
        // Build before committing configuration, so a rejected document cannot partly apply.
        let mut additions = BTreeMap::new();
        for (name, p) in &request.providers {
            if config.providers.contains_key(name) {
                continue;
            }
            let module = &registry[&p.module];
            let relay = p.events.as_ref().map(relay::stream).transpose().map_err(|e| refused(format!("provider {name}: {e}")))?.flatten();
            let http = Arc::new(
                rigging_http_client::ReqwestHttpClient::restricted(None, None)
                    .map_err(|error| refused(format!("invalid HTTP transport configuration: {error}")))?,
            );
            let sink = EventSink { shared: self.events.clone(), provider: name.clone() };
            let provider = tokio::select! {
                biased;
                _ = stopping.wait_for(|stopped| *stopped) => return Err(ProtocolError::unavailable("host stopping", None)),
                result = module.configure(name, p, http) => result.map_err(|error| {
                    let masker = self.diagnostic_secrets.recover().masker.clone();
                    let error = masker.context(error, name, "configure");
                    tracing::warn!(provider = %name, route = "configure", error_class = error.class(), error = %error, "provider call failed");
                    error
                })?,
            };
            let credentials = Credentials::default();
            let (credential_changes, _) = watch::channel(credentials.clone());
            let auth = Arc::new(Mutex::new(Authentication { credentials, rejected: false, rejection_error: None, generation: 0 }));
            // A watch of what drydockd starts lasts as long as a settling wait may.
            let fed = provider.ways_in().iter().find_map(|w| match w {
                WayIn::Feed { heartbeat_ms } => Some(*heartbeat_ms),
                _ => None,
            });
            let observed = Observed::new(
                &self.events,
                name,
                relay.is_some() || fed.is_some(),
                auth.clone(),
                std::time::Duration::from_secs(p.semantics.wait_seconds),
            );
            let declared = provider.capabilities().semantics;
            let foreign_possible = p.ownership == Ownership::SharedAccount && !declared.owner_scoped;
            let exclusive = provider.capabilities().exclusive_label;
            let provider = semantics::apply(p, observed.clone(), provider)?;
            let capabilities = provider.capabilities();
            let ports = provider.operations();
            if capabilities.fallback_runner != ports.exec.is_some()
                || capabilities.suspend_resume != ports.suspend_resume.is_some()
                || capabilities.pause != ports.pause.is_some()
                || (capabilities.pause && !capabilities.suspend_resume)
                || capabilities.export != ports.export.is_some()
                || capabilities.usage != ports.usage.is_some()
                || capabilities.quota != ports.quota.is_some()
                || !capabilities.carries.is_empty() != ports.streams.is_some()
                || capabilities.attaches_running() != ports.mounts.is_some()
            {
                return Err(refused("capabilities must match optional operation ports"));
            }
            let rate_limits = provider.rate_limits();
            if rate_limits.iter().any(|r| r.requests == 0 || r.period_seconds == 0) {
                return Err(refused("invalid declared rate limit"));
            }
            let ways_in = provider.ways_in();
            if relay.is_some() && !(ways_in.iter().any(|w| matches!(w, WayIn::Webhook { .. })) && provider.operations().events.is_some()) {
                return Err(refused(format!("provider {name}: a relay is configured, but its module reads no webhooks")));
            }
            let feed_ports = provider.operations().feed.is_some() && provider.operations().events.is_some();
            if fed.is_some() != feed_ports {
                return Err(refused(format!(
                    "provider {name}: a feed way in needs the feed and events ports, and the feed port a feed way in"
                )));
            }
            if fed == Some(Some(0)) {
                return Err(refused(format!(
                    "provider {name}: a feed's heartbeat must be longer than zero; a feed without one names none"
                )));
            }
            let interval = observer::listing_interval(&ways_in, p.events.as_ref(), relay.is_some() || fed.is_some())?;
            let poll_interval = observer::poll_interval(interval, &rate_limits)?;
            additions.insert(
                name.clone(),
                Arc::new(Instance {
                    name: name.clone(),
                    config: p.clone(),
                    diagnostic_secrets: self.diagnostic_secrets.clone(),
                    provider,
                    auth,
                    gated: capabilities,
                    rate_limits,
                    events: sink,
                    ways_in,
                    relay,
                    feed: fed,
                    foreign_possible,
                    poll_interval,
                    poll_error: Mutex::new(None),
                    credential_changes,
                    poll_waiting: Mutex::new(BTreeSet::new()),
                    budget: Mutex::new(BTreeMap::new()),
                    destroyed: Mutex::new(BTreeMap::new()),
                    lifecycle_changes: watch::channel(0).0,
                    inspected: Mutex::new(BTreeMap::new()),
                    observation_generation: Mutex::new(0),
                    egress_measured_at: Mutex::new(BTreeMap::new()),
                    request_timeout: self.request_timeout,
                    observed,
                    labels: (!exclusive).then(semantics::Labels::default),
                }),
            );
        }
        let observers: Vec<_> = additions.values().cloned().collect();
        config.providers.extend(additions);
        let mut committed = self.config.write().await;
        if *self.stopping.borrow() {
            return Err(ProtocolError::unavailable("host stopping", None));
        }
        *committed = config;
        drop(committed);
        // Serialize registration with shutdown's drain, including its stop check.
        let mut tasks = self.tasks.recover();
        if *self.stopping.borrow() {
            return Err(ProtocolError::unavailable("host stopping", None));
        }
        for instance in observers {
            tracing::info!(provider = %instance.name, readiness = readiness_status(&instance.readiness(&instance.auth.recover())), "provider configured");
            let task = observer::spawn(instance, self.stopping.subscribe(), self.state.clone());
            tasks.push(task);
        }
        self.events.changed.send_modify(|serial| *serial += 1);
        Ok(())
    }
    /// Forget an instance, returning its live environments, each recorded gone for `cause`.
    pub(crate) async fn remove(&self, name: &str, cause: Option<GoneCause>) -> Vec<Environment> {
        let _transaction = self.configuring.lock().await;
        let Some(instance) = self.config.write().await.providers.remove(name) else { return vec![] };
        let mut known = instance.inspected.recover().clone();
        let listed = self.events.log.recover().inventories.remove(name).unwrap_or_default();
        known.extend(listed.into_iter().map(|row| (row.id.clone(), row)));
        let known: Vec<_> = known.into_values().filter(Environment::live).collect();
        if let Some(cause) = cause {
            self.events.gone(name, &known, &cause);
        }
        known
    }
    pub async fn credential(&self, p: &str, value: Secret) -> Result<()> {
        let instance = self.instance(p).await?;
        let mut auth = instance.auth.recover();
        // A rejected credential stays rejected until a different one arrives: the
        // same value again would only be sent back to the vendor to be refused.
        // The host supervisor redelivers a credential whose provider reports it
        // missing on every refresh, which polled a rejecting vendor once a
        // second (#4862).
        if auth.rejected && auth.credentials.token() == Some(&value) {
            return Ok(());
        }
        let before = instance.readiness(&auth);
        self.diagnostic_secrets.recover().remember(p, value.clone());
        auth.credentials = Credentials::new(Some(value));
        auth.generation += 1;
        auth.rejected = false;
        auth.rejection_error = None;
        *instance.poll_error.recover() = None;
        instance.credential_changes.send_replace(auth.credentials.clone());
        let after = instance.readiness(&auth);
        if before != after {
            tracing::info!(provider = %p, route = "credential", readiness = readiness_status(&after), "provider readiness changed");
        }
        Ok(())
    }
    pub(crate) async fn reconnect(&self, registry: Registry) {
        for task in std::mem::take(&mut *self.tasks.recover()) {
            task.abort();
        }
        *self.config.write().await = Loaded::default();
        *self.registry.recover() = registry;
        let mut log = self.events.log.recover();
        log.epoch = format!("{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().expect("current timestamp"));
        log.serial = 0;
        log.records.clear();
        log.inventories.clear();
    }
    pub(crate) fn stop(&self) {
        self.stopping.send_replace(true);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(self.shutdown(async {}));
        } else {
            for task in std::mem::take(&mut *self.tasks.recover()) {
                task.abort();
            }
        }
    }
}
