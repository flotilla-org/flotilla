use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_engine_store::follow::Followed;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::checkout_records::latest_launches;
use flotilla_resources::{
    credential_records::{CredentialChange, CredentialRecords},
    default_branch_lookups::DefaultBranchLookups,
    discovered_checkouts::DiscoveredCheckouts,
    forge_records::ForgeRecords,
    lifecycle_reads::LifecycleReads,
    repository_records::{RepositoryObservations, RepositoryRecords},
    resolve_default_branch,
    unreadable::refused_by,
    CheckoutSpec, CredentialConsumer, DefaultBranchObservation, DefaultBranchProvenance, ForgeIdentity, LifecycleAuthority,
    RepositoryCheckoutRef, RepositoryKey, RepositorySpec, RepositoryStatus, ResourceError,
};
use flotilla_schema::{reads::carry, Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::Resource;
use flotilla_vcs::anonymous_reads::AnonymousReads;
use futures::{stream::BoxStream, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::engine::controller::{homed_here, Policy, Runner, Trigger};
use crate::stored::{checkout::Checkout, clone::Clone as EngineClone, repository::RepositoryRecord};

#[async_trait]
pub trait ForgeDefaultBranchResolver: Send + Sync {
    async fn default_branch(&self, forge: &ForgeIdentity) -> Result<Option<String>, String>;
}

/// What a repository's observations are read from: the checkouts this host's refresh discovered,
/// the engine's checkouts and clones, and its forge.
pub struct RepositoryObserver {
    /// The checkouts the host's refresh discovered.
    discovered: DiscoveredCheckouts,
    /// The engine's environments, clones and checkouts, through its readings: a checkout's host is
    /// its environment's, and each clone launch found the remote's default branch.
    lifecycle_reads: Arc<dyn LifecycleReads>,
    forge_default_branch_resolver: Option<Arc<dyn ForgeDefaultBranchResolver>>,
    /// Where whether a repository needs a sign-in is kept, and what reads it.
    anonymous_reads: Option<(AnonymousReads, Arc<dyn CommandRunner>)>,
}

impl RepositoryObserver {
    pub fn new(discovered: DiscoveredCheckouts, lifecycle_reads: Arc<dyn LifecycleReads>) -> Self {
        Self { discovered, lifecycle_reads, forge_default_branch_resolver: None, anonymous_reads: None }
    }

    pub fn with_forge_default_branch_resolver(mut self, resolver: Arc<dyn ForgeDefaultBranchResolver>) -> Self {
        self.forge_default_branch_resolver = Some(resolver);
        self
    }

    /// Keeps in `reads` whether each repository observed needs a sign-in, read through `runner`, for
    /// the previews of starts, which read no forge.
    pub fn with_anonymous_reads(mut self, reads: AnonymousReads, runner: Arc<dyn CommandRunner>) -> Self {
        self.anonymous_reads = Some((reads, runner));
        self
    }

    async fn ask_anonymously(&self, spec: &RepositorySpec) {
        let (Some((reads, runner)), Some(forge)) = (&self.anonymous_reads, spec.forge()) else { return };
        reads.ask(&**runner, &forge.url()).await;
    }

    /// What this home observes of repository `name`, declared as `spec`: its checkouts by host and
    /// the default branch each source reports.
    pub async fn observe(&self, name: &str, spec: &RepositorySpec) -> Result<RepositoryStatus, ResourceError> {
        self.look(name, spec).await.map(|(status, _)| status)
    }

    /// [`Self::observe`], with why no default branch was read where none was.
    async fn look(&self, name: &str, spec: &RepositorySpec) -> Result<(RepositoryStatus, Option<String>), ResourceError> {
        let repository_key = RepositoryKey(name.to_owned());
        spec.verify_key(&repository_key).map_err(ResourceError::invalid)?;
        let mut status = RepositoryStatus::default();
        let mut unread = Vec::new();

        if let (Some(forge), Some(resolver)) = (spec.forge(), &self.forge_default_branch_resolver) {
            let (default_branch, ()) = tokio::join!(resolver.default_branch(forge), self.ask_anonymously(spec));
            match default_branch {
                Ok(Some(branch)) => {
                    status.default_branch_observations.push(DefaultBranchObservation { branch, provenance: DefaultBranchProvenance::Forge })
                }
                Ok(None) => {}
                Err(diagnostic) => {
                    status.diagnostics.push(format!("forge default branch observation failed: {diagnostic}"));
                    unread.push(diagnostic);
                }
            }
        }

        // The engine's checkouts of this repository that have not ended: an adopted one is its
        // finder's, a made one its holder's. The discovered ones are as the refresh found them.
        let reads = Arc::clone(&self.lifecycle_reads);
        let key = repository_key.clone();
        let engine = tokio::task::spawn_blocking(carry(move || reads.checkouts().and_then(|checkouts| checkouts.live_of(&key, None))))
            .await
            .map_err(|error| ResourceError::other(format!("engine read: {error}")))?
            .map_err(ResourceError::other)?;
        // One that does not read has no known host, and may be what would have shown the default branch.
        let unreadable = engine.unreadable.iter().map(ToString::to_string).collect::<Vec<_>>();
        unread.extend(unreadable.iter().cloned());
        status.diagnostics.extend(unreadable);
        let engine = latest_launches(engine.found).into_values().filter(|record| !record.reading.ended()).map(|record| {
            let authority =
                if matches!(record.spec, CheckoutSpec::Observed(_)) { LifecycleAuthority::Adopted } else { LifecycleAuthority::Managed };
            (record.checkout_name().to_owned(), record.spec, authority)
        });
        let discovered = self
            .discovered
            .all()
            .into_iter()
            .map(|checkout| (checkout.name, CheckoutSpec::Observed(checkout.spec), LifecycleAuthority::Observed));
        for (checkout_ref, spec, authority) in engine.chain(discovered) {
            if spec.repo_ref() != &repository_key {
                continue;
            }
            let host_ref = match self.checkout_host(&spec).await {
                Ok(host_ref) => host_ref,
                Err(diagnostic) => {
                    status.diagnostics.push(diagnostic);
                    continue;
                }
            };
            if let CheckoutSpec::Observed(spec) = &spec {
                if spec.is_main && matches!(spec.r#ref.as_str(), "main" | "master" | "trunk") {
                    status
                        .default_branch_observations
                        .push(DefaultBranchObservation { branch: spec.r#ref.clone(), provenance: DefaultBranchProvenance::LocalTrunk });
                }
            }
            let kind = spec.repository_checkout_kind();
            status.checkouts_by_host.entry(host_ref).or_default().push(RepositoryCheckoutRef { checkout_ref, kind, authority });
        }

        // Each clone launch found the remote's default branch when it was realised. The engine's
        // reads take the store's lock, so they run off the async workers.
        let reads = Arc::clone(&self.lifecycle_reads);
        let key = repository_key.clone();
        let clones = tokio::task::spawn_blocking(carry(move || reads.clones().and_then(|clones| clones.of_repository(&key))))
            .await
            .map_err(|error| ResourceError::other(format!("engine read: {error}")))?
            .map_err(ResourceError::other)?;
        for branch in clones.into_iter().filter_map(|clone| clone.default_branch) {
            status
                .default_branch_observations
                .push(DefaultBranchObservation { branch, provenance: DefaultBranchProvenance::RemoteSymbolicHead });
        }

        for checkouts in status.checkouts_by_host.values_mut() {
            checkouts.sort_by(|left, right| left.checkout_ref.cmp(&right.checkout_ref));
            checkouts.dedup();
        }
        status.default_branch_observations.sort();
        status.default_branch_observations.dedup();
        let (default_branch, diagnostics) = resolve_default_branch(&status.default_branch_observations);
        status.default_branch = default_branch;
        unread.extend(diagnostics.iter().cloned());
        status.diagnostics.extend(diagnostics);
        status.diagnostics.sort();
        status.diagnostics.dedup();
        let unread = status.default_branch.is_none().then(|| match unread.is_empty() {
            true => "its forge names none, and no checkout or clone of it here shows one".to_owned(),
            false => unread.join("; "),
        });
        Ok((status, unread))
    }

    async fn checkout_host(&self, checkout: &CheckoutSpec) -> Result<String, String> {
        match checkout {
            CheckoutSpec::Observed(spec) => Ok(spec.host_ref.clone()),
            CheckoutSpec::Worktree(spec) => self.environment_host(&spec.env_ref).await,
            CheckoutSpec::FreshClone(spec) => self.environment_host(&spec.env_ref).await,
        }
    }

    async fn environment_host(&self, environment_ref: &str) -> Result<String, String> {
        let environment = self
            .lifecycle_reads
            .environments()
            .and_then(|environments| environments.find(environment_ref))
            .and_then(|environment| environment.ok_or_else(|| "not found".to_owned()))
            .map_err(|error| format!("cannot resolve host for environment {environment_ref}: {error}"))?;
        environment
            .spec
            .host_direct
            .as_ref()
            .map(|spec| spec.host_ref.clone())
            .or_else(|| environment.spec.docker.as_ref().map(|spec| spec.host_ref.clone()))
            .ok_or_else(|| format!("environment {environment_ref} has no host association"))
    }
}

/// The Repository controller: the single writer of what this home observes of the repositories it
/// holds, on the engine's shared [`Runner`].
///
/// It never lists the kind and has no resync tick. A repository is observed:
///
/// - at the start, and at a rescan of this home's log: each repository this home holds, read from
///   the index of its records;
/// - at a commit of its own record here;
/// - at a commit of one of its checkouts or clones, at any home ([`Policy::touches`]);
/// - when the checkouts this host discovered for it change;
/// - when its forge's declaration, or a Forgejo credential on that forge, changes: its forge
///   lookup runs as the daemon's identity there;
/// - after a failed observation, at a backoff that doubles from a second to a minute.
///
/// At most one observation of a repository runs at a time: a wake during one observes it once more
/// when it ends.
pub struct RepositoryPolicy {
    observer: Arc<RepositoryObserver>,
    records: Arc<dyn RepositoryObservations>,
    /// Where a lookup that read no default branch says why.
    lookups: DefaultBranchLookups,
    reads: Arc<dyn LifecycleReads>,
    /// The home whose records it observes.
    home: String,
    /// Why a source of wakes stopped, once one does.
    lost: Arc<std::sync::Mutex<Option<String>>>,
    /// Each repository's failed observations in a row.
    failures: BTreeMap<String, u32>,
    /// The repositories woken while an observation of them ran.
    again: BTreeSet<String>,
}

/// What reaches the Repository controller from outside the log.
pub enum RepositoryWake {
    Named(String),
    /// A follower missed which repositories changed.
    Every,
    /// A source of wakes stopped, for this reason: the controller ends, for its supervisor to
    /// start again.
    Lost(String),
}

/// What one observation came to.
pub struct Observed {
    /// The version of the record it was of; none where no record was read.
    version: Option<u64>,
    found: Result<Found, String>,
}

enum Found {
    /// The repository is no longer held here.
    Gone,
    Branch,
    /// No default branch, for this reason.
    NoBranch(String),
}

const CHECKOUT: KindCode = <Resource<Checkout> as Kind>::CODE;
const CLONE: KindCode = <Resource<EngineClone> as Kind>::CODE;

impl RepositoryPolicy {
    pub fn new(
        observer: RepositoryObserver,
        records: Arc<dyn RepositoryObservations>,
        lookups: DefaultBranchLookups,
        reads: Arc<dyn LifecycleReads>,
        home: String,
    ) -> Self {
        Self {
            observer: Arc::new(observer),
            records,
            lookups,
            reads,
            home,
            lost: Arc::default(),
            failures: BTreeMap::new(),
            again: BTreeSet::new(),
        }
    }

    /// Where why the controller ended is told, once a source of its wakes stopped.
    pub fn lost(&self) -> Arc<std::sync::Mutex<Option<String>>> {
        Arc::clone(&self.lost)
    }

    /// The kind the runner follows, and the kinds it follows beside it.
    pub fn code() -> KindCode {
        RepositoryRecord::CODE
    }

    pub fn followed() -> Vec<KindCode> {
        vec![CHECKOUT, CLONE]
    }

    /// The repository changed launch `identity`, a checkout's or a clone's, is of.
    fn repository_of(&self, identity: &Identity) -> Result<Option<String>, String> {
        let home = Some(identity.home.as_str());
        if identity.kind == CHECKOUT {
            return Ok(self.reads.checkouts()?.get(&identity.name, home)?.map(|record| record.spec.repo_ref().0.clone()));
        }
        Ok(self.reads.clones()?.get(&identity.name, home)?.map(|record| record.spec.repo_ref.0))
    }

    fn observe(&mut self, runner: &mut Runner<Observed>, names: impl IntoIterator<Item = String>) {
        for name in names {
            if runner.flying(&name) {
                self.again.insert(name);
                continue;
            }
            runner.unschedule(&name);
            self.lookups.clear(&name);
            let (observer, records, owned) = (Arc::clone(&self.observer), Arc::clone(&self.records), name.clone());
            let span = tracing::info_span!("engine_controller.pass", kind = "Repository", name = %name);
            runner.spawn(
                &name,
                tracing::Instrument::instrument(
                    async move {
                        let mut version = None;
                        let found = async {
                            let read = Arc::clone(&records);
                            let held = owned.clone();
                            let Some(record) =
                                tokio::task::spawn_blocking(carry(move || read.here(&held))).await.map_err(|error| error.to_string())??
                            else {
                                return Ok(Found::Gone);
                            };
                            version = Some(record.version);
                            let (status, unread) = observer.look(&owned, &record.spec).await.map_err(|error| error.to_string())?;
                            tokio::task::spawn_blocking(carry(move || records.observe(&owned, record.version, &status)))
                                .await
                                .map_err(|error| error.to_string())?
                                .map_err(|error| error.to_string())?;
                            Ok(unread.map_or(Found::Branch, Found::NoBranch))
                        }
                        .await;
                        Observed { version, found }
                    },
                    span,
                ),
            );
        }
    }
}

/// The wait before observing a repository again after `failures` failed observations in a row.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(1).saturating_mul(1_u32 << failures.saturating_sub(1).min(6)).min(Duration::from_secs(60))
}

#[async_trait]
impl Policy for RepositoryPolicy {
    type Done = Observed;
    type Wake = RepositoryWake;
    type Name = String;

    fn kind(&self) -> &'static str {
        "Repository"
    }

    fn live(&self) -> Result<Vec<String>, String> {
        self.records.held_here()
    }

    fn own(&self, identity: &Identity, home: &str) -> Option<String> {
        homed_here(identity, home)
    }

    fn touches(&self, followed: &Followed) -> Vec<String> {
        match followed {
            Followed::Changed(identity) if identity.kind == CHECKOUT || identity.kind == CLONE => match self.repository_of(identity) {
                Ok(repository) => repository.into_iter().collect(),
                Err(error) => {
                    warn!(launch = %identity.name, %error, "a changed launch's repository could not be read; every repository is observed");
                    self.live().unwrap_or_default()
                }
            },
            Followed::Changed(_) => Vec::new(),
            // Another home's checkouts and clones were read afresh, unseen one by one; this home's
            // rescan already observes every repository.
            Followed::Rescan(home) if *home != self.home => self.live().unwrap_or_default(),
            Followed::Rescan(_) => Vec::new(),
        }
    }

    async fn evaluate(&mut self, runner: &mut Runner<Observed>, touched: BTreeMap<String, Trigger>) {
        self.observe(runner, touched.into_keys());
    }

    async fn landed(&mut self, runner: &mut Runner<Observed>, name: String, Observed { version, found }: Observed) {
        // A repository woken meanwhile is looked up once more, so this lookup is not its last word.
        if let (Some(version), Ok(Found::NoBranch(reason)) | Err(reason), false) = (version, &found, self.again.contains(&name)) {
            self.lookups.failed(&name, version, reason.clone());
        }
        match found {
            Ok(Found::Gone) => {
                self.failures.remove(&name);
                runner.forget(&name);
            }
            Ok(Found::Branch | Found::NoBranch(_)) => {
                self.failures.remove(&name);
            }
            Err(error) => {
                // One refused for an unreadable record waits for that record's next entry.
                let kinds: Vec<KindCode> = std::iter::once(Self::code()).chain(Self::followed()).collect();
                if let Some(unreadable) = refused_by(self.reads.as_ref(), &kinds, &error) {
                    self.failures.remove(&name);
                    runner.when_record_changes(&name, unreadable);
                    if self.again.remove(&name) {
                        self.observe(runner, [name]);
                    }
                    return;
                }
                let failures = self.failures.entry(name.clone()).or_default();
                *failures += 1;
                warn!(repository = %name, failures = *failures, %error, "repository observation failed");
                let at = runner.clock().now() + chrono::Duration::from_std(backoff(*failures)).unwrap_or(chrono::Duration::MAX);
                runner.retry_at(&name, Timestamp::from_datetime(&at));
            }
        }
        if self.again.remove(&name) {
            self.observe(runner, [name]);
        }
    }

    async fn woken(&mut self, runner: &mut Runner<Observed>, wake: RepositoryWake) -> ControlFlow<()> {
        let names = match wake {
            RepositoryWake::Named(name) => vec![name],
            RepositoryWake::Lost(why) => {
                *self.lost.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(why);
                return ControlFlow::Break(());
            }
            RepositoryWake::Every => match self.live() {
                Ok(live) => live,
                Err(error) => {
                    warn!(%error, "the repositories held here could not be read");
                    Vec::new()
                }
            },
        };
        self.observe(runner, names);
        ControlFlow::Continue(())
    }
}

/// The wakes from outside the log: the checkouts this host discovered for a repository, and the
/// repositories on a forge whose declaration, or a Forgejo credential on it, changed. A withdrawn
/// forge or credential arrives with the declaration it had, so it wakes what it served.
pub fn repository_wakes(
    discovered: DiscoveredCheckouts,
    forges: Arc<dyn ForgeRecords>,
    credentials: Arc<dyn CredentialRecords>,
    repositories: Arc<dyn RepositoryRecords>,
) -> BoxStream<'static, RepositoryWake> {
    let discovered = futures::stream::unfold(discovered.changes(), |mut changes| async move {
        match changes.recv().await {
            Ok(repository) => Some((RepositoryWake::Named(repository.0), changes)),
            Err(RecvError::Lagged(_)) => Some((RepositoryWake::Every, changes)),
            Err(RecvError::Closed) => None,
        }
    });
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(flotilla_schema::reads::inherit(async move {
        let reported = |error: String| {
            warn!(%error, "a forge identity change could not be read; every repository is observed");
            RepositoryWake::Every
        };
        let (forge_changes, credential_changes) = match (forges.changes().await, credentials.changes().await) {
            (Ok(forge_changes), Ok(credential_changes)) => (forge_changes, credential_changes),
            (Err(error), _) | (_, Err(error)) => {
                let _ = sender.send(RepositoryWake::Lost(format!("the forge identity changes could not be followed: {error}")));
                return;
            }
        };
        let urls = futures::stream::select(
            forge_changes.map(|change| change.map(|spec| ForgeEvent::Url(spec.https_url))),
            credential_changes.map(|change| {
                change.map(|change| match change {
                    CredentialChange::Spec { spec, .. } => match spec.consumer {
                        CredentialConsumer::Forgejo { forge_ref, .. } => ForgeEvent::Named(forge_ref.into()),
                        // Other consumers are no forge's daemon identity.
                        _ => ForgeEvent::None,
                    },
                    CredentialChange::Grant { .. } => ForgeEvent::None,
                })
            }),
        );
        let mut urls = std::pin::pin!(urls);
        while let Some(event) = urls.next().await {
            let names = async {
                let url = match event? {
                    ForgeEvent::Url(url) => url,
                    // An undeclared forge has no repositories to wake; its declaration wakes them.
                    ForgeEvent::Named(forge) => match forges.forge(&forge).await? {
                        Some(forge) => forge.https_url,
                        None => return Ok(Vec::new()),
                    },
                    ForgeEvent::None => return Ok(Vec::new()),
                };
                // The repositories on that forge, through the index of their forge's service URL;
                // every home's copy, since each names the one repository observed here.
                let on_forge: BTreeSet<String> = repositories.on_forge(&url).await?.into_iter().map(|record| record.name).collect();
                Ok::<_, String>(on_forge.into_iter().map(RepositoryWake::Named).collect::<Vec<_>>())
            };
            let wakes = names.await.unwrap_or_else(|error| vec![reported(error)]);
            for wake in wakes {
                if sender.send(wake).is_err() {
                    return;
                }
            }
        }
        let _ = sender.send(RepositoryWake::Lost("the forge identity changes ended".into()));
    }));
    // The task runs while the stream is held.
    let identities =
        futures::stream::unfold((receiver, tokio_util::task::AbortOnDropHandle::new(task)), |(mut receiver, task)| async move {
            receiver.recv().await.map(|wake| (wake, (receiver, task)))
        });
    futures::stream::select(discovered, identities).boxed()
}

/// What a forge or credential change names of a forge.
enum ForgeEvent {
    Url(String),
    Named(String),
    None,
}
