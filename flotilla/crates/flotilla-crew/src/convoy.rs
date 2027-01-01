//! The engine Convoy controller (#3108 C4'), kept apart from crew operations.
//!
//! A convoy is its engine launch, as it reads here. This controller turns what its home
//! observes of a launch into the launch's edges and the home's notes on it: observed promises
//! become the engine's Observer edges, change requests found on its branches are linked, landing's
//! settlement delivers it, and a convoy whose work failed ends Failed, a person told when its
//! vessel failed. It writes no phase: each read derives them from the launch and its joins, and a
//! capacity wait is a note in the home's memory. Once the launch has ended
//! and its checkouts are released, its prepared snapshots are collected and its notes dropped. It
//! creates and deletes no vessels; the vessel requester does, from the convoys' works.
//!
//! This module calls no other crew module.
use chrono::{DateTime, Utc};
use flotilla_protocol::{LeafAddress, Subject};
use flotilla_resources::address::record_name;
use flotilla_resources::attentions::{Attention, Attentions, Fact};
use flotilla_resources::capabilities::CapabilityDeclarations;
use flotilla_resources::convoy::engine::{
    checkout_holder, deciding, note, Actor, Delivery, EngineConvoyPath, EngineConvoys, SettlementEvidence,
};
use flotilla_resources::convoy::promises::{self, PromiseState};
use flotilla_resources::convoy::reconcile::*;
use flotilla_resources::convoy_notes::NotePatch;
use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::crew_sessions::CrewState;
use flotilla_resources::host_records::{HostFacts, HostRecords};
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_resources::vessel_records::{LeaseRealisation, LeasingHost, VesselRecord, WaitingWork};
use flotilla_resources::*;
use flotilla_store::{kind_ports::KindKeyed, load_metrics::carry, PreparedSnapshotGarbageCollector, PreparedSnapshots};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone)]
pub struct ConvoyReconciler {
    artifacts: Option<Arc<dyn KindKeyed<Artifact>>>,
    change_requests: Option<Arc<dyn KindKeyed<ChangeRequest>>>,
    forges: Option<Arc<dyn flotilla_resources::forge_records::ForgeRecords>>,
    /// The planners' Host port: a host by name, and its changes.
    hosts: Arc<dyn HostRecords>,
    change_request_stale_after: std::time::Duration,
    clock: Arc<dyn Clock>,
    prepared_snapshot_gc: Option<PreparedSnapshotGarbageCollector>,
    /// The engine's convoys.
    engine: EngineConvoyPath,
    /// The engine's Messages.
    messages: crate::ports::MessagePath,
    lifecycle_reads: Arc<dyn lifecycle_reads::LifecycleReads>,
    /// The namespace its Messages, Artifacts and change requests are kept in.
    namespace: String,
    /// Where a person is told of a convoy that failed with its vessel; none tells no one.
    attentions: Option<Arc<dyn Attentions>>,
    /// The fulfilment kinds a lease's realisation is read from, and the units its needs take:
    /// without them a lease is judged by its host's free space alone.
    lease_terms: Option<(Arc<dyn KindKeyed<FulfilmentKind>>, Arc<CapabilityDeclarations>)>,
}

/// The kind a landing convoy notes its crews' AgentSessions under, whose changes wake it.
pub const AGENT_SESSIONS: &str = "AgentSession";

/// The seats of a landing convoy, by work and role, whose session runs or is still to: each with
/// the claim that covers what it was given, where a turn of it is under way.
struct LiveSeats {
    seats: BTreeMap<(String, String), Option<DateTime<Utc>>>,
}

impl LiveSeats {
    fn read(reads: &dyn LifecycleReads, engine: &dyn EngineConvoys, convoy: &ConvoyRead) -> Result<Self, String> {
        let mut sessions = crew_sessions::of_convoy(reads, convoy.name())?;
        sessions.retain(|session| session.of(convoy) && matches!(session.state(), CrewState::Starting | CrewState::Running));
        // Noted before their activity is read, so a turn that ends after the read wakes the convoy.
        let agents = sessions.iter().filter_map(|session| Some(session.agent_session()?.0)).collect();
        engine.memory().note_evidence(convoy.name(), AGENT_SESSIONS, agents);
        let mut claims = None;
        let mut seats = BTreeMap::new();
        for session in &sessions {
            let Some(work) = session.work() else { continue };
            let seat = (work.to_owned(), session.role().to_owned());
            let claimed = if crew_sessions::agent_view(reads, session).is_some_and(|agent| agent.in_turn()) {
                if claims.is_none() {
                    claims = Some(claims_of(engine, convoy)?);
                }
                // A seat that claimed nothing itself is covered by the convoy's last claim.
                claims.as_ref().and_then(|claims| claims.get(&seat).or_else(|| claims.values().max()).copied())
            } else {
                None
            };
            let held = seats.entry(seat).or_default();
            *held = claimed.max(*held);
        }
        Ok(Self { seats })
    }
}

/// When each seat of `convoy` last claimed its work done: its newest submission, or where it kept
/// a promise with none, the keep.
fn claims_of(engine: &dyn EngineConvoys, convoy: &ConvoyRead) -> Result<BTreeMap<(String, String), DateTime<Utc>>, String> {
    // A submission's time is in the convoy's log, not its record.
    let recorded = engine.recorded_promises(&convoy.launch)?;
    let promises = recorded.as_ref().unwrap_or(&convoy.launch.promises);
    let mut claims = BTreeMap::new();
    for promise in promises.values().flat_map(BTreeMap::values).flatten().filter(|promise| promise.state == PromiseState::Kept) {
        let kept = || convoy.launch.seats.get(&promise.vessel)?.get(&promise.role)?.kept_at;
        if let Some(at) = promise.submissions.last().and_then(|submission| submission.submitted_at).or_else(kept) {
            let claimed = claims.entry((promise.vessel.clone(), promise.role.clone())).or_insert(at);
            *claimed = at.max(*claimed);
        }
    }
    Ok(claims)
}

/// What one pass did to the launch, and the deadline at which it must look again without a change.
#[derive(Debug, Clone, Default)]
pub struct ConvoyPass {
    requeue_after: Option<std::time::Duration>,
}

impl ConvoyPass {
    /// When the convoy must be passed again without a change.
    pub fn requeue_after(&self) -> Option<std::time::Duration> {
        self.requeue_after
    }
}

impl ConvoyReconciler {
    /// Reads the engine's lifecycle readings of vessels, sessions and checkouts through
    /// `lifecycle_reads`, and the hosts its placements chose through `hosts`, and decides on the
    /// engine's `engine` convoys and `messages`; the kinds kept by namespace are read in `namespace`.
    pub fn new(
        lifecycle_reads: Arc<dyn lifecycle_reads::LifecycleReads>,
        hosts: Arc<dyn HostRecords>,
        engine: EngineConvoyPath,
        messages: crate::ports::MessagePath,
        namespace: &str,
    ) -> Self {
        Self {
            artifacts: None,
            change_requests: None,
            forges: None,
            hosts,
            change_request_stale_after: std::time::Duration::from_secs(180),
            clock: Arc::new(SystemClock),
            prepared_snapshot_gc: None,
            engine,
            messages,
            lifecycle_reads,
            namespace: namespace.to_owned(),
            attentions: None,
            lease_terms: None,
        }
    }

    /// Judges what a waiting vessel's lease asks of its host by its kind in `kinds`, and by the units
    /// `declared` says its needs take.
    pub fn with_lease_terms(mut self, kinds: Arc<dyn KindKeyed<FulfilmentKind>>, declared: Arc<CapabilityDeclarations>) -> Self {
        self.lease_terms = Some((kinds, declared));
        self
    }

    pub fn with_attentions(mut self, attentions: Arc<dyn Attentions>) -> Self {
        self.attentions = Some(attentions);
        self
    }

    /// Every home's artifacts, read by name.
    pub fn with_artifacts(mut self, artifacts: Arc<dyn KindKeyed<Artifact>>) -> Self {
        self.artifacts = Some(artifacts);
        self
    }

    /// Every home's change requests, read by name.
    pub fn with_change_requests(mut self, change_requests: Arc<dyn KindKeyed<ChangeRequest>>, stale_after: std::time::Duration) -> Self {
        self.change_requests = Some(change_requests);
        self.change_request_stale_after = stale_after;
        self
    }

    pub fn with_forges(mut self, forges: Arc<dyn flotilla_resources::forge_records::ForgeRecords>) -> Self {
        self.forges = Some(forges);
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_prepared_snapshot_gc(mut self, collector: PreparedSnapshotGarbageCollector) -> Self {
        self.prepared_snapshot_gc = Some(collector);
        self
    }

    /// Reads into `evidence` the crews' inboxes, and the messages in them that no completion claim of
    /// `convoy` covers: a claim covers what its crew had been given when it made it, so a message holds
    /// the landing until it is taken up and, where that was after the claim, until the turn that took
    /// it is over. A seat with no session to take a message up holds nothing.
    async fn read_uncovered(
        &self,
        engine: &Arc<dyn EngineConvoys>,
        convoy: &ConvoyRead,
        evidence: &mut SettlementEvidence,
    ) -> Result<(), ResourceError> {
        let (reads, engine, read) = (Arc::clone(&self.lifecycle_reads), Arc::clone(engine), convoy.clone());
        let live = tokio::task::spawn_blocking(carry(move || LiveSeats::read(reads.as_ref(), engine.as_ref(), &read)))
            .await
            .map_err(|error| ResourceError::other(format!("read the crews' sessions: {error}")))?
            .map_err(ResourceError::other)?;
        for (work, roles) in &convoy.crew {
            for role in roles.keys() {
                let seat = live.seats.get(&(work.clone(), role.clone()));
                let receiver = crate::leaf_engine::crew_role_address(&convoy.launch.project, convoy.name(), work, role);
                let claimed = seat.copied().flatten();
                let read = self.messages.uncovered_work(&self.namespace, &receiver, claimed).await.map_err(ResourceError::other)?;
                evidence.inboxes.extend(read.inbox.map(|inbox| inbox.to_string()));
                if seat.is_some() {
                    evidence.uncovered.extend(read.messages);
                }
            }
        }
        Ok(())
    }

    /// What the `waiting` works wait for of the hosts they were placed on, and when to look again
    /// without a change. Host, vessel, environment and convoy changes wake the convoy; a sleeping
    /// host also by the time it sleeps until, and any other when its last heartbeat goes stale, which
    /// nothing writes.
    async fn capacity(&self, waiting: &[WaitingWork<'_>]) -> Result<Capacity, ResourceError> {
        let mut capacity = Capacity::default();
        let mut reasons = Vec::new();
        for work in waiting {
            let now = self.clock.now();
            let (reference, kind) = (work.decision.target_host.reference.as_str(), work.kind());
            let host = self.hosts.get(reference).map_err(ResourceError::other)?;
            let status = host.as_ref().and_then(|host| host.status.clone()).map(|mut status| {
                status.apply_heartbeat_readiness(now);
                status
            });
            let sleeping_until = status.as_ref().and_then(|status| status.sleeping_until).filter(|until| *until > now);
            let ready = status.as_ref().is_some_and(|status| status.ready);
            let silent_at = host.as_ref().and_then(HostFacts::silent_at).filter(|silent| *silent > now);
            let (reason, until) = match (&host, &status) {
                (Some(host), Some(status)) if ready && sleeping_until.is_none() => (self.refusal(work, host, status).await?, silent_at),
                _ => {
                    let why = match &status {
                        _ if sleeping_until.is_some() => " (sleeping)",
                        Some(status) if !status.heartbeat_is_fresh(now) => " (it has gone silent)",
                        _ => "",
                    };
                    (
                        Some(format!("capacity for fulfilment `{kind}` on host `{reference}` is unavailable{why}")),
                        sleeping_until.or(silent_at),
                    )
                }
            };
            reasons.extend(reason.filter(|reason| !reasons.contains(reason)));
            capacity.until = capacity.until.into_iter().chain(until).min();
        }
        // Each on a line of its own: the starter is told each once, whichever others hold with it.
        capacity.reason = (!reasons.is_empty()).then(|| reasons.join("\n"));
        Ok(capacity)
    }

    /// Why ready `host`'s home refuses `work`'s lease, judged from the records it decides on as they
    /// are held here: a refusal is written nowhere.
    async fn refusal(&self, work: &WaitingWork<'_>, host: &HostFacts, status: &HostStatus) -> Result<Option<String>, ResourceError> {
        let (mut realisation, mut units) = (None, BTreeMap::new());
        if let Some((kinds, declared)) = &self.lease_terms {
            realisation = match kinds.get_read(&self.namespace, &work.kind()).await {
                Ok(read) => {
                    if let Some(missing) = status.missing_agents(&read.object.spec.realisation) {
                        let host = &work.decision.target_host.display_name;
                        return Ok(Some(format!("host `{host}` takes no crews directly: {}", missing.message)));
                    }
                    LeaseRealisation::of(&read.object.spec.realisation)
                }
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => return Err(error),
            };
            units = declared.units(work.requirement.every_need());
        }
        let (reads, name, home) = (Arc::clone(&self.lifecycle_reads), host.name.clone(), host.home.clone());
        let leases = tokio::task::spawn_blocking(carry(move || reads.vessels()?.live_on(&name, &home)))
            .await
            .map_err(|error| ResourceError::other(format!("read the host's leases: {error}")))?
            .map_err(ResourceError::other)?;
        let leasing = LeasingHost { below_floor: status.below_free_space_floor, units: &host.units, cap: host.lease_cap(realisation) };
        Ok(work.held_by(leasing, &units, &leases).map(|hold| hold.refusal(&work.decision.target_host.display_name)))
    }

    /// Notes `wait` as the convoy's capacity stall, or clears a capacity stall that has passed. The
    /// stall is the home's note; its count is the convoys-waiting-for-capacity gauge.
    fn note_capacity(&self, convoy: &ConvoyRead, wait: Option<&String>, now: DateTime<Utc>) -> Result<(), String> {
        let prior = convoy.notes.stalls.about(None).filter(|_| !convoy.is_over());
        let patch = match wait {
            Some(evidence) if prior.is_some_and(|stalled| stalled.cause == Some(StallCause::Capacity) && stalled.evidence == *evidence) => {
                return Ok(());
            }
            Some(evidence) => NotePatch::SetStall {
                condition: StalledCondition {
                    leaves: Vec::new(),
                    maker: Some(LeafMaker::Controller {
                        resource_kind: "Convoy".to_string(),
                        name: None,
                        retry: ControllerRetry::terminal(None, now, "a host with room for the convoy's vessels"),
                        ceiling: RetryCeiling::default(),
                    }),
                    evidence: evidence.clone(),
                    source: StallEvidenceSource::LeafEngine,
                    cause: Some(StallCause::Capacity),
                    began_at: prior.filter(|stalled| stalled.cause == Some(StallCause::Capacity)).map_or(now, |stalled| stalled.began_at),
                    rung: StallRung::Operator,
                    supervisor: None,
                    supervision_message: None,
                    supervision_index: None,
                    supervision_exhausted: false,
                    reason: None,
                    proposed_disposition: None,
                    nudge_history: Vec::new(),
                },
            },
            None if prior.is_some_and(|stalled| stalled.cause == Some(StallCause::Capacity)) => NotePatch::EndStall { seat: None },
            None => return Ok(()),
        };
        note(&self.engine, convoy, &patch).map(drop)
    }

    /// The checkouts held for `convoy`, at any home, each its latest launch.
    async fn held_checkouts(
        &self,
        convoy: &ConvoyRead,
    ) -> Result<BTreeMap<String, flotilla_resources::checkout_records::CheckoutRecord>, ResourceError> {
        let holder = checkout_holder(convoy);
        let reads = Arc::clone(&self.lifecycle_reads);
        let held = tokio::task::spawn_blocking(carry(move || reads.checkouts()?.held(&holder)))
            .await
            .map_err(|error| ResourceError::other(format!("read held checkouts: {error}")))?
            .map_err(ResourceError::other)?;
        Ok(flotilla_resources::checkout_records::latest_launches(held))
    }

    /// Every vessel launch of `convoy`'s works, at any home, ended or not.
    async fn launch_vessels(&self, convoy: &ConvoyRead) -> Result<Vec<VesselRecord>, ResourceError> {
        let reads = Arc::clone(&self.lifecycle_reads);
        let (name, home) = (convoy.name().to_owned(), convoy.launch.home.clone());
        let mut launches = tokio::task::spawn_blocking(carry(move || reads.vessels()?.of_convoy(&name)))
            .await
            .map_err(|error| ResourceError::other(format!("read the convoy's vessels: {error}")))?
            .map_err(ResourceError::other)?;
        launches.retain(|launch| launch.convoy_home == home);
        Ok(launches)
    }

    async fn room_waits(&self, convoy: &ConvoyRead, launches: &[VesselRecord]) -> Result<BTreeMap<String, String>, ResourceError> {
        let (reads, convoy, launches) = (Arc::clone(&self.lifecycle_reads), convoy.clone(), launches.to_vec());
        tokio::task::spawn_blocking(carry(move || flotilla_resources::vessel_records::room_waits(reads.as_ref(), &convoy, &launches)))
            .await
            .map_err(|error| ResourceError::other(format!("read what the convoy's vessels wait for: {error}")))?
            .map_err(ResourceError::other)
    }

    /// Notes and traces each repository of `convoy` whose change request landed on a target other
    /// than the one it declared, as its checkout's landing evidence shows. Nothing decides on it:
    /// it explains the convoy until its notes are dropped, and the trace keeps it.
    fn note_target_mismatches(
        &self,
        engine: &dyn EngineConvoys,
        convoy: &ConvoyRead,
        checkouts: &BTreeMap<String, flotilla_resources::checkout_records::CheckoutRecord>,
    ) {
        let mismatches = target_mismatches(convoy, checkouts);
        for mismatch in &mismatches {
            tracing::warn!(
                convoy = %convoy.name(),
                repository = %mismatch.repo_ref.0,
                change_request = %mismatch.change_request_id,
                declared = %mismatch.declared_target_ref,
                observed = %mismatch.observed_target_ref,
                "a delivered convoy's change request landed on a target other than the one its repository declared"
            );
        }
        engine.memory().update(convoy.name(), |notes| notes.target_mismatches = mismatches);
    }

    /// Tells a person that `convoy` fails for `reason` when a vessel of it failed: no seat of it is left
    /// to stall. It is told before the launch ends, so a crash between the two tells it again, which
    /// changes nothing. A seat a supervisor failed was a ruling, and a standing role's own hold says
    /// when its launches keep failing.
    async fn tell_vessel_failed(&self, convoy: &ConvoyRead, reason: &str) {
        let Some(attentions) = self.attentions.as_ref().filter(|_| !convoy.launch.standing()) else {
            return;
        };
        // The convoy ends all the same, whatever cannot be read or told: its slot is not held for a message.
        let vessels = match self.launch_vessels(convoy).await {
            Ok(vessels) => vessels,
            Err(error) => {
                tracing::warn!(convoy = %convoy.name(), %error, "a failed convoy's vessels could not be read to tell a person");
                return;
            }
        };
        let failed = vessels.into_iter().find(|vessel| {
            vessel.phase() == VesselPhase::Failed && convoy.work.get(vessel.work()).is_some_and(|work| work.phase == WorkPhase::Failed)
        });
        let Some(vessel) = failed else { return };
        let fact = Fact::VesselFailed { convoy: convoy.name().to_owned(), vessel: vessel.work().to_owned() };
        if let Err(error) = attentions.raise(&self.namespace, &Attention::new(fact, reason, vessel.since)).await {
            tracing::warn!(convoy = %convoy.name(), %error, "a failed convoy could not be told to a person");
        }
    }

    /// An ended launch's teardown: once the checkouts held for it are released, its prepared
    /// snapshots are collected and its home's notes on it dropped.
    async fn tear_down(&self, engine: &dyn EngineConvoys, convoy: &ConvoyRead) -> Result<(), ResourceError> {
        let holding = self
            .held_checkouts(convoy)
            .await?
            .into_values()
            .any(|checkout| !checkout.reading.ended() && !matches!(checkout.spec, CheckoutSpec::Observed(_)));
        if holding {
            // The Checkout controller releases them; their changes wake the convoy again.
            return Ok(());
        }
        if let Some(collector) = &self.prepared_snapshot_gc {
            if let Some(admission) = &convoy.launch.admission {
                collector.release(convoy.name(), &PreparedSnapshots::of(admission)).await?;
            }
        }
        engine.memory().forget(convoy.name());
        Ok(())
    }

    /// An ended convoy's submitted PRs still resolve by the world (#3108 ruling 1): the change
    /// requests its Submitted pr promises name are noted, so their changes wake it, and read, and
    /// one recorded merge or close a pass is the engine's edge, however long ago it was recorded.
    /// Nothing else of an ended convoy is read.
    async fn resolve_ended_submissions(&self, engine: &dyn EngineConvoys, convoy: &ConvoyRead) -> Result<(), ResourceError> {
        if self.change_requests.is_none() {
            return Ok(());
        }
        let forges = self.forge_specs(convoy).await?;
        let names: BTreeSet<String> = promises::ended_submissions(convoy, &forges).iter().filter_map(record_name).collect();
        engine.memory().note_evidence(convoy.name(), ChangeRequest::API_PATHS.kind, names.clone());
        if names.is_empty() {
            return Ok(());
        }
        let change_requests = self.read_change_requests(&self.namespace, names, &forges).await?;
        if let Some(promises::DueObservation { vessel, role, operation }) =
            promises::next_ended_observation(convoy, &change_requests, &forges, self.clock.now())
        {
            if let Err(error) = engine.promise(&convoy.launch, &vessel, &role, &operation, Actor::Observer).await {
                tracing::info!(convoy = %convoy.name(), %vessel, %role, %error, "the engine refused an ended convoy's observed promise edge");
            }
        }
        Ok(())
    }

    /// The specs of the forges `convoy`'s records name, each read by key: a source's `service` is a
    /// forge's id or its service URL. None without a Forge reader. A service no forge answers to
    /// adds none, and an address resolved through it fails as an undeclared forge.
    async fn forge_specs(&self, convoy: &ConvoyRead) -> Result<Vec<flotilla_resources::ForgeSpec>, ResourceError> {
        let Some(forges) = &self.forges else { return Ok(Vec::new()) };
        let mut services = BTreeSet::new();
        let launch = &convoy.launch;
        services.extend(launch.subjects.iter().map(|linked| linked.subject.source.service.clone()));
        services.extend(launch.unlinked.iter().map(|subject| subject.source.service.clone()));
        for submission in convoy.promises().flat_map(|promise| &promise.submissions) {
            if let Ok(LeafAddress::ChangeRequest { service, .. } | LeafAddress::Issue { service, .. }) = submission.subject().parse() {
                services.insert(service);
            }
        }
        let mut found = BTreeMap::new();
        for service in services {
            for forge in [forges.forge(&service).await, forges.at_service_url(&service).await] {
                if let Some(forge) = forge.map_err(ResourceError::other)? {
                    found.insert(forge.forge_id.clone(), forge);
                }
            }
        }
        Ok(found.into_values().collect())
    }

    /// The change requests `names` names, each by its record name: every home's copy of it,
    /// selected as the listing selected them. None without a ChangeRequest reader.
    async fn read_change_requests(
        &self,
        namespace: &str,
        names: BTreeSet<String>,
        forges: &[flotilla_resources::ForgeSpec],
    ) -> Result<BTreeMap<String, ResourceObject<ChangeRequest>>, ResourceError> {
        let Some(change_requests) = &self.change_requests else { return Ok(BTreeMap::new()) };
        let mut sources = Vec::new();
        for name in names {
            sources.extend(change_requests.get_all(namespace, &name).await?);
        }
        Ok(select_change_requests(sources.iter().map(|source| &source.object))
            .into_values()
            .filter_map(|record| {
                let name = record.spec.address(forges).ok().and_then(|address| record_name(&address))?;
                Some((name, record))
            })
            .collect())
    }
}

/// The capacity a convoy waits for: why, if it does, and when to look again without a change.
#[derive(Default)]
struct Capacity {
    reason: Option<String>,
    until: Option<DateTime<Utc>>,
}

/// Whether a vessel is placed at any home, among a convoy's `launches`: the newest launch of one of
/// its works at a home that is not released, as the vessel listing shows a live convoy's vessels.
fn has_vessel(launches: &[VesselRecord]) -> bool {
    let mut newest = BTreeMap::<(&str, &str, &str), &VesselRecord>::new();
    for record in launches {
        let work = (record.home.as_str(), record.convoy_home.as_str(), record.launch_of.as_str());
        if newest.get(&work).is_none_or(|held| held.launch_number() < record.launch_number()) {
            newest.insert(work, record);
        }
    }
    newest.values().any(|record| record.reading != flotilla_protocol::LifecycleReading::Released)
}

/// Why a convoy that reads Failed failed: the first failed work's reason, as its vessel
/// or failed seat says it, after the work's name in a convoy of several. The convoy's end keeps it
/// after the vessel that said it is gone.
pub(crate) fn failed_work_reason(convoy: &ConvoyRead) -> String {
    let failed = convoy.work.iter().filter(|(_, work)| work.phase == WorkPhase::Failed);
    for (name, work) in failed {
        let seat = convoy.crew.get(name).into_iter().flatten().find(|(_, crew)| crew.phase == CrewWorkPhase::Failed);
        let reason = seat
            .and_then(|(role, crew)| crew.message.as_deref().map(|message| format!("crew {role} failed: {message}")))
            .or_else(|| work.message.clone());
        if let Some(reason) = reason {
            return if convoy.work.len() > 1 { format!("work {name} failed: {reason}") } else { reason };
        }
    }
    format!("the convoy's work {:?}", convoy.phase)
}

/// The convoy, homed at `here`, that session launch `name` at `home` is held for, if it is a
/// crew's: mapped through the vessel the launch is held for. A commit of the launch wakes that
/// convoy (a turn's delivery holds its landing); what its agent does in the session commits no
/// launch, so it wakes nothing.
pub fn session_launch_convoy(
    reads: &dyn lifecycle_reads::LifecycleReads,
    name: &str,
    home: &str,
    here: &str,
) -> Result<Option<String>, String> {
    let Some(launch) = crew_sessions::launch(reads, name, Some(home))? else { return Ok(None) };
    let holder = crew_sessions::holder(reads, &launch)?;
    Ok(holder.filter(|holder| holder.convoy_home == here).map(|holder| holder.convoy))
}

impl ConvoyReconciler {
    /// One pass over `convoy`, as it reads now: its edges written and its home's notes
    /// made, and when it must look again without a change.
    pub async fn pass(&self, convoy: &ConvoyRead) -> Result<ConvoyPass, ResourceError> {
        // Another home's convoy is its home's to judge.
        let Some(engine) = deciding(&self.engine, convoy) else { return Ok(ConvoyPass::default()) };
        let now = self.clock.now();
        if convoy.is_over() {
            // An ended convoy waits on no host, and of its evidence reads only the change requests
            // its submitted PRs name, so no other change wakes it.
            engine.memory().drop_evidence(convoy.name());
            if convoy.launch.ended.is_none() {
                // It reads Failed from a failed work; the launch has not ended yet.
                let reason = failed_work_reason(convoy);
                self.tell_vessel_failed(convoy, &reason).await;
                engine.fail(&convoy.launch, &reason).await.map_err(ResourceError::other)?;
                return Ok(ConvoyPass::default());
            }
            self.tear_down(engine.as_ref(), convoy).await?;
            self.resolve_ended_submissions(engine.as_ref(), convoy).await?;
            return Ok(ConvoyPass::default());
        }

        // What the pass reads is noted first: a change after the note wakes the convoy again, and
        // one before it is in the read. The ledger's artifacts are named by the convoy alone. Of
        // its change requests, those its checkouts name and those named through a Forge are
        // known only after reads that may fail; until a pass gets that far the convoy is woken
        // by any change request.
        let memory = engine.memory();
        // A report's artifact is read the way a ledger's is (#4968).
        let needs_ledger = [promises::PromiseKind::DecisionLedger, promises::PromiseKind::Report]
            .into_iter()
            .any(|kind| promises::needs_observation(convoy, kind));
        let artifact_names = match &self.artifacts {
            Some(_) if needs_ledger => promises::ledger_artifact_names(convoy),
            _ => BTreeSet::new(),
        };
        memory.note_evidence(convoy.name(), Artifact::API_PATHS.kind, artifact_names.clone());
        if self.change_requests.is_some() {
            memory.note_evidence_unread(convoy.name(), ChangeRequest::API_PATHS.kind, convoy_change_request_names(convoy, &[]));
        }

        // A work waits for capacity until its vessel is leased. The hosts such works were placed on
        // are noted before they are read, so a change of one after the read wakes the convoy.
        let launches = self.launch_vessels(convoy).await?;
        let waiting = WaitingWork::of(convoy, &launches);
        let hosts = waiting.iter().map(|work| work.decision.target_host.reference.as_str().to_owned()).collect();
        memory.note_evidence(convoy.name(), Host::API_PATHS.kind, hosts);
        let mut capacity = self.capacity(&waiting).await?;
        // A leased vessel its provider has no room for waits as well (#6089).
        let refused = self.room_waits(convoy, &launches).await?;
        if !refused.is_empty() {
            capacity.reason = Some(capacity.reason.into_iter().chain(refused.into_values()).collect::<Vec<_>>().join("\n"));
        }
        self.note_capacity(convoy, capacity.reason.as_ref(), now).map_err(ResourceError::other)?;
        let look_again = capacity.until.map(|until| until.signed_duration_since(now).to_std().unwrap_or_default());
        if capacity.reason.is_some() && !has_vessel(&launches) {
            // A convoy waiting for its first vessel reads no change request.
            memory.settle_evidence(convoy.name(), ChangeRequest::API_PATHS.kind);
            return Ok(ConvoyPass { requeue_after: look_again });
        }

        let is_landing = convoy.phase == ConvoyPhase::Landing;
        // Landing's evidence is read after this position, so its delivery can be refused if any
        // of it is written in between.
        let mut evidence =
            SettlementEvidence::after(if is_landing { engine.position().map_err(ResourceError::other)? } else { BTreeMap::new() });
        let checkouts = self.held_checkouts(convoy).await?;
        let forges = self.forge_specs(convoy).await?;
        // A checkout's inspection names the change request its branch is associated with; what
        // that request came to is the forge observation's.
        let names_change_request =
            checkouts.values().any(|checkout| checkout.inspection().is_some_and(|inspection| inspection.change_request.is_some()));
        let needs_pr = is_landing || names_change_request || promises::needs_observation(convoy, promises::PromiseKind::Pr);
        let change_request_names = match &self.change_requests {
            Some(_) if needs_pr => change_request_record_names(convoy, &checkouts, &forges),
            _ => BTreeSet::new(),
        };
        engine.memory().note_evidence(convoy.name(), ChangeRequest::API_PATHS.kind, change_request_names.clone());
        let change_requests = if needs_pr {
            self.read_change_requests(&self.namespace, change_request_names.clone(), &forges).await?
        } else {
            BTreeMap::new()
        };
        // Evidence is aged against a clock read after it is read: a change request this home
        // observes is confirmed as it is read, and must not appear to come from the future.
        let now = self.clock.now();
        let state_of = |subject: &Subject| {
            let address = flotilla_resources::address::subject_address(subject, &forges).ok()?;
            change_requests.get(&record_name(&address)?)?.status.as_ref()?.state.value
        };

        // Change requests found on the convoy's branches are linked as what it produces.
        for subject in observed_change_request_subjects(convoy, &checkouts, &forges, &state_of).map_err(ResourceError::other)? {
            if convoy.launch.unlinked.contains(&subject) || convoy.produces_any(|held| *held == subject) {
                continue;
            }
            if let Err(error) = engine.link(&convoy.launch, &subject, SubjectDiscoverySource::Branch).await {
                tracing::debug!(convoy = %convoy.name(), ?subject, %error, "the engine did not link a branch's change request");
            }
        }

        let artifacts = match &self.artifacts {
            // Only the artifacts its ledger promises name, each by its name.
            Some(artifacts) if needs_ledger => {
                let mut held = BTreeMap::new();
                for name in artifact_names {
                    match artifacts.get_read(&self.namespace, &name).await {
                        Ok(read) => {
                            held.insert(name, read.object);
                        }
                        Err(ResourceError::NotFound { .. }) => {}
                        Err(error) => return Err(error),
                    }
                }
                held
            }
            _ => BTreeMap::new(),
        };
        // Every observation due, each its own edge made against the record as it then is: an
        // observation a pass would wake a pass per edge.
        for observation in promises::due_observations(convoy, &change_requests, &artifacts, &forges, now, self.change_request_stale_after) {
            let promises::DueObservation { vessel, role, operation } = observation;
            if let Err(error) = engine.promise(&convoy.launch, &vessel, &role, &operation, Actor::Observer).await {
                tracing::info!(convoy = %convoy.name(), %vessel, %role, %error, "the engine refused an observed promise edge");
            }
        }

        let mut pass = ConvoyPass { requeue_after: look_again };
        let settlement = is_landing.then(|| {
            evaluate_landing_settlement_with_disposition(
                convoy,
                &checkouts,
                &launches,
                &change_requests,
                &forges,
                self.change_request_stale_after,
                now,
            )
        });
        if let Some(disposition) = settlement.as_ref().and_then(|settlement| settlement.disposition.as_deref()) {
            // Noted before the messages are read, so one written after the read wakes the convoy.
            let on_messages = |lands| engine.memory().update(convoy.name(), |notes| notes.lands_on_messages = lands);
            on_messages(true);
            self.read_uncovered(engine, convoy, &mut evidence).await?;
            evidence.checkouts = checkouts.values().map(|checkout| checkout.name.clone()).collect();
            evidence.change_requests = change_request_names;
            match engine.deliver(&convoy.launch, disposition, &evidence).await {
                Ok(Delivery::Delivered) => {
                    on_messages(false);
                    self.note_target_mismatches(engine.as_ref(), convoy, &checkouts);
                }
                Ok(Delivery::Uncovered(messages)) => {
                    tracing::info!(convoy = %convoy.name(), ?messages, "no claim covers these messages; landing waits for them");
                }
                Ok(Delivery::Moved(why)) => {
                    // Its write may not wake it: what was written is judged again now.
                    tracing::info!(convoy = %convoy.name(), %why, "landing's evidence moved before delivery; it is judged again");
                    pass.requeue_after = Some(std::time::Duration::ZERO);
                }
                Err(error) => tracing::info!(convoy = %convoy.name(), %error, "the engine refused delivery; landing holds"),
            }
        }
        Ok(pass)
    }
}
