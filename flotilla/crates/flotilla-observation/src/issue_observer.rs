use std::{collections::HashMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind};
use flotilla_resources::{
    address::{record_name, stored_service_scope},
    InputMeta, Issue, IssueSpec, IssueStatus, ResourceProvenance,
};
use flotilla_store::kind_ports::KindListed;
use tokio::{sync::Mutex, task::JoinHandle};

use crate::{
    engine_observers::EngineObservers,
    forge_events::{Announcing, Due, ForgeEvent, Schedule},
    forge_observation::SourceOwnership,
};

const KIND: &str = "Issue";

/// One issue observed in one namespace: the issue observer's key.
///
/// Its identity is the issue's [`Address`], so every spelling of one issue
/// is one observation subject with one record. Its fields are private
/// because it keys maps: [`IssueKey::new`] is the only way to make one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IssueKey {
    namespace: String,
    address: Address,
}

impl IssueKey {
    /// The key for an issue address; any other address is refused.
    ///
    /// It checks the whole shape the accessors read (a forge, a repository,
    /// a number, a record name and a stored `(service, scope)`), so the
    /// accessors below cannot panic. The address grammar already puts an
    /// issue under a repository under a forge; this check states it here.
    pub fn new(namespace: impl Into<String>, address: Address) -> Result<Self, String> {
        if address.kind() != Kind::Issue {
            return Err(format!("{address} is not an issue"));
        }
        if address.get(Kind::Forge).is_none()
            || address.get(Kind::Repo).is_none()
            || address.number().is_none()
            || record_name(&address).is_none()
            || stored_service_scope(&address).is_none()
        {
            return Err(format!("{address} is not an issue under a forge repository"));
        }
        Ok(Self { namespace: namespace.into(), address })
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    /// The repository the issue belongs to.
    fn repository(&self) -> Address {
        self.address.parent().expect("IssueKey::new checked the repository")
    }

    /// The forge id: `github` for public GitHub.
    pub fn forge_id(&self) -> &str {
        self.address.get(Kind::Forge).expect("IssueKey::new checked the forge")
    }

    /// The repository's `owner/repo`, in its forge's case.
    pub fn repository_path(&self) -> &str {
        self.address.get(Kind::Repo).expect("IssueKey::new checked the repository")
    }

    pub fn number(&self) -> u64 {
        self.address.number().expect("IssueKey::new checked the number")
    }

    /// The name of the record that observes this issue.
    pub(crate) fn record_name(&self) -> String {
        record_name(&self.address).expect("IssueKey::new checked the record name")
    }

    /// The `(service, scope)` its record spec stores.
    pub(crate) fn stored_service_scope(&self) -> (String, String) {
        stored_service_scope(&self.address).expect("IssueKey::new checked the stored spelling")
    }
}

#[async_trait]
pub trait IssueObservationSource: Send + Sync {
    async fn observe(&self, subject: &IssueKey) -> Result<IssueStatus, String>;

    /// [`Self::observe`], read from the forge now, whatever is kept of an earlier read.
    async fn observe_afresh(&self, subject: &IssueKey) -> Result<IssueStatus, String> {
        self.observe(subject).await
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IssueRefreshCadence {
    pub state: Duration,
    pub freshness_demanded: Duration,
    pub stale_after: Duration,
}

impl Default for IssueRefreshCadence {
    fn default() -> Self {
        Self { state: Duration::from_secs(90), freshness_demanded: Duration::from_secs(10), stale_after: Duration::from_secs(180) }
    }
}

struct ActiveRefresh {
    demands: HashMap<uuid::Uuid, Option<DateTime<Utc>>>,
    schedule: Schedule,
    task: JoinHandle<()>,
}

/// The records the issue observer reads and writes, in the one namespace this home serves.
#[derive(Clone)]
pub struct IssueObserverReads {
    pub namespace: String,
    /// Read and written by name; listed only for the sweeps of this home's records nothing demands.
    pub issues: Arc<dyn KindListed<Issue>>,
    pub ownership: SourceOwnership,
}

#[derive(Clone)]
pub struct IssueRefresher {
    inner: Arc<IssueRefresherInner>,
}

struct IssueRefresherInner {
    reads: IssueObserverReads,
    authority: String,
    source: Arc<dyn IssueObservationSource>,
    cadence: IssueRefreshCadence,
    active: Mutex<HashMap<IssueKey, ActiveRefresh>>,
    /// Set once the daemon stops: no refresh is started after.
    stopped: std::sync::atomic::AtomicBool,
    observation_errors: Mutex<HashMap<IssueKey, String>>,
    announcing: Announcing,
    engine: EngineObservers,
}

impl IssueRefresher {
    pub fn new(
        reads: IssueObserverReads,
        authority: String,
        source: Arc<dyn IssueObservationSource>,
        cadence: IssueRefreshCadence,
    ) -> Self {
        Self {
            inner: Arc::new(IssueRefresherInner {
                reads,
                authority,
                source,
                cadence,
                active: Mutex::new(HashMap::new()),
                stopped: std::sync::atomic::AtomicBool::new(false),
                observation_errors: Mutex::new(HashMap::new()),
                announcing: Announcing::default(),
                engine: EngineObservers::default(),
            }),
        }
    }

    pub fn stale_after(&self) -> Duration {
        self.inner.cadence.stale_after
    }

    /// The engine's observation records, which composition installs.
    pub fn engine(&self) -> &EngineObservers {
        &self.inner.engine
    }

    /// Deletes this home's records nothing demands: under the engine, records outlive a restart
    /// and their demand returns within one lease, after which the rest are orphans.
    pub async fn sweep_undemanded(&self) -> Result<(), String> {
        if self.inner.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let reads = &self.inner.reads;
        let namespace = &reads.namespace;
        for record in reads.issues.local(namespace).await.map_err(|error| error.to_string())? {
            // Demand is admitted under this lock before its record is written, so holding it
            // across the delete keeps a newly demanded issue's record.
            let active = self.inner.active.lock().await;
            if active.keys().any(|subject| &subject.namespace == namespace && subject.record_name() == record.metadata.name) {
                continue;
            }
            match reads.issues.delete(namespace, &record.metadata.name).await {
                Ok(_) | Err(flotilla_resources::ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
            drop(active);
        }
        Ok(())
    }

    pub async fn observation_error(&self, subject: &IssueKey) -> Option<String> {
        self.inner.observation_errors.lock().await.get(subject).cloned()
    }

    /// Refresh a claim-time observation even before Landing has armed its
    /// standing leaf subscriptions.
    pub async fn refresh_once(&self, subject: &IssueKey) -> Result<(), String> {
        let name = subject.record_name();
        if !self.owns_record(subject, false).await? {
            return Ok(());
        }
        let status = match self.inner.source.observe(subject).await {
            Ok(status) => status,
            Err(error) => {
                self.inner.engine.failed(KIND, &name).await;
                return Err(error);
            }
        };
        self.publish(subject, &name, status, true, false).await
    }

    /// Ends every refresh, as the daemon's process ends: its loops write the store, and none may
    /// outlive the daemon whose store it is.
    pub async fn stop(&self) {
        self.inner.stopped.store(true, std::sync::atomic::Ordering::Release);
        for (_, refresh) in self.inner.active.lock().await.drain() {
            refresh.task.abort();
        }
    }

    pub async fn demand(&self, subscription_id: uuid::Uuid, subject: IssueKey, freshness: Option<DateTime<Utc>>) -> Result<(), String> {
        // The record is first written by the refresh loop spawned below, after the subject is in
        // `active`; `sweep_undemanded` relies on that order.
        let mut active = self.inner.active.lock().await;
        if let Some(refresh) = active.get_mut(&subject) {
            refresh.demands.insert(subscription_id, freshness);
            if freshness.is_some() {
                refresh.schedule.read_now();
            }
            return Ok(());
        }
        if self.inner.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let this = self.clone();
        let task_subject = subject.clone();
        let task = tokio::spawn(async move { this.refresh_loop(task_subject).await });
        active.insert(subject, ActiveRefresh { demands: HashMap::from([(subscription_id, freshness)]), schedule: Schedule::new(), task });
        Ok(())
    }

    pub async fn release(&self, subscription_id: uuid::Uuid) {
        let mut active = self.inner.active.lock().await;
        let empty = active
            .iter_mut()
            .filter_map(|(subject, refresh)| {
                refresh.demands.remove(&subscription_id);
                refresh.demands.is_empty().then_some(subject.clone())
            })
            .collect::<Vec<_>>();
        let stopped =
            empty.into_iter().filter_map(|subject| active.remove(&subject).map(|refresh| (subject, refresh.task))).collect::<Vec<_>>();
        drop(active);

        for (subject, task) in stopped {
            task.abort();
            let _ = task.await;
            let active = self.inner.active.lock().await;
            if active.contains_key(&subject) {
                continue;
            }
            self.inner.observation_errors.lock().await.remove(&subject);
            let records = &self.inner.reads.issues;
            let name = subject.record_name();
            let result = match records.get(&subject.namespace, &name).await {
                Ok(record) if record.spec.observing_authority == self.inner.authority => {
                    records.delete(&subject.namespace, &name).await.map(drop)
                }
                Ok(_) | Err(flotilla_resources::ResourceError::NotFound { .. }) => Ok(()),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                if !matches!(error, flotilla_resources::ResourceError::NotFound { .. }) {
                    tracing::warn!(issue = %subject.address(), %error, "garbage collect undemanded issue failed");
                }
            }
            drop(active);
        }
    }

    /// An event says that an issue changed: it is read after the event where it is followed.
    pub(crate) async fn event_arrived(&self, event: &ForgeEvent) {
        if event.subject.kind() != Kind::Issue {
            return;
        }
        self.inner.announcing.heard(&event.subject);
        // One daemon can follow the issue in several namespaces, which no event names.
        for (_, refresh) in self.inner.active.lock().await.iter_mut().filter(|(subject, _)| subject.address() == &event.subject) {
            refresh.schedule.event(event.changed);
        }
    }

    /// Events were lost, and which is not known: every issue followed is read once.
    pub(crate) async fn events_missed(&self) {
        self.read_followed_afresh(|_| true).await;
    }

    /// No event arrives from now on: every issue followed is read once, and then as often as
    /// without events.
    pub(crate) async fn events_stopped(&self) {
        self.inner.announcing.clear();
        self.read_followed_afresh(|_| true).await;
    }

    async fn read_followed_afresh(&self, wanted: impl Fn(&IssueKey) -> bool) {
        for (_, refresh) in self.inner.active.lock().await.iter_mut().filter(|(subject, _)| wanted(subject)) {
            refresh.schedule.read_afresh();
        }
    }

    /// Waits until `subject` is to be read; None once nothing demands it.
    async fn next_read(&self, subject: &IssueKey) -> Option<Due> {
        loop {
            let (next, wake) = {
                let mut active = self.inner.active.lock().await;
                let schedule = &mut active.get_mut(subject)?.schedule;
                if let Some(due) = schedule.take() {
                    return Some(due);
                }
                (schedule.next(), Arc::clone(&schedule.wake))
            };
            tokio::select! {
                () = async { match next { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {}
                () = wake.notified() => {}
            }
        }
    }

    async fn schedule_next(&self, subject: &IssueKey, outcome: Result<(), &Due>, delay: Duration) {
        if let Some(refresh) = self.inner.active.lock().await.get_mut(subject) {
            match outcome {
                Ok(()) => refresh.schedule.answered(delay),
                Err(due) => refresh.schedule.failed(due, delay),
            }
        }
    }

    /// How long until `subject`, now observed as `status`, is read again without an event.
    async fn cadence_after(&self, subject: &IssueKey, status: &IssueStatus) -> Duration {
        let demands = self.inner.active.lock().await.get(subject).map(|refresh| refresh.demands.values().flatten().copied().collect());
        let demands: Vec<DateTime<Utc>> = demands.unwrap_or_default();
        let cadence = if demands.is_empty() { self.inner.cadence.state } else { self.inner.cadence.freshness_demanded };
        if demands.iter().any(|demanded| status.state.observed_at < *demanded) {
            cadence
        } else {
            self.inner.announcing.slowed(&subject.repository(), cadence)
        }
    }

    /// Takes a regular read's `status` of a repository whose events are known to arrive. A change
    /// it shows that no event said is of an event that was lost: from here the repository is read
    /// as often as without events, everything followed of it once now, until one arrives again.
    async fn judge_announced(&self, subject: &IssueKey, held: Option<&IssueStatus>, status: &IssueStatus) {
        // An event still to be answered, which may have arrived as the read ran, may have said it.
        if self.inner.active.lock().await.get(subject).is_none_or(|refresh| refresh.schedule.awaiting()) {
            return;
        }
        let repository = subject.repository();
        // GitHub sends no event about some changes that move the update time.
        let changed = held.is_some_and(|held| {
            held.state.value.is_some()
                && (held.state.value != status.state.value
                    || held.title.value != status.title.value
                    || held.labels.value != status.labels.value
                    || held.assignees.value != status.assignees.value)
        });
        if changed && self.inner.announcing.contains(&repository) {
            tracing::warn!(issue = %subject.address(), "an issue changed and no event said so; its repository is read as often as without events");
            self.inner.announcing.lost(&repository);
            self.read_followed_afresh(|other| other != subject && other.repository() == repository).await;
        }
    }

    #[cfg(test)]
    pub async fn active_demands(&self) -> usize {
        self.inner.active.lock().await.values().map(|refresh| refresh.demands.len()).sum()
    }

    async fn refresh_loop(&self, subject: IssueKey) {
        let record_name = subject.record_name();
        let state = self.inner.cadence.state;
        while let Some(due) = self.next_read(&subject).await {
            match self.owns_record(&subject, true).await {
                Ok(false) => {
                    self.schedule_next(&subject, Ok(()), state).await;
                    continue;
                }
                Err(error) => {
                    self.inner.observation_errors.lock().await.insert(subject.clone(), error);
                    self.schedule_next(&subject, Err(&due), state).await;
                    continue;
                }
                Ok(true) => {}
            }
            let afresh = due.changed().is_some() || due.after().is_some();
            let read = if afresh { self.inner.source.observe_afresh(&subject).await } else { self.inner.source.observe(&subject).await };
            match read {
                Ok(status) => {
                    let demanded =
                        self.inner.active.lock().await.get(&subject).is_some_and(|refresh| refresh.demands.values().any(Option::is_some));
                    if !afresh {
                        let held = self.inner.reads.issues.get(&subject.namespace, &record_name).await.ok();
                        self.judge_announced(&subject, held.and_then(|held| held.status).as_ref(), &status).await;
                    }
                    let heartbeat = demanded || due.changed().is_some();
                    let published = self.publish(&subject, &record_name, status.clone(), heartbeat, true).await;
                    let delay = self.cadence_after(&subject, &status).await;
                    if let Err(error) = published {
                        tracing::warn!(issue = %subject.address(), %error, "publish issue observation failed");
                        self.inner.observation_errors.lock().await.insert(subject.clone(), error);
                        self.schedule_next(&subject, Err(&due), delay.min(state)).await;
                    } else {
                        self.inner.observation_errors.lock().await.remove(&subject);
                        self.schedule_next(&subject, Ok(()), delay).await;
                    }
                }
                Err(error) => {
                    self.inner.observation_errors.lock().await.insert(subject.clone(), error.clone());
                    self.inner.engine.failed(KIND, &record_name).await;
                    tracing::warn!(issue = %subject.address(), %error, "issue observation failed");
                    self.schedule_next(&subject, Err(&due), state).await;
                }
            }
        }
    }

    async fn owns_record(&self, subject: &IssueKey, allow_takeover: bool) -> Result<bool, String> {
        let (service, scope) = subject.stored_service_scope();
        let source = flotilla_protocol::IssueSource { service, scope };
        if let Some(owner) = crate::forge_observation::source_owner(&self.inner.reads.ownership, &subject.namespace, &source).await? {
            if owner.to_string() != self.inner.authority {
                return Ok(false);
            }
            let name = subject.record_name();
            self.get_or_create_record(subject, &name).await?;
            return Ok(true);
        }
        let name = subject.record_name();
        let records = &self.inner.reads.issues;
        // A former owner may retain its local copy. Status-less copies rank
        // last; observed copies rank by freshness, then authority, with local
        // preference only when both observation time and authority tie exactly.
        let record = flotilla_resources::pick_replica_read(
            records.get_all(&subject.namespace, &name).await.map_err(|error| error.to_string())?,
            |item| (&item.object, matches!(item.provenance, ResourceProvenance::Local)),
        );
        let Some(record) = record else {
            let created = self.get_or_create_record(subject, &name).await?;
            return Ok(created.spec.observing_authority == self.inner.authority);
        };
        if record.object.spec.observing_authority == self.inner.authority {
            return Ok(matches!(record.provenance, ResourceProvenance::Local));
        }
        if !allow_takeover {
            return Ok(false);
        }
        let observed_at =
            record.object.status.as_ref().map_or(record.object.metadata.creation_timestamp, |status| status.state.observed_at);
        let takeover_after =
            chrono::Duration::from_std(self.inner.cadence.stale_after.saturating_mul(2)).map_err(|error| error.to_string())?;
        if flotilla_resources::clock::now().signed_duration_since(observed_at) <= takeover_after {
            return Ok(false);
        }
        let mut spec = record.object.spec.clone();
        spec.observing_authority = self.inner.authority.clone();
        // A former owner can keep its local record while another host owns a
        // fresher replica. Reclaim through that local record when it exists.
        let result = match records.get(&subject.namespace, &name).await {
            Ok(existing) if existing.spec.observing_authority == self.inner.authority => Ok(existing),
            Ok(existing) => {
                records.update(&subject.namespace, &InputMeta::from(&existing.metadata), &existing.metadata.resource_version, spec).await
            }
            Err(flotilla_resources::ResourceError::NotFound { .. }) => {
                // A single conditional create claims a local copy, so an
                // interruption cannot strand a foreign shadow.
                records.create(&subject.namespace, &InputMeta::builder().name(name).build(), spec).await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(_) => Ok(true),
            Err(flotilla_resources::ResourceError::Conflict { .. }) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn publish(
        &self,
        subject: &IssueKey,
        name: &str,
        status: IssueStatus,
        heartbeat: bool,
        allow_takeover: bool,
    ) -> Result<(), String> {
        if !self.owns_record(subject, allow_takeover).await? {
            return Ok(());
        }
        let records = &self.inner.reads.issues;
        let current = records.get(&subject.namespace, name).await.map_err(|error| error.to_string())?;
        if current.spec.observing_authority != self.inner.authority {
            return Ok(());
        }
        let stale_after = chrono::Duration::from_std(self.inner.cadence.stale_after).map_err(|error| error.to_string())?;
        if !heartbeat
            && current.status.as_ref().is_some_and(|current| {
                observed_values_equal(current, &status)
                    && flotilla_resources::clock::now().signed_duration_since(current.state.observed_at) < stale_after
            })
        {
            return Ok(());
        }
        records
            .set_status(&subject.namespace, name, &current.metadata.resource_version, &status)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    async fn get_or_create_record(&self, subject: &IssueKey, name: &str) -> Result<flotilla_resources::ResourceObject<Issue>, String> {
        let records = &self.inner.reads.issues;
        match records.get(&subject.namespace, name).await {
            Ok(current) => Ok(current),
            Err(flotilla_resources::ResourceError::NotFound { .. }) => {
                let (service, scope) = subject.stored_service_scope();
                let spec = IssueSpec::builder()
                    .service(service)
                    .scope(scope)
                    .number(subject.number())
                    .observing_authority(self.inner.authority.clone())
                    .build();
                match records.create(&subject.namespace, &InputMeta::builder().name(name.to_string()).build(), spec).await {
                    Ok(created) => Ok(created),
                    Err(flotilla_resources::ResourceError::Conflict { .. }) => {
                        records.get(&subject.namespace, name).await.map_err(|error| error.to_string())
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

fn observed_values_equal(left: &IssueStatus, right: &IssueStatus) -> bool {
    left.state.value == right.state.value && left.labels.value == right.labels.value && left.updated_at.value == right.updated_at.value
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flotilla_provisioning_testkit::{replicate_home, EngineReads, ENGINE_NAMESPACE as NS};
    use flotilla_resources::{Observation, ObservedIssueState};

    use super::*;
    use crate::test_support::ownership;
    use flotilla_change_request::ChangedPart;

    /// The issue observer at `engine`'s home, writing as `authority`.
    fn refresher(engine: &EngineReads, authority: &str, source: Arc<dyn IssueObservationSource>) -> IssueRefresher {
        let reads = IssueObserverReads { namespace: NS.into(), issues: engine.listed(), ownership: ownership(engine) };
        IssueRefresher::new(reads, authority.into(), source, IssueRefreshCadence::default())
    }

    /// Issue `subject` observed at `home`, received at `here`.
    async fn observed_elsewhere(home: &str, here: &EngineReads, subject: &IssueKey) {
        let at = flotilla_resources::clock::now();
        let elsewhere = EngineReads::open(home);
        let records = elsewhere.keyed::<Issue>();
        let spec = IssueSpec::builder()
            .service(subject.stored_service_scope().0)
            .scope(subject.stored_service_scope().1)
            .number(subject.number())
            .observing_authority(home.to_string())
            .build();
        let name = subject.record_name();
        let created = records.create(NS, &InputMeta::builder().name(name.clone()).build(), spec).await.expect("create issue");
        let status = IssueStatus {
            title: Default::default(),
            assignees: Default::default(),
            state: Observation::known(ObservedIssueState::Open, at),
            labels: Observation::known(vec![], at),
            updated_at: Observation::known(at, at),
        };
        records.set_status(NS, &name, &created.metadata.resource_version, &status).await.expect("status");
        replicate_home(&elsewhere.service, home, &here.service);
    }

    struct CountingSource(Arc<AtomicUsize>);

    #[async_trait]
    impl IssueObservationSource for CountingSource {
        async fn observe(&self, _subject: &IssueKey) -> Result<IssueStatus, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let now = flotilla_resources::clock::now();
            Ok(IssueStatus {
                title: Default::default(),
                assignees: Default::default(),
                state: Observation::known(ObservedIssueState::Open, now),
                labels: Observation::known(vec!["ready".into()], now),
                updated_at: Observation::known(now, now),
            })
        }
    }

    fn subject() -> IssueKey {
        let address = flotilla_resources::address::stored_issue_address("github.com", "flotilla-org/flotilla", 2052, &[]).expect("address");
        IssueKey::new("flotilla", address).expect("issue key")
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_foreign_authority_is_not_refreshed() {
        let engine = EngineReads::open("reader");
        let records = engine.keyed::<Issue>();
        let subject = subject();
        let name = subject.record_name();
        observed_elsewhere("owner", &engine, &subject).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let refresher = refresher(&engine, "reader", Arc::new(CountingSource(calls.clone())));
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject, None).await.expect("demand");
        let hint = flotilla_address::Address::issue(&flotilla_address::Forge::github(), "flotilla-org/flotilla", 2052).expect("hint");
        refresher.event_arrived(&ForgeEvent { subject: hint, changed: ChangedPart::Anything, head_branch: None }).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        refresher.release(demand).await;
        assert_eq!(records.get_read(NS, &name).await.expect("foreign record preserved").object.spec.observing_authority, "owner");
    }

    #[derive(Debug, Default)]
    struct RecordedFailures(std::sync::Mutex<Vec<(String, String)>>);

    #[async_trait]
    impl flotilla_resources::engine_records::ObservationFailures for RecordedFailures {
        async fn failing(&self, kind: &str, name: &str) -> Result<(), String> {
            self.0.lock().expect("failures").push((kind.to_owned(), name.to_owned()));
            Ok(())
        }
    }

    struct FailingSource;

    #[async_trait]
    impl IssueObservationSource for FailingSource {
        async fn observe(&self, _subject: &IssueKey) -> Result<IssueStatus, String> {
            Err("unavailable".into())
        }
    }

    // Behaviour (age as a judgement): under the engine, the observer records a failed read on its
    // record, from its refresh loop and from a claim-time refresh alike.
    #[tokio::test(start_paused = true)]
    async fn under_the_engine_a_failed_read_is_recorded() {
        let engine = EngineReads::open("authority");
        let refresher = refresher(&engine, "authority", Arc::new(FailingSource));
        let failures = Arc::new(RecordedFailures::default());
        refresher.engine().install(failures.clone()).expect("engine");
        let subject = subject();
        assert!(refresher.refresh_once(&subject).await.is_err());
        assert_eq!(failures.0.lock().expect("failures").as_slice(), [("Issue".to_owned(), subject.record_name())]);
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject.clone(), Some(flotilla_resources::clock::now())).await.expect("demand");
        tokio::time::timeout(Duration::from_secs(1), async {
            while failures.0.lock().expect("failures").len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the refresh loop's failed read is recorded");
        refresher.release(demand).await;
    }

    // Behaviour: the sweep deletes this home's records nothing demands, and keeps a demanded one.
    #[tokio::test(start_paused = true)]
    async fn the_sweep_keeps_demanded_records_and_deletes_the_rest() {
        let engine = EngineReads::open("authority");
        let refresher = refresher(&engine, "authority", Arc::new(FailingSource));
        refresher.engine().install(Arc::new(RecordedFailures::default())).expect("engine");
        let records = engine.keyed::<Issue>();
        let demanded = subject();
        let orphan = IssueKey::new(
            "flotilla",
            flotilla_resources::address::stored_issue_address("github.com", "flotilla-org/flotilla", 9, &[]).expect("address"),
        )
        .expect("issue key");
        for key in [&demanded, &orphan] {
            let spec = IssueSpec::builder()
                .service(key.stored_service_scope().0)
                .scope(key.stored_service_scope().1)
                .number(key.number())
                .observing_authority("authority".into())
                .build();
            records.create(NS, &InputMeta::builder().name(key.record_name()).build(), spec).await.expect("record");
        }
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, demanded.clone(), None).await.expect("demand");
        refresher.sweep_undemanded().await.expect("sweep");
        let left: Vec<_> = engine.listed::<Issue>().local(NS).await.expect("list").into_iter().map(|record| record.metadata.name).collect();
        assert_eq!(left, [demanded.record_name()]);
        refresher.release(demand).await;
    }
}
