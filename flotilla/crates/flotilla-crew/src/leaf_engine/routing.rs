//! Object routing is shared by a namespace; rows retain only their dependencies.
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    future::Future,
    sync::{Arc, Weak},
};

use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_protocol::LeafAddress;
use flotilla_resources::{
    address::{leaf_address, record_name},
    crew_changes::{self, CrewChange},
    lifecycle_reads::LifecycleReads,
    ForgeSpec, Resource, ResourceError,
};
use flotilla_store::{
    kind_ports::KindQueried,
    load_metrics::{attributed, caller},
};
use futures::{
    stream::{BoxStream, SelectAll},
    StreamExt,
};
use tokio::{sync::watch, task::JoinHandle};

use super::subscriptions::LeafWatchRecovery;
use super::{LeafReads, LeafSubscriptionRow, LeafSubscriptionTable, LeafSubscriptionTableInner, LeafWatcher};
use flotilla_observation::issue_observer::IssueKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ObjectKind {
    Convoy,
    Vessel,
    ChangeRequest,
    Issue,
    Artifact,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ObjectAddress {
    pub(super) kind: ObjectKind,
    pub(super) name: String,
}

#[derive(Clone, Default)]
pub(super) struct RowDependencies {
    namespace: String,
    pub(super) objects: HashSet<ObjectAddress>,
    /// The record each leaf reads. A leaf whose subject has no address, such
    /// as a service spelled by a host no Forge declares, has no entry and
    /// evaluates against an absent subject.
    pub(super) names: HashMap<LeafAddress, String>,
    pub(super) change_requests: HashSet<ChangeRequestKey>,
    pub(super) issues: HashSet<IssueKey>,
}

impl RowDependencies {
    /// Resolves each leaf's record through its address; `forges` resolve a
    /// change request or issue spelled by host.
    pub(super) fn derive(row: &LeafSubscriptionRow, forges: &[ForgeSpec]) -> Self {
        let mut dependencies = Self { namespace: row.namespace.clone(), ..Default::default() };
        for leaf in &row.leaves {
            let address = leaf_address(&leaf.address, forges);
            let kind = match &leaf.address {
                LeafAddress::Convoy { name } => {
                    dependencies.objects.insert(ObjectAddress { kind: ObjectKind::Convoy, name: name.clone() });
                    continue;
                }
                LeafAddress::Work { convoy, .. } => {
                    dependencies.objects.insert(ObjectAddress { kind: ObjectKind::Convoy, name: convoy.clone() });
                    continue;
                }
                LeafAddress::Vessel { name } => {
                    dependencies.objects.insert(ObjectAddress { kind: ObjectKind::Vessel, name: name.clone() });
                    continue;
                }
                LeafAddress::ChangeRequest { .. } => {
                    if let Some(subject) = address.clone().ok().and_then(|address| ChangeRequestKey::new(&row.namespace, address).ok()) {
                        dependencies.change_requests.insert(subject);
                    }
                    ObjectKind::ChangeRequest
                }
                LeafAddress::Issue { .. } => {
                    if let Some(subject) = address.clone().ok().and_then(|address| IssueKey::new(&row.namespace, address).ok()) {
                        dependencies.issues.insert(subject);
                    }
                    ObjectKind::Issue
                }
                LeafAddress::Artifact { .. } => ObjectKind::Artifact,
            };
            match address.and_then(|address| record_name(&address).ok_or_else(|| format!("{address} names no record"))) {
                Ok(name) => {
                    dependencies.names.insert(leaf.address.clone(), name.clone());
                    dependencies.objects.insert(ObjectAddress { kind, name });
                }
                Err(error) => tracing::debug!(leaf = %leaf.address, %error, "leaf subject has no record"),
            }
        }
        if let LeafWatcher::TurnDelivery { convoy, .. } = &row.watcher {
            dependencies.objects.insert(ObjectAddress { kind: ObjectKind::Convoy, name: convoy.clone() });
        }
        dependencies
    }
}

struct RouterTask(JoinHandle<()>);
impl Drop for RouterTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct NamespaceRouting {
    index: HashMap<ObjectAddress, HashMap<uuid::Uuid, watch::Sender<()>>>,
    rows: HashMap<uuid::Uuid, watch::Sender<()>>,
    _task: RouterTask,
}

#[derive(Default)]
pub(super) struct SubscriptionRouting {
    pub(super) dependencies: HashMap<uuid::Uuid, RowDependencies>,
    namespaces: HashMap<String, NamespaceRouting>,
    /// Each namespace whose watches are being opened: its later registrants wait on the one open
    /// in flight, then join the router it starts.
    opening: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    #[cfg(test)]
    pub(super) events_processed: usize,
    #[cfg(test)]
    pub(super) resyncs: usize,
    #[cfg(test)]
    pub(super) watch_losses: usize,
    #[cfg(test)]
    pub(super) removal_visits: usize,
}

impl SubscriptionRouting {
    fn notify(&mut self, namespace: &str, address: Option<&ObjectAddress>) {
        let Some(namespace) = self.namespaces.get(namespace) else { return };
        if let Some(address) = address {
            if let Some(rows) = namespace.index.get(address) {
                for sender in rows.values() {
                    sender.send_replace(());
                }
            }
        } else {
            // Each row is registered once, regardless of its address count.
            for sender in namespace.rows.values() {
                sender.send_replace(());
            }
        }
    }
}

type ObjectEvents = SelectAll<BoxStream<'static, Result<ObjectAddress, ResourceError>>>;

async fn object_watch<T: Resource>(
    records: &dyn KindQueried<T>,
    namespace: &str,
    kind: ObjectKind,
) -> Result<BoxStream<'static, Result<ObjectAddress, ResourceError>>, ResourceError> {
    // The router wakes rows by name and reads their records itself: it follows names alone.
    Ok(records
        .record_changes(namespace)
        .await?
        .map(move |change| change.map(|change| ObjectAddress { kind, name: change.name }))
        .chain(futures::stream::once(async { Err(ResourceError::other("leaf object watch closed")) }))
        .boxed())
}

/// The convoys and vessels whose reading may have changed, by launch name.
fn crew_watch(reads: Arc<dyn LifecycleReads>) -> BoxStream<'static, Result<ObjectAddress, ResourceError>> {
    crew_changes::recorded_changes(Arc::clone(&reads))
        .flat_map(move |change| {
            let vessels = match &change {
                CrewChange::Vessel { vessel, .. } | CrewChange::Session { vessel: Some(vessel), .. } => Ok(vec![vessel.clone()]),
                CrewChange::Session { vessel: None, .. } | CrewChange::Observed { .. } => Ok(Vec::new()),
                CrewChange::Convoy(convoy) => reads
                    .vessels()
                    .and_then(|vessels| vessels.of_convoy(convoy))
                    .map(|vessels| vessels.into_iter().map(|vessel| vessel.name).collect()),
                // Which cannot be told: the watch opens again, and every row is judged again.
                CrewChange::Every => Err("crew changes were missed".to_owned()),
            };
            let convoy = change.convoy().map(|convoy| ObjectAddress { kind: ObjectKind::Convoy, name: convoy.to_owned() });
            futures::stream::iter(match vessels {
                Ok(names) => {
                    let vessels = names.into_iter().map(|name| ObjectAddress { kind: ObjectKind::Vessel, name });
                    vessels.chain(convoy).map(Ok).collect::<Vec<_>>()
                }
                Err(error) => vec![Err(ResourceError::other(error))],
            })
        })
        .chain(futures::stream::once(async { Err(ResourceError::other("leaf crew watch closed")) }))
        .boxed()
}

pub(super) async fn open_watches(reads: &LeafReads, namespace: &str) -> Result<ObjectEvents, ResourceError> {
    let mut streams = SelectAll::new();
    // Watches precede addressed reads, buffering changes across initial load/resync.
    streams.push(crew_watch(Arc::clone(&reads.sessions)));
    streams.push(object_watch(&*reads.change_requests, namespace, ObjectKind::ChangeRequest).await?);
    streams.push(object_watch(&*reads.issues, namespace, ObjectKind::Issue).await?);
    streams.push(object_watch(&*reads.artifacts, namespace, ObjectKind::Artifact).await?);
    Ok(streams)
}

async fn route_events(inner: Weak<LeafSubscriptionTableInner>, reads: LeafReads, namespace: String, mut streams: ObjectEvents) {
    let mut recovery = LeafWatchRecovery::default();
    let mut started = tokio::time::Instant::now();
    loop {
        match streams.next().await {
            Some(Ok(address)) => {
                let Some(inner) = inner.upgrade() else { return };
                let mut routing = inner.routing.lock().await;
                routing.notify(&namespace, Some(&address));
                #[cfg(test)]
                {
                    routing.events_processed += 1;
                }
            }
            error => {
                #[cfg(test)]
                if let Some(inner) = inner.upgrade() {
                    inner.routing.lock().await.watch_losses += 1;
                }
                tracing::warn!(?error, %namespace, "leaf object watch lost; resynchronizing");
                loop {
                    recovery.wait_before_retry(started.elapsed()).await;
                    // Include watch-open latency in the healthy interval, as
                    // slow store I/O already bounds repeated recovery work.
                    started = tokio::time::Instant::now();
                    match open_watches(&reads, &namespace).await {
                        Ok(watches) => {
                            streams = watches;
                            let Some(inner) = inner.upgrade() else { return };
                            let mut routing = inner.routing.lock().await;
                            routing.notify(&namespace, None);
                            #[cfg(test)]
                            {
                                routing.resyncs += 1;
                            }
                            break;
                        }
                        Err(error) => tracing::warn!(%error, %namespace, "reopen leaf object watches failed"),
                    }
                }
            }
        }
    }
}

impl LeafSubscriptionTable {
    pub(super) async fn register_routing(
        &self,
        row: &LeafSubscriptionRow,
    ) -> Result<(RowDependencies, watch::Receiver<()>), ResourceError> {
        self.register_routing_with(row, async {
            let mut recovery = LeafWatchRecovery::default();
            loop {
                // As in route_events, the interval starts before opening watches.
                let started = tokio::time::Instant::now();
                match open_watches(&self.inner.reads, &row.namespace).await {
                    Ok(streams) => return Ok(streams),
                    Err(ResourceError::WatchExpired { .. }) => {
                        recovery.wait_before_retry(started.elapsed()).await;
                    }
                    Err(error) => return Err(error),
                }
            }
        })
        .await
    }

    // The watch opener is an internal store-I/O seam. A namespace's watches are opened once: a
    // registrant finding them being opened waits on that open, then joins the router it started.
    pub(super) async fn register_routing_with(
        &self,
        row: &LeafSubscriptionRow,
        opening: impl Future<Output = Result<ObjectEvents, ResourceError>>,
    ) -> Result<(RowDependencies, watch::Receiver<()>), ResourceError> {
        // Production admission already derived dependencies; tests may arm directly.
        // TODO(#3366): the fallback resolves with an empty forge list, so a
        // host-spelled subject for a declared Forge derives no dependency.
        let dependencies =
            self.inner.routing.lock().await.dependencies.get(&row.id).cloned().unwrap_or_else(|| RowDependencies::derive(row, &[]));
        let mut routing = self.inner.routing.lock().await;
        if !routing.namespaces.contains_key(&row.namespace) {
            let gate = Arc::clone(routing.opening.entry(row.namespace.clone()).or_default());
            // No table lock is held across I/O or recovery backoff.
            drop(routing);
            let _opener = gate.lock().await;
            routing = self.inner.routing.lock().await;
            if !routing.namespaces.contains_key(&row.namespace) {
                drop(routing);
                let streams = opening.await?;
                routing = self.inner.routing.lock().await;
                let task = {
                    let routed = route_events(Arc::downgrade(&self.inner), self.inner.reads.clone(), row.namespace.clone(), streams);
                    tokio::spawn(attributed(caller("leaf routing"), routed))
                };
                routing.namespaces.insert(
                    row.namespace.clone(),
                    NamespaceRouting { index: HashMap::new(), rows: HashMap::new(), _task: RouterTask(task) },
                );
            }
            if routing.opening.get(&row.namespace).is_some_and(|held| Arc::ptr_eq(held, &gate)) {
                routing.opening.remove(&row.namespace);
            }
        }
        let routing = &mut *routing;
        let namespace = routing.namespaces.get_mut(&row.namespace).expect("the namespace's router was started above");
        let (sender, receiver) = watch::channel(());
        namespace.rows.insert(row.id, sender.clone());
        for address in &dependencies.objects {
            namespace.index.entry(address.clone()).or_default().insert(row.id, sender.clone());
        }
        routing.dependencies.insert(row.id, dependencies.clone());
        Ok((dependencies, receiver))
    }

    pub(super) async fn remove_routing(&self, id: uuid::Uuid) {
        let mut routing = self.inner.routing.lock().await;
        let Some(dependencies) = routing.dependencies.remove(&id) else { return };
        #[cfg(test)]
        {
            routing.removal_visits += dependencies.objects.len();
        }
        if let Some(namespace) = routing.namespaces.get_mut(&dependencies.namespace) {
            for address in &dependencies.objects {
                if let Entry::Occupied(mut entry) = namespace.index.entry(address.clone()) {
                    entry.get_mut().remove(&id);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
            namespace.rows.remove(&id);
            if namespace.rows.is_empty() {
                routing.namespaces.remove(&dependencies.namespace);
            }
        }
    }
}
