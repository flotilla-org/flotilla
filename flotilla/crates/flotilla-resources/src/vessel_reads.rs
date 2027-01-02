//! Vessels joined with what their readers ask of them: each work's newest launch, its phase with
//! its crew's interruptions, why it is not ready, its environment and its convoy's checkouts. Each
//! is read from the engine's records as it is asked for; nothing is kept.
//!
//! A released launch is listed nowhere, and one that ended otherwise is listed while its convoy is
//! live, its end shown. A read by a launch's own name finds any launch.

use crate::convoy_reads::ConvoyRead;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use flotilla_protocol::{ConfiguredResourceLimits, LifecycleReading};

use crate::{
    checkout_records::{latest_launches, CheckoutHolder, CheckoutLaunch, Launches},
    convoy::{launch_of, view::ConvoyReading},
    convoy_compose::phases_known,
    convoy_records::{ConvoyPlacement, ConvoyRecord, PlacementListing, WorkPlacement},
    crew_sessions::{self, chosen, newest_launches, CrewLaunch},
    environment_records::EnvironmentRecord,
    lifecycle_reads::LifecycleReads,
    vessel_records::{interrupted_message, VesselRecord},
    vessel_resource_name, CrewWorkPhase, RepositoryKey, Stance, VesselPhase, VesselPower, VesselPowerState, VesselRequirement, WorkPhase,
};

/// A vessel as one launch of it reads here.
#[derive(Clone, Debug)]
pub struct VesselRead {
    pub launch: VesselRecord,
    /// Whether this home holds the launch.
    pub here: bool,
    /// The convoy whose work it serves; none while that is not held here.
    pub convoy: Option<Arc<ConvoyRecord>>,
    /// Whether that convoy is over.
    pub convoy_over: bool,
    /// Its phase, a ready launch Interrupted while a crew session it wants running stopped.
    pub phase: VesselPhase,
    /// The stopped sessions of the crews wanted running, by role, each with what became of it.
    pub interrupted: BTreeMap<String, String>,
    /// Why it is not ready, or why it ended.
    pub message: Option<String>,
    /// The environment it runs in, or holds while it is made.
    pub environment: Option<EnvironmentRecord>,
    /// Its repositories' ready checkouts at its home, by repository.
    pub checkouts: BTreeMap<RepositoryKey, String>,
    /// What is wrong with those checkouts, by checkout.
    pub degraded: BTreeMap<String, String>,
    /// The build limits its environment and its sessions were given.
    pub limits: Option<ConfiguredResourceLimits>,
}

impl VesselRead {
    pub fn name(&self) -> &str {
        &self.launch.name
    }

    pub fn work(&self) -> &str {
        self.launch.work()
    }

    /// The home that holds it, where that is not this one.
    pub fn origin(&self) -> Option<&str> {
        (!self.here).then_some(self.launch.home.as_str())
    }

    /// The environment it runs in, or holds while it is made, by name.
    pub fn environment_name(&self) -> Option<&str> {
        self.launch.environment().or_else(|| self.environment.as_ref().map(|environment| environment.name.as_str()))
    }

    /// Whether its backing runs or is suspended; none for one never suspended.
    pub fn power(&self) -> Option<&VesselPower> {
        self.environment.as_ref()?.power.as_ref()
    }

    pub fn is_suspended(&self) -> bool {
        self.power().is_some_and(|power| power.state == VesselPowerState::Suspended)
    }

    /// How far its crews are trusted, once it is ready: a host's own environment runs with the host's
    /// trust; any other is contained.
    pub fn stance(&self) -> Option<Stance> {
        let environment = self.environment.as_ref().filter(|_| self.launch.reading.is_ready())?;
        Some(if environment.spec.host_direct.is_some() { Stance::Trusted } else { Stance::Contained })
    }

    /// The checkouts its convoy adopted of its repositories.
    pub fn adopted_checkouts(&self) -> impl Iterator<Item = (&RepositoryKey, &String)> {
        let scope = self.requirement().map(|requirement| requirement.repository_refs.as_ref());
        let adopted = self.convoy.iter().flat_map(|convoy| convoy.adopted_checkouts());
        adopted.filter(move |(repository, _)| scope.is_some_and(|scope| scope.is_none_or(|scope| scope.contains(repository))))
    }

    /// Its work's requirement in its convoy's admitted workflow.
    pub fn requirement(&self) -> Option<&VesselRequirement> {
        self.convoy.as_ref().and_then(|convoy| requirement_of(convoy, self.launch.work()))
    }
}

fn requirement_of<'a>(convoy: &'a ConvoyRecord, work: &str) -> Option<&'a VesselRequirement> {
    convoy.workflow().vessels.iter().find(|requirement| requirement.name == work)
}

/// Launch `name` at this home, else at whichever home holds it, ended or not.
pub fn get(reads: &dyn LifecycleReads, name: &str) -> Result<Option<VesselRead>, String> {
    Ok(of_launches(reads, reads.vessels()?.find(name)?.into_iter().collect(), [])?.pop())
}

/// What vessel launch `vessel`'s work asks for in its convoy's admitted workflow: what its crews run
/// with, their credential grants among it.
pub fn requirement(reads: &dyn LifecycleReads, vessel: &str) -> Result<VesselRequirement, String> {
    let launch = reads.vessels()?.find(vessel)?.ok_or_else(|| format!("no vessel launch {vessel} is held here"))?;
    let convoy = reads
        .convoys()?
        .get(&launch.convoy, Some(&launch.convoy_home))?
        .ok_or_else(|| format!("vessel {vessel}'s convoy {} is not held here", launch.convoy))?;
    requirement_of(&convoy, launch.work())
        .cloned()
        .ok_or_else(|| format!("vessel {} missing from convoy {}'s snapshot", launch.work(), convoy.name))
}

/// Every vessel listed, at every home. Those of the convoys in `read` are joined with them as they
/// are there: a caller that has read a convoy hands it over, and it is not read again.
pub fn listed<'r>(reads: &'r dyn LifecycleReads, read: impl IntoIterator<Item = &'r ConvoyRead>) -> Result<Vec<VesselRead>, String> {
    listed_among(reads, reads.vessels()?.every()?, read)
}

/// Those [`listed`] lists of the convoys named in `convoys`: only theirs are joined.
pub fn listed_of<'r>(
    reads: &'r dyn LifecycleReads,
    convoys: &HashSet<String>,
    read: impl IntoIterator<Item = &'r ConvoyRead>,
) -> Result<Vec<VesselRead>, String> {
    listed_among(reads, reads.vessels()?.every_of(convoys)?, read)
}

/// The launches [`listed_of`] lists, without what they are joined with.
pub fn listed_launches_of<'r>(
    reads: &'r dyn LifecycleReads,
    convoys: &HashSet<String>,
    read: impl IntoIterator<Item = &'r ConvoyRead>,
) -> Result<Vec<VesselRecord>, String> {
    let launches = reads.vessels()?.every_of(convoys)?;
    Convoys::given(reads, read).listed(launches)
}

/// The launches that hold a slot of their host, where `live` is every convoy not over: each that
/// has not ended, and of a live convoy's works also the newest that ended without being released,
/// which its work holds until its next launch. Read by index, so the launches ended earlier cost
/// nothing.
pub fn holding_launches(reads: &dyn LifecycleReads, live: &PlacementListing) -> Result<Vec<VesselRecord>, String> {
    let vessels = reads.vessels()?;
    let mut launches = vessels.live()?;
    for ConvoyPlacement { name, home, works, .. } in &live.placements {
        let work = |work: &WorkPlacement| (home.clone(), vessel_resource_name(launch_of(name), &work.name));
        launches.extend(vessels.newest_of_each(name, &works.iter().map(work).collect::<Vec<_>>())?);
    }
    // One that does not read does not say what its works are.
    for convoy in &live.unreadable {
        launches.extend(vessels.of_convoy(&convoy.name)?.into_iter().filter(|launch| launch.convoy_home == convoy.home));
    }
    Ok(newest(launches).filter(|launch| launch.reading != LifecycleReading::Released).collect())
}

/// The launches [`listed`] lists that this home holds, without what they are joined with.
pub fn listed_launches_here(reads: &dyn LifecycleReads) -> Result<Vec<VesselRecord>, String> {
    // A work's newest launch is judged at each home apart, so no other home's launches are needed.
    let launches = reads.vessels()?.readable_at(reads.home()?)?;
    Convoys::new(reads).listed(launches)
}

/// The vessels listed of convoy `convoy`'s works, at every home, joined with it as it is in `read`
/// where it is there.
pub fn of_convoy<'r>(
    reads: &'r dyn LifecycleReads,
    convoy: &str,
    read: impl IntoIterator<Item = &'r ConvoyRead>,
) -> Result<Vec<VesselRead>, String> {
    listed_among(reads, reads.vessels()?.of_convoy(convoy)?, read)
}

/// `launches`, each read as it is, whichever launch of its work it is.
pub fn of_launches<'r>(
    reads: &'r dyn LifecycleReads,
    launches: Vec<VesselRecord>,
    read: impl IntoIterator<Item = &'r ConvoyRead>,
) -> Result<Vec<VesselRead>, String> {
    let mut convoys = Convoys::given(reads, read);
    launches.into_iter().map(|launch| convoys.join(launch)).collect()
}

/// The vessels of `convoy`'s works among `vessels`, one of each name: the one on the host its
/// placement chose, else this home's, else another's.
pub fn crewed<'a>(convoy: &ConvoyRead, vessels: impl IntoIterator<Item = &'a VesselRead>) -> BTreeMap<String, VesselRead> {
    let of_convoy =
        vessels.into_iter().filter(|vessel| vessel.launch.convoy == convoy.name() && vessel.launch.convoy_home == convoy.launch.home);
    chosen(convoy, of_convoy, |vessel| (vessel.name(), Some(&vessel.launch), vessel.here))
}

fn listed_among<'r>(
    reads: &'r dyn LifecycleReads,
    launches: Vec<VesselRecord>,
    read: impl IntoIterator<Item = &'r ConvoyRead>,
) -> Result<Vec<VesselRead>, String> {
    let mut convoys = Convoys::given(reads, read);
    convoys.listed(launches)?.into_iter().map(|launch| convoys.join(launch)).collect()
}

/// The newest launch of each work at each home.
fn newest(launches: Vec<VesselRecord>) -> impl Iterator<Item = VesselRecord> {
    let mut newest = BTreeMap::new();
    for launch in launches {
        let work = (launch.home.clone(), launch.convoy.clone(), launch.convoy_home.clone(), launch.launch_of.clone());
        if newest.get(&work).is_none_or(|held: &VesselRecord| held.launch_number() < launch.launch_number()) {
            newest.insert(work, launch);
        }
    }
    newest.into_values()
}

/// A convoy and its phases, as its vessels are joined with them; none while it is not held here,
/// or is and it or its crew's records do not read.
type HeldConvoy = Option<(Arc<ConvoyRecord>, ConvoyReading)>;

/// The convoys one read's vessels serve, each read once, and only where its caller had not.
struct Convoys<'a> {
    reads: &'a dyn LifecycleReads,
    /// Those the caller had read.
    given: BTreeMap<(&'a str, &'a str), &'a ConvoyRead>,
    held: BTreeMap<(String, String), HeldConvoy>,
    /// Those of `held` that are held here and do not read, or whose crew's records do not.
    unread: BTreeSet<(String, String)>,
}

impl<'a> Convoys<'a> {
    fn new(reads: &'a dyn LifecycleReads) -> Self {
        Self::given(reads, [])
    }

    fn given(reads: &'a dyn LifecycleReads, read: impl IntoIterator<Item = &'a ConvoyRead>) -> Self {
        let given = read.into_iter().map(|convoy| ((convoy.name(), convoy.launch.home.as_str()), convoy)).collect();
        Self { reads, given, held: BTreeMap::new(), unread: BTreeSet::new() }
    }

    fn of(&mut self, launch: &VesselRecord) -> Result<HeldConvoy, String> {
        let key = (launch.convoy.clone(), launch.convoy_home.clone());
        if let Some(held) = self.held.get(&key) {
            return Ok(held.clone());
        }
        if let Some(convoy) = self.given.get(&(launch.convoy.as_str(), launch.convoy_home.as_str())) {
            let held = Some((Arc::new(convoy.launch.clone()), convoy.phases()));
            self.held.insert(key, held.clone());
            return Ok(held);
        }
        // One that cannot be read says nothing of its vessels, which read without it.
        let listing = self.reads.convoys()?.named(&launch.convoy, Some(&launch.convoy_home))?;
        if !listing.unreadable.is_empty() {
            self.unread.insert(key.clone());
        }
        let held = match listing.records.into_iter().next() {
            Some(convoy) => match phases_known(self.reads, &convoy)? {
                Some(phases) => Some((Arc::new(convoy), phases)),
                // Nor does one whose crew's records cannot, whose phases are not known.
                None => {
                    self.unread.insert(key.clone());
                    None
                }
            },
            None => None,
        };
        self.held.insert(key, held.clone());
        Ok(held)
    }

    /// The newest launch of each work among `launches`, leaving out those released, and those that
    /// ended otherwise once their convoy is over: one that does not read is not known to be.
    fn listed(&mut self, launches: Vec<VesselRecord>) -> Result<Vec<VesselRecord>, String> {
        let mut listed = Vec::new();
        for launch in newest(launches) {
            if launch.reading != LifecycleReading::Released && (!launch.reading.ended() || self.live(&launch)?) {
                listed.push(launch);
            }
        }
        Ok(listed)
    }

    fn live(&mut self, launch: &VesselRecord) -> Result<bool, String> {
        Ok(match self.of(launch)? {
            Some((_, phases)) => !phases.phase.is_terminal(),
            None => self.unread.contains(&(launch.convoy.clone(), launch.convoy_home.clone())),
        })
    }

    fn join(&mut self, launch: VesselRecord) -> Result<VesselRead, String> {
        let convoy = self.of(&launch)?;
        Ok(join(self.reads, launch, convoy))
    }
}

/// Whether crew member `index` of `requirement` is wanted running as `phases` reads: it is Working
/// or Interrupted, or it starts with its vessel and the work is launching or running.
fn crew_active(phases: &ConvoyReading, requirement: &VesselRequirement, index: usize) -> bool {
    let Some(member) = requirement.crew.get(index) else { return false };
    let crew = phases.crew.get(&requirement.name).and_then(|crew| crew.get(&member.role));
    matches!(crew, Some(CrewWorkPhase::Working | CrewWorkPhase::Interrupted))
        || (matches!(crew, None | Some(CrewWorkPhase::Pending))
            && requirement.starts_eagerly(index)
            && matches!(phases.work.get(&requirement.name), Some(WorkPhase::Launching | WorkPhase::Running)))
}

/// Joins `launch` with what it reads. A join that cannot be read is left out: what it would show
/// is unknown, not bad.
fn join(reads: &dyn LifecycleReads, launch: VesselRecord, convoy: HeldConvoy) -> VesselRead {
    let unknown = |what: &str, error: &String| tracing::debug!(vessel = %launch.name, %error, "a vessel's {what} could not be read");
    let environment = reads
        .environments()
        .and_then(|environments| match launch.environment() {
            Some(identity) => environments.get(identity, Some(&launch.home)),
            // Its environment is at its own home: another home's launch may have the same name.
            None => Ok(environments
                .held(&launch.name)?
                .into_iter()
                .find(|environment| environment.home == launch.home && !environment.reading.ended())),
        })
        .inspect_err(|error| unknown("environment", error))
        .ok()
        .flatten();
    let sessions =
        crew_sessions::launches_aboard(reads, &launch.name).inspect_err(|error| unknown("crew sessions", error)).unwrap_or_default();
    let requirement = convoy.as_ref().and_then(|(convoy, phases)| Some((convoy, phases, requirement_of(convoy, launch.work())?)));
    let interrupted = requirement
        .map(|(_, phases, requirement)| launch.interrupted_roles(requirement, &sessions, |index| crew_active(phases, requirement, index)))
        .unwrap_or_default();
    let phase = launch.phase_with(&interrupted);

    let made = requirement.map(|(convoy, _, requirement)| {
        let repositories: BTreeSet<RepositoryKey> = match &requirement.repository_refs {
            Some(repositories) => repositories.iter().cloned().collect(),
            None => convoy.repositories().iter().map(|repository| repository.repo_ref.clone()).collect(),
        };
        // A convoy's checkouts are held for its own launch.
        let holder = CheckoutHolder::convoy(convoy.name.as_str(), convoy.home.as_str());
        let held = reads
            .checkouts()
            .and_then(|checkouts| checkouts.launches(Launches::Held(&holder)))
            .inspect_err(|error| unknown("checkouts", error))
            .unwrap_or_default();
        latest_launches(held)
            .into_values()
            .filter(|checkout| checkout.home == launch.home && repositories.contains(checkout.spec.repo_ref()))
            .collect::<Vec<_>>()
    });
    let made = made.unwrap_or_default();
    let ready = made.iter().filter(|checkout| checkout.reading.is_ready());
    let checkouts = ready.clone().map(|checkout| (checkout.spec.repo_ref().clone(), checkout.checkout_name().to_owned())).collect();
    let degraded = ready.filter_map(|checkout| Some((checkout.checkout_name().to_owned(), checkout.degraded.clone()?))).collect();

    let message = match &launch.reading {
        _ if phase == VesselPhase::Interrupted => interrupted_message(&interrupted),
        LifecycleReading::Ready { .. } => None,
        LifecycleReading::InProgress => match &environment {
            Some(environment) => (!environment.reading.is_ready()).then(|| match environment.reading.reason() {
                Some(reason) => format!("environment {}: {reason}", environment.name),
                None => format!("environment {} to become ready", environment.name),
            }),
            // No environment is made until its checkouts are (#4800): what one waits on.
            None => made.iter().find_map(unready_checkout),
        },
        reading => reading.reason(),
    };

    let mut limits = environment.as_ref().and_then(|environment| environment.launch.as_ref()?.configured_limits.clone());
    if let Some(own) = newest_launches(sessions).values().find_map(CrewLaunch::limits) {
        limits = Some(limits.unwrap_or_default().with_overrides(own));
    }
    let here = reads.vessels().is_ok_and(|vessels| vessels.home() == launch.home);
    let convoy_over = convoy.as_ref().is_some_and(|(_, phases)| phases.phase.is_terminal());
    let convoy = convoy.map(|(convoy, _)| convoy);
    VesselRead { launch, here, convoy, convoy_over, phase, interrupted, message, environment, checkouts, degraded, limits }
}

/// Why `checkout` is not ready while it is being made: what it waits on, when its latest try said,
/// or its reading's reason.
fn unready_checkout(checkout: &CheckoutLaunch) -> Option<String> {
    let making =
        matches!(checkout.reading, LifecycleReading::InProgress | LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. });
    making.then(|| {
        let reason = checkout.waiting.clone().or_else(|| checkout.reading.reason()).unwrap_or_default();
        format!("its convoy's checkout {} is not ready: {reason}", checkout.checkout_name())
    })
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeZone, Utc};

    use super::*;
    use crate::{
        feeder_records::FeederRecord,
        terminal_records::{TerminalProgram, TerminalRecord, PROCESS_EXITED},
        ConvoyPhase,
    };

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().expect("time")
    }

    fn record(home: &str, reading: LifecycleReading) -> VesselRecord {
        VesselRecord {
            name: "c-work#2".into(),
            home: home.into(),
            convoy: "c".into(),
            convoy_home: "kiwi".into(),
            launch_of: "c-work".into(),
            host: home.into(),
            requested_at: at(10),
            since: at(20),
            reading,
            realisation: None,
            units: Default::default(),
        }
    }

    /// A convoy whose one work reads `work`, and its coder `crew`.
    fn phases(work: WorkPhase, crew: Option<CrewWorkPhase>) -> ConvoyReading {
        ConvoyReading {
            phase: ConvoyPhase::Active,
            work: BTreeMap::from([("work".into(), work)]),
            crew: crew.map(|phase| BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), phase)]))])).unwrap_or_default(),
        }
    }

    fn interrupted(launch: &VesselRecord, convoy: &ConvoyReading, launches: &[CrewLaunch]) -> BTreeMap<String, String> {
        let workflow = crate::single_agent_workflow_spec();
        let requirement = &workflow.vessels[0];
        launch.interrupted_roles(requirement, launches, |index| crew_active(convoy, requirement, index))
    }

    fn terminal(reading: LifecycleReading) -> TerminalRecord {
        TerminalRecord {
            name: "terminal-c-work#2-coder#1".into(),
            home: "kiwi".into(),
            environment: "env-c-work-2".into(),
            environment_home: "kiwi".into(),
            vessel: Some("c-work#2".into()),
            role: "coder".into(),
            pool: "cleat".into(),
            cwd: "/work".into(),
            program: TerminalProgram::Tool { command: "true".into() },
            requested_at: at(10),
            since: at(30),
            reading,
            waiting: None,
            facts: None,
            agent_session: None,
        }
    }

    // A ready vessel whose wanted agent's launch exited, or was lost by its pool, reads
    // Interrupted until it runs again; one whose crew is not wanted running stays Ready.
    #[test]
    fn an_exited_or_lost_wanted_agent_interrupts_a_ready_vessel() {
        let ready = record("kiwi", LifecycleReading::Ready { identity: "env-c-work-2".into() });
        let mut exited = terminal(LifecycleReading::Lost { reason: Some(format!("{PROCESS_EXITED}: 0")) });
        exited.program = TerminalProgram::Agent { capability: "code".into(), adapter: None, model: None };
        let mut lost = exited.clone();
        lost.reading = LifecycleReading::Lost { reason: Some("its pool no longer has it".into()) };
        let running = terminal(LifecycleReading::Ready { identity: "pool-1".into() });
        let cases = [
            (WorkPhase::Running, Some(CrewWorkPhase::Working), &exited, VesselPhase::Interrupted),
            (WorkPhase::Running, Some(CrewWorkPhase::Working), &lost, VesselPhase::Interrupted),
            (WorkPhase::Running, None, &exited, VesselPhase::Interrupted),
            (WorkPhase::Running, Some(CrewWorkPhase::Working), &running, VesselPhase::Ready),
            (WorkPhase::Running, Some(CrewWorkPhase::Done), &exited, VesselPhase::Ready),
        ];
        for (work, crew, terminal, phase) in cases {
            let convoy = phases(work, crew);
            let launches = [terminal.clone().into()];
            let interrupted = interrupted(&ready, &convoy, &launches);
            assert_eq!(ready.phase_with(&interrupted), phase, "{work:?} {crew:?} {:?}", terminal.reading);
            assert_eq!(interrupted.contains_key("coder"), phase == VesselPhase::Interrupted);
        }

        // Its next launch keeps the vessel Interrupted until it runs; only the newest is shown.
        let convoy = phases(WorkPhase::Interrupted, Some(CrewWorkPhase::Interrupted));
        for (reading, phase) in [
            (LifecycleReading::InProgress, VesselPhase::Interrupted),
            (LifecycleReading::Ready { identity: "pool-2".into() }, VesselPhase::Ready),
        ] {
            let mut next = exited.clone();
            next.name = "terminal-c-work#2-coder#3".into();
            next.reading = reading;
            let launches = [lost.clone().into(), next.into()];
            let interrupted = interrupted(&ready, &convoy, &launches);
            assert_eq!(ready.phase_with(&interrupted), phase);
        }
    }

    fn feeder(launch: u64, reading: LifecycleReading) -> FeederRecord {
        FeederRecord {
            name: format!("feeder-c-work#2-coder#{launch}"),
            home: "kiwi".into(),
            environment_home: "a".into(),
            requested_at: crate::clock::fixed(),
            since: crate::clock::fixed(),
            environment: "env-c-work-2".into(),
            vessel: "c-work#2".into(),
            cwd: "/work".into(),
            agent_session: None,
            agent: None,
            harness: "dummy".into(),
            model: None,
            shape: "feeder".into(),
            brief: crate::TerminalBrief { path: "BRIEF.md".into(), content: String::new(), artifact_digest: None, copies: Vec::new() },
            reading,
            waiting: None,
        }
    }

    // Behaviour (#4622, #5410): a ready vessel whose wanted feeder seat stopped, lost with its server,
    // exited on its own or released, reads Interrupted until its relaunch runs, as a terminal's does.
    #[test]
    fn a_stopped_feeder_interrupts_until_its_relaunch_runs() {
        use crate::feeder_records::{FEEDER_EXITED, SERVER_EXITED};
        let ready = record("kiwi", LifecycleReading::Ready { identity: "env-c-work-2".into() });
        let convoy = phases(WorkPhase::Running, Some(CrewWorkPhase::Working));
        let lost = feeder(1, LifecycleReading::Lost { reason: Some(SERVER_EXITED.into()) });
        let cases = [
            (vec![lost.clone()], VesselPhase::Interrupted),
            (vec![lost.clone(), feeder(2, LifecycleReading::InProgress)], VesselPhase::Interrupted),
            (vec![lost.clone(), feeder(2, LifecycleReading::Ready { identity: "f-2".into() })], VesselPhase::Ready),
            (vec![lost.clone(), feeder(2, LifecycleReading::Lost { reason: Some(FEEDER_EXITED.into()) })], VesselPhase::Interrupted),
            (vec![lost, feeder(2, LifecycleReading::Released)], VesselPhase::Interrupted),
        ];
        for (feeders, phase) in cases {
            let last = feeders.last().map(|feeder| feeder.reading.clone());
            let launches: Vec<CrewLaunch> = feeders.into_iter().map(CrewLaunch::from).collect();
            let interrupted = interrupted(&ready, &convoy, &launches);
            assert_eq!(ready.phase_with(&interrupted), phase, "{last:?}");
            assert_eq!(interrupted.contains_key("coder"), phase == VesselPhase::Interrupted);
        }
    }
}
