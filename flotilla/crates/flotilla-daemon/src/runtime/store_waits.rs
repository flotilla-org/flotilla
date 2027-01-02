//! The launches that wait for a fleet store to answer, to read their crew's saved conversation from it.
//! Nothing tells of every store's return, so each is tried again on a backoff, and sooner where
//! something here finds a store answering that did not. It is this daemon's memory alone: one that
//! restarts meanwhile tries each anew.

use std::{
    collections::BTreeMap,
    future::Future,
    mem::take,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_provisioning::engine::terminal_actuator::{AfterFailure, LaunchFailure};
use flotilla_resources::LOCAL_RETRY_BACKOFF;
use tokio::sync::{
    broadcast::{self, error::RecvError},
    mpsc,
};

pub(super) struct StoreWaits {
    /// How often each was tried since a store last answered.
    tries: Mutex<BTreeMap<String, u32>>,
    /// The launches that waited, as a store answers.
    answered: broadcast::Sender<Arc<[String]>>,
}

impl Default for StoreWaits {
    fn default() -> Self {
        Self { tries: Mutex::default(), answered: broadcast::Sender::new(64) }
    }
}

impl StoreWaits {
    fn tries(&self) -> MutexGuard<'_, BTreeMap<String, u32>> {
        self.tries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `launch` waits, as `message` says.
    pub(super) fn wait(&self, launch: &str, message: String) -> LaunchFailure {
        let mut tries = self.tries();
        let tried = tries.entry(launch.to_owned()).or_default();
        *tried = tried.saturating_add(1);
        LaunchFailure { message, next: AfterFailure::WaitOrRetry(LOCAL_RETRY_BACKOFF.delay(*tried)) }
    }

    /// `launch` waits no longer: where it did, a store that had not answered does.
    pub(super) fn over(&self, launch: &str) {
        if self.tries().remove(launch).is_some() {
            self.store_answers();
        }
    }

    /// A store that had not answered does: all that wait are tried again.
    pub(super) fn store_answers(&self) {
        let waiting: Arc<[String]> = take(&mut *self.tries()).into_keys().collect();
        if !waiting.is_empty() {
            // With no controller listening, none waits.
            let _ = self.answered.send(waiting);
        }
    }

    /// Asks on `rechecks` for the next try of each launch that waited, as a store answers. It hears what
    /// comes from this call on, and ends once nothing receives the names.
    pub(super) fn retry(&self, rechecks: mpsc::Sender<String>) -> impl Future<Output = ()> + Send + 'static {
        let mut answered = self.answered.subscribe();
        async move {
            loop {
                let waiting = tokio::select! {
                    waiting = answered.recv() => waiting,
                    () = rechecks.closed() => return,
                };
                match waiting {
                    Ok(waiting) => {
                        for launch in waiting.iter() {
                            if rechecks.send(launch.clone()).await.is_err() {
                                return;
                            }
                        }
                    }
                    // Those missed are tried on their backoff.
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        }
    }
}
