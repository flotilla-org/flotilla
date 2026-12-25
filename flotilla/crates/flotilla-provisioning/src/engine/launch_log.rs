//! A lifecycle kind's log whose launches are realised together with their facts.
//!
//! A launch's facts are written once, in the transaction of the launch's Realise edge, and never
//! updated (owner's look-overs, #3108): an Environment launch's [`EnvironmentLaunchFacts`], a
//! Clone launch's [`CloneFacts`]. The kind's controller stages a launch's facts here when its
//! provider work reports them, then steps the launch realised; this log writes the edge and
//! inserts the staged facts under the launch's name in one change. A Realise with nothing staged
//! is refused, so a realised launch always has its facts. The facts kind must declare itself a
//! [`Companion`] of the launch's kind, where the kind is declared, which is what the daemon's
//! archive registers it by (#5055).

use std::{
    collections::BTreeMap,
    marker::PhantomData,
    sync::{Arc, Mutex},
};

use flotilla_engine_store::store::{StoreError, Write};
use flotilla_engine_store::{archive::Companion, StoreLog};
use flotilla_schema::{ChangeItem, Timestamp};
use flotilla_state_machines::{
    machines::lifecycle::{Lifecycle, LifecycleKind, LifecycleLabel},
    EdgeEventOf, InputRead, Log, LogError, ReadMoved, Resource, StoredState, Version,
};

#[cfg(doc)]
use crate::stored::clone::CloneFacts;
use crate::stored::environment::EnvironmentKind;
use crate::stored::launch_facts::EnvironmentLaunchFacts;

/// Facts staged for launches about to be realised, by launch name: the provider work's
/// report, waiting for the Realise edge that writes it.
pub struct StagedFacts<F = EnvironmentLaunchFacts>(Arc<Mutex<BTreeMap<String, F>>>);

impl<F> Clone for StagedFacts<F> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<F> Default for StagedFacts<F> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<F> StagedFacts<F> {
    /// Stages `facts` for launch `name`'s Realise, replacing any staged before.
    pub fn stage(&self, name: &str, facts: F) {
        self.lock().insert(name.to_owned(), facts);
    }

    /// Takes what is staged for `name`, if anything.
    pub fn take(&self, name: &str) -> Option<F> {
        self.lock().remove(name)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, F>> {
        // A poisoned map is still a map: staging is a plain insert or remove.
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// What a launch's release decision must find in its own transaction, as its log reads it there:
/// the record whose presence refuses it, if any.
pub type Fence = Arc<dyn Fn(&mut Write<'_>, &str) -> Result<Option<ReadMoved>, StoreError> + Send + Sync>;

/// Kind `K`'s log over the store: [`StoreLog`]'s writes, with each Realise also inserting the
/// launch's staged facts `F`.
pub struct LaunchLog<K = EnvironmentKind, F = EnvironmentLaunchFacts> {
    inner: StoreLog,
    staged: StagedFacts<F>,
    inputs: StagedFacts<Vec<ChangeItem>>,
    fence: Option<Fence>,
    kind: PhantomData<fn() -> K>,
}

impl<K, F> Clone for LaunchLog<K, F> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            staged: self.staged.clone(),
            inputs: self.inputs.clone(),
            fence: self.fence.clone(),
            kind: PhantomData,
        }
    }
}

impl<K, F> LaunchLog<K, F> {
    pub fn new(inner: StoreLog, staged: StagedFacts<F>) -> Self {
        Self { inner, staged, inputs: StagedFacts::default(), fence: None, kind: PhantomData }
    }

    /// This log, taking each launch's release decision only while `fence` finds nothing.
    pub fn with_fence(mut self, fence: Fence) -> Self {
        self.fence = Some(fence);
        self
    }

    /// This log, creating each launch under a change whose items are those staged in `inputs`
    /// for it: the records its requester read to request it.
    pub fn with_inputs(mut self, inputs: StagedFacts<Vec<ChangeItem>>) -> Self {
        self.inputs = inputs;
        self
    }
}

impl<K, F> Log<Lifecycle<K>> for LaunchLog<K, F>
where
    K: LifecycleKind,
    StoreLog: Log<Lifecycle<K>>,
    K::Request: flotilla_schema::KindSpec<State = flotilla_state_machines::machines::lifecycle::LifecycleState>,
    // A launch's facts end with it: the archive ships and removes them with the launch.
    F: Companion<Owner = Lifecycle<K>>,
{
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Lifecycle<K>>>>, LogError> {
        Log::<Lifecycle<K>>::get(&self.inner, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<Lifecycle<K>>>>, LogError> {
        Log::<Lifecycle<K>>::newest_launch(&self.inner, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Lifecycle<K>>>>, LogError> {
        Log::<Lifecycle<K>>::resources(&self.inner)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<Lifecycle<K>>, reads: &[InputRead]) -> Result<Version, LogError> {
        Ok(self.create_resource(writer, at, resource.clone(), reads)?.version())
    }

    /// The store log creates and numbers it, under the items staged for it by the name it is
    /// requested under.
    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<Lifecycle<K>>,
        reads: &[InputRead],
    ) -> Result<Resource<Lifecycle<K>>, LogError> {
        match self.inputs.take(resource.name()) {
            Some(items) => self.inner.create_with_items(writer, at, resource, items, reads),
            None => self.inner.create_resource(writer, at, resource, reads),
        }
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<Lifecycle<K>>,
        next: &Resource<Lifecycle<K>>,
        event: &EdgeEventOf<Lifecycle<K>>,
    ) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<Lifecycle<K>>,
        next: &Resource<Lifecycle<K>>,
        event: &EdgeEventOf<Lifecycle<K>>,
        writes: &[<Lifecycle<K> as flotilla_state_machines::Machine>::Write],
    ) -> Result<Version, LogError> {
        let name = next.name();
        if let Some(fence) = self.fence.as_ref().filter(|_| event.to == LifecycleLabel::Releasing) {
            return self.inner.edge_and(writer, previous, next, event, writes, |write, _| match fence(write, name) {
                Ok(None) => Ok(()),
                Ok(Some(moved)) => {
                    // Counted as the log counts a refused read: the same event, on the current span.
                    tracing::info!(
                        target: "flotilla_engine_store",
                        kind = K::NAME,
                        edge = ?event.edge,
                        record.kind = %moved.kind,
                        record.name = %moved.name,
                        "write refused: a record its step read moved"
                    );
                    Err(LogError::new(moved))
                }
                Err(error) => Err(LogError::new(error)),
            });
        }
        if event.to != LifecycleLabel::Realised {
            // A launch that ends unrealised drops what was staged for it.
            if matches!(event.to, LifecycleLabel::Gone | LifecycleLabel::GaveUp) {
                self.staged.take(name);
            }
            return self.inner.edge_with_writes(writer, previous, next, event, writes);
        }
        let facts = self.staged.take(name).ok_or_else(|| LogError::new(format!("launch {name} is realised without its facts")))?;
        let written = self.inner.edge_and(writer, previous, next, event, writes, |write, change| {
            write.insert(name, &facts, change).map(|_| ()).map_err(LogError::new)
        });
        if written.is_err() {
            // Not written: the facts wait for the next try.
            self.staged.stage(name, facts);
        }
        written
    }
}

impl<K, F> super::LiveLog<K> for LaunchLog<K, F>
where
    K: LifecycleKind,
    StoreLog: super::LiveLog<K>,
    K::Request: flotilla_schema::KindSpec<State = flotilla_state_machines::machines::lifecycle::LifecycleState>,
    F: Companion<Owner = Lifecycle<K>>,
{
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<K>>>>, LogError> {
        super::LiveLog::<K>::live(&self.inner)
    }
}
