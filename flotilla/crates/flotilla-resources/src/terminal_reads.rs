//! Terminal sessions joined with what their readers ask of them: each session's newest launch,
//! the vessel launch it is held for, what this home observes of it, and whether its environment
//! can serve it. Each is read from the engine's records as it is asked for; nothing is kept.
//!
//! A launch that was released is no session's newest here, and one that ended is read only while
//! its vessel launch has not: what ended with its vessel, and an ended tool held for none, reads as
//! absent.

use std::{cmp::Reverse, collections::BTreeMap};

use flotilla_protocol::LifecycleReading;

use crate::{
    environment_records::EnvironmentRecord,
    lifecycle_reads::LifecycleReads,
    terminal_records::{newest_launches, TerminalObservation, TerminalRecord},
    vessel_records::VesselRecord,
    Convoy, ResourceObject,
};

/// What a session's launch is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalState {
    /// Requested, or trying again.
    Starting,
    Running,
    /// Its pool lost it.
    Lost,
    /// Its process exited, or it was released.
    Stopped,
    Failed,
}

impl TerminalRecord {
    /// What this launch is doing, as its reading says.
    pub fn state(&self) -> TerminalState {
        match &self.reading {
            LifecycleReading::Ready { .. } => TerminalState::Running,
            LifecycleReading::InProgress | LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. } => {
                TerminalState::Starting
            }
            LifecycleReading::Lost { .. } if !self.exited() => TerminalState::Lost,
            LifecycleReading::Lost { .. } | LifecycleReading::Released => TerminalState::Stopped,
            LifecycleReading::Failed { .. } | LifecycleReading::GaveUp { .. } => TerminalState::Failed,
        }
    }

    /// Why it is not running, where its reading says.
    pub fn not_running(&self) -> Option<String> {
        self.reading.reason().filter(|_| !self.is_running())
    }
}

/// A terminal session as its newest launch at one home reads here.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalRead {
    pub launch: TerminalRecord,
    /// Whether this home holds the launch.
    pub here: bool,
    /// The vessel launch it is held for; none for a standalone tool, or where that launch is not
    /// held here.
    pub holder: Option<VesselRecord>,
    /// What this home observes of it; nothing for another home's launch.
    pub observation: TerminalObservation,
    /// Why its environment cannot serve it, if it cannot.
    pub environment_unavailable: Option<String>,
}

impl TerminalRead {
    /// The session's name.
    pub fn name(&self) -> &str {
        self.launch.session_name()
    }

    pub fn role(&self) -> &str {
        &self.launch.role
    }

    /// The convoy whose crew it is.
    pub fn convoy(&self) -> Option<&str> {
        self.holder.as_ref().map(|holder| holder.convoy.as_str())
    }

    /// The work of that convoy it serves.
    pub fn work(&self) -> Option<&str> {
        self.holder.as_ref().map(VesselRecord::work)
    }

    /// Whether it is the session of `role` in work `work`.
    pub fn seats(&self, work: &str, role: &str) -> bool {
        self.work() == Some(work) && self.role() == role
    }

    pub fn state(&self) -> TerminalState {
        self.launch.state()
    }

    pub fn is_running(&self) -> bool {
        self.launch.is_running()
    }

    /// The home that holds it, where that is not this one.
    pub fn origin(&self) -> Option<&str> {
        (!self.here).then_some(self.launch.home.as_str())
    }

    /// Its AgentSession, by name, and the other home it is homed at.
    pub fn agent_session(&self) -> Option<(String, Option<String>)> {
        Some((self.launch.agent_session.clone()?, self.origin().map(str::to_owned)))
    }

    /// The name its recovery commands use: its pool's, once it has one.
    fn pool_name(&self) -> &str {
        self.launch.session_id().unwrap_or(self.name())
    }

    /// What holds its idle agent's screen while it runs, for a person (#3460).
    pub fn attention_obstruction(&self) -> Option<String> {
        let obstruction = self.observation.attention_obstruction().filter(|_| self.is_running())?;
        Some(obstruction.describe(self.pool_name()))
    }

    /// Why a turn cannot be typed into it now, for a person: the screen's obstruction, else the
    /// refusals of the turns offered it (#4795).
    pub fn delivery_obstruction(&self) -> Option<String> {
        if !self.is_running() {
            return None;
        }
        let name = self.pool_name();
        self.observation
            .attention_obstruction()
            .map(|obstruction| obstruction.describe(name))
            .or_else(|| self.observation.delivery_refusals.as_ref().map(|refusals| refusals.describe(name)))
    }

    /// Why it needs a person while it runs: its terminal keeps refusing the turns offered it (#4795).
    pub fn refusals_needing_attention(&self) -> Option<String> {
        let refusals = self.observation.delivery_refusals.as_ref().filter(|refusals| refusals.need_attention())?;
        self.is_running().then(|| refusals.describe(self.pool_name()))
    }
}

/// Every session, at each home holding it.
pub fn listed(reads: &dyn LifecycleReads) -> Result<Vec<TerminalRead>, String> {
    let held = reads.joins()?.read(reads, |joins| {
        let launches = newest_launches(joins.terminals().cloned()).into_values();
        launches.map(|launch| (launch.vessel.as_deref().and_then(|vessel| joins.holder(vessel, &launch.home)).cloned(), launch)).collect()
    })?;
    Ok(join_listed(reads, held))
}

/// Session `name` at each home holding it.
pub fn named(reads: &dyn LifecycleReads, name: &str) -> Result<Vec<TerminalRead>, String> {
    joined(reads, reads.terminals()?.named(name)?)
}

/// Session `name`: this home's where it holds one, else the first other home's by name.
pub fn get(reads: &dyn LifecycleReads, name: &str) -> Result<Option<TerminalRead>, String> {
    Ok(named(reads, name)?.into_iter().min_by(|a, b| (!a.here, &a.launch.home).cmp(&(!b.here, &b.launch.home))))
}

/// The sessions requested for vessel launch `vessel`, at each home, ended or not: what became of
/// each is part of what the vessel shows.
pub fn of_vessel(reads: &dyn LifecycleReads, vessel: &str) -> Result<Vec<TerminalRead>, String> {
    let launches = newest_launches(reads.terminals()?.of_vessel(vessel)?);
    launches.into_values().map(|launch| of_launch(reads, launch)).collect()
}

/// The sessions of the crews of convoy `convoy`, at each home.
pub fn of_convoy(reads: &dyn LifecycleReads, convoy: &str) -> Result<Vec<TerminalRead>, String> {
    let vessels: Vec<String> = reads.vessels()?.of_convoy(convoy)?.into_iter().map(|vessel| vessel.name).collect();
    joined(reads, reads.terminals()?.of_vessels(&vessels)?)
}

/// The sessions in environment `environment` of this home.
pub fn of_environment(reads: &dyn LifecycleReads, environment: &str) -> Result<Vec<TerminalRead>, String> {
    let terminals = reads.terminals()?;
    joined(reads, terminals.of_environment(environment, terminals.home())?)
}

/// Launch `launch` as a session of its own, whichever launch of its session it is and whether or
/// not it ended.
pub fn of_launch(reads: &dyn LifecycleReads, launch: TerminalRecord) -> Result<TerminalRead, String> {
    let holder = holder(reads, &launch)?;
    Ok(join(reads, &mut Environments::default(), launch, holder))
}

/// The seats vessel launch `vessel` serves (#3629 layer 8), by role: a role launched at more than
/// one home (a vessel placed anew) is served by its most recently requested launch.
pub fn seats(reads: &dyn LifecycleReads, vessel: &str) -> Result<BTreeMap<String, TerminalRead>, String> {
    let mut seats = BTreeMap::<String, TerminalRead>::new();
    for session in of_vessel(reads, vessel)? {
        if seats.get(session.role()).is_none_or(|held| held.launch.requested_at < session.launch.requested_at) {
            seats.insert(session.role().to_owned(), session);
        }
    }
    Ok(seats)
}

/// The sessions of `convoy`'s crews among `sessions`, one of each name: the one on the host its
/// placement chose, else this home's, else another's. Each is judged where its vessel runs.
pub fn crew<'a>(convoy: &ResourceObject<Convoy>, sessions: impl IntoIterator<Item = &'a TerminalRead>) -> BTreeMap<String, TerminalRead> {
    let of_convoy = sessions.into_iter().filter(|session| session.convoy() == Some(convoy.metadata.name.as_str()));
    chosen(convoy, of_convoy, |session| (session.name(), session.holder.as_ref(), session.here))
}

/// Of `children` of `convoy`, one of each name: by what `described` reads of each, its name, its
/// vessel launch and whether this home holds it.
pub(crate) fn chosen<'a, T: Clone + 'a>(
    convoy: &ResourceObject<Convoy>,
    children: impl IntoIterator<Item = &'a T>,
    described: impl Fn(&T) -> (&str, Option<&VesselRecord>, bool),
) -> BTreeMap<String, T> {
    let target = convoy
        .status
        .as_ref()
        .and_then(|status| status.placement_decision.as_ref())
        .map(|decision| decision.target_host.reference.as_str());
    let mut selected = BTreeMap::<String, (Reverse<u8>, &T)>::new();
    for child in children {
        let (name, vessel, here) = described(child);
        let placed_there = vessel.is_some_and(|vessel| vessel.away_from_convoy() && target == Some(vessel.host.as_str()));
        let rank = Reverse(if placed_there { 2 } else { u8::from(here) });
        if selected.get(name).is_none_or(|(held, _)| rank < *held) {
            selected.insert(name.to_owned(), (rank, child));
        }
    }
    selected.into_iter().map(|(name, (_, child))| (name, child.clone())).collect()
}

/// The newest launch of each session among `records`, joined, leaving out those that read as
/// absent.
fn joined(reads: &dyn LifecycleReads, records: Vec<TerminalRecord>) -> Result<Vec<TerminalRead>, String> {
    let launches = newest_launches(records).into_values();
    let held = launches.map(|launch| Ok((holder(reads, &launch)?, launch))).collect::<Result<_, String>>()?;
    Ok(join_listed(reads, held))
}

/// Each launch joined with its holder, leaving out those that read as absent: released, or ended
/// with no live vessel to show what became of it.
fn join_listed(reads: &dyn LifecycleReads, launches: Vec<(Option<VesselRecord>, TerminalRecord)>) -> Vec<TerminalRead> {
    let mut environments = Environments::default();
    launches
        .into_iter()
        .filter(|(_, launch)| launch.reading != LifecycleReading::Released)
        .filter(|(holder, launch)| !launch.reading.ended() || holder.as_ref().is_some_and(|holder| !holder.reading.ended()))
        .map(|(holder, launch)| join(reads, &mut environments, launch, holder))
        .collect()
}

/// The vessel launch `launch` is held for: at its home, where a vessel usually runs, then at this
/// one, then wherever it is held.
fn holder(reads: &dyn LifecycleReads, launch: &TerminalRecord) -> Result<Option<VesselRecord>, String> {
    let Some(vessel) = launch.vessel.as_deref() else { return Ok(None) };
    let vessels = reads.vessels()?;
    match vessels.get(vessel, Some(&launch.home))? {
        Some(holder) => Ok(Some(holder)),
        None => vessels.find(vessel),
    }
}

/// The environments one read's sessions run in, by name and home, each read once.
#[derive(Default)]
struct Environments(BTreeMap<(String, String), Option<EnvironmentRecord>>);

impl Environments {
    /// The environment `launch` runs in; one that cannot be read is of unknown health, not bad.
    fn of(&mut self, reads: &dyn LifecycleReads, launch: &TerminalRecord) -> Option<&EnvironmentRecord> {
        let key = (launch.environment.clone(), launch.environment_home.clone());
        let read = || {
            reads.environments().ok()?.get(&launch.environment, Some(&launch.environment_home)).unwrap_or_else(|error| {
                tracing::debug!(environment = %launch.environment, %error, "a terminal's environment could not be read");
                None
            })
        };
        self.0.entry(key).or_insert_with(read).as_ref()
    }
}

fn join(reads: &dyn LifecycleReads, environments: &mut Environments, launch: TerminalRecord, holder: Option<VesselRecord>) -> TerminalRead {
    let terminals = reads.terminals().ok();
    let here = terminals.is_some_and(|terminals| terminals.home() == launch.home);
    let observed = terminals.filter(|_| here).and_then(|terminals| terminals.observations().get(&launch.name));
    let environment_unavailable = launch.environment_unavailable(environments.of(reads, &launch));
    TerminalRead { launch, here, holder, observation: observed.unwrap_or_default(), environment_unavailable }
}

/// A session whose launch reads `reading`, running nothing and held for no vessel, for tests.
#[cfg(test)]
pub(crate) fn sample(reading: LifecycleReading) -> TerminalRead {
    let launch = TerminalRecord {
        name: "crew-session#1".into(),
        home: "kiwi".into(),
        environment: "env".into(),
        environment_home: "kiwi".into(),
        vessel: None,
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/work".into(),
        env: BTreeMap::new(),
        source: crate::terminal_records::TerminalLaunchSource::Tool { command: "true".into() },
        requested_at: crate::clock::fixed(),
        since: crate::clock::fixed(),
        reading,
        facts: None,
        agent_session: None,
    };
    TerminalRead { launch, here: true, holder: None, observation: TerminalObservation::default(), environment_unavailable: None }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{CanonicalHostId, PlacementDecision, PlacementTargetHost};

    use super::*;
    use crate::{ConvoySpec, ConvoyStatus, ObjectMeta};

    fn convoy(target: Option<&str>) -> ResourceObject<Convoy> {
        let decision = target.map(|host| PlacementDecision {
            provider_instance: None,
            provider_storage_host: None,
            provider_capture: None,
            kind: "host-direct".into(),
            target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.into() },
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
            provider_workspace_root: None,
        });
        ResourceObject {
            metadata: ObjectMeta {
                name: "c".into(),
                namespace: "flotilla".into(),
                resource_version: "1".into(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: crate::clock::fixed(),
                merge: None,
            },
            spec: ConvoySpec::builder().workflow_ref("wf".into()).project_ref("flotilla".into()).build(),
            status: Some(ConvoyStatus { placement_decision: decision, ..Default::default() }),
        }
    }

    /// The session of `convoy`'s crew that `home` holds, read at home `kiwi`.
    fn held(convoy: &str, home: &str) -> TerminalRead {
        let mut session = sample(LifecycleReading::InProgress);
        session.launch.home = home.into();
        session.here = home == "kiwi";
        session.holder = Some(VesselRecord {
            name: format!("{convoy}-work#1"),
            home: home.into(),
            convoy: convoy.into(),
            convoy_home: "kiwi".into(),
            launch_of: format!("{convoy}-work"),
            host: home.into(),
            requested_at: crate::clock::fixed(),
            since: crate::clock::fixed(),
            reading: LifecycleReading::InProgress,
            realisation: None,
        });
        session
    }

    // Two homes hold a session of one name: the host the convoy was placed on wins, else this
    // home, whichever order they are read in. Another convoy's session is none of its crew's.
    #[test]
    fn a_crews_session_is_judged_where_its_vessel_runs() {
        for (target, home) in [(Some("pear"), "pear"), (Some("kiwi"), "kiwi"), (None, "kiwi")] {
            for sessions in [[held("c", "kiwi"), held("c", "pear")], [held("c", "pear"), held("c", "kiwi")]] {
                let crew = crew(&convoy(target), &sessions);
                assert_eq!(crew.len(), 1);
                assert_eq!(crew["crew-session"].launch.home, home, "{target:?}");
            }
        }
        assert!(crew(&convoy(None), &[held("other", "kiwi")]).is_empty());
    }
}
