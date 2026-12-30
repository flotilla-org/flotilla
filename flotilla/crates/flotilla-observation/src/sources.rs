use async_trait::async_trait;
use chrono::Utc;
use flotilla_change_request::{
    observation::{ChangeRequestKey, ChangeRequestObservationSource},
    BoundObservations, ChangeRequestTracker, ChangedPart, MergeCheck,
};
use flotilla_issue_tracker::IssueProvider;
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::address::{issue_reference_address, subject_address, GITHUB_FORGE_ID};
use flotilla_resources::{
    active_change_request_subjects,
    convoy_reads::{self, ConvoyRead},
    lifecycle_reads::LifecycleReads,
    select_change_requests, ChangeRequest, CredentialConsumer, CredentialSpec, Forge, ObservedChangeRequestState, Repository,
    RepositorySpec,
};
use flotilla_store::{kind_ports::KindListed, StoreQuery};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;
/// Namespace, service, repository and the credential that reads it.
type ObservationScope = (String, String, String, Option<String>);
const OBSERVATION_CACHE_FALLBACK_DELAY: Duration = Duration::from_secs(9);

fn forge_service_matches(service_url: &str, service: &str) -> bool {
    service_url.split_once("://").is_some_and(|(_, authority)| authority.trim_end_matches('/').eq_ignore_ascii_case(service))
}

/// Whether a change-request subject belongs to this repository. Subjects of a
/// Forge-identity repository name its Forge definition (`forge_ref`); other
/// repositories' subjects name the forge's web authority.
fn repository_observes_subject(spec: &RepositorySpec, service: &str, scope: &str) -> bool {
    let forge_ref = match spec.identity() {
        flotilla_resources::RepositoryIdentity::Forge { forge_ref, .. } => Some(forge_ref.as_str()),
        _ => None,
    };
    spec.forge().is_some_and(|forge| {
        forge.repository == scope && (forge_ref == Some(service) || forge_service_matches(&forge.service_url, service))
    })
}

#[derive(bon::Builder)]
struct CachedObservation {
    begun_at: tokio::time::Instant,
    expires_at: tokio::time::Instant,
    queried: BTreeSet<u64>,
    next_history_start: usize,
    result: Result<BoundObservations, ObservationError>,
}

/// What answers an observation.
#[derive(Clone, Copy)]
enum Read {
    /// The repository's last read while it is held, if it began after the instant given.
    Shared { after: Option<tokio::time::Instant> },
    /// A read of the repository made now.
    Fresh,
    /// A read of the subject alone made now, as far as an event says it changed.
    Change(ChangedPart),
}

impl CachedObservation {
    /// Puts `read`, a later read of `number` alone, in place of this one's answer for it.
    fn put(&mut self, number: u64, read: &Result<flotilla_resources::ChangeRequestStatus, ObservationError>) {
        let Ok(statuses) = &mut self.result else { return };
        match read {
            Ok(status) if self.queried.contains(&number) => {
                statuses.insert(number, Ok(status.clone()));
            }
            // What was read before the event no longer answers for it.
            _ => {
                statuses.remove(&number);
                self.queried.remove(&number);
            }
        }
    }

    // A classified quota can affect every subject even when encountered in
    // one history page. This repository's cache pauses all its subjects,
    // including successful entries in an Ok batch; other scopes are independent.
    // Cached hard errors keep their per-subject refusal during this cooldown.
    fn rate_limit_error(&self) -> Option<&ObservationError> {
        observation_rate_limit_error(&self.result)
    }
}

// Header deadlines use UTC; translate their remaining duration once into a
// monotonic cache TTL. Completion and Landing still compare the original UTC
// deadline. Expired headers retain the ordinary short cache TTL to avoid a burst
// of simultaneous fresh claims, without advertising a fabricated forge reset.
fn observation_cache_delay(retry_at: Option<chrono::DateTime<Utc>>, now: chrono::DateTime<Utc>) -> Duration {
    retry_at
        .and_then(|retry_at| retry_at.signed_duration_since(now).to_std().ok())
        .filter(|delay| !delay.is_zero())
        .unwrap_or(OBSERVATION_CACHE_FALLBACK_DELAY)
}

fn observation_rate_limit_error(result: &Result<BoundObservations, ObservationError>) -> Option<&ObservationError> {
    match result {
        Err(error) => error.retry_at().map(|_| error),
        // Latest reset controls the entire scope. Lowest subject number breaks ties,
        // keeping diagnostics stable across HashMap insertion/iteration orders.
        Ok(statuses) => statuses
            .iter()
            .filter_map(|(number, status)| {
                let error = status.as_ref().err()?;
                Some((error.retry_at()?, std::cmp::Reverse(*number), error))
            })
            .max_by_key(|(deadline, number, _)| (*deadline, *number))
            .map(|(_, _, error)| error),
    }
}

// Timed observations (and successes) inherit the controlling scope deadline on
// both the initial read and cache hits, so Completion and Landing cannot shorten
// the wait. Hard refusals and untimed limits keep their original diagnostics.
fn observation_during_cooldown(
    result: &Result<BoundObservations, ObservationError>,
    number: u64,
    controlling: &ObservationError,
) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
    if let Ok(statuses) = result {
        if let Some(Err(error)) = statuses.get(&number) {
            if error.retry_at().is_none() {
                return Err(error.clone());
            }
        }
    }
    Err(controlling.clone())
}

/// The records a change request observation reads to resolve what it observes.
#[derive(Clone)]
pub struct ChangeRequestSourceReads {
    pub change_requests: Arc<dyn KindListed<ChangeRequest>>,
    pub repositories: Arc<dyn KindListed<Repository>>,
    pub convoys: Arc<dyn LifecycleReads>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub credentials: Arc<dyn KindListed<CredentialSpec>>,
}

/// Cached change-request observations resolved through a host query port.
pub struct ProviderChangeRequestObservationSource {
    reads: ChangeRequestSourceReads,
    query_port: Arc<dyn ChangeRequestQueryPort>,
    cache: Mutex<HashMap<ObservationScope, Arc<Mutex<Option<CachedObservation>>>>>,
    warned_missing_identity: Mutex<HashSet<(String, String)>>,
}

#[async_trait]
/// Host-owned resolution of a repository's forge-neutral tracker.
pub trait ChangeRequestQueryPort: Send + Sync {
    async fn discover_repository_change_request(
        &self,
        namespace: &str,
        repository: &RepositorySpec,
    ) -> Result<Arc<dyn ChangeRequestTracker>, String>;

    /// The credential `scope` of `service` is read with, where it is not the host's login. An
    /// answer, refusal or limit is that credential's alone.
    async fn reading_credential(&self, _namespace: &str, _service: &str, _scope: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Git's judgement of `repository`'s change requests' merges, made in this host's clone of
    /// it, for trackers whose forge leaves conflicts ambiguous. It finds the clone only when
    /// asked; with none here it judges nothing.
    fn merge_check(&self, repository: &RepositorySpec) -> Arc<dyn MergeCheck>;
}

/// Issue observations resolved from declared forge identities and convoy references.
pub struct ProviderIssueObservationSource {
    pub forges: Arc<dyn KindListed<Forge>>,
    pub convoys: Arc<dyn LifecycleReads>,
    pub query_port: Arc<dyn IssueQueryPort>,
}

#[async_trait]
/// Host-owned source-addressed issue provider resolution.
pub trait IssueQueryPort: Send + Sync {
    async fn provider_for_source(&self, source: &flotilla_protocol::IssueSource) -> Result<Arc<dyn IssueProvider>, String>;

    async fn fetch_issue_by_ref(&self, reference: &flotilla_protocol::IssueRef) -> Result<flotilla_protocol::Issue, String> {
        self.provider_for_source(&reference.source).await?.fetch_by_id(reference).await
    }

    /// [`Self::fetch_issue_by_ref`], read from the forge now.
    async fn fetch_issue_by_ref_afresh(&self, reference: &flotilla_protocol::IssueRef) -> Result<flotilla_protocol::Issue, String> {
        self.provider_for_source(&reference.source).await?.fetch_by_id_afresh(reference).await
    }
}

/// The issue source a subject is read from: its forge's declared HTTPS
/// root, or public GitHub for the built-in `github` forge.
fn issue_source_for_subject(
    subject: &crate::issue_observer::IssueKey,
    forges: &[flotilla_resources::ForgeSpec],
) -> Result<flotilla_protocol::IssueSource, String> {
    let service = match forges.iter().find(|forge| forge.forge_id == subject.forge_id()) {
        Some(forge) => forge.https_url.clone(),
        None if subject.forge_id() == GITHUB_FORGE_ID => "https://github.com".to_string(),
        None => return Err(format!("issue forge `{}` has no Forge declaration", subject.forge_id())),
    };
    Ok(flotilla_protocol::IssueSource { service, scope: subject.repository_path().to_string() })
}

#[async_trait]
impl crate::issue_observer::IssueObservationSource for ProviderIssueObservationSource {
    #[tracing::instrument(name = "issue_observer_read", skip_all)]
    async fn observe(&self, subject: &crate::issue_observer::IssueKey) -> Result<flotilla_resources::IssueStatus, String> {
        self.read(subject, false).await
    }

    #[tracing::instrument(name = "issue_event_read", skip_all)]
    async fn observe_afresh(&self, subject: &crate::issue_observer::IssueKey) -> Result<flotilla_resources::IssueStatus, String> {
        self.read(subject, true).await
    }
}

impl ProviderIssueObservationSource {
    async fn read(&self, subject: &crate::issue_observer::IssueKey, afresh: bool) -> Result<flotilla_resources::IssueStatus, String> {
        let forges = self
            .forges
            .definitions(subject.namespace())
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|forge| forge.spec)
            .collect::<Vec<_>>();
        let fallback =
            flotilla_protocol::IssueRef { source: issue_source_for_subject(subject, &forges)?, id: subject.number().to_string() };
        let reference = self
            .convoys
            .convoys()?
            .every()?
            .records
            .into_iter()
            .flat_map(|convoy| convoy.issues().cloned().collect::<Vec<_>>())
            .map(|issue| issue.reference)
            .find(|reference| issue_reference_address(reference, &forges).is_ok_and(|address| &address == subject.address()))
            .unwrap_or(fallback);
        let issue = if afresh {
            self.query_port.fetch_issue_by_ref_afresh(&reference).await?
        } else {
            self.query_port.fetch_issue_by_ref(&reference).await?
        };
        let observed_at = flotilla_resources::clock::now();
        Ok(flotilla_resources::IssueStatus {
            title: flotilla_resources::Observation::known(issue.title, observed_at),
            assignees: flotilla_resources::Observation::known(issue.assignees, observed_at),
            state: flotilla_resources::Observation::known(
                match issue.state {
                    flotilla_protocol::IssueState::Open => flotilla_resources::ObservedIssueState::Open,
                    flotilla_protocol::IssueState::Closed => flotilla_resources::ObservedIssueState::Closed,
                },
                observed_at,
            ),
            labels: flotilla_resources::Observation::known(issue.labels, observed_at),
            updated_at: flotilla_resources::Observation::known(issue.as_of, observed_at),
        })
    }
}

struct BoundConvoyCredentialRefs {
    numbers: BTreeSet<u64>,
    credentials_by_number: BTreeMap<u64, BTreeSet<String>>,
}

fn convoy_change_request_credential_refs(
    convoy: &ConvoyRead,
    requested: &ChangeRequestKey,
    forges: &[flotilla_resources::ForgeSpec],
) -> Result<BoundConvoyCredentialRefs, String> {
    let bound_numbers = active_change_request_subjects(convoy)
        .into_iter()
        .filter(|bound| {
            bound.kind == flotilla_protocol::SubjectKind::ChangeRequest
                && match subject_address(bound, forges) {
                    Ok(address) => address.parent() == Some(requested.repository()),
                    Err(error) => {
                        tracing::debug!(convoy = %convoy.name(), %error, "bound change request subject has no address; no credentials bound");
                        false
                    }
                }
        })
        .filter_map(|bound| bound.id.parse().ok())
        .collect::<BTreeSet<_>>();
    let refs = convoy.workflow().vessels.iter().flat_map(|vessel| &vessel.credential_refs).cloned().collect::<BTreeSet<_>>();
    let by_number = bound_numbers.iter().map(|number| (*number, refs.clone())).collect();
    Ok(BoundConvoyCredentialRefs { numbers: bound_numbers, credentials_by_number: by_number })
}

impl ProviderChangeRequestObservationSource {
    pub fn new(reads: ChangeRequestSourceReads, query_port: Arc<dyn ChangeRequestQueryPort>) -> Self {
        Self { reads, query_port, cache: Mutex::new(HashMap::new()), warned_missing_identity: Mutex::new(HashSet::new()) }
    }

    #[tracing::instrument(name = "pr_observer_bound_batch", skip_all)]
    async fn query_group(
        &self,
        subjects: &[ChangeRequestKey],
        subject: &ChangeRequestKey,
        read: Read,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query(subjects, subject, read).await
    }

    #[tracing::instrument(name = "pr_event_read", skip_all)]
    async fn query_change(
        &self,
        subject: &ChangeRequestKey,
        changed: ChangedPart,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query(&[], subject, Read::Change(changed)).await
    }

    async fn query(
        &self,
        subjects: &[ChangeRequestKey],
        subject: &ChangeRequestKey,
        read: Read,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        let (service, scope) = subject.stored_service_scope();
        let credential = self.query_port.reading_credential(subject.namespace(), &service, &scope).await?;
        let key = (subject.namespace().to_string(), service.clone(), scope.clone(), credential);
        let mut numbers = subjects.iter().map(ChangeRequestKey::number).collect::<BTreeSet<_>>();
        numbers.insert(subject.number());
        let records = self
            .reads
            .change_requests
            .query(
                subject.namespace(),
                &StoreQuery {
                    fields: BTreeMap::from([
                        ("spec.service".into(), service.clone()),
                        ("spec.scope".into(), scope.clone()),
                        ("spec.number".into(), subject.number().to_string()),
                    ]),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        let selected = select_change_requests(records.iter().map(|source| &source.object));
        let mut merged_numbers = BTreeSet::new();
        let mut held = None;
        for record in selected.values().filter(|record| record.spec.service == service && record.spec.scope == scope) {
            if record.spec.number == subject.number() {
                held = record.status.clone();
            }
            if let Some(status) = record.status.as_ref().filter(|status| status.state.value == Some(ObservedChangeRequestState::Merged)) {
                merged_numbers.insert(record.spec.number);
                if record.spec.number == subject.number() {
                    return Ok(status.clone());
                }
            }
        }
        let scope_cache = {
            let mut cache = self.cache.lock().await;
            Arc::clone(cache.entry(key).or_insert_with(|| Arc::new(Mutex::new(None))))
        };
        // Hold only this repository's lock through its forge read. Other
        // repositories can continue observing even when one query is slow.
        let mut cache = scope_cache.lock().await;
        // A completion read and a newly admitted subject must respect a forge
        // cooldown too. Check before discovery and regardless of the cached batch.
        if let Some(entry) = cache.as_ref().filter(|entry| tokio::time::Instant::now() < entry.expires_at) {
            if let Some(error) = entry.rate_limit_error() {
                return observation_during_cooldown(&entry.result, subject.number(), error);
            }
        }

        let repositories = self.reads.repositories.listed(subject.namespace()).await.map_err(|error| error.to_string())?;
        let repository = repositories
            .into_iter()
            .find(|repository| repository_observes_subject(&repository.object.spec, &service, &scope))
            .ok_or_else(|| format!("repository {} has no discovered change request provider", subject.repository()))?;
        let mut credential_refs_by_number = BTreeMap::<u64, BTreeSet<String>>::new();
        let convoys = convoy_reads::one_of_each(convoy_reads::live(self.reads.convoys.as_ref())?.convoys);
        let forges = self.reads.forges.definitions(subject.namespace()).await.map_err(|error| error.to_string())?;
        let forges = forges.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();
        for convoy in convoys {
            if let Some(bound) = convoy.launch.change_request().filter(|bound| bound.repository_ref == repository.object.spec.key()) {
                if let Ok(number) = bound.id.parse() {
                    numbers.insert(number);
                }
            }
            let bound = match convoy_change_request_credential_refs(&convoy, subject, &forges) {
                Ok(bound) => bound,
                Err(error) => {
                    tracing::warn!(convoy = %convoy.name(), %error, "could not resolve active change request subjects for crew identity");
                    continue;
                }
            };
            if !bound.numbers.is_empty() {
                numbers.extend(&bound.numbers);
                for (number, refs) in bound.credentials_by_number {
                    credential_refs_by_number.entry(number).or_default().extend(refs);
                }
            }
        }
        let records = self
            .reads
            .change_requests
            .query(
                subject.namespace(),
                &StoreQuery {
                    fields: BTreeMap::from([("spec.service".into(), service.clone()), ("spec.scope".into(), scope.clone())]),
                    field_values: BTreeMap::from([("spec.number".into(), numbers.iter().map(u64::to_string).collect())]),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        let selected = select_change_requests(records.iter().map(|source| &source.object));
        merged_numbers.extend(
            selected
                .values()
                .filter(|record| {
                    record.status.as_ref().is_some_and(|status| status.state.value == Some(ObservedChangeRequestState::Merged))
                })
                .map(|record| record.spec.number),
        );
        numbers.retain(|number| !merged_numbers.contains(number));
        if matches!(read, Read::Change(_)) {
            numbers.retain(|number| *number == subject.number());
        }
        let queried = numbers;
        if let Read::Shared { after } = read {
            if let Some(entry) = cache.as_ref() {
                if tokio::time::Instant::now() < entry.expires_at
                    && queried.is_subset(&entry.queried)
                    && after.is_none_or(|after| entry.begun_at >= after)
                {
                    return entry
                        .result
                        .as_ref()
                        .map_err(Clone::clone)?
                        .get(&subject.number())
                        .cloned()
                        .unwrap_or_else(|| Err(format!("change request {} was not found", subject.number()).into()));
                }
            }
        }
        // A forge that has set a limit is not asked about an event before it lifts.
        if let (Read::Change(_), Some(entry)) = (read, cache.as_ref()) {
            if let Some(error) = observation_rate_limit_error(&entry.result) {
                if tokio::time::Instant::now() < entry.expires_at {
                    return Err(error.clone());
                }
            }
        }
        let mut numbers = queried.iter().copied().collect::<Vec<_>>();
        // The provider is rediscovered per observation. Keep fair history
        // scheduling with this source's cache rather than on that provider.
        let history_start = cache.as_ref().map_or(0, |cached| cached.next_history_start) % numbers.len().max(1);
        numbers.rotate_left(history_start);
        let mut crew_logins = BTreeMap::<u64, BTreeSet<String>>::new();
        let credentials = if credential_refs_by_number.is_empty() {
            Vec::new()
        } else {
            match self.reads.credentials.listed(subject.namespace()).await {
                Ok(credentials) => credentials,
                Err(error) => {
                    tracing::warn!(%error, "could not list crew credential declarations; change request markers remain unverified");
                    Vec::new()
                }
            }
        };
        let missing_actors = credentials
            .iter()
            .filter(|credential| {
                matches!(credential.object.spec.consumer, CredentialConsumer::GithubApp { .. })
                    && credential.object.spec.consumer.github_actor_login().is_none()
            })
            .map(|credential| credential.object.metadata.name.as_str())
            .collect::<HashSet<_>>();
        self.warned_missing_identity
            .lock()
            .await
            .retain(|(namespace, name)| namespace != subject.namespace() || missing_actors.contains(name.as_str()));
        for credential in credentials {
            for (number, refs) in &credential_refs_by_number {
                if refs.contains(&credential.object.metadata.name) {
                    if let Some(login) = credential.object.spec.consumer.github_graphql_actor_login() {
                        crew_logins.entry(*number).or_default().insert(login.to_string());
                    } else if matches!(credential.object.spec.consumer, CredentialConsumer::GithubApp { .. })
                        && self
                            .warned_missing_identity
                            .lock()
                            .await
                            .insert((subject.namespace().to_string(), credential.object.metadata.name.clone()))
                    {
                        tracing::warn!(credential = %credential.object.metadata.name, "granted GitHub App credential has no actor_login; crew address markers cannot be recognized");
                    }
                }
            }
        }
        let provider = self.query_port.discover_repository_change_request(subject.namespace(), &repository.object.spec).await?;
        let crew_logins = crew_logins.into_iter().map(|(number, logins)| (number, logins.into_iter().collect())).collect();
        let merge_check = self.query_port.merge_check(&repository.object.spec);
        let begun_at = tokio::time::Instant::now();
        if let Read::Change(changed) = read {
            let number = subject.number();
            let status = provider.observe_change(number, changed, held.as_ref(), &crew_logins, Some(merge_check.as_ref())).await;
            if let Some(retry_at) = status.as_ref().err().and_then(ObservationError::retry_at) {
                let delay = observation_cache_delay(Some(retry_at), flotilla_resources::clock::now());
                // The limit is every subject's of this scope, so those read together wait with it.
                let limited = cache.take().map(|entry| entry.queried).unwrap_or_default();
                *cache = Some(
                    CachedObservation::builder()
                        .begun_at(begun_at)
                        .expires_at(tokio::time::Instant::now() + delay)
                        .queried(limited.into_iter().chain(queried).collect())
                        .next_history_start(history_start)
                        .result(status.clone().map(|_| BoundObservations::new()))
                        .build(),
                );
            } else if let Some(entry) = cache.as_mut() {
                entry.put(number, &status);
            }
            return status;
        }
        let result = provider.observe_bound(&numbers, &crew_logins, Some(merge_check.as_ref())).await;
        let delay = observation_cache_delay(
            observation_rate_limit_error(&result).and_then(ObservationError::retry_at),
            flotilla_resources::clock::now(),
        );
        let status = if let Some(error) = observation_rate_limit_error(&result) {
            observation_during_cooldown(&result, subject.number(), error)
        } else {
            result.as_ref().map_err(Clone::clone).and_then(|statuses| {
                statuses
                    .get(&subject.number())
                    .cloned()
                    .unwrap_or_else(|| Err(format!("change request {} was not found", subject.number()).into()))
            })
        };
        *cache = Some(
            CachedObservation::builder()
                .begun_at(begun_at)
                .expires_at(tokio::time::Instant::now() + delay)
                .queried(queried)
                .next_history_start((history_start + 1) % numbers.len())
                .result(result)
                .build(),
        );
        status
    }
}

#[async_trait]
impl ChangeRequestObservationSource for ProviderChangeRequestObservationSource {
    async fn observe(&self, subject: &ChangeRequestKey) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query_group(std::slice::from_ref(subject), subject, Read::Shared { after: None }).await
    }

    async fn observe_group(
        &self,
        subjects: &[ChangeRequestKey],
        subject: &ChangeRequestKey,
        after: Option<tokio::time::Instant>,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query_group(subjects, subject, Read::Shared { after }).await
    }

    async fn observe_change(
        &self,
        subject: &ChangeRequestKey,
        changed: ChangedPart,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query_change(subject, changed).await
    }

    async fn observe_for_completion(
        &self,
        subject: &ChangeRequestKey,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.query_group(std::slice::from_ref(subject), subject, Read::Fresh).await
    }
}

#[cfg(test)]
#[path = "sources_tests.rs"]
mod tests;
