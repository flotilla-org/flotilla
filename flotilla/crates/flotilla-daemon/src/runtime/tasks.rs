//! Background task ownership, supervision, retention, and watch loops.

/// Shared by supervision and the forge-observation health classification.
pub(super) const AGGREGATOR_CONTROLLER: &str = "aggregator";

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError},
    time::Duration,
};

use chrono::Utc;
use flotilla_admission::reconcilers::standing::StandingSelection;
use flotilla_admission::reconcilers::vessel_requests::VesselRequests;
use flotilla_protocol::{provider::ProviderReadiness, EnvironmentId, LifecycleReading};
use flotilla_provisioning::engine::controller::Runner;
use flotilla_provisioning::environment_orphans::{EnvironmentOrphanSweep, Leftover, ORPHAN_GRACE};
use flotilla_resources::engine_records::{Change, Happened};
use flotilla_resources::environment_records::EnvironmentRecords;
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_resources::lifecycle_reads::RecordChange;

use super::local_host::{LocalHost, LocalHostReads};
use super::vessel_requests_controller::VesselRequestsPolicy;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_projections::aggregator_projection::AggregatorProjectionState;
use flotilla_protocol::{DaemonEvent, QueryId};
use flotilla_provisioning::checkout_runtime::sweep_host_empty_convoy_directories;

use flotilla_charter::charter_heads::Reader;
use flotilla_credentials::CredentialStore;
use flotilla_discovery::registry::command_provider_registry;
use flotilla_environment::environment::{EnvironmentBacking, EnvironmentInput, EnvironmentProvider};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    attentions::Attentions,
    crew_changes::{self, CrewChange},
    host_direct_environment_name, is_prepared_snapshot, relaunches, Artifact, CredentialGrant, CredentialSpec, FulfilmentFacts,
    FulfilmentKind, Host, HostStatusPatch, ModelProbeState, Project, ReadWatchEvent, Repository, Resource, ResourceError, RetryBackoff,
    WorkflowTemplate, LOCAL_RETRY_BACKOFF, LOCAL_RETRY_LIMIT, PLACEMENT_SNAPSHOT_KIND,
};
use flotilla_store::kind_ports::KindKeyed;
use flotilla_store::load_metrics::{attributed, caller, inherit};
use flotilla_vcs::vcs::REMOTE_CHECKOUT_ARCHIVE_SWEEP_TIMEOUT;
use futures::stream::{BoxStream, SelectAll};
use futures::FutureExt;
use futures::StreamExt;
use tokio::{
    sync::{broadcast, oneshot, watch, Mutex, Notify},
    task::JoinHandle,
};
use tracing::{debug, error, info, warn, Instrument};

use super::capability_images::{CapabilityImages, ImageFetches};
use super::device_probes::DeviceProbes;
use super::discovery::{observe_fulfilment_facts, BagEnvVars, FulfilmentProbeContext, FulfilmentReads, ProbeListings, Probed};
use super::docker::{DockerControllerRuntime, SweptProvider};
use super::environments::{look_at_environments, sample_vessel_resources, Looked};
use super::health::{apply_host_heartbeat_with_credentials, DaemonHealthIdentity, HostObservations, RuntimeHealth};
use super::left_unseen::UnseenVessels;
use flotilla_provisioning::stored::launch_facts::EnvironmentLaunchFacts;
use flotilla_resources::{
    lifecycle_reads::{record_codes, RecordSet},
    unreadable::refused_by,
};
use flotilla_schema::Kind;

use super::seed::own_unreadable;
use super::ssh_hosts::SshHosts;
use super::state::ControllerRuntimeState;
use super::StartupRestoration;
use crate::{
    artifact::ArtifactService,
    blobs::TieredBlobStore,
    resource_manifest::{materialize_bound_manifest_root, ResourceManifestReconciler},
    sleep_inhibitor,
    supervisor::{supervise, ControllerSupervision},
};

/// How often the branches this host's charters and manifests are read from are fetched: the
/// provider edge their reconciliation wakes on, since a remote tells nothing.
pub(super) const CHARTER_HEAD_POLL: Duration = Duration::from_secs(5);

/// Watches the followed local charter directories.
pub(super) fn spawn_charter_directory_watch_task(daemon: &InProcessDaemon) -> JoinHandle<()> {
    let heads = Arc::clone(daemon.charter_heads());
    tokio::spawn(async move {
        heads
            .watch_local(|head, error| warn!(%head, %error, "a charter source cannot be watched; its changes are not seen until it can"))
            .await;
    })
}

/// Fetches the followed charter branches every [`CHARTER_HEAD_POLL`].
pub(super) fn spawn_charter_head_observer_task(daemon: Arc<InProcessDaemon>) -> JoinHandle<()> {
    spawn_periodic_task("charter heads", CHARTER_HEAD_POLL, PeriodicTaskStart::AfterInterval, move || {
        let daemon = Arc::clone(&daemon);
        async move { daemon.observe_charter_heads().await }
    })
}

/// Reconciles bound project charters, their image layers and cache retention at the start, then
/// whenever a charter source's head moves, a Project's spec changes or a Repository changes. Its
/// watches end only with their store; ones it cannot make stop it, with the reason.
pub(super) fn spawn_charter_reconciliation_task(daemon: Arc<InProcessDaemon>, namespace: String) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("charter manifests"), async move {
        let mut moves = daemon.charter_heads().moves(Reader::Projects);
        let reads = daemon.resource_reads();
        let watches = async {
            let projects = reads.listed::<flotilla_resources::Project>().watch(&namespace).await?;
            let repositories = reads.keyed::<flotilla_resources::Repository>().changes().await?;
            Ok::<_, ResourceError>((projects, repositories))
        };
        let (mut projects, mut repositories) = match watches.await {
            Ok(watches) => watches,
            Err(error) => {
                error!(%error, "charter reconciliation could not watch its inputs; bound charters are not reconciled until the daemon restarts");
                return;
            }
        };
        // The hash of each Project's spec as last seen: its status is the pass's own write.
        let mut specs = BTreeMap::<String, u64>::new();
        daemon.project_homes_seen(&namespace).await;
        loop {
            if let Err(error) = daemon.reconcile_bound_project_charters().instrument(tracing::info_span!("charter manifests")).await {
                warn!(%error, "bound project charter reconciliation failed");
            }
            loop {
                tokio::select! {
                    // A home answers that may hold other than its projects' git last said (#5633).
                    () = daemon.standing_roles_due() => daemon.send_standing_roles_due().await,
                    () = moves.next() => {
                        moves.gathered().await;
                        break;
                    }
                    event = projects.next() => match event {
                        Some(Ok(event)) => {
                            daemon.project_home_seen(&namespace, project_name(&event)).await;
                            if project_spec_changed(&mut specs, &event) {
                                break;
                            }
                        }
                        // Which specs changed is not known: reconcile, and take each as new when next seen.
                        Some(Err(ResourceError::WatchExpired { .. })) => {
                            specs.clear();
                            daemon.project_homes_seen(&namespace).await;
                            break;
                        }
                        // The watch reads the change again at the store's next commit.
                        Some(Err(error)) => warn!(%error, "the project watch could not read a change"),
                        None => return,
                    },
                    event = repositories.next() => match event {
                        Some(()) => break,
                        None => return,
                    },
                }
            }
        }
    }))
}

fn project_name(event: &ReadWatchEvent<flotilla_resources::Project>) -> &str {
    match event {
        ReadWatchEvent::Added(read) | ReadWatchEvent::Modified(read) => &read.object.metadata.name,
        ReadWatchEvent::Deleted { tombstone, .. } => &tombstone.name,
    }
}

/// Whether `event` changed a Project's spec from the one last seen in `specs`, recording its hash.
fn project_spec_changed(specs: &mut BTreeMap<String, u64>, event: &ReadWatchEvent<flotilla_resources::Project>) -> bool {
    match event {
        ReadWatchEvent::Added(read) | ReadWatchEvent::Modified(read) => {
            let mut spec = DefaultHasher::new();
            serde_json::to_string(&read.object.spec).unwrap_or_default().hash(&mut spec);
            let spec = spec.finish();
            specs.insert(read.object.metadata.name.clone(), spec) != Some(spec)
        }
        ReadWatchEvent::Deleted { tombstone, .. } => {
            specs.remove(&tombstone.name);
            true
        }
    }
}

pub(super) const STANDING_CONDITION_TYPE: &str = "Controller/standing_convoys";

pub(crate) fn manifest_reconciler_enabled(declared_root: &str, local_root: &str) -> bool {
    declared_root == local_root
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
pub(super) struct CheckoutArchiveRoot {
    pub(super) env_ref: String,
    pub(super) path: PathBuf,
}

pub(super) struct CheckoutArchiveSweep {
    pub(super) daemon: Arc<InProcessDaemon>,
    pub(super) catalog_path: PathBuf,
    pub(super) roots: Vec<CheckoutArchiveRoot>,
    pub(super) retention_days: u64,
}

pub(super) async fn load_checkout_archive_roots(path: &Path) -> Result<BTreeSet<CheckoutArchiveRoot>, String> {
    match tokio::fs::read(path).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| format!("decode {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

/// How long an unreferenced blob stands before it is collected.
pub(super) const BLOB_GRACE: Duration = Duration::from_secs(24 * 60 * 60);
/// The wait before retrying a failed collection.
const GC_RETRY: RetryBackoff = RetryBackoff { initial: Duration::from_secs(60), maximum: Duration::from_secs(60 * 60) };
/// Consecutive failed collections retried at [`GC_RETRY`]; past it, the next change or expiry
/// retries.
pub(super) const GC_RETRY_LIMIT: u32 = 10;
/// The host condition artifact retention reports while its failures are past [`GC_RETRY_LIMIT`].
pub(super) const RETENTION_CONDITION_TYPE: &str = "Artifact/Retention";

/// Artifact retention's consecutive failures. Each is retried at [`GC_RETRY`] up to
/// [`GC_RETRY_LIMIT`]; the first past it is warned once with its reason and reported in the host's
/// health, which holds it until a pass succeeds.
pub(super) struct RetentionFailures {
    count: u32,
    health: RuntimeHealth,
}

impl RetentionFailures {
    pub(super) fn new(health: RuntimeHealth) -> Self {
        Self { count: 0, health }
    }

    /// A pass succeeded: the count and any reported failure clear.
    pub(super) fn succeeded(&mut self) {
        if self.count > GC_RETRY_LIMIT {
            self.health.report_retention(None);
        }
        self.count = 0;
    }

    /// A pass failed with `error`: the wait before it is retried, or `None` past the limit, when
    /// `then` says what happens instead.
    pub(super) fn failed(&mut self, error: &str, then: &str) -> Option<Duration> {
        self.count = self.count.saturating_add(1);
        if self.count <= GC_RETRY_LIMIT {
            warn!(%error, failures = self.count, "artifact retention failed; retrying");
            return Some(GC_RETRY.delay(self.count));
        }
        if self.count == GC_RETRY_LIMIT + 1 {
            warn!(%error, failures = self.count, "artifact retention keeps failing; {then}");
            self.health.report_retention(Some(format!("artifact retention failed {} times in a row; {then}: {error}", self.count)));
        } else {
            debug!(%error, failures = self.count, "artifact retention failed again");
        }
        None
    }
}

/// Artifact retention: reaps this home's expired artifacts and collects the blobs no artifact
/// references any more ([`Retention`]). A convoy's retirement reaps none of its artifacts: they go
/// at their own expiry or by an explicit delete. It lists the artifacts once, then acts at each
/// change to one and when the next artifact expires or a blob's grace passes: nothing is listed
/// again and no timer runs. A failure retries at a backoff a finite number of times; past it, a
/// failing pass waits for the next change or expiry, and a failing listing stops retention until
/// the daemon restarts.
pub(super) async fn run_artifact_gc(
    surface: ResourceReads,
    namespace: String,
    blobs: Arc<TieredBlobStore>,
    grace: Duration,
    health: RuntimeHealth,
) {
    let mut failures = RetentionFailures::new(health);
    loop {
        let stopped = retain(&surface, &namespace, &blobs, grace, &mut failures).await;
        match failures.failed(&format!("{stopped}; reading the artifacts again"), "it stops until the daemon restarts") {
            Some(wait) => tokio::time::sleep(wait).await,
            None => return,
        }
    }
}

/// Retention over one listing and the changes after it, until the artifact watch ends: why it
/// stopped.
async fn retain(
    surface: &ResourceReads,
    namespace: &str,
    blobs: &Arc<TieredBlobStore>,
    grace: Duration,
    failures: &mut RetentionFailures,
) -> String {
    let mut unwritten = blobs.follow_unwritten();
    // Watched before the listing, so no change between the two is missed.
    let artifacts = surface.listed::<Artifact>();
    let mut changes = match artifacts.watch(namespace).await {
        Ok(changes) => changes.ready_chunks(64),
        Err(error) => return format!("watch artifacts: {error}"),
    };
    let service = ArtifactService { artifacts: &*artifacts, blobs: blobs.as_ref(), namespace };
    let mut retention = match service.retention(grace).await {
        Ok(retention) => retention,
        Err(error) => return format!("list artifacts: {error}"),
    };
    // This home's artifacts to delete: the expired ones, and those whose delete failed.
    let mut due: BTreeSet<String> = BTreeSet::new();
    // One look at the stores at the start collects what no artifact referenced then: among it, the
    // body of a put whose artifact never landed before a restart. Later, a blob whose last
    // reference goes, or whose artifact's write failed.
    let mut leftovers = Some(tokio::time::Instant::now());
    loop {
        let now = flotilla_resources::clock::now();
        due.extend(retention.expired(now));
        let mut failed = service.delete(&mut retention, due.iter().cloned()).await.err();
        if failed.is_none() {
            due.clear();
        }
        // The blob of an artifact that does not read (#5339) is still referenced, by a digest not
        // known: none is collected while there is one.
        if failed.is_none() {
            failed = service.every_reference_read().await.err();
        }
        let collectable = if failed.is_none() { retention.collectable(now) } else { Vec::new() };
        for digest in collectable {
            match blobs.collect(&digest, grace).await {
                Ok(None) => retention.collected(&digest),
                Ok(Some(left)) => retention.defer(&digest, now + chrono::Duration::from_std(left).unwrap_or(chrono::Duration::MAX)),
                Err(error) => drop(failed.get_or_insert(error)),
            }
        }
        if failed.is_none() && leftovers.is_some_and(|at| at <= tokio::time::Instant::now()) {
            match blobs.gc_unreferenced(&retention.referenced(), grace).await {
                Ok(left) => leftovers = left.map(|left| tokio::time::Instant::now() + left),
                Err(error) => drop(failed.get_or_insert(error)),
            }
        }
        let wake =
            |at: chrono::DateTime<Utc>| tokio::time::Instant::now() + (at - flotilla_resources::clock::now()).to_std().unwrap_or_default();
        // A failure waits for its retry, not for what is already due; past its retries, for the
        // next change, or the next expiry or grace still ahead.
        let deadline = match failed {
            None => {
                failures.succeeded();
                retention.next_deadline().map(wake).into_iter().chain(leftovers).min()
            }
            Some(error) => match failures.failed(&error, "the next change or expiry retries it") {
                Some(wait) => Some(tokio::time::Instant::now() + wait),
                None => {
                    let ahead = leftovers.filter(|at| *at > tokio::time::Instant::now());
                    retention.next_deadline_after(flotilla_resources::clock::now()).map(wake).into_iter().chain(ahead).min()
                }
            },
        };
        tokio::select! {
            batch = changes.next() => {
                let Some(events) = batch else { return "the artifact watch ended".into() };
                let now = flotilla_resources::clock::now();
                let mut missed = false;
                for event in events {
                    match event {
                        Ok(event) => retention.apply(event, now),
                        // The log no longer reaches back to the watch: which artifacts changed is not
                        // known, so they are read again, and the stores are looked at again for the
                        // blobs whose last reference went unseen.
                        Err(ResourceError::WatchExpired { .. }) => missed = true,
                        Err(error) => return format!("artifact watch: {error}"),
                    }
                }
                if missed {
                    retention = match service.retention(grace).await {
                        Ok(retention) => retention,
                        Err(error) => return format!("list artifacts: {error}"),
                    };
                    leftovers = Some(tokio::time::Instant::now());
                }
            }
            digest = unwritten.recv() => match digest {
                Ok(digest) => retention.unwritten(&digest, flotilla_resources::clock::now()),
                // Fell behind: the stores are looked at again.
                Err(broadcast::error::RecvError::Lagged(_)) => leftovers = Some(tokio::time::Instant::now()),
                Err(broadcast::error::RecvError::Closed) => return "the blob store closed".into(),
            },
            () = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
}

/// Every hour: empty convoy directories, checkout work saved as refs in this host's clones past its
/// retention, and (shim `checkout-archive-folder-sweep`, #5094) archive folders older builds wrote.
pub(super) async fn run_checkout_archive_gc(archive_sweep: CheckoutArchiveSweep) {
    let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        {
            if let Some(host) = archive_sweep.daemon.local_host_id() {
                let reads = archive_sweep.daemon.lifecycle_reads();
                let swept = match (reads.convoys(), reads.environments()) {
                    (Ok(convoys), Ok(environments)) => sweep_host_empty_convoy_directories(convoys, environments, host.as_str()).await,
                    (Err(error), _) | (_, Err(error)) => Err(error),
                };
                if let Err(error) = swept {
                    warn!(%error, "empty convoy directory sweep failed");
                }
            } else {
                debug!("empty convoy directory sweep skipped: local host identity unavailable");
            }
            // Shim `checkout-archive-folder-sweep` (#5094): the catalog of archive roots older
            // builds recorded.
            let mut roots = archive_sweep.roots.iter().cloned().collect::<BTreeSet<_>>();
            match load_checkout_archive_roots(&archive_sweep.catalog_path).await {
                Ok(recorded) => roots.extend(recorded),
                Err(error) => warn!(%error, "checkout archive sweep could not load archive roots"),
            }
            let reads = archive_sweep.daemon.lifecycle_reads();
            match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                let mut clones = reads.clones()?.every()?;
                clones.retain(|clone| reads.home().is_ok_and(|home| clone.home == home));
                Ok::<_, String>(clones)
            }))
            .await
            .map_err(|error| error.to_string())
            .and_then(|here| here)
            {
                Ok(clones) => {
                    for clone in clones {
                        // Work saved when a checkout was removed is a ref in the clone that
                        // outlived it, aged by when it was saved.
                        if let Some(environment) = archive_sweep.daemon.resolve_environment_ref(&clone.spec.env_ref) {
                            let now = std::time::SystemTime::from(flotilla_resources::clock::now());
                            let clone_path = Path::new(&clone.spec.path);
                            match flotilla_vcs::vcs::prune_abandoned_work(
                                &*environment.runner,
                                clone_path,
                                archive_sweep.retention_days,
                                now,
                            )
                            .await
                            {
                                Ok(deleted) if !deleted.is_empty() => {
                                    info!(clone = %clone.spec.path, refs = ?deleted, "saved checkout work past its retention deleted")
                                }
                                Ok(_) => {}
                                Err(error) => warn!(clone = %clone.spec.path, %error, "saved checkout work retention sweep failed"),
                            }
                        }
                        // Shim `checkout-archive-folder-sweep` (#5094): archive folders beside clones, from before work was saved
                        // as refs.
                        if let Some(parent) = Path::new(&clone.spec.path).parent() {
                            roots.insert(CheckoutArchiveRoot { env_ref: clone.spec.env_ref, path: parent.join(".flotilla-archives") });
                        }
                    }
                }
                Err(error) => warn!(%error, "checkout archive sweep could not list clones"),
            }
            let reads = archive_sweep.daemon.lifecycle_reads();
            match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.checkouts()?.here()))
                .await
                .map_err(|error| error.to_string())
                .and_then(|here| here)
            {
                Ok(checkouts) => {
                    for checkout in checkouts {
                        if let Some(parent) = checkout.spec.target_path().and_then(|path| Path::new(path).parent()) {
                            if let Some(env_ref) = checkout.spec.env_ref() {
                                roots.insert(CheckoutArchiveRoot { env_ref: env_ref.to_string(), path: parent.join(".flotilla-archives") });
                            }
                        }
                    }
                }
                Err(error) => warn!(%error, "checkout archive sweep could not list checkouts"),
            }
            for root in roots {
                if let Some(environment) = archive_sweep.daemon.resolve_environment_ref(&root.env_ref) {
                    let runner = environment.runner;
                    let result = if environment.id == *archive_sweep.daemon.local_environment_id() {
                        flotilla_vcs::vcs::prune_checkout_archives(&*runner, &root.path, archive_sweep.retention_days).await
                    } else {
                        flotilla_vcs::vcs::prune_remote_checkout_archives(
                            &*runner,
                            &root.path,
                            archive_sweep.retention_days,
                            REMOTE_CHECKOUT_ARCHIVE_SWEEP_TIMEOUT,
                        )
                        .await
                    };
                    if let Err(error) = result {
                        warn!(archive_root = %root.path.display(), env_ref = %root.env_ref, %error, "checkout archive retention sweep failed");
                    }
                }
            }
        }
    }
}

/// What this host's manifest reconciler reads: its declared source, the fleet the charter must
/// name (#4980), and the private cache an unbound root fetches into.
pub(super) struct ManifestSource {
    pub(super) manifests: flotilla_config::ResourceManifestsConfig,
    pub(super) fleet: Option<String>,
    pub(super) follow_cache: std::path::PathBuf,
}

pub(super) fn spawn_manifest_reconciler_task(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    source: ManifestSource,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    let ManifestSource { manifests, fleet, follow_cache } = source;
    tokio::spawn(async move {
        supervise_controller("manifest", supervision, runtime_health, move || {
            let daemon = Arc::clone(&daemon);
            let namespace = namespace.clone();
            let manifests = manifests.clone();
            let follow_cache = follow_cache.clone();
            let fleet = fleet.clone();
            async move {
                let roots = daemon.manifest_roots();
                materialize_bound_manifest_root(&*roots, &namespace, &manifests).await.map_err(ResourceError::other)?;
                let vcs = if manifests.binding.is_some() {
                    daemon.local_charter_vcs()
                } else {
                    daemon.local_vcs_for_checkout(&manifests.dir).await
                }
                .map_err(ResourceError::other)?;
                ResourceManifestReconciler::new(daemon.resource_reads(), roots, daemon.charter_authoring(), namespace, manifests.dir)
                    .with_declared_source(manifests.source, manifests.reconciler_root)
                    .with_binding(manifests.binding)
                    .with_vcs(vcs)
                    .with_follow_cache(follow_cache)
                    .with_fleet(fleet)
                    .with_people(Arc::clone(daemon.fleet_people()))
                    .with_heads(Arc::clone(daemon.charter_heads()))
                    .with_project_operations(daemon)
                    .run()
                    .await
            }
        })
        .await;
    })
}

pub(super) async fn supervise_controller<F, Fut>(
    name: &'static str,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
    mut make_run: F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), ResourceError>>,
{
    loop {
        let result = supervise(name, supervision.clone(), || {
            // Its engine reads count for it, unless it names a caller of its own.
            let run = attributed(caller(name), make_run());
            let health = runtime_health.clone();
            // Use the supervisor's same healthy duration for alarm recovery.
            // A run failing before this window leaves the exhaustion alarm set.
            let healthy_after = supervision.success_reset_after;
            async move {
                tokio::pin!(run);
                tokio::select! {
                    result = &mut run => result,
                    () = tokio::time::sleep(healthy_after) => {
                        health.failures.lock().expect("runtime health lock poisoned").remove(&format!("Controller/{name}"));
                        run.await
                    }
                }
            }
        })
        .await;
        match result {
            Ok(()) => {
                runtime_health.failures.lock().expect("runtime health lock poisoned").remove(&format!("Controller/{name}"));
                return;
            }
            Err(exhausted) => {
                runtime_health.report_restart_budget_exhausted(exhausted);
                tokio::time::sleep(supervision.recovery_backoff).await;
            }
        }
    }
}

/// A controller supervised under `name`, which keeps its own supervision and health.
pub(super) fn spawn_named_controller<F, Fut>(
    name: &'static str,
    namespace: String,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
    mut make_run: F,
) -> JoinHandle<()>
where
    F: FnMut(String) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ResourceError>> + Send + 'static,
{
    tokio::spawn(async move {
        supervise_controller(name, supervision, runtime_health, move || make_run(namespace.clone())).await;
    })
}

pub(super) fn spawn_vessel_requests(
    requests: VesselRequests,
    reads: Arc<dyn LifecycleReads>,
    clock: Arc<dyn flotilla_resources::Clock>,
    service: Arc<flotilla_engine_store::stream::Service>,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
    hosts: Arc<SshHosts>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        // The requester and the Vessel reconciler need distinct health keys, while both remain tied to the resource they manage.
        supervise_controller("vessels", supervision, runtime_health, move || {
            let wakes = hosts.changes();
            let (requests, reads, clock, service) = (requests.clone(), Arc::clone(&reads), Arc::clone(&clock), Arc::clone(&service));
            attributed(caller("VesselRequests"), async move {
                let policy = VesselRequestsPolicy::new(requests, reads).map_err(ResourceError::other)?;
                let code =
                    <flotilla_state_machines::Resource<flotilla_state_machines::machines::convoy::Convoy> as flotilla_schema::Kind>::CODE;
                let runner = Runner::start(code, policy.home().to_owned(), policy.followed(), clock, service)
                    .map_err(|error| ResourceError::other(error.to_string()))?;
                runner.run(policy, wakes).await.map_err(|error| ResourceError::other(error.to_string()))
            })
        })
        .await;
    })
}

pub(super) fn spawn_sleep_inhibitor_task(
    surface: ResourceReads,
    lifecycles: Arc<dyn LifecycleReads>,
    namespace: String,
    host_id: String,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        supervise_controller("sleep_inhibitor", supervision, runtime_health, move || {
            let reads = sleep_inhibitor::SleepInhibitorReads {
                lifecycles: Arc::clone(&lifecycles),
                hosts: surface.keyed(),
                namespace: namespace.clone(),
            };
            let host_id = host_id.clone();
            async move { sleep_inhibitor::run(reads, host_id).await }
        })
        .await;
    })
}

/// Makes a fulfilment probe's `pass` now, after each of `changes` until they end, again on
/// [`LOCAL_RETRY_BACKOFF`] while one leaves something unsettled, and once what one saw of the host
/// stands no longer.
pub(super) async fn probe_on_changes<Pass: Future<Output = Probed>>(
    name: &'static str,
    mut changes: BoxStream<'static, ()>,
    mut pass: impl FnMut() -> Pass,
) {
    let mut failures = 0;
    loop {
        let Probed { unsettled, stands_until } = pass().instrument(tracing::info_span!("periodic", task = name)).await;
        let wait = if unsettled {
            failures += 1;
            Some(LOCAL_RETRY_BACKOFF.delay(failures))
        } else {
            failures = 0;
            stands_until.map(|until| until.signed_duration_since(flotilla_resources::clock::now()).to_std().unwrap_or_default())
        };
        tokio::select! {
            change = changes.next() => {
                if change.is_none() {
                    return;
                }
                failures = 0;
            }
            () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
        }
    }
}

/// One item for each batch of changes to the records every fulfilment probe reads: the kinds, and
/// which Hosts there are. A Host's own beats are none.
pub(super) async fn probed_records(daemon: &InProcessDaemon, namespace: &str) -> SelectAll<BoxStream<'static, ()>> {
    let reads = daemon.resource_reads();
    let mut changes = SelectAll::new();
    match reads.listed::<FulfilmentKind>().record_changes(namespace).await {
        Ok(kinds) => changes.push(probed_kinds(kinds, reads.keyed(), namespace.to_owned())),
        Err(error) => error!(%error, "watch fulfilment kinds failed; a changed one is probed late until the daemon restarts"),
    }
    match reads.listed::<Host>().record_changes(namespace).await {
        Ok(hosts) => {
            let come_or_gone = hosts.filter(|change| {
                let beat = matches!(change, Ok(change) if matches!(change.what, Happened::Changed | Happened::Joined));
                std::future::ready(!beat)
            });
            changes.push(come_or_gone.map(drop).boxed());
        }
        Err(error) => error!(%error, "watch hosts failed; a new one's kinds are probed late until the daemon restarts"),
    }
    changes
}

/// One item for each of `changes` to a kind a probe reads. The placement snapshot admission writes
/// for each convoy is none.
fn probed_kinds(
    changes: BoxStream<'static, Result<Change, ResourceError>>,
    kinds: Arc<dyn KindKeyed<FulfilmentKind>>,
    namespace: String,
) -> BoxStream<'static, ()> {
    // The snapshots seen written: a removed one is no longer there to be told by its labels.
    let snapshots = BTreeSet::<(String, String)>::new();
    futures::stream::unfold((changes, snapshots), move |(mut changes, mut snapshots)| {
        let (kinds, namespace) = (Arc::clone(&kinds), namespace.clone());
        async move {
            // An error says some were missed.
            while let Ok(change) = changes.next().await? {
                let key = (change.name, change.home);
                match change.what {
                    // Only the paths it is shown with.
                    Happened::Joined => continue,
                    Happened::Created => {
                        let written = kinds.get_read(&namespace, &key.0).await;
                        if written.is_ok_and(|kind| is_prepared_snapshot(&kind.object.metadata.labels, PLACEMENT_SNAPSHOT_KIND)) {
                            snapshots.insert(key);
                            continue;
                        }
                    }
                    Happened::Deleted if snapshots.remove(&key) => continue,
                    Happened::Changed | Happened::Deleted => {}
                }
                break;
            }
            Some(((), (changes, snapshots)))
        }
    })
    .boxed()
}

/// One item each time what an environment provider of this host declares may have changed, or the
/// host's providers, pools or tools have.
fn declarations(host: LocalHostReads) -> BoxStream<'static, ()> {
    let of = |host: &LocalHost| -> SelectAll<_> {
        host.registry.environment_providers.iter().filter_map(|(_, provider)| provider.declarations()).collect()
    };
    let declared = of(&host.borrow());
    futures::stream::unfold((host, declared), move |(mut host, mut declared)| async move {
        tokio::select! {
            changed = host.changed() => {
                changed.ok()?;
                declared = of(&host.borrow_and_update());
            }
            Some(()) = declared.next() => {}
        }
        Some(((), (host, declared)))
    })
    .boxed()
}

/// Probe local fulfilment facts. Changed facts are published at once; a probe
/// that only refreshes `observed_at` is kept in `observations` and writes nothing.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_local_fulfilment_probe_task(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    host: LocalHostReads,
    credentials: Option<Arc<CredentialStore>>,
    scratch: PathBuf,
    observations: HostObservations,
) -> JoinHandle<()> {
    const NAME: &str = "local fulfilment probe";
    tokio::spawn(attributed(caller(NAME), async move {
        let probe = LocalFulfilmentProbe::new(daemon, namespace, host, credentials, scratch, observations);
        let changes = probe.changes().await;
        probe_on_changes(NAME, changes, || probe.tick()).await;
    }))
}

/// One local fulfilment probe, and what its ticks keep between them.
pub(super) struct LocalFulfilmentProbe {
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    host: LocalHostReads,
    credentials: Option<Arc<CredentialStore>>,
    /// Kept with the fetches and the looks at devices under way.
    capability_images: OnceLock<CapabilityImages>,
    scratch: PathBuf,
    observations: HostObservations,
    local_observation: StdMutex<super::discovery::LocalObservation>,
    listings: Mutex<ProbeListings>,
    /// Why what earlier runs' detections left was not cleared, as last logged.
    uncleared: StdMutex<Option<String>>,
    /// Told as an image's fetch or a look at a device ends, and as a silent image store answers.
    ended: Arc<Notify>,
}

impl LocalFulfilmentProbe {
    pub(super) fn new(
        daemon: Arc<InProcessDaemon>,
        namespace: String,
        host: LocalHostReads,
        credentials: Option<Arc<CredentialStore>>,
        scratch: PathBuf,
        observations: HostObservations,
    ) -> Self {
        let ended = Arc::<Notify>::default();
        Self {
            daemon,
            namespace,
            host,
            credentials,
            capability_images: OnceLock::new(),
            scratch,
            observations,
            local_observation: StdMutex::default(),
            listings: Mutex::new(ProbeListings::waking(Arc::clone(&ended))),
            uncleared: StdMutex::default(),
            ended,
        }
    }

    /// Each change someone tells of to what a pass reads.
    async fn changes(&self) -> BoxStream<'static, ()> {
        let mut changes = probed_records(&self.daemon, &self.namespace).await;
        changes.push(declarations(self.host.clone()));
        changes.push(
            futures::stream::unfold(Arc::clone(&self.ended), |ended| async move {
                ended.notified().await;
                Some(((), ended))
            })
            .boxed(),
        );
        // An image a kind's capabilities are looked for in is built or gives up.
        match self.daemon.lifecycle_reads().image_builds() {
            Ok(builds) => changes.push(told(builds.changes(), |_| true)),
            Err(error) => error!(%error, "watch image builds failed; the fulfilment probe finds a built image late"),
        }
        changes.boxed()
    }

    /// Has each provider take its detections as this host's and clear those of earlier runs. One
    /// that cannot yet is asked again on the next pass; `false` says there is one.
    async fn clear_earlier_runs(&self, host: &LocalHost) -> bool {
        let mut failures = Vec::new();
        for (_, provider) in host.registry.environment_providers.iter() {
            let Some(detection) = provider.detection() else { continue };
            let cleared = tokio::time::timeout(Duration::from_secs(15), detection.clear_earlier_runs(&host.profile.host_id)).await;
            if let Err(error) = cleared.unwrap_or_else(|_| Err("timed out".into())) {
                failures.push(format!("{}: {error}", provider.kind().implementation));
            }
        }
        let failure = Some(failures.join("; ")).filter(|failure| !failure.is_empty());
        let mut last = self.uncleared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(error) = failure.as_ref().filter(|_| *last != failure) {
            warn!(%error, "failed to clear what an earlier run's detections left; will retry");
        }
        *last = failure;
        last.is_none()
    }

    pub(super) async fn tick(&self) -> Probed {
        let Self {
            daemon, namespace, host, credentials, capability_images, scratch, observations, local_observation, listings, ended, ..
        } = self;
        let host = Arc::clone(&host.borrow());
        // Before the first detection, which must carry this host's name.
        let mut answered = self.clear_earlier_runs(&host).await;
        let (profile, providers) = (&host.profile, &host.registry);
        let capability_images = capability_images.get_or_init(|| CapabilityImages {
            daemon: Arc::clone(daemon),
            namespace: namespace.clone(),
            images: OnceLock::new(),
            probes: DeviceProbes::new(Arc::clone(ended)),
            credentials: credentials.clone(),
        });
        if let Some(images) = &host.images {
            capability_images.images.get_or_init(|| ImageFetches::new(Arc::clone(&images.cache), Arc::clone(ended)));
        }
        let advertisements = super::discovery::observe_provider_advertisements(providers).await;
        answered &= !advertisements.iter().any(|provider| matches!(provider.readiness, ProviderReadiness::Unknown { .. }));
        observations.record_provider_advertisements(advertisements).await;
        // Image probes run with the scratch directory as their working directory.
        if let Err(error) = tokio::fs::create_dir_all(scratch).await {
            warn!(%error, scratch = %scratch.display(), "cannot create the fulfilment probe directory");
        }
        let discovery = daemon.discovery_runtime();
        let hosts = daemon.resource_reads().keyed::<Host>();
        // Probe ages come from this process's latest observation: the store keeps no
        // observation time, so a fact this process has not observed is probed afresh.
        let published = observations.fulfilment_facts().await;
        let previous_published = published.is_some();
        let previous = published.unwrap_or_default();
        let mut model_probes = ModelProbeState::default();
        let harnesses = discovery.factories.harnesses(discovery.env.as_ref());
        let observation = match local_observation.lock().unwrap_or_else(PoisonError::into_inner).current(discovery) {
            Ok(observation) => observation,
            Err(error) => {
                warn!(%error, "local host is not ready for fulfilment probes");
                return Probed { unsettled: true, stands_until: None };
            }
        };
        let listings = &mut *listings.lock().await;
        match observe_fulfilment_facts(
            &FulfilmentReads::of(&daemon.resource_reads()),
            namespace,
            &profile.host_id,
            &profile.available_pools,
            &previous,
            FulfilmentProbeContext {
                providers,
                images: host.images.as_ref().map(|images| &images.cache),
                capability_images: Some(capability_images),
                runner: discovery.runner.as_ref(),
                env: discovery.env.as_ref(),
                scratch,
                observation: &observation,
                harnesses: &harnesses,
                pinned_harnesses: &Default::default(),
                capabilities: &discovery.capabilities,
                listings,
            },
            &mut model_probes,
        )
        .await
        {
            Ok(facts) => {
                // Facts this process published, observed again, write nothing; model probes are
                // not kept. Remember facts only once the store holds them, so a failed publish of
                // changed facts is retried.
                let published = if previous_published && FulfilmentFacts::same_observations(&facts, &previous) {
                    true
                } else {
                    match flotilla_store::observe_status(
                        &*hosts,
                        namespace,
                        &profile.host_id,
                        &HostStatusPatch::FulfilmentFacts { facts: facts.clone(), model_probes },
                    )
                    .await
                    {
                        Ok(()) => true,
                        Err(error) if own_unreadable(daemon.lifecycle_reads().as_ref(), &error.to_string()) => {
                            debug!(%error, "this host's record does not read; its fulfilment facts are not published");
                            false
                        }
                        Err(error) => {
                            warn!(%error, "failed to publish observed fulfilment facts");
                            answered = false;
                            false
                        }
                    }
                };
                if published {
                    observations.record_fulfilment_facts(facts).await;
                }
            }
            Err(error) => warn!(%error, "failed to observe local fulfilment facts"),
        }
        // A provider's readiness is asked of the same engine.
        if let Some(images) = host.images.as_ref().filter(|_| !answered) {
            listings.wake_when_answered(&images.cache);
        }
        let mut probed = listings.probed.clone();
        probed.unsettled |= !answered;
        probed
    }
}

pub(super) fn spawn_ssh_fulfilment_probe_task(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    environment: Arc<flotilla_core::in_process::SshEnvironment>,
    hosts: Arc<SshHosts>,
) -> JoinHandle<()> {
    // Compose the remote detection endpoint once, then retain that exact
    // provider instance across observation passes.
    let providers = Arc::new(OnceLock::new());
    let listings = Arc::new(Mutex::new(ProbeListings::default()));
    const NAME: &str = "ssh fulfilment probe";
    const UNANSWERED: Probed = Probed { unsettled: true, stands_until: None };
    let changes = {
        let (daemon, namespace, hosts) = (Arc::clone(&daemon), namespace.clone(), Arc::clone(&hosts));
        async move {
            let mut changes = probed_records(&daemon, &namespace).await;
            changes.push(hosts.changes());
            changes.boxed()
        }
    };
    let pass = move || {
        let daemon = Arc::clone(&daemon);
        let namespace = namespace.clone();
        let ssh = environment.registered().and_then(|id| hosts.get(id.as_str()));
        let providers = Arc::clone(&providers);
        let listings = Arc::clone(&listings);
        async move {
            // Its heartbeat takes it up once it answers.
            let Some(ssh) = ssh else { return Probed::default() };
            let providers = providers.get_or_init(|| command_provider_registry(&[EnvironmentInput::HostDirect], Arc::clone(&ssh.runner)));
            let hosts = daemon.resource_reads().keyed::<Host>();
            // As for the local host, probe ages come from this process's latest observation.
            let previous = ssh.fulfilment_facts.read().await.clone();
            let mut model_probes = ModelProbeState::default();
            let scratch = match ssh.runner.writable_config_base(None, Path::new("/tmp")).await {
                Ok(base) => base.join("probe-cwd"),
                Err(error) => {
                    warn!(%error, "cannot select SSH probe directory");
                    return UNANSWERED;
                }
            };
            if let Err(error) = ssh
                .runner
                .run("mkdir", &["-p", &scratch.to_string_lossy()], Path::new("/"), &flotilla_provider_runtime::ChannelLabel::Default)
                .await
            {
                warn!(%error, scratch = %scratch.display(), "cannot create the SSH fulfilment probe directory");
            }
            let harnesses = daemon.discovery_runtime().factories.harnesses(&BagEnvVars(&ssh.env_bag));
            // #4093: the host's crews run the pinned harness delivered to them, so its
            // facts report the pin, whatever the host has installed.
            let pinned_harnesses = flotilla_resources::stdlib::stdlib_harness_pins();
            let observation = match ssh.preparer(Vec::new()).observation() {
                Ok(observation) => observation,
                Err(error) => {
                    let error = error.for_environment(ssh.environment_id.as_str());
                    warn!(%error, "SSH host cannot be probed");
                    return UNANSWERED;
                }
            };
            let listings = &mut *listings.lock().await;
            let mut published = true;
            match observe_fulfilment_facts(
                &FulfilmentReads::of(&daemon.resource_reads()),
                &namespace,
                &ssh.provisioning.host_id,
                &ssh.provisioning.available_pools,
                &previous,
                FulfilmentProbeContext {
                    providers,
                    // An SSH host's probes run only host-direct kinds, which name no image.
                    images: None,
                    capability_images: None,
                    runner: ssh.runner.as_ref(),
                    env: &BagEnvVars(&ssh.env_bag),
                    scratch: &scratch,
                    observation: &observation,
                    harnesses: &harnesses,
                    pinned_harnesses,
                    capabilities: &daemon.discovery_runtime().capabilities,
                    listings,
                },
                &mut model_probes,
            )
            .await
            {
                Ok(facts) => {
                    // As for the local host: facts published before write nothing, and facts are
                    // remembered only once the store holds them.
                    published = if !previous.is_empty() && FulfilmentFacts::same_observations(&facts, &previous) {
                        true
                    } else {
                        match flotilla_store::observe_status(
                            &*hosts,
                            &namespace,
                            &ssh.provisioning.host_id,
                            &HostStatusPatch::FulfilmentFacts { facts: facts.clone(), model_probes },
                        )
                        .await
                        {
                            Ok(()) => true,
                            Err(error) => {
                                warn!(host = %ssh.provisioning.host_id, %error, "failed to publish observed SSH fulfilment facts");
                                false
                            }
                        }
                    };
                    if published {
                        *ssh.fulfilment_facts.write().await = facts;
                    }
                }
                Err(error) => warn!(host = %ssh.provisioning.host_id, %error, "failed to observe SSH fulfilment facts"),
            }
            let mut probed = listings.probed.clone();
            probed.unsettled |= !published;
            probed
        }
    };
    tokio::spawn(attributed(caller(NAME), async move { probe_on_changes(NAME, changes.await, pass).await }))
}

pub(super) fn spawn_heartbeat_task_with_credentials(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    host: LocalHostReads,
    credential_store: Arc<Option<Arc<CredentialStore>>>,
    health: DaemonHealthIdentity,
    runtime_health: RuntimeHealth,
    interval: Duration,
) -> JoinHandle<()> {
    // Each tick publishes, and so does a condition that must not wait for one (a remote a clone
    // could not reach), a change in what the providers advertise, and a change to the credential declarations: the held set judges
    // only the declarations the host can list, so one applied after a publish is judged at once.
    tokio::spawn(attributed(caller("host heartbeat"), async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Made before the first publish, so a declaration applied after it wakes the next. The
        // declarations' own changes: the port's ticks also follow every other definition kind's
        // writes. The watch ends only with its store.
        let mut declarations: Option<BoxStream<'static, ()>> = None;
        if credential_store.is_some() {
            match daemon.resource_reads().listed::<CredentialSpec>().record_changes(&namespace).await {
                Ok(watch) => declarations = Some(watch.map(|_| ()).boxed()),
                Err(error) => error!(%error, "credential declarations cannot be watched; held credentials are judged each heartbeat"),
            }
        }
        loop {
            let declaration = async {
                match declarations.as_mut() {
                    Some(watch) => watch.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = ticker.tick() => {}
                () = runtime_health.heartbeat_now.notified() => {}
                () = runtime_health.host_observations.advertised.notified() => {}
                event = declaration => {
                    if event.is_none() {
                        declarations = None;
                    }
                }
            }
            let host = Arc::clone(&host.borrow());
            if let Err(err) = apply_host_heartbeat_with_credentials(
                &daemon,
                &namespace,
                &host.profile,
                credential_store.as_deref(),
                &health,
                &runtime_health,
            )
            .await
            {
                if own_unreadable(daemon.lifecycle_reads().as_ref(), &err) {
                    debug!(%err, "this host's record does not read; its heartbeat is not published");
                } else {
                    warn!(%err, "failed to publish host heartbeat");
                }
            }
            runtime_health.heartbeats.send_replace(());
        }
    }))
}

#[cfg(test)]
pub(super) async fn apply_host_heartbeat(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
    profile: &super::discovery::LocalProvisioningProfile,
    health: &DaemonHealthIdentity,
) -> Result<(), String> {
    // As at startup, the profile's providers are this process's first probe of them.
    let runtime_health = RuntimeHealth::default();
    runtime_health.host_observations.record_provider_advertisements(profile.environment_providers.clone()).await;
    apply_host_heartbeat_with_credentials(daemon, namespace, profile, None, health, &runtime_health).await
}

/// Makes a `pass` now and after each of `changes`, until they end. A failed pass is retried on
/// [`LOCAL_RETRY_BACKOFF`] up to [`LOCAL_RETRY_LIMIT`] times, then waits for the next change.
pub(super) async fn pass_on_changes<T, Pass: Future<Output = Result<(), String>>>(
    what: &str,
    mut changes: impl futures::Stream<Item = T> + Unpin,
    mut pass: impl FnMut() -> Pass,
) {
    let mut failures = 0;
    loop {
        let retry = match pass().await {
            Ok(()) => {
                failures = 0;
                None
            }
            Err(error) => {
                failures += 1;
                warn!(%error, failures, "{what} failed");
                (failures <= LOCAL_RETRY_LIMIT).then(|| LOCAL_RETRY_BACKOFF.delay(failures))
            }
        };
        tokio::select! {
            change = changes.next() => {
                if change.is_none() {
                    return;
                }
            }
            () = tokio::time::sleep(retry.unwrap_or_default()), if retry.is_some() => {}
        }
    }
}

/// Makes a `pass` as [`pass_on_changes`] does after each change `follow` follows, and follows them
/// anew once they end or cannot be followed, on [`LOCAL_RETRY_BACKOFF`]: a pass then takes afresh
/// what went untold.
pub(super) async fn pass_on_followed<Changes, Follow, Pass>(what: &str, follow: impl Fn() -> Follow, pass: impl Fn() -> Pass)
where
    Changes: futures::Stream + Unpin,
    Follow: Future<Output = Result<Changes, String>>,
    Pass: Future<Output = Result<(), String>>,
{
    let mut failures = 0;
    loop {
        let begun = tokio::time::Instant::now();
        match follow().await {
            Ok(changes) => pass_on_changes(what, changes, &pass).await,
            Err(error) => {
                warn!(%error, "{what}: its changes cannot be followed");
                if let Err(error) = pass().await {
                    warn!(%error, "{what} failed");
                }
            }
        }
        // One followed for a while was refused by no one.
        failures = if begun.elapsed() > LOCAL_RETRY_BACKOFF.maximum { 1 } else { failures + 1 };
        tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(failures)).await;
    }
}

/// What `changes` name, as `name` takes it from each, and none for each gap in them.
fn named<T: Clone + Send + 'static, U: Send + 'static>(
    changes: broadcast::Receiver<T>,
    name: impl Fn(T) -> Option<U> + Send + 'static,
) -> BoxStream<'static, Option<U>> {
    futures::stream::unfold((changes, name), |(mut changes, name)| async move {
        match changes.recv().await {
            Ok(change) => Some((name(change), (changes, name))),
            Err(broadcast::error::RecvError::Lagged(_)) => Some((None, (changes, name))),
            Err(broadcast::error::RecvError::Closed) => None,
        }
    })
    .boxed()
}

/// The environments `messages` name, and none for each gap in them.
pub(super) fn environments_named(
    messages: impl IntoIterator<Item = broadcast::Receiver<EnvironmentId>>,
) -> BoxStream<'static, Option<String>> {
    futures::stream::select_all(messages.into_iter().map(|messages| named(messages, |environment| Some(environment.to_string())))).boxed()
}

/// Projects the host descriptions on each change of a Host record, or of the environments this host
/// describes itself with, as [`pass_on_changes`] does. The watch ends only with its store; one it
/// cannot make stops it, with the reason.
pub(super) fn spawn_host_description_projection_task(daemon: Arc<InProcessDaemon>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("host description projection"), async move {
        // Subscribe before listing so an update during projection cannot be lost.
        let hosts = match daemon.resource_reads().keyed::<Host>().changes().await {
            Ok(watch) => watch.map(drop),
            Err(error) => {
                error!(%error, "watch host descriptions failed; they are not projected until the daemon restarts");
                return;
            }
        };
        let environments = match daemon.lifecycle_reads().environments() {
            Ok(environments) => told(environments.changes(), |_| true),
            Err(error) => {
                error!(%error, "watch environments failed; host descriptions follow the Host records alone");
                futures::stream::empty().boxed()
            }
        };
        // Drain ready bursts together so replicated heartbeat fan-in
        // causes one projection pass per batch, not one scan per event.
        let watch = futures::stream::select(hosts, environments).ready_chunks(64);
        pass_on_changes("project host descriptions", watch, || {
            let daemon = Arc::clone(&daemon);
            async move { daemon.refresh_resource_host_summaries().await }
        })
        .await;
    }))
}

/// One item for each message of `messages` that `counts`, and for each gap in them, which may have
/// held one.
pub(super) fn told<T: Clone + Send + 'static>(
    messages: broadcast::Receiver<T>,
    counts: impl Fn(&T) -> bool + Send + 'static,
) -> BoxStream<'static, ()> {
    futures::stream::unfold((messages, counts), |(mut messages, counts)| async move {
        loop {
            match messages.recv().await {
                Ok(message) if !counts(&message) => {}
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return Some(((), (messages, counts))),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .boxed()
}

/// Whether `event` may change a row of the fleet's hosts: their convoys and sessions, as the
/// Aggregator holds them, and the hosts themselves.
fn moves_fleet_hosts(event: &DaemonEvent) -> bool {
    let query = match event {
        DaemonEvent::HostSnapshot(_) | DaemonEvent::HostRemoved { .. } => return true,
        DaemonEvent::ResultSet(set) => set.query(),
        DaemonEvent::ResultDelta(delta) => delta.query(),
        _ => return false,
    };
    matches!(query, QueryId::Convoys { scope: None } | QueryId::Independents { scope: None })
}

/// Everything the fleet's hosts are read from, as it changes. What nothing announces (the free disk,
/// a host no longer heard from) is read again with this host's own heartbeat.
async fn fleet_hosts_changes(
    daemon: &Arc<InProcessDaemon>,
    runtime_health: &RuntimeHealth,
) -> Result<BoxStream<'static, ()>, ResourceError> {
    let mut heartbeats = runtime_health.heartbeats.subscribe();
    heartbeats.mark_unchanged();
    let heartbeats = futures::stream::unfold(heartbeats, |mut heartbeats| async move {
        heartbeats.changed().await.ok()?;
        Some(((), heartbeats))
    });
    let reads = daemon.resource_reads();
    Ok(futures::stream::select_all([
        heartbeats.boxed(),
        told(DaemonHandle::subscribe(&**daemon), moves_fleet_hosts),
        reads.keyed::<Host>().changes().await?.map(drop).boxed(),
        reads.keyed::<FulfilmentKind>().changes().await?.map(drop).boxed(),
    ])
    .boxed())
}

/// Keeps the rows of [`QueryId::FleetHosts`] while a client subscribes to them, reading them after
/// each change as [`pass_on_changes`] does, and nothing while none does.
pub(super) fn spawn_fleet_hosts_task(
    daemon: Arc<InProcessDaemon>,
    state: AggregatorProjectionState,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("fleet hosts"), async move {
        let mut demand = state.subscribe_demand();
        let demanded = |demand: &std::collections::HashMap<QueryId, u64>| demand.get(&QueryId::FleetHosts).copied();
        loop {
            let Ok(Some(generation)) = demand.wait_for(|demand| demanded(demand).is_some()).await.map(|demand| demanded(&demand)) else {
                return;
            };
            // Subscribed before the first read, so a change during it is read again.
            let changes = match fleet_hosts_changes(&daemon, &runtime_health).await {
                Ok(changes) => changes.ready_chunks(64),
                Err(error) => {
                    error!(%error, "watch the fleet's hosts failed; views of them stay empty until the daemon restarts");
                    return;
                }
            };
            let passes = pass_on_changes("read the fleet's hosts", changes, || async {
                let rows = daemon.settled_fleet_hosts().await?;
                if let Some(set) = state.replace_fleet_hosts(generation, rows) {
                    daemon.event_sink().emit(DaemonEvent::ResultSet(Box::new(set)));
                }
                Ok(())
            });
            tokio::select! {
                () = passes => return,
                left = demand.wait_for(|demand| demanded(demand) != Some(generation)) => {
                    if left.is_err() {
                        return;
                    }
                }
            }
        }
    }))
}

/// Reconcile durable supervisor turns on resource changes.
/// The caller owns the returned task and must abort it when the daemon stops.
/// Readiness resolves after both watches subscribe and the startup scan completes.
#[doc(hidden)]
pub fn spawn_pending_supervisor_turn_task(daemon: Arc<InProcessDaemon>, namespace: String) -> (JoinHandle<()>, oneshot::Receiver<()>) {
    let message_path = daemon.crew_message_path();
    let reads = daemon.lifecycle_reads();
    spawn_pending_supervisor_turn_task_with_watches(daemon, namespace, async move {
        // A follow-up is a convoy note of this home's: the notes' changes, not every convoy's.
        let notes = reads.convoys().map_err(ResourceError::other)?.memory().subscribe();
        let notes = futures::stream::unfold(notes, |mut notes| async move {
            match notes.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Some(((), notes)),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
            }
        });
        let sessions = crew_changes::recorded_changes(Arc::clone(&reads))
            .filter(|change| std::future::ready(matches!(change, CrewChange::Session { .. } | CrewChange::Every)))
            .map(|_| ())
            .boxed();
        // The Message path's commits, which list no message to hear one.
        let messages = message_path.changes()?.map(|_| ());
        Ok((futures::stream::select(notes, messages).boxed(), sessions))
    })
}

pub(super) type SupervisorTurnWatches = (BoxStream<'static, ()>, BoxStream<'static, ()>);

/// Failed passes back off from one second to a minute; a pass gives up after this many failures
/// until the next change.
const SUPERVISOR_TURN_RETRY_LIMIT: u32 = 10;
const SUPERVISOR_TURN_RETRY: RetryBackoff = RetryBackoff { initial: Duration::from_secs(1), maximum: Duration::from_secs(60) };

/// The supervisor turn passes over the watches `subscribe` makes, which end only with their
/// stores; watches it cannot make stop it, with the reason.
pub(super) fn spawn_pending_supervisor_turn_task_with_watches(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    subscribe: impl Future<Output = Result<SupervisorTurnWatches, ResourceError>> + Send + 'static,
) -> (JoinHandle<()>, oneshot::Receiver<()>) {
    let (ready_tx, ready_rx) = oneshot::channel();
    let task = tokio::spawn(inherit(async move {
        let mut ready_tx = Some(ready_tx);
        let mut pass_failures = 0_u32;
        let (mut convoys, mut sessions) = match subscribe.await {
            Ok((convoys, sessions)) => (convoys.ready_chunks(64), sessions.ready_chunks(64)),
            Err(error) => {
                error!(%error, %namespace, "supervisor turn watch failed; pending supervisor turns are not reconciled until the daemon restarts");
                return;
            }
        };
        // Subscribe to both inputs before scanning to preserve updates during a pass.
        // Invariant: a no-op reconcile_pending_supervisor_turns_once must issue no
        // writes, or its own watch events would keep this loop running.
        loop {
            let mut failed = false;
            if let Err(error) = daemon.crew().reconcile_pending_supervisor_turns_once(&namespace).await {
                warn!(%error, %namespace, "failed to reconcile pending supervisor turns");
                failed = true;
            }
            pass_failures = if failed { pass_failures.saturating_add(1) } else { 0 };
            if pass_failures == SUPERVISOR_TURN_RETRY_LIMIT {
                error!(%namespace, failures = pass_failures, "pending supervisor turns failed repeatedly; waiting for the next change");
            }
            if let Some(ready_tx) = ready_tx.take() {
                let _ = ready_tx.send(());
            }
            let retry = (failed && pass_failures < SUPERVISOR_TURN_RETRY_LIMIT).then(|| SUPERVISOR_TURN_RETRY.delay(pass_failures));
            let events = tokio::select! {
                events = convoys.next() => events,
                events = sessions.next() => events,
                _ = tokio::time::sleep(retry.unwrap_or_default()), if retry.is_some() => continue,
            };
            if events.is_none() {
                return;
            }
            // A change revives a pass that gave up.
            if pass_failures >= SUPERVISOR_TURN_RETRY_LIMIT {
                pass_failures = 0;
            }
        }
    }));
    (task, ready_rx)
}

/// How a look at a vessel that failed is made again.
const VESSEL_LOOK_BACKOFF: RetryBackoff = RetryBackoff { initial: Duration::from_secs(2), maximum: Duration::from_secs(60) };

/// What tells of the environments this host's providers run: their providers, and the end of each
/// connection to a vessel's agent. Each names the environment that changed, or none where any may
/// have.
#[derive(Default)]
struct EnvironmentSignals {
    told: futures::stream::SelectAll<BoxStream<'static, Option<EnvironmentId>>>,
    providers: Vec<Arc<dyn flotilla_environment::environment::EnvironmentProvider>>,
    /// The backings whose agent's connections are followed.
    agents: std::collections::HashSet<String>,
}

impl EnvironmentSignals {
    /// Hears the providers found since the last call.
    fn hear_providers(&mut self, state: &ControllerRuntimeState) {
        for (_, provider) in state.current_local_registry().environment_providers.iter() {
            if self.providers.iter().any(|held| Arc::ptr_eq(held, provider)) {
                continue;
            }
            self.providers.push(Arc::clone(provider));
            if let Some(changes) = provider.changes() {
                self.told.push(named(changes, |environment| environment));
            }
        }
    }

    /// Hears the agents connected to since the last call.
    async fn hear_agents(&mut self, state: &ControllerRuntimeState) {
        let held = state.provisioned_environments.lock().await;
        self.agents.retain(|backing| held.contains_key(backing));
        for (backing, active) in held.iter().filter(|(backing, _)| !self.agents.contains(*backing)).collect::<Vec<_>>() {
            let Some(ended) = active.handle.agent().ended() else { continue };
            self.agents.insert(backing.clone());
            let id = active.handle.id().clone();
            let ends = futures::stream::unfold(ended, |mut ended| async move { ended.changed().await.ok().map(|()| ((), ended)) });
            self.told.push(ends.map(move |()| Some(id.clone())).boxed());
        }
    }
}

/// Keeps each environment this host's providers run as its record says: looked at at the start, as
/// its provider or the end of its agent's connection tells that it changed, and as its record says
/// something no look has acted on. Any may have changed as a provider is found. A look that failed
/// is made again on [`VESSEL_LOOK_BACKOFF`], at that environment alone.
pub(super) fn spawn_provisioned_environment_reconciliation_task(state: Arc<ControllerRuntimeState>, namespace: String) -> JoinHandle<()> {
    let mut providers = state.host_changes();
    let mut signals = EnvironmentSignals::default();
    signals.hear_providers(&state);
    tokio::spawn(attributed(caller("provisioned environments"), async move {
        let reads = state.daemon.lifecycle_reads();
        let mut records = match reads.environments() {
            Ok(environments) => environments.changes(),
            Err(error) => {
                error!(%error, "this host's environments cannot be read; none is taken up");
                return;
            }
        };
        let mut registered = state.environment_registered.subscribe();
        let look = |only: Option<EnvironmentId>| {
            let span = match &only {
                Some(environment) => tracing::info_span!("vessel_look", %environment),
                None => tracing::info_span!("periodic", task = "provisioned environments"),
            };
            let (state, namespace) = (&state, &namespace);
            async move {
                let looked = look_at_environments(state, namespace, only.as_ref()).await;
                (only, looked)
            }
            .instrument(span)
        };
        // One look at a time at everything, and at each environment.
        let mut looking = futures::stream::FuturesUnordered::new();
        let mut busy = BTreeMap::<Option<EnvironmentId>, bool>::from([(None, false)]);
        looking.push(look(None));
        // Those whose last look failed: how often in a row, and when the next is due.
        let mut failures = BTreeMap::<Option<EnvironmentId>, (u32, Option<tokio::time::Instant>)>::new();
        signals.hear_agents(&state).await;
        loop {
            let due = failures.iter().filter_map(|(key, (_, due))| Some(((*due)?, key.clone()))).min();
            let retry = async {
                let Some((due, key)) = due else { return std::future::pending().await };
                tokio::time::sleep_until(due).await;
                key
            };
            let wanted = tokio::select! {
                Some(()) = providers.next() => {
                    signals.hear_providers(&state);
                    None
                }
                Some(told) = signals.told.next() => told,
                Ok(()) = registered.changed() => {
                    signals.hear_agents(&state).await;
                    continue;
                }
                change = records.recv() => match change {
                    Ok(RecordChange::Changed { name, .. }) => match unheeded(&state, &name) {
                        // The barrier waits for a look at everything.
                        true if *state.local_backing_observed.borrow() => Some(EnvironmentId::new(name)),
                        true => None,
                        false => continue,
                    },
                    Ok(RecordChange::Rescanned) | Err(broadcast::error::RecvError::Lagged(_)) => None,
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                retried = retry => retried,
                Some((only, Looked { result, again })) = looking.next() => {
                    if only.is_none() {
                        state.daemon.finish_environment_adoption();
                    }
                    if let Err(error) = &result {
                        warn!(%error, "failed to reconcile provisioned environment registrations");
                    }
                    signals.hear_agents(&state).await;
                    let mut failed = again.into_iter().map(|name| Some(EnvironmentId::new(name))).collect::<Vec<_>>();
                    if only.is_none() && result.is_err() && (failed.is_empty() || !*state.local_backing_observed.borrow()) {
                        failed.push(None);
                    }
                    match &only {
                        Some(_) => failures.retain(|key, _| *key != only || failed.contains(key)),
                        None => failures.retain(|key, _| failed.contains(key)),
                    }
                    for key in failed {
                        let (failed, due) = failures.entry(key).or_default();
                        *failed += 1;
                        *due = Some(tokio::time::Instant::now() + VESSEL_LOOK_BACKOFF.delay(*failed));
                    }
                    if !busy.remove(&only).unwrap_or(false) {
                        continue;
                    }
                    only
                }
            };
            if let Some((_, due)) = failures.get_mut(&wanted) {
                *due = None;
            }
            match busy.get_mut(&wanted) {
                Some(asked) => *asked = true,
                None => {
                    busy.insert(wanted.clone(), false);
                    looking.push(look(wanted));
                }
            }
        }
    }))
}

/// Whether the record of environment `name`, held here, says something nothing but a look acts on:
/// that it runs, while it is not registered here, or that this host's own environment failed.
fn unheeded(state: &ControllerRuntimeState, name: &str) -> bool {
    let reads = state.daemon.lifecycle_reads();
    if !name.starts_with(&host_direct_environment_name("")) {
        let ready = reads.environments().and_then(|environments| environments.ready(name, state.daemon.decided_store().home()));
        return match ready {
            Ok(ready) => ready && state.daemon.environment_registry_for_environment(&EnvironmentId::new(name)).is_none(),
            Err(_) => !*state.local_backing_observed.borrow(),
        };
    }
    match reads.environments().and_then(|environments| environments.get(name, None)) {
        Ok(held) => held.is_some_and(|held| matches!(held.reading, LifecycleReading::Exhausted { .. })),
        Err(_) => !*state.local_backing_observed.borrow(),
    }
}

/// Samples what the vessels here use of their memory every `interval`.
pub(super) fn spawn_vessel_resource_samples(state: Arc<ControllerRuntimeState>, interval: Duration) -> JoinHandle<()> {
    spawn_periodic_task("vessel resources", interval, PeriodicTaskStart::Immediate, move || {
        let state = Arc::clone(&state);
        async move { sample_vessel_resources(&state).await }
    })
}

/// Tells a person of the vessels whose agents have not answered for a while, as each look at one
/// fails, and withdraws it as it answers again or its vessel ends.
pub(super) fn spawn_agent_link_attentions(state: Arc<ControllerRuntimeState>, namespace: String) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("vessel agent attentions"), async move {
        let reads = state.daemon.lifecycle_reads();
        let vessels = match reads.vessels() {
            Ok(vessels) => vessels.changes(),
            Err(error) => {
                error!(%error, "this host's vessels cannot be read; no one is told of one whose agent is silent");
                return;
            }
        };
        let ended = futures::stream::unfold(vessels, |mut vessels| async move {
            match vessels.recv().await {
                Ok(RecordChange::Changed { name, .. }) => Some((Some(name), vessels)),
                Ok(RecordChange::Rescanned) | Err(broadcast::error::RecvError::Lagged(_)) => Some((None, vessels)),
                Err(broadcast::error::RecvError::Closed) => None,
            }
        });
        let changed = futures::stream::unfold((), |()| async {
            state.agent_links.changed().await;
            Some(((), ()))
        });
        // An SSH host's vessel is torn down with no look that says so.
        let ended = ended.filter(|name| std::future::ready(name.as_deref().is_none_or(|name| state.agent_links.is_down(name)))).map(drop);
        pass_on_changes("vessel agent attentions", std::pin::pin!(futures::stream::select(changed, ended)), || async {
            state.agent_links.tell(state.daemon.attentions().as_ref(), reads.as_ref(), &namespace).await
        })
        .await;
    }))
}

/// Reclaims what this host's providers run for no live environment: looked for at the start and as a
/// provider is found, as an environment ends otherwise than by its release, which tears its backing
/// down, a grace after any ends, for what was made late, and as a found one's grace ends or its
/// replacement runs and its logs are saved. A failed look is tried again on [`LOCAL_RETRY_BACKOFF`].
pub(super) fn spawn_environment_orphan_sweep_task(state: Arc<ControllerRuntimeState>) -> JoinHandle<()> {
    // Called only after StartupRestoration has completed. A retry of restoration
    // creates new sweeps, so neither startup nor daemon restarts inherit grace.
    tokio::spawn(attributed(caller("environment orphan sweep"), async move {
        let reads = state.daemon.lifecycle_reads();
        let environments = match reads.environments() {
            Ok(environments) => environments,
            Err(error) => {
                error!(%error, "this host's environments cannot be read; what they leave behind is not reclaimed");
                return;
            }
        };
        let here = state.daemon.decided_store().home().to_owned();
        let mut providers = state.host_changes();
        let mut changes = environments.changes();
        let mut vessels = match reads.vessels() {
            Ok(vessels) => told(vessels.changes(), |_| true),
            Err(error) => {
                error!(%error, "this host's vessels cannot be read; what a replaced one leaves is reclaimed only after its grace");
                futures::stream::pending().boxed()
            }
        };
        // Once its checkouts are released a lost vessel is looked into, and told of where it is kept.
        let mut checkouts = match reads.checkouts() {
            Ok(checkouts) => told(checkouts.changes(), |_| true),
            Err(error) => {
                error!(%error, "this host's checkouts cannot be read; what an ended crew left is told of only after its grace");
                futures::stream::pending().boxed()
            }
        };
        let mut logs = state.session_logs.get_or_init(Arc::default).ended();
        let mut sweeps = OrphanSweeps::default();
        let (mut failures, mut late) = (0, LateLook::default());
        loop {
            sweeps.hear(&state);
            late.looked(tokio::time::Instant::now());
            let swept = sweeps.pass(&state, environments).instrument(tracing::info_span!("periodic", task = "environment orphan sweep"));
            let swept = swept.await;
            let waiting = sweeps.waiting();
            let settled = sweeps.unseen.settle(&state, waiting).await;
            failures = if swept && !settled.again { 0 } else { failures + 1 };
            if settled.freed && swept {
                continue;
            }
            let retry = (failures > 0).then(|| tokio::time::Instant::now() + LOCAL_RETRY_BACKOFF.delay(failures));
            loop {
                let due = retry.or_else(|| sweeps.due()).into_iter().chain(late.due).min();
                tokio::select! {
                    Some(()) = providers.next() => break,
                    // As one started by hand runs again.
                    Some(changed) = sweeps.told.next() => {
                        // One its provider did not list for a while waits on nothing until it is listed again.
                        let look = |changed: EnvironmentId| {
                            sweeps.waits_on(changed.as_str()) || environments.ended(changed.as_str()).unwrap_or(true)
                        };
                        if changed.is_none_or(look) {
                            break;
                        }
                    }
                    Some(()) = vessels.next() => {
                        if sweeps.freed(&state).await {
                            break;
                        }
                    }
                    Some(()) = checkouts.next() => {
                        if sweeps.freed(&state).await {
                            break;
                        }
                    }
                    Ok(()) = logs.changed() => {
                        if sweeps.freed(&state).await {
                            break;
                        }
                    }
                    change = changes.recv() => {
                        let (mut change, mut look) = (change, false);
                        // One look covers every change that is already here.
                        loop {
                            look |= match change {
                                Ok(RecordChange::Changed { home, .. }) if home != here => false,
                                Ok(RecordChange::Changed { name, .. }) => match environments.ended(&name) {
                                    Ok(false) => sweeps.waits_on(&name),
                                    ended => {
                                        late.ended(tokio::time::Instant::now());
                                        ended.is_err() || sweeps.waits_on(&name) || !released(environments, &name)
                                    }
                                },
                                Ok(RecordChange::Rescanned) | Err(broadcast::error::RecvError::Lagged(_)) => {
                                    late.ended(tokio::time::Instant::now());
                                    true
                                }
                                Err(broadcast::error::RecvError::Closed) => return,
                            };
                            change = match changes.try_recv() {
                                Ok(change) => Ok(change),
                                Err(broadcast::error::TryRecvError::Lagged(missed)) => Err(broadcast::error::RecvError::Lagged(missed)),
                                Err(_) => break,
                            };
                        }
                        if look {
                            break;
                        }
                    }
                    () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {
                        break;
                    }
                }
            }
        }
    }))
}

/// Whether environment `name` was released: its backing was torn down first.
fn released(environments: &dyn EnvironmentRecords, name: &str) -> bool {
    environments.standing(name).is_ok_and(|held| held.is_some_and(|(reading, _)| reading == LifecycleReading::Released))
}

/// The look owed for what ended environments made late: due a grace after the first end it covers,
/// and followed by another where one ended since, for which it may have come too early.
#[derive(Default)]
pub(super) struct LateLook {
    pub(super) due: Option<tokio::time::Instant>,
    last_end: Option<tokio::time::Instant>,
}

impl LateLook {
    pub(super) fn ended(&mut self, now: tokio::time::Instant) {
        self.last_end = Some(now);
        self.due.get_or_insert(now + ORPHAN_GRACE);
    }

    /// Everything is looked at `now`.
    pub(super) fn looked(&mut self, now: tokio::time::Instant) {
        if self.due.is_some_and(|due| due <= now) {
            self.due = self.last_end.map(|last| last + ORPHAN_GRACE).filter(|due| *due > now);
        }
    }
}

/// The environments whose crews' logs are saved; none where this host ships no logs, and what one
/// left of a log goes with it, as at any teardown.
struct SavedLogs(Option<BTreeSet<String>>);

impl SavedLogs {
    async fn of(state: &ControllerRuntimeState) -> Self {
        if state.session_log_stores.get().is_none_or(|stores| stores.is_empty()) {
            return Self(None);
        }
        Self(Some(state.session_logs.get_or_init(Arc::default).saved().await))
    }

    fn of_each_crew_in(&self, environment: &str) -> bool {
        self.0.as_ref().is_none_or(|saved| saved.contains(environment))
    }
}

/// The orphan sweep of each provider here, over its own inventory: one that cannot answer stops no
/// other's. Host adoption makes nothing to leave behind.
#[derive(Default)]
struct OrphanSweeps {
    sweeps: Vec<(SweptProvider, Mutex<EnvironmentOrphanSweep>)>,
    unseen: UnseenVessels,
    /// What the providers swept tell of their environments.
    told: futures::stream::SelectAll<BoxStream<'static, Option<EnvironmentId>>>,
}

impl OrphanSweeps {
    /// Gives each provider found since the last pass a sweep.
    fn hear(&mut self, state: &Arc<ControllerRuntimeState>) {
        for (_, provider) in state.current_local_registry().environment_providers.iter() {
            let swept = self.sweeps.iter().any(|(swept, _)| Arc::ptr_eq(&swept.provider, provider));
            if swept || provider.legacy_input() == Some(EnvironmentInput::HostDirect) {
                continue;
            }
            let mut sweep = EnvironmentOrphanSweep::default();
            sweep.mark_ready();
            if let Some(changes) = provider.changes() {
                self.told.push(named(changes, |environment| environment));
            }
            let runtime = DockerControllerRuntime { state: Arc::clone(state) };
            self.sweeps.push((SweptProvider { runtime, provider: Arc::clone(provider) }, Mutex::new(sweep)));
        }
    }

    fn due(&mut self) -> Option<tokio::time::Instant> {
        self.sweeps.iter_mut().filter_map(|(_, sweep)| sweep.get_mut().due()).min()
    }

    fn waits_on(&mut self, environment: &str) -> bool {
        self.sweeps.iter_mut().any(|(_, sweep)| sweep.get_mut().waiting().any(|waiting| waiting.environment_id.as_str() == environment))
    }

    /// The backings that wait out their grace, each with its provider.
    fn waiting(&mut self) -> Vec<(Arc<dyn EnvironmentProvider>, EnvironmentBacking)> {
        let waiting = |(swept, sweep): &mut (SweptProvider, Mutex<EnvironmentOrphanSweep>)| {
            let backings = sweep.get_mut().waiting().cloned();
            backings.map(|backing| (Arc::clone(&swept.provider), backing)).collect::<Vec<_>>()
        };
        self.sweeps.iter_mut().flat_map(waiting).collect()
    }

    /// Whether one that waits out its grace need not any longer, as its replacement runs and its
    /// logs are saved, or is to be looked into and told of.
    async fn freed(&mut self, state: &ControllerRuntimeState) -> bool {
        let waiting: Vec<_> = self.waiting().into_iter().map(|(_, backing)| backing.environment_id.to_string()).collect();
        if waiting.is_empty() {
            return false;
        }
        let saved = SavedLogs::of(state).await;
        let reads = state.daemon.lifecycle_reads();
        // One that cannot be read is told of by the sweep.
        waiting.iter().any(|environment| {
            let done = || self.unseen.holds_nothing(environment) || relaunches::replaced(reads.as_ref(), environment).unwrap_or(true);
            (saved.of_each_crew_in(environment) && done()) || self.unseen.untold(reads.as_ref(), environment)
        })
    }

    /// Sweeps each provider once; false where one is to be tried again.
    async fn pass(&mut self, state: &ControllerRuntimeState, environments: &dyn EnvironmentRecords) -> bool {
        let reads = state.daemon.lifecycle_reads();
        let mut kinds = record_codes(reads.as_ref(), &[RecordSet::Environments, RecordSet::Vessels, RecordSet::Checkouts]);
        kinds.push(EnvironmentLaunchFacts::CODE);
        let saved = SavedLogs::of(state).await;
        let unseen = &self.unseen;
        let leftover = |environment: &str| {
            let saved = saved.of_each_crew_in(environment);
            if let Some(leftover) = unseen.leftover(reads.as_ref(), environment, saved)? {
                return Ok(leftover);
            }
            let replaced = saved && relaunches::replaced(reads.as_ref(), environment)?;
            Ok(if replaced { Leftover::Nothing } else { Leftover::Grace })
        };
        let swept = futures::future::join_all(self.sweeps.iter().map(|(swept, sweep)| async {
            let Err(error) = sweep.lock().await.sweep(environments, &*swept.provider, swept, &leftover, tokio::time::Instant::now()).await
            else {
                return true;
            };
            let provider = swept.provider.kind().implementation;
            match refused_by(reads.as_ref(), &kinds, &error) {
                Some(_) => debug!(%error, %provider, "orphan environments are not swept while one's records do not read"),
                None => warn!(%error, %provider, host = %state.local_host_ref, "orphan environment sweep failed; will retry"),
            }
            false
        }));
        swept.await.into_iter().all(|swept| swept)
    }
}

/// `R`'s changes as wakes each carrying `value`.
async fn wakes<R: Resource, T: Clone + Send + 'static>(surface: &ResourceReads, value: T) -> Result<BoxStream<'static, T>, ResourceError> {
    let changes = surface.keyed::<R>().changes().await?;
    Ok(changes.map(move |()| value.clone()).boxed())
}

/// What wakes a pass over the standing convoys: a change any of them may depend on, or one to the
/// convoy it names.
pub(super) async fn standing_dependency_watches(
    surface: &ResourceReads,
    attentions: &dyn Attentions,
    reads: &Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
) -> SelectAll<BoxStream<'static, StandingSelection>> {
    let mut watches = Vec::new();
    match reads.clones() {
        Ok(clones) => {
            let changed = futures::stream::unfold(clones.changes(), |mut changes| async move {
                match changes.recv().await {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Some((StandingSelection::Every, changes)),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
                }
            });
            watches.push(changed.boxed());
        }
        Err(error) => error!(kind = "Clone", %error, "could not watch standing convoy admission trigger"),
    }
    // An ended environment is the backing evidence a standing convoy's successor waits for.
    match reads.environments() {
        Ok(environments) => {
            let changed = futures::stream::unfold(environments.changes(), |mut changes| async move {
                match changes.recv().await {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Some((StandingSelection::Every, changes)),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
                }
            });
            watches.push(changed.boxed());
        }
        Err(error) => error!(kind = "Environment", %error, "could not watch standing convoy backing evidence"),
    }
    // A convoy's change concerns only itself; a finite one's concerns none.
    match reads.convoys() {
        Ok(convoys) => {
            let changed = futures::stream::unfold(convoys.changes(), |mut changes| async move {
                loop {
                    let wake = match changes.recv().await {
                        Ok(RecordChange::Changed { name, .. }) => match flotilla_resources::convoy::engine::standing_role_of(&name) {
                            Some(_) => StandingSelection::Named(BTreeSet::from([name])),
                            None => continue,
                        },
                        Ok(RecordChange::Rescanned) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => StandingSelection::Every,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    };
                    return Some((wake, changes));
                }
            });
            watches.push(changed.boxed());
        }
        Err(error) => error!(kind = "Convoy", %error, "could not watch the standing convoys"),
    }
    // A clone's changes are triggers: renewed demand can unblock work even though its payload is
    // not part of what a refused start is compared by.
    for dependency in [
        wakes::<Project, _>(surface, StandingSelection::Every).await,
        wakes::<Repository, _>(surface, StandingSelection::Every).await,
        wakes::<WorkflowTemplate, _>(surface, StandingSelection::Every).await,
        wakes::<FulfilmentKind, _>(surface, StandingSelection::Every).await,
        wakes::<CredentialGrant, _>(surface, StandingSelection::Every).await,
        wakes::<CredentialSpec, _>(surface, StandingSelection::Every).await,
        wakes::<Host, _>(surface, StandingSelection::Every).await,
    ] {
        match dependency {
            Ok(wakes) => watches.push(wakes),
            Err(error) => error!(%error, "could not watch standing convoy admission dependency"),
        }
    }
    // A person acknowledging a hold releases it on the next pass; holds are acknowledged at
    // their own home, the reconciler's.
    if let Some(changes) = attentions.acknowledgements() {
        let acknowledged = futures::stream::unfold(changes, |mut changes| async move {
            loop {
                match changes.recv().await {
                    Ok(()) => return Some((StandingSelection::Every, changes)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
        watches.push(acknowledged.boxed());
    }
    futures::stream::select_all(watches)
}

/// A failed pass over the standing convoys retries from one second to a minute, and after this many failures waits
/// for the next change.
const STANDING_RETRY_LIMIT: u32 = 10;
const STANDING_RETRY: RetryBackoff = RetryBackoff { initial: Duration::from_secs(1), maximum: Duration::from_secs(60) };

/// The pass wakes on its dependencies' changes, at the time it last deferred a convoy to (a failed
/// crew's or refused start's retry), and to retry its own failure. Its
/// dependencies' watches end only with their stores.
pub(super) fn spawn_standing_convoys_task(
    state: Arc<ControllerRuntimeState>,
    namespace: String,
    overrun_after: Duration,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("StandingConvoys"), async move {
        let (surface, attentions) = (state.daemon.resource_reads(), state.daemon.attentions());
        let mut dependency_events = standing_dependency_watches(&surface, &*attentions, &state.daemon.lifecycle_reads()).await;
        // The local backing inventory latching is backing evidence too.
        let observed = futures::stream::unfold(state.local_backing_observed.subscribe(), |mut observed| async move {
            observed.changed().await.ok().map(|()| (StandingSelection::Every, observed))
        });
        dependency_events.push(observed.boxed());
        let clock = state.daemon.clock_for_scenarios();
        let mut failures = 0_u32;
        let mut selection = StandingSelection::Every;
        // What a failed pass left owed: its convoys are visited again with the next pass.
        let mut owed: Option<StandingSelection> = None;
        loop {
            let visiting = match owed.take() {
                Some(owed) => owed.merge(selection),
                None => selection,
            };
            let pass = state.daemon.standing().reconcile(&*state.daemon, &namespace, visiting.clone(), &*state);
            let result = run_watched_operation(overrun_after, pass, || {
                runtime_health.report_standing_timeout(overrun_after);
                warn!(timeout_secs = overrun_after.as_secs(), "standing convoy reconciliation pass overran its budget");
            })
            .await;
            runtime_health.clear_standing_timeout();
            // The time the pass deferred a convoy to.
            let due = state.daemon.standing().next_due();
            let retry = match result {
                Ok(changes) => {
                    failures = 0;
                    info!(changes = changes.len(), "standing convoys reconciled");
                    None
                }
                Err(error) => {
                    owed = Some(visiting);
                    failures = failures.saturating_add(1);
                    if failures >= STANDING_RETRY_LIMIT {
                        error!(%error, failures, "standing convoy reconciliation keeps failing; waiting for the next change");
                        None
                    } else {
                        warn!(%error, failures, "standing convoy reconciliation pass failed");
                        Some(tokio::time::Instant::now() + STANDING_RETRY.delay(failures))
                    }
                }
            };
            // Measured on the daemon's clock.
            let due_wait = due.map(|due| (due - clock.now()).to_std().unwrap_or_default());
            selection = tokio::select! {
                _ = tokio::time::sleep_until(retry.unwrap_or_else(tokio::time::Instant::now)), if retry.is_some() => {
                    StandingSelection::Named(BTreeSet::new())
                }
                _ = tokio::time::sleep(due_wait.unwrap_or_default()), if due_wait.is_some() => {
                    StandingSelection::Named(state.daemon.standing().due_by(clock.now()))
                }
                Some(wake) = dependency_events.next() => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let mut woken = wake;
                    while let Some(Some(wake)) = dependency_events.next().now_or_never() {
                        woken = woken.merge(wake);
                    }
                    // A change revives a pass that gave up.
                    if failures >= STANDING_RETRY_LIMIT {
                        failures = 0;
                    }
                    woken
                }
                else => {
                    error!("standing convoy reconciliation has no dependency, due time or retry left to wake it; it stops until the daemon restarts");
                    return;
                }
            };
        }
    }))
}

#[derive(Clone, Copy)]
pub(super) enum PeriodicTaskStart {
    Immediate,
    AfterInterval,
}

pub(super) fn spawn_periodic_task<Operation, OperationFuture>(
    name: &'static str,
    interval: Duration,
    start: PeriodicTaskStart,
    mut operation: Operation,
) -> JoinHandle<()>
where
    Operation: FnMut() -> OperationFuture + Send + 'static,
    OperationFuture: Future<Output = ()> + Send + 'static,
{
    // Its engine reads count for `name`.
    tokio::spawn(attributed(caller(name), async move {
        let start = match start {
            PeriodicTaskStart::Immediate => tokio::time::Instant::now(),
            PeriodicTaskStart::AfterInterval => tokio::time::Instant::now() + interval,
        };
        let mut ticker = tokio::time::interval_at(start, interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            // One span per pass, named by its task: what the pass logs carries its trace.
            operation().instrument(tracing::info_span!("periodic", task = name)).await;
        }
    }))
}

/// Runs `operation` to completion, calling `on_timeout` once it is still running after `timeout`.
/// The operation is never dropped part-way: a standing convoy pass admits a generation and records
/// it in separate writes, and a pass cut between them leaves the generation unrecorded, so its end
/// is never counted against the role's restart budget (#4310). The cost is liveness: a pass that
/// never returns holds the loop, with its timeout condition raised, until shutdown aborts the task.
pub(super) async fn run_watched_operation<Output, OperationFuture, OnTimeout>(
    timeout: Duration,
    operation: OperationFuture,
    on_timeout: OnTimeout,
) -> Output
where
    OperationFuture: Future<Output = Output>,
    OnTimeout: FnOnce(),
{
    let mut operation = std::pin::pin!(operation);
    match tokio::time::timeout(timeout, &mut operation).await {
        Ok(output) => output,
        Err(_) => {
            on_timeout();
            operation.await
        }
    }
}

pub(super) fn spawn_aggregator_task(
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    state: AggregatorProjectionState,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    let issue_polling = runtime_health.issue_polling.clone();
    tokio::spawn(async move {
        supervise_controller(AGGREGATOR_CONTROLLER, supervision, runtime_health, move || {
            let daemon = Arc::clone(&daemon);
            let namespace = namespace.clone();
            let state = state.clone();
            let issue_polling = issue_polling.clone();
            async move {
                flotilla_projections::run(
                    flotilla_projections::AggregatorContext {
                        attentions: daemon.attentions(),
                        reads: daemon.resource_reads(),
                        discovered: daemon.discovered_checkouts(),
                        host_name: daemon.host_name().clone(),
                        event_sink: daemon.event_sink(),
                        issues: daemon.clone(),
                        lifecycles: daemon.lifecycle_reads(),
                        agent_sessions: daemon.clone(),
                        shown: {
                            let people = Arc::clone(daemon.fleet_people());
                            Arc::new(move |address| people.shown_address(address))
                        },
                        names: daemon.fleet_people().changes(),
                        clock: daemon.clock_for_scenarios(),
                    },
                    &namespace,
                    state,
                    issue_polling,
                )
                .await
            }
        })
        .await;
    })
}

pub(crate) async fn wait_for_listening(ready: Option<watch::Receiver<bool>>) -> Result<(), watch::error::RecvError> {
    if let Some(mut ready) = ready {
        ready.wait_for(|ready| *ready).await?;
    }
    Ok(())
}

pub(super) fn spawn_startup_restoration(restoration: StartupRestoration) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(error) = wait_for_listening(restoration.options.startup_ready.clone()).await {
            debug!(%error, "startup restoration cancelled because the server did not listen");
            return;
        }
        supervise_controller(
            "startup_restoration",
            restoration.options.controller_supervision.clone(),
            restoration.runtime_health.clone(),
            || async {
                // A panic must not silently lose environment/credential recovery.
                // Owned controller handles are aborted before supervision retries.
                // Each retry repeats the whole restoration, including the sweep.
                std::panic::AssertUnwindSafe(restoration.run())
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| Err(ResourceError::other("startup restoration panicked")))
            },
        )
        .await;
    })
}
