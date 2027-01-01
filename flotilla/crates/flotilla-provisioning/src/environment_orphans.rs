//! Host-local recovery for backing containers that lost their resource records.
//!
//! An environment is homed at the host whose provider realises it, so only this home's engine
//! records can prove absence: a backing whose environment is not live here (never requested,
//! released, lost or given up) is reclaimed after a grace period. The Environment controller
//! tears down every live one. Each provider is swept on its own, by a sweep that lists only its
//! inventory.
//! The Docker endpoint must have one authoritative Flotilla daemon: legacy
//! environment labels do not identify a config directory or daemon owner.
//! A provider whose inventory is shared with other clients (a drydockd's, which also makes a
//! person's own sandboxes) proves no more by a label, nor by its caller, which every process of the
//! account shares. There only a backing made for an environment this home recorded, ended or since
//! archived, is reclaimed: the record is written before the backing is made. Another home on the same
//! inventory may have an environment of the same name, unless the name carries its home: one that does
//! not is reclaimed only where this home's record realised that very backing, and is otherwise left.
//! An ended environment's backing that was replaced, and holds nothing more its crew needs, is
//! reclaimed at the first sweep that finds it so: its record, not an absence, says it is done with.
//! A vessel that ended Lost because it stopped, and runs again, is left alone past its grace: someone
//! started it for what it holds. It is looked at again after another grace, and reclaimed at the first
//! such look that finds it stopped. One that held a checkout of its crew's own may hold work nobody could
//! look at, and is kept until a look finds none, whether or not that crew went on in another. Once its record is archived nothing says how it ended, and it is
//! reclaimed as any other.
//! See docs/development.md for deployment isolation and recovery diagnostics.
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use flotilla_environment::environment::{EnvironmentBacking, EnvironmentProvider, ObservationState};
use flotilla_protocol::LifecycleReading;
use flotilla_resources::environment_records::EnvironmentRecords;
use tokio::time::Instant;

use crate::reconcilers::EnvironmentRuntime;

/// How long a backing is without a live environment before it is reclaimed. One made late, by a
/// call its environment did not outlive, is made within it.
pub const ORPHAN_GRACE: Duration = Duration::from_secs(600);

/// What an ended environment's backing may still be needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leftover {
    /// Nothing its records tell of: it goes after its grace.
    Grace,
    /// Nothing at all: it was replaced and holds nothing its crew still needs. It goes at once.
    Nothing,
    /// Nothing that a look found, and nobody works in it while it is stopped: it goes at once, unless it
    /// runs again.
    Emptied,
    /// Work that exists nowhere else, or that nobody could look at: it is kept.
    Unseen,
}

/// What the backing of an ended environment, by name, may still be needed for.
pub type JudgeLeftover<'a> = &'a (dyn Fn(&str) -> Result<Leftover, String> + Send + Sync);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StoreReadiness {
    #[default]
    Restoring,
    Ready,
}

#[derive(Default)]
pub struct EnvironmentOrphanSweep {
    readiness: StoreReadiness,
    absent_since: BTreeMap<EnvironmentBacking, Instant>,
    pending_cleanup: BTreeSet<EnvironmentBacking>,
    /// Whether each backing in a shared inventory was made here: kept once it was, and while this home
    /// holds no record of its environment, as the answer cannot change then, and finding it reads
    /// every tombstone in the home's log.
    made: BTreeMap<EnvironmentBacking, bool>,
}

/// Whether the lost vessel behind `backing` runs again. One whose record says it was released, or that
/// has none left, is not asked about: a teardown that did not finish left it.
async fn runs_again(
    environments: &dyn EnvironmentRecords,
    provider: &dyn EnvironmentProvider,
    backing: &EnvironmentBacking,
) -> Result<bool, String> {
    let record = environments.get(backing.environment_id.as_str(), None)?;
    if !record.is_some_and(|record| matches!(record.reading, LifecycleReading::Lost { .. })) {
        return Ok(false);
    }
    let Some(handle) = provider.inspect(&backing.environment_id).await? else { return Ok(false) };
    match handle.observe().await.state {
        ObservationState::Running => Ok(true),
        ObservationState::Stopped { .. } | ObservationState::Gone { .. } => Ok(false),
        ObservationState::Unknown { reason } => Err(format!("its provider does not say: {reason:?}")),
    }
}

/// The environments this home holds live: their backings are the controller's.
fn protected_environments(environments: &dyn EnvironmentRecords) -> Result<BTreeSet<String>, String> {
    Ok(environments.live()?.into_iter().map(|record| record.name).collect())
}

impl EnvironmentOrphanSweep {
    pub fn mark_ready(&mut self) {
        self.readiness = StoreReadiness::Ready;
    }

    /// When the first backing found without a live environment has been so for the grace.
    pub fn due(&self) -> Option<Instant> {
        self.absent_since.values().min().map(|since| *since + ORPHAN_GRACE)
    }

    /// The backings that wait out their grace: a change to the record of one's environment, or its
    /// replacement, may end that.
    pub fn waiting(&self) -> impl Iterator<Item = &EnvironmentBacking> {
        self.absent_since.keys()
    }

    /// Those of a shared inventory's `backings` whose environments this home made.
    fn made_here(
        &mut self,
        environments: &dyn EnvironmentRecords,
        backings: BTreeSet<EnvironmentBacking>,
    ) -> Result<BTreeSet<EnvironmentBacking>, String> {
        self.made.retain(|backing, _| backings.contains(backing));
        let mut ours = BTreeSet::new();
        for backing in backings {
            let environment = backing.environment_id.as_str();
            let made_here = match self.made.get(&backing) {
                Some(true) => true,
                Some(false) if environments.get(environment, None)?.is_none() => false,
                _ => environments.made(environment, &backing.backing_id)?,
            };
            let judged = self.made.insert(backing.clone(), made_here);
            if judged.is_none() && !made_here && environments.ended(environment)? {
                tracing::warn!(%environment, backing = %backing.backing_id, "a vessel has an ended environment's name, and no record says it was made here; it is left");
            }
            if made_here {
                ours.insert(backing);
            }
        }
        Ok(ours)
    }

    pub async fn sweep(
        &mut self,
        environments: &dyn EnvironmentRecords,
        provider: &dyn EnvironmentProvider,
        runtime: &dyn EnvironmentRuntime,
        leftover: JudgeLeftover<'_>,
        now: Instant,
    ) -> Result<(), String> {
        if self.readiness == StoreReadiness::Restoring {
            self.absent_since.clear();
            return Ok(());
        }
        self.sweep_ready(environments, provider, runtime, leftover, now).await
    }

    async fn sweep_ready(
        &mut self,
        environments: &dyn EnvironmentRecords,
        provider: &dyn EnvironmentProvider,
        runtime: &dyn EnvironmentRuntime,
        leftover: JudgeLeftover<'_>,
        now: Instant,
    ) -> Result<(), String> {
        let observations = async {
            let protected = protected_environments(environments)?;
            let mut backings = provider.list_backings().await?.into_iter().collect::<BTreeSet<_>>();
            if provider.inventory_is_shared() {
                backings = self.made_here(environments, backings)?;
            }
            Ok::<_, String>((protected, backings))
        }
        .await;
        let (protected, backings) = match observations {
            Ok(observations) => observations,
            Err(error) => {
                // Failed observations break continuous proof of absence.
                self.absent_since.clear();
                return Err(error);
            }
        };
        let mut errors = Vec::new();
        self.absent_since.retain(|backing, _| backings.contains(backing) && !protected.contains(backing.environment_id.as_str()));
        let mut retried = BTreeSet::new();
        for backing in self.pending_cleanup.clone() {
            let environment = backing.environment_id.as_str();
            let latest = match protected_environments(environments) {
                Ok(latest) => latest,
                Err(error) => {
                    self.absent_since.clear();
                    return Err(error);
                }
            };
            // A replacement gets its own grace. Never use an old cleanup retry
            // to destroy a new container or remove its environment-scoped files.
            if latest.contains(environment)
                || backings.iter().any(|other| other.environment_id == backing.environment_id && other.backing_id != backing.backing_id)
            {
                self.pending_cleanup.remove(&backing);
                self.absent_since.remove(&backing);
                continue;
            }
            retried.insert(backing.clone());
            if backings.contains(&backing) {
                match runs_again(environments, provider, &backing).await {
                    Ok(false) => {}
                    Ok(true) => {
                        self.pending_cleanup.remove(&backing);
                        self.absent_since.insert(backing, now);
                        continue;
                    }
                    Err(error) => {
                        errors.push(format!("whether orphan {environment} runs again: {error}"));
                        continue;
                    }
                }
            }
            let result = if backings.contains(&backing) {
                runtime.destroy(environment, &backing.backing_id).await
            } else {
                runtime.cleanup(environment).await
            };
            match result {
                Ok(()) => {
                    self.pending_cleanup.remove(&backing);
                    self.absent_since.remove(&backing);
                    tracing::info!(%environment, container = %backing.backing_id, "finished orphan environment teardown");
                }
                Err(error) => errors.push(format!("orphan {environment} cleanup: {error}")),
            }
        }
        for backing in backings {
            let environment = backing.environment_id.as_str();
            if protected.contains(environment) || retried.contains(&backing) {
                continue;
            }
            let since = *self.absent_since.entry(backing.clone()).or_insert(now);
            let leftover = match leftover(environment) {
                Ok(leftover) => leftover,
                Err(error) => {
                    errors.push(format!("what orphan {environment} holds: {error}"));
                    continue;
                }
            };
            if matches!(leftover, Leftover::Grace | Leftover::Unseen) && now.duration_since(since) < ORPHAN_GRACE {
                continue;
            }
            if leftover == Leftover::Unseen {
                tracing::info!(%environment, container = %backing.backing_id, "a lost vessel may hold work nobody could look at; it is kept");
                // Its crew may still go on in another: it is looked at again as this grace ends.
                self.absent_since.insert(backing, now);
                continue;
            }
            if matches!(leftover, Leftover::Grace | Leftover::Emptied) {
                match runs_again(environments, provider, &backing).await {
                    Ok(false) => {}
                    Ok(true) => {
                        tracing::info!(%environment, container = %backing.backing_id, "a lost vessel runs again; it is left alone until it stops");
                        // Nothing tells of its stopping: it is looked at again as this grace ends.
                        self.absent_since.insert(backing, now);
                        continue;
                    }
                    Err(error) => {
                        errors.push(format!("whether orphan {environment} runs again: {error}"));
                        continue;
                    }
                }
            }
            // Re-read authority immediately before destruction: an Environment
            // may have appeared while Docker listing or previous cleanup awaited.
            let latest = match protected_environments(environments) {
                Ok(latest) => latest,
                Err(error) => {
                    self.absent_since.clear();
                    return Err(error);
                }
            };
            if latest.contains(environment) {
                self.absent_since.remove(&backing);
                continue;
            }
            tracing::warn!(%environment, container = %backing.backing_id, waited_seconds = now.duration_since(since).as_secs(),
                "reclaiming orphan environment backing");
            self.pending_cleanup.insert(backing.clone());
            if let Err(error) = runtime.destroy(environment, &backing.backing_id).await {
                errors.push(format!("orphan {environment} teardown: {error}"));
                continue;
            }
            self.pending_cleanup.remove(&backing);
            self.absent_since.remove(&backing);
            tracing::info!(%environment, container = %backing.backing_id, "reclaimed orphan environment backing and local state");
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use flotilla_environment::environment::EnvironmentProvisionError;
    use flotilla_environment::environment::{EnvironmentHandle, ProvisionOpts};
    use flotilla_protocol::{EnvironmentId, LifecycleReading};
    use flotilla_resources::{environment_records::EnvironmentRecord, EnvironmentSpec};
    use hegel::generators as gs;

    use super::*;

    fn nothing_known(_: &str) -> Result<Leftover, String> {
        Ok(Leftover::Grace)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Held {
        Live,
        Ended,
        Archived,
    }

    /// This home's environments, by name: the sweep's whole authority.
    #[derive(Default)]
    struct Authority(Mutex<BTreeMap<String, Held>>);

    impl Authority {
        fn create(&self, name: &str) {
            self.0.lock().expect("authority").insert(name.to_owned(), Held::Live);
        }

        fn end(&self, name: &str) {
            self.0.lock().expect("authority").insert(name.to_owned(), Held::Ended);
        }

        fn archive(&self, name: &str) {
            self.0.lock().expect("authority").insert(name.to_owned(), Held::Archived);
        }

        fn record(name: &str) -> EnvironmentRecord {
            EnvironmentRecord {
                room_wait: None,
                name: name.to_owned(),
                home: "home".into(),
                spec: EnvironmentSpec::default(),
                vessel: None,
                requested_at: chrono::DateTime::UNIX_EPOCH,
                reading: LifecycleReading::InProgress,
                launch: None,
                power: None,
            }
        }
    }

    impl EnvironmentRecords for Authority {
        fn codes(&self) -> Vec<flotilla_schema::KindCode> {
            Vec::new()
        }

        fn get(&self, name: &str, home: Option<&str>) -> Result<Option<EnvironmentRecord>, String> {
            assert_eq!(home, None, "only this home's record shows a backing is its own");
            let held = self.0.lock().expect("authority").get(name).copied();
            Ok(held.filter(|held| *held != Held::Archived).map(|_| Self::record(name)))
        }

        fn made(&self, name: &str, _: &str) -> Result<bool, String> {
            Ok(self.0.lock().expect("authority").contains_key(name))
        }

        fn find(&self, _: &str) -> Result<Option<EnvironmentRecord>, String> {
            unreachable!("the sweep reads live environments only")
        }

        fn every(&self) -> Result<Vec<EnvironmentRecord>, String> {
            self.live()
        }

        fn observations(&self) -> &flotilla_resources::environment_records::EnvironmentObservations {
            unreachable!("the sweep reads live environments only")
        }

        fn live(&self) -> Result<Vec<EnvironmentRecord>, String> {
            Ok(self
                .0
                .lock()
                .expect("authority")
                .iter()
                .filter(|(_, held)| **held == Held::Live)
                .map(|(name, _)| Self::record(name))
                .collect())
        }

        fn held(&self, _: &str) -> Result<Vec<EnvironmentRecord>, String> {
            unreachable!("the sweep reads live environments only")
        }

        fn request(&self, _: &str, _: &EnvironmentSpec, _: Option<&str>) -> Result<bool, String> {
            unreachable!("the sweep requests nothing")
        }
    }

    // This fake stands in for the Docker subprocess boundary.
    #[derive(Default, bon::Builder)]
    struct DockerBoundary {
        backings: Mutex<Vec<EnvironmentBacking>>,
        destroyed: Mutex<Vec<String>>,
        fail_listing: Mutex<bool>,
        create_on_list: Mutex<Option<Arc<Authority>>>,
        fail_cleanup: Mutex<bool>,
        cleaned: Mutex<Vec<String>>,
        /// Its inventory holds other clients' environments, as a drydockd's does.
        shared: Mutex<bool>,
    }
    #[async_trait]
    impl EnvironmentProvider for DockerBoundary {
        flotilla_discovery_testkit::injected_environment_provider!();
        async fn prepare(
            &self,
            _spec: &flotilla_resources::EnvironmentSpec,
            _opts: &flotilla_environment::environment::PrepareOpts,
        ) -> Result<flotilla_environment::environment::PreparedEnvironment, flotilla_environment::environment::EnvironmentProvisionError>
        {
            Ok(flotilla_environment::environment::PreparedEnvironment::new(&Arc::new(()), ()))
        }

        async fn provision(
            &self,
            _: EnvironmentId,
            _: &flotilla_environment::environment::PreparedEnvironment,
            _: ProvisionOpts,
        ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
            unreachable!()
        }
        fn inventory_is_shared(&self) -> bool {
            *self.shared.lock().expect("shared")
        }
        async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
            unreachable!("recovery must not parse mount metadata")
        }
        async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
            if *self.fail_listing.lock().expect("listing") {
                return Err("Docker unavailable".into());
            }
            let create = self.create_on_list.lock().expect("create on list").take();
            if let Some(authority) = create {
                authority.create("env");
            }
            Ok(self.backings.lock().expect("backings").clone())
        }
        async fn destroy(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
    }
    #[async_trait]
    impl EnvironmentRuntime for DockerBoundary {
        async fn provision_environment(
            &self,
            _: &str,
            _spec: &flotilla_resources::EnvironmentSpec,
        ) -> Result<crate::reconcilers::EnvironmentProvisioning, EnvironmentProvisionError> {
            unreachable!()
        }
        async fn destroy(&self, environment: &str, id: &str) -> Result<(), String> {
            self.destroyed.lock().expect("destroyed").push(id.to_string());
            self.backings.lock().expect("backings").retain(|backing| backing.backing_id != id);
            self.cleanup(environment).await
        }
        async fn cleanup(&self, environment: &str) -> Result<(), String> {
            if *self.fail_cleanup.lock().expect("cleanup") {
                return Err("state cleanup unavailable".into());
            }
            self.cleaned.lock().expect("cleaned").push(environment.into());
            Ok(())
        }
    }
    fn backing(id: &str) -> EnvironmentBacking {
        EnvironmentBacking { environment_id: EnvironmentId::new("env"), backing_id: id.into() }
    }
    // #2840: a backing with no live Environment is reaped after ten
    // minutes of successful absence observations, and only once.
    #[tokio::test(start_paused = true)]
    async fn orphan_sweep_reaps_after_grace_and_is_idempotent() {
        let backend = Authority::default();
        let docker = DockerBoundary::default();
        docker.backings.lock().expect("backings").extend([backing("id"), backing("id")]);
        let mut sweep = EnvironmentOrphanSweep::default();
        sweep.mark_ready();
        let now = Instant::now();
        for seconds in [0, 599, 600, 601] {
            sweep.sweep(&backend, &docker, &docker, &nothing_known, now + Duration::from_secs(seconds)).await.expect("sweep");
            assert_eq!(*docker.destroyed.lock().expect("destroyed"), if seconds < 600 { vec![] } else { vec!["id"] });
        }
    }

    // A backing that holds nothing waits for no grace. One that may hold work nobody saw, or whose records
    // do not read, is kept past it.
    #[tokio::test(start_paused = true)]
    async fn a_backing_is_reclaimed_once_it_is_known_to_hold_nothing() {
        let backend = Authority::default();
        let docker = DockerBoundary::default();
        docker.backings.lock().expect("backings").push(backing("id"));
        let mut sweep = EnvironmentOrphanSweep::default();
        sweep.mark_ready();
        let now = Instant::now();
        let unread = |_: &str| Err("a record does not read".to_owned());
        for passes in 0..3 {
            let now = now + ORPHAN_GRACE * passes;
            assert!(sweep.sweep(&backend, &docker, &docker, &unread, now).await.is_err());
            sweep.sweep(&backend, &docker, &docker, &|_| Ok(Leftover::Unseen), now).await.expect("kept");
            assert!(docker.destroyed.lock().expect("destroyed").is_empty());
        }
        let later = now + ORPHAN_GRACE * 2 + Duration::from_secs(1);
        sweep.sweep(&backend, &docker, &docker, &|_| Ok(Leftover::Nothing), later).await.expect("sweep");
        assert_eq!(*docker.destroyed.lock().expect("destroyed"), vec!["id"]);
    }

    // #2840: startup does nothing, and a live record at this home protects
    // its backing.
    #[tokio::test(start_paused = true)]
    async fn orphan_sweep_preserves_startup_and_authority() {
        let home = Authority::default();
        let docker = DockerBoundary::default();
        docker.backings.lock().expect("backings").push(backing("id"));
        let mut sweep = EnvironmentOrphanSweep::default();
        let now = Instant::now();
        for seconds in [0, 600, 1200] {
            sweep.sweep(&home, &docker, &docker, &nothing_known, now + Duration::from_secs(seconds)).await.expect("startup");
            assert!(docker.destroyed.lock().expect("destroyed").is_empty());
        }
        sweep.mark_ready();
        home.create("env");
        for seconds in [1201, 1801] {
            sweep.sweep(&home, &docker, &docker, &nothing_known, now + Duration::from_secs(seconds)).await.expect("authority");
            assert!(docker.destroyed.lock().expect("destroyed").is_empty());
        }
    }

    // An Environment arriving during Docker listing must be checked again at
    // the destructive boundary, even after the full grace period elapsed.
    #[tokio::test(start_paused = true)]
    async fn orphan_sweep_rechecks_authority_after_docker_listing() {
        let backend = Arc::new(Authority::default());
        let docker = DockerBoundary::default();
        docker.backings.lock().expect("backings").push(backing("id"));
        let mut sweep = EnvironmentOrphanSweep::default();
        sweep.mark_ready();
        let now = Instant::now();
        sweep.sweep(backend.as_ref(), &docker, &docker, &nothing_known, now).await.expect("first observation");
        *docker.create_on_list.lock().expect("create on list") = Some(Arc::clone(&backend));
        sweep.sweep(backend.as_ref(), &docker, &docker, &nothing_known, now + ORPHAN_GRACE).await.expect("racing observation");
        assert!(docker.destroyed.lock().expect("destroyed").is_empty());
    }

    // Teardown may remove Docker backing and then fail on local state. Retry
    // that state even though the next Docker inventory is empty. A replacement
    // container must instead get its own complete grace period.
    #[tokio::test(start_paused = true)]
    async fn orphan_sweep_retries_cleanup_without_reaping_replacements() {
        for replace in [false, true] {
            let backend = Authority::default();
            let docker = DockerBoundary::default();
            docker.backings.lock().expect("backings").push(backing("old"));
            let mut sweep = EnvironmentOrphanSweep::default();
            sweep.mark_ready();
            let now = Instant::now();
            sweep.sweep(&backend, &docker, &docker, &nothing_known, now).await.expect("first observation");
            *docker.fail_cleanup.lock().expect("cleanup") = true;
            assert!(sweep.sweep(&backend, &docker, &docker, &nothing_known, now + ORPHAN_GRACE).await.is_err());
            assert_eq!(*docker.destroyed.lock().expect("destroyed"), vec!["old"]);
            *docker.fail_cleanup.lock().expect("cleanup") = false;
            if replace {
                docker.backings.lock().expect("backings").push(backing("new"));
            }
            sweep.sweep(&backend, &docker, &docker, &nothing_known, now + ORPHAN_GRACE + Duration::from_secs(1)).await.expect("retry");
            assert_eq!(*docker.destroyed.lock().expect("destroyed"), vec!["old"], "retry must not reap replacement");
            assert_eq!(docker.cleaned.lock().expect("cleaned").len(), usize::from(!replace));
            if replace {
                sweep
                    .sweep(&backend, &docker, &docker, &nothing_known, now + ORPHAN_GRACE * 2 + Duration::from_secs(1))
                    .await
                    .expect("new grace");
                assert_eq!(*docker.destroyed.lock().expect("destroyed"), vec!["old", "new"]);
            }
        }
    }

    // Another home drives vessels through the same drydockd (#5159): however long this home sweeps,
    // it never reclaims one it has no record of, and it still reclaims its own beside it. Named
    // because the property below runs few cases, and a miss here destroys a live crew's vessel.
    #[tokio::test(start_paused = true)]
    async fn a_shared_inventorys_other_backings_are_left_alone() {
        let authority = Authority::default();
        authority.create("ours");
        authority.end("ours");
        let boundary = DockerBoundary { shared: Mutex::new(true), ..Default::default() };
        let held = ["ours", "theirs"].map(|name| EnvironmentBacking { environment_id: EnvironmentId::new(name), ..backing(name) });
        *boundary.backings.lock().expect("backings") = held.to_vec();
        let mut sweep = EnvironmentOrphanSweep::default();
        sweep.mark_ready();
        for passes in 0..4 {
            sweep.sweep(&authority, &boundary, &boundary, &nothing_known, Instant::now() + ORPHAN_GRACE * passes).await.expect("sweep");
        }
        assert_eq!(*boundary.destroyed.lock().expect("destroyed"), ["ours"]);
    }

    // Generate create/delete, restore, Docker failures, container replacement,
    // and time advances crossing the grace boundary. No unsafe observation may
    // count toward uninterrupted absence; invariants are checked after each step.
    // In an inventory shared with other clients (#5159) a backing is reclaimed on
    // the same terms, but only once this home has recorded its environment, which
    // may since have been archived: until then the label may be a stranger's.
    #[hegel::test]
    fn orphan_sweep_requires_uninterrupted_authoritative_absence(tc: hegel::TestCase) {
        let operations: Vec<_> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(20)))
            .map(|_| tc.draw(gs::integers::<u8>().min_value(0).max_value(7)))
            .collect();
        let shared = tc.draw(gs::booleans());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
        runtime.block_on(async {
            let backend = Authority::default();
            let docker = DockerBoundary { shared: Mutex::new(shared), ..Default::default() };
            docker.backings.lock().expect("backings").push(backing("id"));
            let mut sweep = EnvironmentOrphanSweep::default();
            let mut now = Instant::now();
            let mut exists = false;
            let mut recorded = false;
            let mut generation = 0;
            let mut absent_since = None;
            for operation in operations {
                let mut readiness = StoreReadiness::Ready;
                match operation {
                    0 if !exists => {
                        backend.create("env");
                        exists = true;
                        recorded = true;
                    }
                    1 if exists => {
                        backend.end("env");
                        exists = false;
                    }
                    7 if recorded && !exists => backend.archive("env"),
                    2 => readiness = StoreReadiness::Restoring,
                    3 => *docker.fail_listing.lock().expect("listing") = true,
                    4 => {
                        docker.backings.lock().expect("backings").clear();
                        generation += 1;
                        docker.backings.lock().expect("backings").push(backing(&format!("id-{generation}")));
                        absent_since = None;
                    }
                    5 => now += Duration::from_secs(599),
                    6 => now += Duration::from_secs(600),
                    _ => {}
                }
                let failed = *docker.fail_listing.lock().expect("listing");
                let has_backing = !docker.backings.lock().expect("backings").is_empty();
                let before = docker.destroyed.lock().expect("destroyed").len();
                let strangers = shared && !recorded;
                let expected = if exists || strangers || failed || readiness == StoreReadiness::Restoring || !has_backing {
                    absent_since = None;
                    false
                } else {
                    let since = *absent_since.get_or_insert(now);
                    now.duration_since(since) >= ORPHAN_GRACE
                };
                sweep.readiness = readiness;
                let result = sweep.sweep(&backend, &docker, &docker, &nothing_known, now).await;
                assert_eq!(result.is_err(), failed && readiness == StoreReadiness::Ready);
                assert_eq!(docker.destroyed.lock().expect("destroyed").len() - before, usize::from(expected));
                if expected {
                    absent_since = None;
                }
                *docker.fail_listing.lock().expect("listing") = false;
            }
        });
    }
}
