//! Account access at admission (#3907): requirements resolve through grants into authorized
//! alternatives per requester, each candidate placement is checked for a credential it can use, and
//! one credential is selected per requester and stored as its binding.
//!
//! The contract is #3879 (matching), #3881 (plans), #3882 (bindings; selection amended by #3884
//! to a seeded uniform draw) and #3910's owner rulings.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_agent::{
    account_access::{AccountDeclarations, AccountProvisioners},
    adapter::{harness_binary, is_harness_binary, AgentRequirement},
};
use flotilla_protocol::{provider::ProviderAdvertisement, PlacementDecision, PlacementTargetHost};
use flotilla_resources::{
    account_access::{
        binding_name, requester_address, requester_parts, AccessName, AccountBindingSpec, AccountRecords, BindingRecord, BindingState,
        CredentialName, EpochEntry, GrantName, GrantScope, PendingBinding, Selection, UsageLimitEntry,
    },
    convoy_reads::{self, ConvoyRead},
    lifecycle_reads::LifecycleReads,
    provider_placement::match_provider,
    ConditionValue, ConvoyRepositorySpec, CredentialGrant, CredentialSpec, CrewSource, FulfilmentFacts, FulfilmentKind, FulfilmentKindSpec,
    FulfilmentRealisation, Host as ResourceHost, Repository, RepositoryKey, RepositoryTrust, ResourceObject, WorkflowTemplateSpec,
    ENVIRONMENT_PROVIDERS_CAPABILITY,
};
use flotilla_schema::{Records, State, Timestamp};
use flotilla_store::{
    kind_ports::{KindListed, KindQueried},
    StoreQuery,
};

use flotilla_resources::account_usage::{Readings, UsageReadings};

use crate::account_pace::{self, AccountPace};
use crate::agent_draw::AccountsFor;
use crate::random::RandomSource;
use crate::support::{authoritative_placement_host, placement_target_host};
use flotilla_protocol::decisions::AccountWorking;

/// The requester an alternative set belongs to: one agent crew of one vessel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requester {
    pub vessel: String,
    pub role: String,
    /// The item that declared the requirement.
    pub item: String,
    pub access: AccessName,
}

/// One authorized candidate credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The account the declaration names.
    pub account: Option<String>,
    /// Every grant authorizing it for this requester, with the scope it permits.
    pub grants: BTreeMap<GrantName, GrantScope>,
    /// The credential's current authorization epoch.
    pub epoch: u32,
    /// The binaries the credential's declaration requires where the agent runs
    /// (`placement.binaries`).
    pub binaries: BTreeSet<String>,
}

/// Authorized alternatives for one requester's requirement, with the candidates known to be
/// unusable at the placement under consideration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequesterAlternatives {
    pub requester: Requester,
    pub candidates: BTreeMap<CredentialName, Candidate>,
    pub exclusions: BTreeMap<CredentialName, String>,
}

impl RequesterAlternatives {
    /// Candidates less exclusions, in the sorted order a draw indexes.
    pub fn usable(&self) -> Vec<&CredentialName> {
        self.candidates.keys().filter(|name| !self.exclusions.contains_key(*name)).collect()
    }
}

/// What a draw reads accounts' usage from (#5046): the readings, and the reserve the weights keep.
#[derive(Clone, Copy)]
pub struct Usage<'a> {
    pub readings: &'a dyn UsageReadings,
    /// The percentage of any window an account keeps back; none keeps no reserve.
    pub reserve: Option<f64>,
}

impl Usage<'_> {
    /// No readings and no reserve: every account is on pace, as before #5046.
    pub fn none() -> Usage<'static> {
        Usage { readings: &flotilla_resources::account_usage::NoReadings, reserve: None }
    }
}

/// The readings of a draw's candidates and each one's judgement (#5046).
#[derive(Debug, Clone, Default)]
pub struct Judged {
    pub readings: Readings,
    pub paces: BTreeMap<CredentialName, AccountPace>,
}

impl Judged {
    /// Each usable candidate's weight in the draw, in [`RequesterAlternatives::usable`]'s order:
    /// an account with no reading is on pace.
    fn weights(&self, usable: &[&CredentialName]) -> Vec<f64> {
        let on_pace = AccountPace::default();
        let paces: Vec<&AccountPace> = usable.iter().map(|credential| self.paces.get(*credential).unwrap_or(&on_pace)).collect();
        account_pace::weights(&paces)
    }

    /// The judgements of `credentials`, for a draw's working.
    pub fn of<'a>(&self, credentials: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, AccountPace> {
        credentials
            .into_iter()
            .filter_map(|credential| Some((credential.to_owned(), self.paces.get(&CredentialName(credential.to_owned().into()))?.clone())))
            .filter(|(_, pace)| pace.unread || !pace.windows.is_empty())
            .collect()
    }
}

/// Reads the usage of every candidate in `alternatives` at once and judges each (#5046).
/// `newest_crews` is when each was given to the newest crew still open on it.
pub async fn judge_candidates(
    usage: Usage<'_>,
    newest_crews: &BTreeMap<CredentialName, Timestamp>,
    alternatives: &[RequesterAlternatives],
    now: Timestamp,
) -> Judged {
    let credentials = candidates_of(alternatives);
    let names: Vec<String> = credentials.iter().map(|credential| credential.0.to_string()).collect();
    let readings = if names.is_empty() { Readings::default() } else { usage.readings.readings(&names).await };
    let at = now.to_datetime().unwrap_or_else(flotilla_resources::clock::now);
    let paces = credentials
        .into_iter()
        .map(|credential| {
            let newest_crew = newest_crews.get(&credential).and_then(|given| given.to_datetime());
            let pace = account_pace::judge(&credential.0, &readings, newest_crew, at, usage.reserve);
            (credential, pace)
        })
        .collect();
    Judged { readings, paces }
}

/// [`judge_candidates`] with the crews `accounts` holds open.
async fn judge_with(
    accounts: &dyn AccountRecords,
    namespace: &str,
    usage: Usage<'_>,
    alternatives: &[RequesterAlternatives],
    now: Timestamp,
) -> Result<Judged, String> {
    let newest_crews = accounts.newest_open(namespace, &candidates_of(alternatives)).await?;
    Ok(judge_candidates(usage, &newest_crews, alternatives, now).await)
}

fn candidates_of(alternatives: &[RequesterAlternatives]) -> BTreeSet<CredentialName> {
    alternatives.iter().flat_map(|alternative| alternative.candidates.keys().cloned()).collect()
}

/// The scope a grant permits for the Claude subscription family: the whole account. Core
/// records it and never computes containment over it (#3881).
const ACCOUNT_SCOPE: &str = "account";

/// What account access is resolved from: what the harnesses declare, the grants, the credentials and repositories they
/// name, the placement hosts that hold credentials.
#[derive(Clone)]
pub struct AccountAccessReads {
    /// The account access each registered harness declares.
    pub declarations: AccountDeclarations,
    pub grants: Arc<dyn KindQueried<CredentialGrant>>,
    pub credentials: Arc<dyn KindQueried<CredentialSpec>>,
    pub repositories: Arc<dyn KindQueried<Repository>>,
    pub hosts: Arc<dyn KindListed<ResourceHost>>,
}

/// Who pinned a binding chosen from `convoy start --account`.
pub const CONVOY_START_PIN: &str = "convoy start --account";

/// Whether the provider that realises `realisation` on `host` captures its vessels' requests. A
/// provider `host` does not advertise is refused where it is resolved.
pub(crate) fn captures(realisation: &FulfilmentRealisation, host: &ResourceObject<ResourceHost>) -> bool {
    let advertised = host.status.as_ref().and_then(|status| status.capabilities.get(ENVIRONMENT_PROVIDERS_CAPABILITY));
    let providers: Vec<ProviderAdvertisement> = advertised.and_then(|value| serde_json::from_value(value.clone()).ok()).unwrap_or_default();
    match_provider(&host.spec.display_name, realisation, None, &providers).is_ok_and(|provider| provider.capture.is_some())
}

/// Why a captured kind is refused: the access of one of `requesters` cannot be written on a
/// vessel's requests. The kind drops out of placement with this reason.
pub(crate) fn capture_refusal<'a>(requesters: impl IntoIterator<Item = &'a Requester>) -> Option<String> {
    let provisioners = AccountProvisioners::seeded();
    requesters.into_iter().find_map(|requester| {
        let reason = provisioners.for_access(&requester.access)?.injected().err()?;
        Some(format!("role `{}` needs `{}`: {reason}", requester.role, requester.access))
    })
}

/// The requesters in a workflow whose items declare account access; an error where an agent's
/// selector names nothing that runs.
pub(crate) fn requesters(declarations: &AccountDeclarations, workflow: &WorkflowTemplateSpec) -> Result<Vec<Requester>, String> {
    let mut requesters = Vec::new();
    for vessel in &workflow.vessels {
        for crew in &vessel.crew {
            let CrewSource::Agent { selector, .. } = &crew.source else { continue };
            let requirement = AgentRequirement::of_selector(selector)?;
            if let Some(access) = declarations.access(&requirement.adapter).cloned() {
                requesters.push(Requester { vessel: vessel.name.clone(), role: crew.role.clone(), item: requirement.adapter, access });
            }
        }
    }
    Ok(requesters)
}

/// Resolve every requester's authorized alternatives (#3879): applicable grants contribute the
/// credentials that a registered implementation says supply the requested access. A credential
/// without an applicable grant is never a candidate; one granted by several grants keeps each.
pub async fn authorized_alternatives(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
) -> Result<Vec<RequesterAlternatives>, String> {
    let alternatives = current_alternatives(reads, namespace, project_ref, repositories, workflow).await?;
    if let Some(unauthorized) = alternatives.iter().find(|alternative| alternative.candidates.is_empty()) {
        let requester = &unauthorized.requester;
        return Err(format!(
            "agent adapter `{}` for role `{}` requires `{}`, but no CredentialGrant authorizes a credential that supplies it",
            requester.item, requester.role, requester.access
        ));
    }
    Ok(alternatives)
}

/// Every requester's alternatives as the grants stand now, including requesters no grant
/// authorizes any longer (an empty candidate set).
pub async fn current_alternatives(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
) -> Result<Vec<RequesterAlternatives>, String> {
    resolve_alternatives(reads, namespace, project_ref, repositories, workflow, requesters(&reads.declarations, workflow)?).await
}

/// `requesters`' alternatives as the grants stand now. A requester whose vessel the workflow does
/// not hold (a role template's) is judged against every repository of the convoy.
async fn resolve_alternatives(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
    requesters: Vec<Requester>,
) -> Result<Vec<RequesterAlternatives>, String> {
    if requesters.is_empty() {
        return Ok(Vec::new());
    }
    let provisioners = AccountProvisioners::seeded();
    let grants = reads
        .grants
        .query(
            namespace,
            &crate::convoy_admission::credential_grant_query(
                project_ref,
                requesters.iter().map(|requester| requester.role.clone()).collect(),
            ),
        )
        .await
        .map_err(|error| format!("list credential grants: {error}"))?
        .into_iter()
        // A withdrawn grant (a definition's deletion tombstone) authorizes nothing.
        .filter(|grant| grant.object.metadata.deletion_timestamp.is_none())
        .collect::<Vec<_>>();
    let specs = reads
        .credentials
        .query(namespace, &StoreQuery::names(grants.iter().flat_map(|grant| grant.object.spec.credentials.iter().cloned()), true))
        .await
        .map_err(|error| format!("list credential specs: {error}"))?
        .into_iter()
        .filter(|source| source.object.metadata.deletion_timestamp.is_none())
        .map(|source| (source.object.metadata.name, source.object.spec))
        .collect::<BTreeMap<_, _>>();
    let all_repositories = repositories.iter().map(|repository| repository.repo_ref.clone()).collect::<BTreeSet<_>>();
    let trust = reads
        .repositories
        .query(
            namespace,
            &StoreQuery::names(
                all_repositories
                    .iter()
                    .map(ToString::to_string)
                    .chain(workflow.vessels.iter().flat_map(|vessel| vessel.repository_refs.iter().flatten().map(ToString::to_string))),
                true,
            ),
        )
        .await
        .map_err(|error| format!("list repositories for credential grants: {error}"))?
        .into_iter()
        .map(|source| {
            (
                RepositoryKey(source.object.metadata.name),
                if source.object.spec.is_fork() { RepositoryTrust::Fork } else { RepositoryTrust::Own },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut resolved = Vec::new();
    for requester in requesters {
        let provisioner = provisioners
            .for_access(&requester.access)
            .ok_or_else(|| format!("no registered implementation supplies `{}` for role `{}`", requester.access, requester.role))?;
        let vessel = workflow.vessels.iter().find(|vessel| vessel.name == requester.vessel);
        let vessel_repositories = vessel
            .and_then(|vessel| vessel.repository_refs.as_ref())
            .map(|refs| refs.iter().cloned().collect())
            .unwrap_or_else(|| all_repositories.clone());
        let repository_trust = vessel_repositories
            .iter()
            .map(|key| {
                trust
                    .get(key)
                    .copied()
                    .map(|trust| (key.clone(), trust))
                    .ok_or_else(|| format!("repository `{key}` unavailable for credential grant selection"))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let mut candidates = BTreeMap::<CredentialName, Candidate>::new();
        for grant in grants.iter().filter(|grant| grant.object.spec.selector.matches(project_ref, &repository_trust, &requester.role)) {
            for name in &grant.object.spec.credentials {
                let Some(spec) = specs.get(name) else { continue };
                let Some(supplied) = provisioner.supplies(&spec.consumer) else { continue };
                candidates
                    .entry(CredentialName(name.as_str().into()))
                    .or_insert_with(|| Candidate {
                        account: supplied.account,
                        grants: BTreeMap::new(),
                        epoch: spec.authorization_epoch,
                        binaries: spec.placement.binaries.clone(),
                    })
                    .grants
                    .insert(GrantName(grant.object.metadata.name.as_str().into()), GrantScope { scope: ACCOUNT_SCOPE.into() });
            }
        }
        resolved.push(RequesterAlternatives { requester, candidates, exclusions: BTreeMap::new() });
    }
    Ok(resolved)
}

/// Check alternatives against one placement: every candidate the placement host does not hold is
/// excluded with its reason.
/// A requester left with no usable candidate refuses the placement.
pub fn check_placement(
    alternatives: &mut [RequesterAlternatives],
    host_label: &str,
    held: Option<&BTreeSet<String>>,
    binaries: &BinarySite<'_>,
) -> Result<(), String> {
    for alternative in alternatives.iter_mut() {
        if let Some(held) = held {
            for name in alternative.candidates.keys() {
                if !held.contains(name.0.as_str()) {
                    alternative.exclusions.insert(name.clone(), format!("host `{host_label}` does not hold it"));
                }
            }
        }
        for (name, candidate) in &alternative.candidates {
            if alternative.exclusions.contains_key(name) {
                continue;
            }
            for binary in &candidate.binaries {
                match binaries.verdict(binary) {
                    Some(true) => {}
                    Some(false) => {
                        alternative.exclusions.insert(name.clone(), format!("required binary `{binary}` is absent {}", binaries.side));
                        break;
                    }
                    None => tracing::info!(
                        credential = %name,
                        binary,
                        side = %binaries.side,
                        "required binary is unknown {}: not refused, not confirmed",
                        binaries.side
                    ),
                }
            }
        }
        if alternative.usable().is_empty() {
            let reasons = alternative.exclusions.iter().map(|(name, reason)| format!("`{name}`: {reason}")).collect::<Vec<_>>().join("; ");
            return Err(format!(
                "role `{}` has no usable credential for `{}`: {reasons}",
                alternative.requester.role, alternative.requester.access
            ));
        }
    }
    Ok(())
}

/// Where a credential's required binaries are checked, and what the placement's probe observed
/// there: inside the vessel image for an image-based kind, on the host for a host-direct one.
/// What the probe did not observe is unknown, never satisfied or refused.
pub struct BinarySite<'a> {
    /// Names the side checked, for refusals and `convoy explain`: "in the vessel image `x`
    /// (placement `k`)" or "on host `h` (host-direct placement `k`)".
    pub side: String,
    pub facts: Option<&'a FulfilmentFacts>,
    /// The kind is a Docker kind with no image of its own.
    composed_image: bool,
}

impl BinarySite<'_> {
    /// Whether `binary` is present where the agent runs: `None` when that is not observed.
    /// Only a harness's binary is probed, so any other binary is unknown. So is everything about
    /// a composed Docker kind (its image is resolved from layers at admission, not probed), an
    /// image not seen present, and facts where the probe saw nothing at all (discovery publishes
    /// those too when no provider answered or the probe failed).
    fn verdict(&self, binary: &str) -> Option<bool> {
        let facts = self.facts?;
        if self.composed_image || !is_harness_binary(binary) {
            return None;
        }
        if facts.image.is_some() && facts.image_present != Some(true) {
            return None;
        }
        if facts.harnesses.is_empty() && facts.toolchains.is_empty() {
            return None;
        }
        if facts.harnesses.keys().any(|adapter| harness_binary(adapter) == Some(binary)) {
            return Some(true);
        }
        // A look for it that got no answer did not find it missing (#6152).
        let unknown = facts.capabilities.iter().filter(|(_, finding)| finding.value == ConditionValue::Unknown);
        let unknown = unknown.filter_map(|(item, _)| item.strip_prefix("harness:"));
        (!unknown.into_iter().any(|adapter| harness_binary(adapter) == Some(binary))).then_some(false)
    }

    fn new<'a>(spec: &FulfilmentKindSpec, host_label: &str, placement_name: &str, facts: Option<&'a FulfilmentFacts>) -> BinarySite<'a> {
        let side = match &spec.realisation {
            FulfilmentRealisation::HostDirect => format!("on host `{host_label}` (host-direct placement `{placement_name}`)"),
            _ => format!("in the vessel image (placement `{placement_name}`), not on host `{host_label}`"),
        };
        BinarySite { side, facts, composed_image: matches!(spec.realisation, FulfilmentRealisation::DockerPerVessel { image: None }) }
    }
}

/// Resolve alternatives and check them against a fulfilment kind, as admission does for each
/// candidate placement.
pub async fn validate_account_access(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
    placement: Option<&ResourceObject<FulfilmentKind>>,
) -> Result<Vec<RequesterAlternatives>, String> {
    let mut alternatives = authorized_alternatives(reads, namespace, project_ref, repositories, workflow).await?;
    if alternatives.is_empty() {
        return Ok(alternatives);
    }
    let Some(placement) = placement else { return Ok(alternatives) };
    let target = placement_target_host(&*reads.hosts, namespace, placement).await?;
    check_at_host(reads, namespace, &mut alternatives, &placement.spec, &target, &placement.metadata.name).await?;
    Ok(alternatives)
}

async fn check_at_host(
    reads: &AccountAccessReads,
    namespace: &str,
    alternatives: &mut [RequesterAlternatives],
    spec: &FulfilmentKindSpec,
    target: &PlacementTargetHost,
    placement_name: &str,
) -> Result<(), String> {
    let host = authoritative_placement_host(&*reads.hosts, namespace, target, placement_name).await.ok();
    if host.as_ref().is_some_and(|host| captures(&spec.realisation, host)) {
        if let Some(reason) = capture_refusal(alternatives.iter().map(|alternative| &alternative.requester)) {
            return Err(reason);
        }
    }
    let status = host.as_ref().and_then(|host| host.status.as_ref());
    let held = status.and_then(|status| status.held_credentials().ok());
    let site =
        BinarySite::new(spec, &target.display_name, placement_name, status.and_then(|status| status.fulfilment_facts.get(placement_name)));
    check_placement(alternatives, &target.display_name, held.as_ref(), &site)
}

/// A selected credential and how it was chosen.
#[derive(Debug, Clone, PartialEq)]
pub struct Selected {
    pub credential: CredentialName,
    pub selection: Selection,
    /// How it was chosen, as the `dispatch.account` span logs it (#5047).
    pub working: AccountWorking,
}

/// The accounts usable for this start (#5044), before any agent is drawn: for each agent role of
/// `workflow` and each of `harnesses` that declares account access, the credentials granted to
/// the project for that access, less any at a usage limit not yet reset at `now` (#4906). A role
/// `pins` names (`convoy start --account`) can use only its pinned credential, so every harness
/// that cannot use it has none usable. Placement later draws the account among these, as the
/// chosen host holds them.
#[allow(clippy::too_many_arguments)]
pub async fn usable_accounts(
    reads: &AccountAccessReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
    harnesses: &[&str],
    pins: &BTreeMap<String, String>,
    usage: Usage<'_>,
    now: Timestamp,
) -> Result<BTreeMap<String, BTreeMap<String, AccountsFor>>, String> {
    let access_of = |harness: &str| reads.declarations.access(harness).cloned();
    let mut roles: Vec<(String, String)> = Vec::new();
    let vessel_crew = workflow.vessels.iter().flat_map(|vessel| vessel.crew.iter().map(move |crew| (vessel.name.as_str(), crew)));
    for (vessel, crew) in workflow.roles.iter().map(|crew| ("", crew)).chain(vessel_crew) {
        if !matches!(crew.source, CrewSource::Agent { .. }) {
            continue;
        }
        // A role in a vessel is judged by that vessel's repositories; a role template's by all.
        match roles.iter_mut().find(|(_, role)| *role == crew.role) {
            Some(held) if held.0.is_empty() => held.0 = vessel.to_owned(),
            Some(_) => {}
            None => roles.push((vessel.to_owned(), crew.role.clone())),
        }
    }
    let mut requesters = Vec::new();
    for (vessel, role) in &roles {
        for harness in harnesses {
            if let Some(access) = access_of(harness) {
                let item = (*harness).to_owned();
                requesters.push(Requester { vessel: vessel.clone(), role: role.clone(), item, access });
            }
        }
    }
    let mut alternatives = resolve_alternatives(reads, namespace, project_ref, repositories, workflow, requesters).await?;
    let limits = accounts.credential_limits(namespace).await?;
    let judged = judge_with(accounts, namespace, usage, &alternatives, now).await?;
    exclude_unusable(&mut alternatives, &limits, &judged, now);
    let mut usable: BTreeMap<String, BTreeMap<String, AccountsFor>> = BTreeMap::new();
    for alternative in alternatives {
        let requester = &alternative.requester;
        let resets =
            alternative.exclusions.keys().filter_map(|credential| limit_resets(credential, &limits, &judged, now)).min().map(rfc3339);
        let mut accounts = AccountsFor {
            access: requester.access.to_string(),
            usable: alternative.usable().into_iter().map(|name| name.0.to_string()).collect(),
            unusable: alternative.exclusions.iter().map(|(name, reason)| (name.0.to_string(), reason.clone())).collect(),
            earliest_reset: resets,
            refusal: None,
            paces: judged.of(alternative.candidates.keys().map(|name| &*name.0)),
            readings_unavailable: judged.readings.unavailable.clone(),
        };
        if let Some(pin) = pins.get(&requester.role) {
            let credential = CredentialName(pin.clone().into());
            if !alternative.candidates.contains_key(&credential) {
                accounts.refusal = Some(format!("the role's account pin `{pin}` is not authorized for `{}`", requester.access));
            } else if let Some(reason) = alternative.exclusions.get(&credential) {
                accounts.refusal = Some(format!("the role's account pin `{pin}` is {reason}"));
            }
            accounts.usable.retain(|name| name == pin);
        }
        usable.entry(requester.role.clone()).or_default().insert(requester.item.clone(), accounts);
    }
    // A pinned role cannot run a harness that uses no account: the pin would bind nothing.
    for (role, pin) in pins {
        if !roles.iter().any(|(_, held)| held == role) {
            continue;
        }
        for harness in harnesses.iter().filter(|harness| access_of(harness).is_none()) {
            let refusal = format!("the role's account is pinned to `{pin}`, and {harness} uses no account");
            let accounts = AccountsFor { refusal: Some(refusal), ..AccountsFor::default() };
            usable.entry(role.clone()).or_default().insert((*harness).to_owned(), accounts);
        }
    }
    Ok(usable)
}

/// `at` as RFC 3339 in UTC, to the second.
pub(crate) fn rfc3339(at: Timestamp) -> String {
    at.to_datetime().map_or_else(|| at.to_string(), |at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// When `credential`'s usage limit resets, if it is at one at `now`: the latest its bindings
/// record (#4906), or one a host published (#5046), whichever resets later.
fn limit_resets(
    credential: &CredentialName,
    limits: &BTreeMap<CredentialName, UsageLimitEntry>,
    judged: &Judged,
    now: Timestamp,
) -> Option<Timestamp> {
    let recorded = limits.get(credential).map(|limit| limit.resets_at).filter(|resets| *resets > now);
    recorded.max(published_reset(credential, judged, now))
}

/// When a host's metrics publish `credential`'s usage limit resets, if it has not by `now`.
fn published_reset(credential: &CredentialName, judged: &Judged, now: Timestamp) -> Option<Timestamp> {
    judged.readings.limits.get(&*credential.0).map(Timestamp::from_datetime).filter(|resets| *resets > now)
}

/// Exclude each candidate whose bindings hold a usage limit not yet reset at `now` (#4906): the
/// harness reported it, and the credential stays unusable until the reset its notice states. The
/// limit is the vendor's word, never a derived one; a candidate already excluded keeps its reason.
/// Then, from `judged` (#5046), each one a host's metrics publish at a limit, and each under the
/// reserve.
pub fn exclude_unusable(
    alternatives: &mut [RequesterAlternatives],
    limits: &BTreeMap<CredentialName, UsageLimitEntry>,
    judged: &Judged,
    now: Timestamp,
) {
    exclude_at_limit(alternatives, limits, now);
    for alternative in alternatives.iter_mut() {
        for credential in alternative.candidates.keys() {
            if let Some(resets) = published_reset(credential, judged, now) {
                let reason = format!("at its usage limit until {}, as the fleet's metrics report", rfc3339(resets));
                alternative.exclusions.entry(credential.clone()).or_insert(reason);
            }
            if let Some(reason) = judged.paces.get(credential).and_then(|pace| pace.under_reserve.clone()) {
                alternative.exclusions.entry(credential.clone()).or_insert(reason);
            }
        }
    }
}

/// [`exclude_unusable`] over the account records' limits and `usage` read now.
pub async fn exclude_limited(
    alternatives: &mut [RequesterAlternatives],
    accounts: &dyn AccountRecords,
    namespace: &str,
    usage: Usage<'_>,
    now: Timestamp,
) -> Result<Judged, String> {
    let judged = judge_with(accounts, namespace, usage, alternatives, now).await?;
    exclude_unusable(alternatives, &accounts.credential_limits(namespace).await?, &judged, now);
    Ok(judged)
}

/// The bindings' latest `limits` (#4906) alone.
fn exclude_at_limit(alternatives: &mut [RequesterAlternatives], limits: &BTreeMap<CredentialName, UsageLimitEntry>, now: Timestamp) {
    for alternative in alternatives.iter_mut() {
        for (credential, limit) in limits {
            if limit.resets_at > now && alternative.candidates.contains_key(credential) {
                alternative.exclusions.entry(credential.clone()).or_insert_with(|| limited(&alternative.requester.item, limit));
            }
        }
    }
}

/// The exclusion reason of a credential at its usage limit, as `item`'s harness reported it.
fn limited(item: &str, limit: &UsageLimitEntry) -> String {
    let until = rfc3339(limit.resets_at);
    format!("at its usage limit until {until}, as {item} reported")
}

/// Select one credential (#3882 as amended by #3884 and #5046): an authorized, usable pin wins; an
/// unauthorized or unusable pin refuses; otherwise the usable candidate furthest behind its pace
/// ([`account_pace::weights`]), drawn evenly among those tied for it: every candidate, with no
/// readings. The draw's working is logged on the `dispatch.account` span, refused
/// or not, and the selection carries it for the launch's decision document (#5047).
pub fn select(
    alternatives: &RequesterAlternatives,
    pin: Option<(&str, &str)>,
    judged: &Judged,
    random: &dyn RandomSource,
) -> Result<Selected, String> {
    let (mut working, choice) = weigh_accounts(alternatives, pin, judged);
    let chosen = choice.and_then(|choice| choose(choice, pin, random));
    match &chosen {
        Ok((credential, _)) => working.drawn = Some(credential.0.to_string()),
        Err(refusal) => working.refusal = Some(refusal.clone()),
    }
    log_account_draw(&alternatives.requester.role, random.seed(), &working);
    let (credential, selection) = chosen?;
    Ok(Selected { credential, selection, working })
}

/// The account draw's working before anything is drawn: the candidates, the exclusions and the
/// paces, and each usable candidate's chance under `pin`, or why none can be chosen; with the
/// choice it settles. A preview reports this working, and a start draws from it.
pub fn weigh_accounts(
    alternatives: &RequesterAlternatives,
    pin: Option<(&str, &str)>,
    judged: &Judged,
) -> (AccountWorking, Result<AccountChoice, String>) {
    let requester = &alternatives.requester;
    let mut working = AccountWorking {
        requirement: requester.access.0.to_string(),
        item: requester.item.clone(),
        vessel: requester.vessel.clone(),
        candidates: alternatives.candidates.keys().map(|name| name.0.to_string()).collect(),
        excluded: alternatives.exclusions.iter().map(|(name, reason)| (name.0.to_string(), reason.clone())).collect(),
        paces: judged.of(alternatives.candidates.keys().map(|name| &*name.0)),
        ..AccountWorking::default()
    };
    let choice = account_choice(alternatives, pin.map(|(pin, _)| pin), judged);
    match &choice {
        Ok(AccountChoice::Pinned(credential)) => {
            working.odds = BTreeMap::from([(credential.0.to_string(), 1.0)]);
            working.pinned_by = pin.map(|(_, pinned_by)| pinned_by.to_owned());
        }
        Ok(AccountChoice::Draw { usable, weights }) => {
            let total: f64 = weights.iter().sum();
            // An account the rule gives no chance is not an option; its pace, kept above, says why.
            let chances = usable.iter().zip(weights).filter(|(_, weight)| **weight > 0.0);
            working.odds = chances.map(|(name, weight)| (name.0.to_string(), weight / total)).collect();
        }
        Err(refusal) => working.refusal = Some(refusal.clone()),
    }
    (working, choice)
}

/// The account draw's working, on the `dispatch.account` span the OpenTelemetry path exports, as
/// `dispatch.draw` carries the agent draw's.
fn log_account_draw(role: &str, seed: u64, working: &AccountWorking) {
    let encoded = serde_json::to_string(working).unwrap_or_else(|error| format!("unencodable working: {error}"));
    let span = tracing::info_span!("dispatch.account", role, seed, working = %encoded);
    let _entered = span.enter();
    match (&working.drawn, &working.refusal) {
        (_, Some(reason)) => tracing::warn!(role, %reason, "no account could be chosen"),
        (Some(credential), None) => {
            tracing::info!(role, %credential, p = working.odds.get(credential).copied().unwrap_or(1.0), "account chosen")
        }
        (None, None) => {}
    }
}

/// The credential `choice` settles on and how: the pin, or a draw by the weights.
fn choose(choice: AccountChoice, pin: Option<(&str, &str)>, random: &dyn RandomSource) -> Result<(CredentialName, Selection), String> {
    let (usable, weights) = match choice {
        AccountChoice::Pinned(credential) => {
            let pinned_by = pin.map_or_else(String::new, |(_, pinned_by)| pinned_by.to_owned());
            return Ok((credential, Selection::Pin { pinned_by: pinned_by.into() }));
        }
        AccountChoice::Draw { usable, weights } => (usable, weights),
    };
    let index = if weights.iter().all(|weight| *weight == weights[0]) {
        random.below(u32::try_from(usable.len()).map_err(|_| "too many candidates for a draw".to_string())?) as usize
    } else {
        crate::agent_draw::pick(&weights, random)
    };
    let total: f64 = weights.iter().sum();
    let chance_ppm = Some(flotilla_resources::account_access::ppm_of(weights[index] / total));
    let credential = usable[index].clone();
    let index = u32::try_from(index).map_err(|_| "too many candidates for a draw".to_string())?;
    Ok((credential, Selection::Draw { index, chance_ppm }))
}

/// What a requester's account is chosen from: its pin, or the usable candidates drawn among by
/// their weights.
#[derive(Debug, Clone, PartialEq)]
pub enum AccountChoice {
    Pinned(CredentialName),
    Draw { usable: Vec<CredentialName>, weights: Vec<f64> },
}

/// The choice open to `alternatives` under `pin`, each usable candidate weighed by its pace in
/// `judged`; a pin it cannot use, or no usable candidate, refuses it.
fn account_choice(alternatives: &RequesterAlternatives, pin: Option<&str>, judged: &Judged) -> Result<AccountChoice, String> {
    let requester = &alternatives.requester;
    if let Some(pin) = pin {
        let credential = CredentialName(pin.to_string().into());
        if !alternatives.candidates.contains_key(&credential) {
            return Err(format!(
                "account pin `{pin}` for role `{}` is refused: no CredentialGrant authorizes it for `{}`",
                requester.role, requester.access
            ));
        }
        if let Some(reason) = alternatives.exclusions.get(&credential) {
            return Err(format!("account pin `{pin}` for role `{}` is refused: {reason}", requester.role));
        }
        return Ok(AccountChoice::Pinned(credential));
    }
    let usable: Vec<CredentialName> = alternatives.usable().into_iter().cloned().collect();
    if usable.is_empty() {
        return Err(format!("role `{}` has no usable credential for `{}`", requester.role, requester.access));
    }
    let weights = judged.weights(&usable.iter().collect::<Vec<_>>());
    Ok(AccountChoice::Draw { usable, weights })
}

/// Build the record for a selection.
pub fn binding_record(
    project: Option<&str>,
    convoy: &str,
    alternatives: &RequesterAlternatives,
    selected: Selected,
    now: Timestamp,
) -> Result<PendingBinding, String> {
    let requester = &alternatives.requester;
    let candidate = &alternatives.candidates[&selected.credential];
    let mut epochs = Records::new();
    epochs
        .append(1, EpochEntry { epoch: candidate.epoch.to_string().into(), observed_at: now })
        .map_err(|error| format!("epoch lineage: {error:?}"))?;
    let name = binding_name(convoy, &requester.role, &requester.access);
    let spec = AccountBindingSpec {
        requester: requester_address(project, convoy, &requester.role)?,
        item: requester.item.clone(),
        requirement: requester.access.clone(),
        credential: selected.credential.clone(),
        account: candidate.account.clone(),
        grants: candidate.grants.clone(),
        selection: selected.selection,
        epochs,
        opened_at: now,
        state: State::new(BindingState::Open, now),
    };
    Ok(PendingBinding { name, spec })
}

/// Choose bindings for every requester of an admitted workflow at its final placements.
/// `placements` maps each vessel to its placement; a vessel absent from it uses `fallback`.
#[allow(clippy::too_many_arguments)]
pub async fn choose_bindings(
    reads: &AccountAccessReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    convoy: &str,
    workflow: &WorkflowTemplateSpec,
    placements: &BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    fallback: Option<(&FulfilmentKindSpec, &PlacementDecision)>,
    pins: &BTreeMap<String, String>,
    usage: Usage<'_>,
    random: &dyn RandomSource,
    now: Timestamp,
) -> Result<ChosenBindings, String> {
    let (alternatives, judged) =
        account_alternatives(reads, accounts, namespace, project_ref, repositories, workflow, placements, fallback, pins, usage, now)
            .await?;
    let mut pending = Vec::new();
    let mut workings = Vec::new();
    for alternative in &alternatives {
        let pin = pins.get(&alternative.requester.role).map(|pin| (pin.as_str(), CONVOY_START_PIN));
        let selected = select(alternative, pin, &judged, random)?;
        let mut working = selected.working.clone();
        let record = binding_record(project_ref, convoy, alternative, selected, now)?;
        working.binding = Some(flotilla_resources::account_access::opened_binding_name(&record.name, record.spec.opened_at));
        workings.push((alternative.requester.role.clone(), working));
        pending.push(record);
    }
    Ok(ChosenBindings { pending, workings })
}

/// The bindings admission chose for a launch's requesters, and each draw's working by role for
/// the launch's decision document (#5047).
#[derive(Debug, Clone, Default)]
pub struct ChosenBindings {
    pub pending: Vec<PendingBinding>,
    pub workings: Vec<(String, AccountWorking)>,
}

/// Each account requester of `workflow`, with the credentials granted for it and why each is not
/// usable: at a usage limit, under the reserve, or not held where its vessel is placed; and their
/// usage, which the draw weighs them by. A pin naming a role with no requester refuses.
#[allow(clippy::too_many_arguments)]
pub async fn account_alternatives(
    reads: &AccountAccessReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &WorkflowTemplateSpec,
    placements: &BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    fallback: Option<(&FulfilmentKindSpec, &PlacementDecision)>,
    pins: &BTreeMap<String, String>,
    usage: Usage<'_>,
    now: Timestamp,
) -> Result<(Vec<RequesterAlternatives>, Judged), String> {
    let mut alternatives = authorized_alternatives(reads, namespace, project_ref, repositories, workflow).await?;
    let roles = alternatives.iter().map(|alternative| alternative.requester.role.as_str()).collect::<BTreeSet<_>>();
    if let Some(role) = pins.keys().find(|role| !roles.contains(role.as_str())) {
        return Err(format!("account pin names role `{role}`, which has no account requirement in this workflow"));
    }
    let judged = exclude_limited(&mut alternatives, accounts, namespace, usage, now).await?;
    for alternative in &mut alternatives {
        let placement = placements.get(&alternative.requester.vessel).map(|(spec, decision)| (spec, decision)).or(fallback);
        if let Some((spec, decision)) = placement {
            check_at_host(reads, namespace, std::slice::from_mut(alternative), spec, &decision.target_host, &decision.kind).await?;
        }
    }
    Ok((alternatives, judged))
}

/// The reason a withdrawn authorization records (#3882).
pub const NO_AUTHORIZING_GRANT: &str = "binding revoked: no authorizing grant";

/// Who pinned a binding chosen by `convoy rebind --account`.
pub const REBIND_PIN: &str = "convoy rebind --account";

/// Who pinned a binding adopted from a convoy admitted before bindings existed: its snapshot
/// already carried exactly one subscription credential, and the account stays (#3882).
pub const SNAPSHOT_PIN: &str = "admitted workflow snapshot";

/// What the home pass did to one binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingChange {
    Opened,
    GrantsUpdated,
    EpochAppended(String),
    /// A usage limit the requester's harness reported, by its notice (#4906).
    LimitObserved(String),
    /// At that limit, the crew was moved to credential `to` (#5046, `at_limit: move`), for
    /// `reason`, which the closed binding records.
    Moved {
        to: String,
        reason: String,
    },
    /// At that limit, a person was told, in these words (#5046).
    Asked(String),
    Revoked(String),
    Closed(String),
}

/// A convoy's admitted workflow, as alternatives are resolved against it.
fn admitted_workflow(convoy: &ConvoyRead) -> WorkflowTemplateSpec {
    WorkflowTemplateSpec::builder().vessels(convoy.workflow().vessels.clone()).build()
}

/// Whether any place still holds a delivered copy of a binding's credential.
async fn delivered_anywhere(accounts: &dyn AccountRecords, namespace: &str, binding: &str) -> Result<bool, String> {
    let provisions = accounts.binding_provisions(namespace, &[binding.to_string()], false).await?;
    Ok(provisions.iter().any(|provision| provision.spec.delivered.is_some()))
}

/// A requester the home pass found without a binding, such as one added after admission: a
/// requester admission bound is never one, as its binding is written with its launch (#5052).
pub struct Unbound {
    alternatives: RequesterAlternatives,
    /// The single subscription credential the admitted snapshot carried, which stays bound.
    carried: Option<String>,
    /// Its candidates' usage, which the draw weighs them by (#5046).
    judged: Judged,
}

/// The home pass over one convoy's requesters (#3882 lifecycle): teardown closes their bindings;
/// an authorization change revokes a binding or updates its recorded grants; a replacement login
/// for the same account appends an epoch. Requesters with no binding (a convoy admitted before
/// bindings existed) are returned for [`bind_unbound`].
pub async fn reconcile_convoy_bindings(
    reads: &AccountAccessReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    convoy: &ConvoyRead,
    usage: Usage<'_>,
    now: Timestamp,
) -> Result<(Vec<(String, BindingChange)>, Vec<Unbound>), String> {
    let bindings = accounts.convoy_bindings(namespace, convoy.name(), true).await?;
    let mut changes = Vec::new();
    if convoy.is_over() {
        for binding in bindings.iter().filter(|binding| binding.spec.state.value.is_open()) {
            let reason = "requester teardown".to_string();
            let delivered_until = delivered_anywhere(accounts, namespace, &binding.name).await?.then_some(now);
            accounts.end(namespace, binding, BindingState::Closed { reason: reason.clone(), delivered_until }, now).await?;
            changes.push((binding.name.clone(), BindingChange::Closed(reason)));
        }
        return Ok((changes, Vec::new()));
    }
    let workflow = admitted_workflow(convoy);
    let mut alternatives =
        current_alternatives(reads, namespace, Some(&convoy.launch.project), convoy.launch.repositories(), &workflow).await?;
    for binding in bindings.iter().filter(|binding| binding.spec.state.value.is_open()) {
        let change = reconcile_open_binding(accounts, namespace, binding, &alternatives, now).await?;
        let ended = matches!(change, Some(BindingChange::Revoked(_)));
        changes.extend(change.clone().map(|change| (binding.name.clone(), change)));
        if ended {
            continue;
        }
        // The limit is recorded on a binding read at the version this pass's writes left.
        let current = if change.is_some() { reread(accounts, namespace, binding).await? } else { binding.clone() };
        if let Some(notice) = observe_reported_limit(accounts, namespace, &current).await? {
            changes.push((binding.name.clone(), BindingChange::LimitObserved(notice)));
        }
    }
    let bound = bindings
        .iter()
        .filter_map(|binding| requester_parts(&binding.spec.requester).map(|(_, role)| (role, binding.spec.requirement.clone())))
        .collect::<BTreeSet<_>>();
    alternatives.retain(|alternative| {
        !alternative.candidates.is_empty() && !bound.contains(&(alternative.requester.role.clone(), alternative.requester.access.clone()))
    });
    if alternatives.is_empty() {
        return Ok((changes, Vec::new()));
    }
    // A requester still to be bound draws past credentials at their limit, or under the reserve.
    let judged = exclude_limited(&mut alternatives, accounts, namespace, usage, now).await?;
    let unbound = alternatives
        .into_iter()
        .map(|alternative| {
            let carried = workflow
                .vessels
                .iter()
                .find(|vessel| vessel.name == alternative.requester.vessel)
                .map(|vessel| {
                    vessel
                        .credential_refs
                        .iter()
                        .filter(|name| alternative.candidates.contains_key(&CredentialName(name.as_str().into())))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .and_then(|carried| <[String; 1]>::try_from(carried).ok())
                .map(|[single]| single);
            Unbound { alternatives: alternative, carried, judged: judged.clone() }
        })
        .collect();
    Ok((changes, unbound))
}

/// One open binding against its requester's current alternatives: revoked when no grant
/// authorises its credential or a replacement login names another account; its grants updated;
/// a replacement login for the same account appended as the next epoch.
async fn reconcile_open_binding(
    accounts: &dyn AccountRecords,
    namespace: &str,
    binding: &BindingRecord,
    alternatives: &[RequesterAlternatives],
    now: Timestamp,
) -> Result<Option<BindingChange>, String> {
    let Some((_, role)) = requester_parts(&binding.spec.requester) else { return Ok(None) };
    let spec = &binding.spec;
    let candidate = alternatives
        .iter()
        .find(|alternative| alternative.requester.role == role && alternative.requester.access == spec.requirement)
        .and_then(|alternative| alternative.candidates.get(&spec.credential));
    let Some(candidate) = candidate else {
        let delivered_until = delivered_anywhere(accounts, namespace, &binding.name).await?.then_some(now);
        let state = BindingState::Revoked { reason: NO_AUTHORIZING_GRANT.to_string(), delivered_until };
        accounts.end(namespace, binding, state, now).await?;
        return Ok(Some(BindingChange::Revoked(NO_AUTHORIZING_GRANT.to_string())));
    };
    let current_epoch = spec.epochs.last().and_then(|row| row.record.epoch.parse::<u32>().ok()).unwrap_or(0);
    if candidate.epoch > current_epoch && candidate.account != spec.account {
        let reason = format!(
            "replacement refused: credential `{}` now declares account `{}`, not the bound `{}`",
            spec.credential,
            candidate.account.as_deref().unwrap_or("none"),
            spec.account.as_deref().unwrap_or("none")
        );
        let delivered_until = delivered_anywhere(accounts, namespace, &binding.name).await?.then_some(now);
        accounts.end(namespace, binding, BindingState::Revoked { reason: reason.clone(), delivered_until }, now).await?;
        return Ok(Some(BindingChange::Revoked(reason)));
    }
    let mut change = None;
    let mut current = binding.clone();
    if spec.grants != candidate.grants {
        accounts.regrant(namespace, &current, candidate.grants.clone()).await?;
        change = Some(BindingChange::GrantsUpdated);
        // The epoch below is a second write: read the binding at the version the regrant left.
        if candidate.epoch > current_epoch {
            current = reread(accounts, namespace, binding).await?;
        }
    }
    if candidate.epoch > current_epoch {
        accounts.observe_epoch(namespace, &current, EpochEntry { epoch: candidate.epoch.to_string().into(), observed_at: now }).await?;
        change = Some(BindingChange::EpochAppended(candidate.epoch.to_string()));
    }
    Ok(change)
}

/// Records on open `binding` the usage limit a harness running on it reports (#4906). Another
/// account's harness, such as one a rebind has yet to stop, reports nothing of this one, and one
/// that ran on this one is believed whatever its notice says (#5139): two accounts may give the
/// same notice and reset. Answers the notice when it was appended.
async fn observe_reported_limit(accounts: &dyn AccountRecords, namespace: &str, binding: &BindingRecord) -> Result<Option<String>, String> {
    let Some(limit) = accounts.reported_limit(namespace, binding).await? else { return Ok(None) };
    let notice = limit.notice.to_string();
    Ok(accounts.observe_limit(namespace, binding, limit).await?.then_some(notice))
}

/// `binding` as its convoy's bindings read now.
async fn reread(accounts: &dyn AccountRecords, namespace: &str, binding: &BindingRecord) -> Result<BindingRecord, String> {
    let convoy = requester_parts(&binding.spec.requester).map(|(convoy, _)| convoy).unwrap_or_default();
    accounts
        .convoy_bindings(namespace, &convoy, true)
        .await?
        .into_iter()
        .find(|current| current.name == binding.name)
        .ok_or_else(|| format!("account binding `{}` is gone", binding.name))
}

/// Bind requesters the home pass found without a binding; one bound meanwhile keeps its binding.
pub async fn bind_unbound(
    accounts: &dyn AccountRecords,
    namespace: &str,
    convoy: &ConvoyRead,
    unbound: Vec<Unbound>,
    random: &dyn RandomSource,
    now: Timestamp,
) -> Result<Vec<(String, BindingChange)>, String> {
    let mut pending = Vec::new();
    for Unbound { alternatives, carried, judged } in unbound {
        let selected = select(&alternatives, carried.as_deref().map(|credential| (credential, SNAPSHOT_PIN)), &judged, random)?;
        pending.push(binding_record(Some(&convoy.launch.project), convoy.name(), &alternatives, selected, now)?);
    }
    let changes = pending.iter().map(|binding| (binding.name.clone(), BindingChange::Opened)).collect();
    accounts.open(namespace, pending).await?;
    Ok(changes)
}

/// One role of a convoy and the accounts it could move to now (#5046): its alternatives less the
/// credentials at a limit or under the reserve, its open binding, and its candidates' usage.
pub struct RoleAccounts {
    pub alternative: RequesterAlternatives,
    pub current: Option<BindingRecord>,
    pub judged: Judged,
}

/// [`RoleAccounts`] of `role` in convoy `convoy_name`, recording on its open binding a limit its
/// harness reported that the binding pass has not yet recorded, so the credential is skipped
/// (#4906).
#[allow(clippy::too_many_arguments)]
pub async fn role_accounts(
    reads: &AccountAccessReads,
    convoys: &dyn LifecycleReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    convoy_name: &str,
    role: &str,
    usage: Usage<'_>,
    now: Timestamp,
) -> Result<(ConvoyRead, RoleAccounts), String> {
    let convoy = convoy_reads::here(convoys, convoy_name)?.ok_or_else(|| format!("convoy `{convoy_name}` is not held here"))?;
    let workflow = admitted_workflow(&convoy);
    let project = Some(convoy.launch.project.as_str());
    let mut alternatives = current_alternatives(reads, namespace, project, convoy.launch.repositories(), &workflow).await?;
    alternatives.retain(|alternative| alternative.requester.role == role);
    let access = alternatives
        .first()
        .map(|alternative| alternative.requester.access.clone())
        .ok_or_else(|| format!("role `{role}` of convoy `{convoy_name}` declares no account requirement"))?;
    let current =
        accounts.requester_binding(namespace, convoy_name, role, &access).await?.filter(|current| current.spec.state.value.is_open());
    // A limit the harness reported that the binding pass has not yet recorded is recorded on the
    // binding this rebind closes, so the draw below skips its credential (#4906).
    let current = match current {
        Some(current) => {
            if observe_reported_limit(accounts, namespace, &current).await?.is_some() {
                Some(reread(accounts, namespace, &current).await?)
            } else {
                Some(current)
            }
        }
        None => None,
    };
    let judged = exclude_limited(&mut alternatives, accounts, namespace, usage, now).await?;
    let alternative = alternatives.into_iter().next().expect("the role's alternatives");
    Ok((convoy, RoleAccounts { alternative, current, judged }))
}

/// An explicit rebind (#3882 lifecycle): the old binding is closed for `reason` and kept for
/// attribution, and a new one opens by pin or draw for the requester. Its places see the new
/// opening, remove the old copies and restart the harness, which continues its conversation on the
/// new account.
#[allow(clippy::too_many_arguments)]
pub async fn rebind(
    reads: &AccountAccessReads,
    convoys: &dyn LifecycleReads,
    accounts: &dyn AccountRecords,
    namespace: &str,
    convoy_name: &str,
    role: &str,
    pin: Option<&str>,
    usage: Usage<'_>,
    random: &dyn RandomSource,
    now: Timestamp,
    reason: &str,
) -> Result<AccountBindingSpec, String> {
    let (convoy, RoleAccounts { alternative, current, judged }) =
        role_accounts(reads, convoys, accounts, namespace, convoy_name, role, usage, now).await?;
    let selected = select(&alternative, pin.map(|pin| (pin, REBIND_PIN)), &judged, random)?;
    let opened = binding_record(Some(convoy.launch.project.as_str()), convoy_name, &alternative, selected, now)?;
    let delivered_until = match current {
        Some(current) => delivered_anywhere(accounts, namespace, &current.name).await?.then_some(now),
        None => None,
    };
    let spec = opened.spec.clone();
    accounts.rebind_because(namespace, opened, delivered_until, now, reason).await?;
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::SeededRandom;

    fn alternatives(names: &[&str], excluded: &[&str]) -> RequesterAlternatives {
        RequesterAlternatives {
            requester: Requester {
                vessel: "work".into(),
                role: "coder".into(),
                item: "claude-code".into(),
                access: AccessName("claude:subscription".into()),
            },
            candidates: names
                .iter()
                .map(|name| {
                    (
                        CredentialName((*name).into()),
                        Candidate {
                            account: Some(format!("{name}@example.com")),
                            grants: BTreeMap::from([(GrantName("claude-box-accounts".into()), GrantScope { scope: "account".into() })]),
                            epoch: 1,
                            binaries: BTreeSet::new(),
                        },
                    )
                })
                .collect(),
            exclusions: excluded.iter().map(|name| (CredentialName((*name).into()), "host `b1` does not hold it".into())).collect(),
        }
    }

    fn needing_claude() -> RequesterAlternatives {
        let mut set = alternatives(&["claude-max"], &[]);
        set.candidates.get_mut(&CredentialName("claude-max".into())).expect("candidate").binaries = BTreeSet::from(["claude".to_string()]);
        set
    }

    fn facts(harnesses: &[&str], image: Option<bool>) -> FulfilmentFacts {
        FulfilmentFacts {
            harnesses: harnesses.iter().map(|adapter| ((*adapter).to_string(), Default::default())).collect(),
            toolchains: BTreeMap::from([("cargo".to_string(), "1".to_string())]),
            image: image.map(|_| "crew:1".to_string().into()),
            image_present: image,
            ..Default::default()
        }
    }

    fn check(spec: &FulfilmentKindSpec, facts: Option<&FulfilmentFacts>) -> (Result<(), String>, RequesterAlternatives) {
        let mut set = [needing_claude()];
        let site = BinarySite::new(spec, "b5", "docker-crew", facts);
        let result = check_placement(&mut set, "b5", None, &site);
        let [set] = set;
        (result, set)
    }

    fn docker_spec() -> FulfilmentKindSpec {
        FulfilmentKindSpec::builder()
            .host_ref("b5".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::DockerPerVessel { image: Some("crew:1".into()) })
            .build()
    }

    fn composed_docker_spec() -> FulfilmentKindSpec {
        FulfilmentKindSpec::builder()
            .host_ref("b5".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::DockerPerVessel { image: None })
            .build()
    }

    fn direct_spec() -> FulfilmentKindSpec {
        FulfilmentKindSpec::builder().host_ref("b5".into()).pool("cleat".into()).realisation(FulfilmentRealisation::HostDirect).build()
    }

    // Behaviour (#4950): a Docker crew's required binary is checked in its image, whatever the
    // host has; the image's probe finding it places the crew.
    #[test]
    fn a_docker_crew_is_placed_when_its_image_has_the_required_binary() {
        let (result, set) = check(&docker_spec(), Some(&facts(&["claude-code"], Some(true))));
        result.expect("placed");
        assert!(set.exclusions.is_empty());
    }

    // Behaviour (#4950): the same requirement on a host-direct kind is refused when the host's
    // probe does not find the binary, and the refusal names the host as the side checked.
    #[test]
    fn a_host_direct_crew_is_refused_without_the_binary_on_the_host() {
        let (result, set) = check(&direct_spec(), Some(&facts(&[], None)));
        let error = result.expect_err("refused");
        assert!(error.contains("required binary `claude` is absent on host `b5` (host-direct placement `docker-crew`)"), "{error}");
        assert!(set.exclusions.values().next().expect("excluded").contains("on host `b5`"));
    }

    // Behaviour (#4950): an image without the binary refuses, naming the image side.
    #[test]
    fn a_docker_crew_is_refused_when_its_image_lacks_the_binary() {
        let (result, _) = check(&docker_spec(), Some(&facts(&["codex"], Some(true))));
        assert!(result.expect_err("refused").contains("absent in the vessel image (placement `docker-crew`), not on host `b5`"));
    }

    // Behaviour (#4950): contents nobody observed (no facts, an image not present locally, a
    // binary no probe looks for) are unknown: neither refused nor confirmed.
    #[test]
    fn unobserved_contents_are_unknown_and_not_refused() {
        check(&docker_spec(), None).0.expect("no facts");
        check(&docker_spec(), Some(&facts(&[], Some(false)))).0.expect("image not present");
        let unchecked = FulfilmentFacts { image: Some("crew:1".to_string().into()), ..Default::default() };
        check(&docker_spec(), Some(&unchecked)).0.expect("image presence unknown");
        let mut set = [needing_claude()];
        set[0].candidates.values_mut().for_each(|candidate| candidate.binaries = BTreeSet::from(["jq".to_string()]));
        // Facts of the terminal pool alone, as discovery publishes for a composed Docker kind, and
        // for a host-direct kind whose probe failed.
        let pool_only = FulfilmentFacts { crew_pool_missing: Some(false), ..Default::default() };
        check(&composed_docker_spec(), Some(&pool_only)).0.expect("composed kind");
        check(&direct_spec(), Some(&pool_only)).0.expect("failed probe");
        let observed = facts(&["codex"], Some(true));
        let site = BinarySite::new(&docker_spec(), "b5", "docker-crew", Some(&observed));
        check_placement(&mut set, "b5", None, &site).expect("unprobed binary");
    }

    // Behaviour (#3884): a fixed seed repeats its draw, the draw ranges over every usable
    // candidate, and an excluded candidate is never drawn.
    #[test]
    fn a_seeded_draw_is_uniform_over_usable_candidates_only() {
        let set = alternatives(&["box-a", "box-b", "box-c"], &["box-b"]);
        let draw = |seed| select(&set, None, &Judged::default(), &SeededRandom::new(seed)).expect("draw");
        assert_eq!(draw(7), draw(7));
        let drawn = (0..64).map(|seed| draw(seed).credential.0).collect::<BTreeSet<_>>();
        assert_eq!(drawn, BTreeSet::from(["box-a".into(), "box-c".into()]));
        let Selected { credential, selection: Selection::Draw { index, .. }, .. } = draw(7) else { panic!("a draw") };
        assert_eq!(set.usable()[index as usize], &credential);
    }

    // Behaviour (#3882): a pin of an authorized candidate the placement cannot use refuses with
    // the exclusion's reason; it never falls back to the draw.
    #[test]
    fn an_excluded_pin_refuses_with_the_exclusion() {
        let set = alternatives(&["box-a", "box-b"], &["box-b"]);
        assert_eq!(
            select(&set, Some(("box-b", CONVOY_START_PIN)), &Judged::default(), &SeededRandom::new(1)).expect_err("excluded"),
            "account pin `box-b` for role `coder` is refused: host `b1` does not hold it"
        );
    }

    // Behaviour (#4906): a draw skips each candidate whose credential's latest reported limit has
    // not reset by now, naming the reset and the harness that reported it; a limit already reset,
    // or of a credential that is no candidate, excludes nothing; an exclusion already held keeps
    // its reason. Generator: five candidates, some excluded by the host, each credential with no
    // limit, one reset before now, at now, or after it.
    #[hegel::test]
    fn a_draw_skips_credentials_until_their_reported_limit_resets(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let names = ["box-a", "box-b", "box-c", "box-d", "box-e"];
        let host_excluded: Vec<&str> = names[..4].iter().copied().filter(|_| tc.draw(gs::integers::<u8>().max_value(3)) == 0).collect();
        let mut set = [alternatives(&names[..4], &host_excluded)];
        let now = Timestamp::from_micros(1_000_000);
        let mut limits = BTreeMap::new();
        for name in names {
            let offset = match tc.draw(gs::integers::<u8>().max_value(3)) {
                0 => continue,
                1 => -1,
                2 => 0,
                _ => 1,
            };
            let resets_at = Timestamp::from_micros(1_000_000 + offset * 3_600_000_000);
            let entry =
                UsageLimitEntry { notice: "You've hit your weekly limit".into(), resets_at, observed_at: Timestamp::from_micros(0) };
            limits.insert(CredentialName(name.into()), entry);
        }
        exclude_at_limit(&mut set, &limits, now);
        let [set] = set;
        for name in &names[..4] {
            let credential = CredentialName((*name).into());
            let reason = set.exclusions.get(&credential).map(String::as_str);
            let limited = limits.get(&credential).filter(|limit| limit.resets_at > now);
            match (host_excluded.contains(name), limited) {
                (true, _) => assert_eq!(reason, Some("host `b1` does not hold it")),
                (false, Some(_)) => {
                    assert_eq!(reason, Some("at its usage limit until 1970-01-01T01:00:01Z, as claude-code reported"));
                }
                (false, None) => assert_eq!(reason, None, "{name}"),
            }
        }
        assert!(!set.exclusions.contains_key(&CredentialName("box-e".into())), "a credential that is no candidate is not excluded");
    }
}
