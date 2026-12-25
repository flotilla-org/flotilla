//! What waits for an environment here: for this daemon to take it up after a restart, for its agent
//! to answer, or for a probe there that has not answered. Feeders' launches and their watches wait
//! this way, each tried again by event.

use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use futures::StreamExt;
use tokio::sync::{broadcast::error::RecvError, mpsc};

use super::state::ControllerRuntimeState;

pub(super) struct EnvironmentWaits {
    state: Arc<ControllerRuntimeState>,
    /// The names of what waits, by environment.
    waiting: Mutex<HashMap<String, BTreeSet<String>>>,
}

impl EnvironmentWaits {
    pub(super) fn new(state: Arc<ControllerRuntimeState>) -> Self {
        Self { state, waiting: Mutex::default() }
    }

    fn waiting(&self) -> MutexGuard<'_, HashMap<String, BTreeSet<String>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn taken_up(&self, environment: &str) -> bool {
        environment == self.state.host_direct_environment_name
            || self.state.ssh_host.contains_key(environment)
            || self.state.provisioned_environments.lock().await.values().any(|active| active.handle.id().as_str() == environment)
    }

    /// Why what needs `environment` waits, while this daemon has not taken it up or its agent is
    /// silent.
    pub(super) async fn missing(&self, environment: &str) -> Option<String> {
        if !self.taken_up(environment).await {
            return Some(format!("environment {environment} is not registered on this host yet"));
        }
        self.state.waits_for_agent(environment)
    }

    /// Notes that `name` waits for `environment`. Its caller looks once more after this: what came
    /// before it wakes nothing.
    pub(super) fn wait(&self, environment: &str, name: &str) {
        self.waiting().entry(environment.to_owned()).or_default().insert(name.to_owned());
    }

    /// `name` no longer waits for `environment`.
    pub(super) fn found(&self, environment: &str, name: &str) {
        let mut waiting = self.waiting();
        if let Some(names) = waiting.get_mut(environment) {
            names.remove(name);
            if names.is_empty() {
                waiting.remove(environment);
            }
        }
    }

    /// Asks on `rechecks` for the next try of each name that waited for an environment, as this
    /// daemon takes it up, its agent answers or what a probe found is active on this host. It hears
    /// what comes from this call on, and ends once nothing receives the names.
    pub(super) fn retry(self: Arc<Self>, rechecks: mpsc::Sender<String>) -> impl Future<Output = ()> + Send {
        let mut registered = self.state.environment_registered.subscribe();
        let mut answering = self.state.agents_answering.subscribe();
        let mut host = self.state.local_host_changes();
        async move {
            loop {
                let open = tokio::select! {
                    changed = registered.changed() => changed.is_ok(),
                    // Answers missed by lagging are covered as any is: everything waiting is looked at.
                    answered = answering.recv() => answered != Err(RecvError::Closed),
                    changed = host.next() => changed.is_some(),
                    () = rechecks.closed() => false,
                };
                if !open {
                    return;
                }
                let environments = self.waiting().keys().cloned().collect::<Vec<_>>();
                for environment in environments {
                    if self.missing(&environment).await.is_some() {
                        continue;
                    }
                    let names = self.waiting().remove(&environment).unwrap_or_default();
                    for name in names {
                        if rechecks.send(name).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    }
}
