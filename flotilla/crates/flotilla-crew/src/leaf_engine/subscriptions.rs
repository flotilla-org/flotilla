#[cfg(test)]
use std::sync::atomic::Ordering;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
    time::Duration,
};

use flotilla_protocol::{DaemonEvent, LeafAddress, LeafFire, LeafWaitFailure, WaitSubscriptionRequest};
use flotilla_resources::{
    admit_leaf,
    convoy_reads::{self, ConvoyRead},
    evaluate_leaf,
    vessel_reads::{self, VesselRead},
    Artifact, ArtifactLeafSubject, ChangeRequest, ChangeRequestLeafSubject, ConvoyLeafSubject, ForgeSpec, Issue, IssueLeafSubject,
    LeafMaker, ReadResourceList, ResourceError, ResourceObject, ThreeValue, VesselLeafSubject, WorkLeafSubject,
};
use flotilla_store::load_metrics::operation;
use tracing::Instrument;

use super::routing::{ObjectAddress, ObjectKind, RowDependencies};
use super::sources::{change_request_sources, freshest_change_requests, freshest_issues, issue_sources, LeafObservationStaleness};
use super::{EpisodeKeyFields, LeafFiringRecord, LeafSubscriptionRow, LeafSubscriptionTable, LeafWatcher};

pub(super) const LEAF_WATCH_RECOVERY_INITIAL_DELAY: Duration = Duration::from_millis(25);
pub(super) const LEAF_WATCH_RECOVERY_MAX_DELAY: Duration = Duration::from_secs(1);
pub(super) const LEAF_WATCH_RECOVERY_RESET_AFTER: Duration = Duration::from_secs(5);

// One immediate burst recovery, then repeated expiries back off from 25 ms
// to one second. Five healthy seconds restore immediate burst recovery.
#[derive(Default)]
pub(super) struct LeafWatchRecovery {
    pub(super) delay: Duration,
}

impl LeafWatchRecovery {
    pub(super) async fn wait_before_retry(&mut self, healthy_for: Duration) {
        let delay = self.expired(healthy_for);
        if delay.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(delay).await;
        }
    }

    pub(super) fn expired(&mut self, healthy_for: Duration) -> Duration {
        // Require sustained healthy consumption so intermittent lag cannot
        // repeatedly restore immediate retries and trigger snapshot bursts.
        if healthy_for >= LEAF_WATCH_RECOVERY_RESET_AFTER {
            self.delay = Duration::ZERO;
        }
        let delay = self.delay;
        self.delay = if delay.is_zero() { LEAF_WATCH_RECOVERY_INITIAL_DELAY } else { (delay * 2).min(LEAF_WATCH_RECOVERY_MAX_DELAY) };
        delay
    }
}

impl LeafSubscriptionTable {
    pub async fn subscribe_wait(&self, connection_id: uuid::Uuid, request: WaitSubscriptionRequest) -> Result<uuid::Uuid, String> {
        if request.leaves.is_empty() {
            return Err("wait requires at least one --for leaf".to_string());
        }
        let mut leaves = Vec::with_capacity(request.leaves.len());
        for leaf in request.leaves {
            admit_leaf(&leaf)?;
            if !leaves.contains(&leaf) {
                leaves.push(leaf);
            }
        }
        let id = uuid::Uuid::new_v4();
        let row = LeafSubscriptionRow {
            id,
            namespace: request.namespace,
            leaves,
            watcher: LeafWatcher::WaitCaller { connection_id },
            maker: LeafMaker::Observed { refresher: "caller".into(), external_party: "unknown".into() },
            freshness_demand: request.freshness_demand,
            created_at: flotilla_resources::clock::now(),
            episode_key: EpisodeKeyFields::default(),
        };
        self.inner.rows.lock().await.insert(id, row.clone());
        if let Err(error) = self.arm_dependencies(&row).await {
            self.finish(id).await;
            return Err(error);
        }
        let table = self.clone();
        let watching = async move {
            if let Err(reason) = table.watch_row(row).await {
                tracing::warn!(subscription_id = %id, %reason, "leaf subscription watch ended");
                table.inner.event_sink.emit(DaemonEvent::LeafWaitFailed(LeafWaitFailure {
                    subscription_id: id,
                    watcher_id: connection_id,
                    reason,
                }));
                table.finish(id).await;
            }
        };
        let task = tokio::spawn(watching.instrument(operation("leaf subscription")));
        self.inner.tasks.lock().await.insert(id, task);
        Ok(id)
    }

    pub async fn unsubscribe_connection(&self, connection_id: uuid::Uuid) {
        let ids = self
            .inner
            .rows
            .lock()
            .await
            .values()
            .filter_map(|row| match row.watcher {
                LeafWatcher::WaitCaller { connection_id: owner } if owner == connection_id => Some(row.id),
                _ => None,
            })
            .collect::<Vec<_>>();
        for id in ids {
            self.inner.rows.lock().await.remove(&id);
            // Stop the evaluator before releasing its routing registration.
            if let Some(task) = self.inner.tasks.lock().await.remove(&id) {
                task.abort();
            }
            self.remove_routing(id).await;
            self.forget_firings(id).await;
            self.inner.change_requests.release(id).await;
            self.inner.issues.release(id).await;
        }
    }

    pub(super) async fn finish(&self, id: uuid::Uuid) {
        self.inner.rows.lock().await.remove(&id);
        self.remove_routing(id).await;
        self.forget_firings(id).await;
        self.inner.tasks.lock().await.remove(&id);
        self.inner.change_requests.release(id).await;
        self.inner.issues.release(id).await;
    }

    pub(super) async fn forget_firings(&self, id: uuid::Uuid) {
        self.inner.last_firings.lock().await.retain(|(subscription_id, _), _| *subscription_id != id);
        self.inner.unable_since.lock().await.remove(&id);
        self.inner.observer_grace.lock().await.retain(|(row, _), _| *row != id);
        self.inner.stale_attention_reported.lock().await.remove(&id);
    }

    // One dependency pass supplies both the store index and observation demand.
    pub(super) async fn arm_dependencies(&self, row: &LeafSubscriptionRow) -> Result<(), String> {
        let dependencies = RowDependencies::derive(row, &self.namespace_forges(&row.namespace).await?);
        for subject in &dependencies.change_requests {
            self.inner.change_requests.demand(row.id, subject.clone(), row.freshness_demand).await?;
        }
        for subject in &dependencies.issues {
            self.inner.issues.demand(row.id, subject.clone(), row.freshness_demand).await?;
        }
        self.inner.routing.lock().await.dependencies.insert(row.id, dependencies);
        Ok(())
    }

    /// The namespace's declared Forges, as its view holds them, which resolve a leaf's
    /// host-spelled service to its address.
    pub(super) async fn namespace_forges(&self, namespace: &str) -> Result<Vec<ForgeSpec>, String> {
        let cell = self.views(namespace).await?;
        let forges = cell.get().expect("initialized views").forges.definitions().await.map_err(|error| error.to_string())?;
        Ok(forges.into_iter().map(|forge| forge.spec).collect())
    }

    pub(super) async fn watch_row(&self, row: LeafSubscriptionRow) -> Result<(), String> {
        let id = row.id;
        let result = self.watch_row_once(row).await.map_err(|error| error.to_string());
        self.remove_routing(id).await;
        result
    }

    pub(super) async fn watch_row_once(&self, row: LeafSubscriptionRow) -> Result<(), ResourceError> {
        let (dependencies, changes) = self.register_routing(&row).await?;
        let namespace = row.namespace.clone();
        self.watch_registered_row(row, &dependencies.names, changes, || self.load_subjects(&namespace, &dependencies.objects)).await
    }

    // Internal store-read seam; retry whole addressed reads after transient I/O
    // so partially loaded evidence cannot fire a condition. Past
    // LOCAL_RETRY_LIMIT failed reads in a row the watch ends with the last one.
    pub(super) async fn watch_registered_row<F, Fut>(
        &self,
        row: LeafSubscriptionRow,
        names: &HashMap<LeafAddress, String>,
        mut changes: tokio::sync::watch::Receiver<()>,
        mut load: F,
    ) -> Result<(), ResourceError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<OwnedLeafSubjects, ResourceError>>,
    {
        let staleness = LeafObservationStaleness { change_request: self.change_request_stale_after(), issue: self.issue_stale_after() };
        let mut last_retry_deadline = None;
        let mut recovery = LeafWatchRecovery::default();
        let mut started = tokio::time::Instant::now();
        let mut failures = 0;
        loop {
            changes.borrow_and_update();
            let Some(current_row) = self.inner.rows.lock().await.get(&row.id).cloned() else { return Ok(()) };
            let subjects = match load().await {
                Ok(subjects) => {
                    failures = 0;
                    subjects
                }
                Err(error @ (ResourceError::Other { .. } | ResourceError::Conflict { .. } | ResourceError::WatchExpired { .. })) => {
                    failures += 1;
                    if failures > flotilla_resources::LOCAL_RETRY_LIMIT {
                        return Err(ResourceError::other(format!("its leaves could not be read {failures} times in a row: {error}")));
                    }
                    tracing::warn!(subscription_id = %row.id, %error, failures, "leaf addressed read failed; retrying");
                    recovery.wait_before_retry(started.elapsed()).await;
                    // Include the next read's latency in its healthy interval,
                    // while excluding time spent waiting in recovery backoff.
                    started = tokio::time::Instant::now();
                    continue;
                }
                Err(error) => return Err(error),
            };
            #[cfg(test)]
            self.inner.evaluations.fetch_add(1, Ordering::SeqCst);
            if let Some(fire) = evaluate_row(&current_row, &subjects.borrowed(), names, staleness).map_err(ResourceError::other)? {
                self.fire(row.id, fire).await;
                if !matches!(row.watcher, LeafWatcher::TurnDelivery { .. }) {
                    return Ok(());
                }
            }
            // Delivery retry deadlines live in the convoy, an implicit dependency
            // indexed alongside the condition's concrete addresses.
            let retry_at = match &row.watcher {
                LeafWatcher::TurnDelivery { convoy, source, .. } => subjects
                    .convoys
                    .get(convoy)
                    .and_then(|convoy| convoy.notes.turn_deliveries.get(source))
                    .and_then(|delivery| delivery.failure.as_ref())
                    .filter(|failure| failure.kind == flotilla_resources::TurnDeliveryFailureKind::Transient)
                    .map(|failure| failure.retry_at)
                    .filter(|deadline| Some(*deadline) != last_retry_deadline),
                _ => None,
            };
            let retry_delay =
                retry_at.map_or(Duration::from_secs(86400), |at| (at - flotilla_resources::clock::now()).to_std().unwrap_or_default());
            tokio::select! {
                _ = tokio::time::sleep(retry_delay), if retry_at.is_some() => { last_retry_deadline = retry_at; }
                result = changes.changed() => {
                    if result.is_err() { return Ok(()) }
                }
            }
        }
    }

    pub(super) async fn load_subjects(
        &self,
        namespace: &str,
        objects: &HashSet<ObjectAddress>,
    ) -> Result<OwnedLeafSubjects, ResourceError> {
        let mut subjects = OwnedLeafSubjects::default();
        #[cfg(test)]
        self.inner.snapshot_loads.fetch_add(1, Ordering::SeqCst);
        for address in objects {
            #[cfg(test)]
            self.inner.store_reads.fetch_add(1, Ordering::SeqCst);
            macro_rules! load {
                ($port:ident, $field:ident) => {
                    match self.inner.reads.$port.get_read(namespace, &address.name).await {
                        Ok(item) => {
                            subjects.$field.insert(address.name.clone(), item.object);
                        }
                        Err(ResourceError::NotFound { .. }) => {}
                        Err(error) => return Err(error),
                    }
                };
            }
            match address.kind {
                ObjectKind::Convoy => {
                    // The engine's own listing holds it, as of now, until it retires.
                    let listed = self.listed_convoys().map_err(ResourceError::other)?;
                    let copies = listed.iter().filter(|convoy| convoy.name() == address.name);
                    let convoy = match copies.min_by_key(|convoy| (!convoy.here, &convoy.launch.home)) {
                        Some(convoy) => Some(Arc::clone(convoy)),
                        None => {
                            let read = convoy_reads::get(self.inner.lifecycle_reads.as_ref(), &address.name);
                            read.map_err(ResourceError::other)?.map(Arc::new)
                        }
                    };
                    subjects.convoys.extend(convoy.map(|convoy| (address.name.clone(), convoy)));
                }
                ObjectKind::Vessel => {
                    let vessel = vessel_reads::get(self.inner.lifecycle_reads.as_ref(), &address.name).map_err(ResourceError::other)?;
                    subjects.vessels.extend(vessel.map(|vessel| (address.name.clone(), vessel)));
                }
                ObjectKind::Artifact => load!(artifacts, artifacts),
                ObjectKind::ChangeRequest => {
                    let items = self.inner.reads.change_requests.get_all(namespace, &address.name).await?;
                    subjects.change_requests.extend(freshest_change_requests(&change_request_sources(ReadResourceList { items })));
                }
                ObjectKind::Issue => {
                    let items = self.inner.reads.issues.get_all(namespace, &address.name).await?;
                    subjects.issues.extend(freshest_issues(&issue_sources(ReadResourceList { items })));
                }
            }
        }
        Ok(subjects)
    }

    pub(super) async fn fire(&self, subscription_id: uuid::Uuid, mut fire: LeafFire) {
        fire.subscription_id = subscription_id;
        self.inner.last_firings.lock().await.insert(
            (subscription_id, fire.leaf.clone()),
            LeafFiringRecord { leaf: fire.leaf.clone(), value: fire.value.clone(), fired_at: flotilla_resources::clock::now() },
        );
        let watcher = self.inner.rows.lock().await.get(&subscription_id).map(|row| row.watcher.clone());
        match watcher {
            Some(LeafWatcher::WaitCaller { connection_id }) => {
                fire.watcher_id = connection_id;
                self.inner.event_sink.emit(DaemonEvent::LeafFired(fire));
                self.finish(subscription_id).await;
            }
            Some(LeafWatcher::ReconcilerWake { convoy }) => {
                // Internal rows remain until convoy phase re-derivation removes
                // them. This keeps their refresher demands alive and makes one
                // row per expected CR a naturally idempotent fired latch.
                let _ = self.inner.reconciler_tx.send(convoy);
            }
            Some(LeafWatcher::TurnDelivery { convoy, source, rule }) => {
                if let Err(error) = self.deliver_turn(subscription_id, &convoy, &source, &rule, &fire.leaf).await {
                    let namespace = self.inner.rows.lock().await.get(&subscription_id).map(|row| row.namespace.clone());
                    if let Some(namespace) = namespace {
                        if let Err(record_error) = self.record_delivery_failure(&namespace, &convoy, &source, &error).await {
                            tracing::warn!(%convoy, %source, %record_error, "could not record turn delivery failure");
                        }
                    }
                }
                let _ = self.inner.reconciler_tx.send(convoy);
            }
            None => {}
        }
    }
}
#[derive(Default)]
pub(super) struct OwnedLeafSubjects {
    convoys: HashMap<String, Arc<ConvoyRead>>,
    vessels: HashMap<String, VesselRead>,
    change_requests: HashMap<String, ResourceObject<ChangeRequest>>,
    issues: HashMap<String, ResourceObject<Issue>>,
    artifacts: HashMap<String, ResourceObject<Artifact>>,
}

impl OwnedLeafSubjects {
    pub(super) fn borrowed(&self) -> LeafSubjects<'_> {
        LeafSubjects {
            convoys: &self.convoys,
            vessels: &self.vessels,
            change_requests: &self.change_requests,
            issues: &self.issues,
            artifacts: &self.artifacts,
        }
    }
}

pub(super) struct LeafSubjects<'a> {
    pub(super) convoys: &'a HashMap<String, Arc<ConvoyRead>>,
    pub(super) vessels: &'a HashMap<String, VesselRead>,
    pub(super) change_requests: &'a HashMap<String, ResourceObject<ChangeRequest>>,
    pub(super) issues: &'a HashMap<String, ResourceObject<Issue>>,
    pub(super) artifacts: &'a HashMap<String, ResourceObject<Artifact>>,
}

/// Evaluates a row's leaves against loaded subjects; `names` holds the record
/// each leaf reads (see [`RowDependencies::derive`]).
pub(super) fn evaluate_row(
    row: &LeafSubscriptionRow,
    subjects: &LeafSubjects<'_>,
    names: &HashMap<LeafAddress, String>,
    staleness: LeafObservationStaleness,
) -> Result<Option<LeafFire>, String> {
    let LeafSubjects { convoys, vessels, change_requests, issues, artifacts } = subjects;
    let name = |leaf: &flotilla_protocol::Leaf| names.get(&leaf.address);
    let require_all = matches!(row.watcher, LeafWatcher::ReconcilerWake { .. });
    let mut matched = None;
    for leaf in &row.leaves {
        let evaluation = match &leaf.address {
            LeafAddress::Convoy { name } => {
                let subject = convoys.get(name).map(|convoy| ConvoyLeafSubject(convoy));
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
            LeafAddress::Vessel { name } => {
                let subject = vessels.get(name).map(VesselLeafSubject);
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
            LeafAddress::Work { convoy, work } => {
                let subject = convoys
                    .get(convoy)
                    .and_then(|convoy| convoy.work.get(work).map(|state| WorkLeafSubject { work: state, crew: convoy.crew.get(work) }));
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
            LeafAddress::ChangeRequest { .. } => {
                let subject = name(leaf).and_then(|name| change_requests.get(name)).map(|change_request| ChangeRequestLeafSubject {
                    change_request,
                    now: flotilla_resources::clock::now(),
                    stale_after: staleness.change_request,
                });
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
            LeafAddress::Issue { .. } => {
                let subject = name(leaf).and_then(|name| issues.get(name)).map(|issue| IssueLeafSubject {
                    issue,
                    now: flotilla_resources::clock::now(),
                    stale_after: staleness.issue,
                });
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
            LeafAddress::Artifact { .. } => {
                let subject = name(leaf).and_then(|name| artifacts.get(name)).map(ArtifactLeafSubject);
                evaluate_leaf(leaf, subject.as_ref().map(|subject| subject as &dyn flotilla_resources::LeafSubject), row.freshness_demand)?
            }
        };
        if evaluation.result == ThreeValue::True {
            matched = Some(LeafFire {
                subscription_id: row.id,
                watcher_id: uuid::Uuid::nil(),
                leaf: leaf.clone(),
                value: evaluation.value.expect("true leaf has a value").to_string(),
            });
            if !require_all {
                return Ok(matched);
            }
        } else if require_all {
            return Ok(None);
        }
    }
    Ok(matched)
}
