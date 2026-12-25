//! What a convoy launch is read with: its works' newest Vessel launches and their sessions, and,
//! at its own home, that home's notes (#3108, #4412 C). Joining takes no lock and waits for
//! nothing beyond the reads it makes, so a keyed reader never waits on another reader.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::LifecycleReading;

use crate::{
    convoy::view::{ConvoyReading, VesselReading},
    convoy_records::{ConvoyJoins, ConvoyNotes, ConvoyRecord, WorkFacts},
    feeder_records::FeederRecord,
    lifecycle_reads::LifecycleReads,
    relaunches::{launch_name, WorkLaunches},
    terminal_records::{newest_launches, TerminalRecord},
    unreadable::{crew_codes, refused_by},
    vessel_records::{interrupted_message, newest_feeder_launches, VesselRecord},
};

/// The phases of launch `record`, its works' and its crews', derived as every reader of it derives
/// them.
pub fn phases(reads: &dyn LifecycleReads, record: &ConvoyRecord) -> Result<ConvoyReading, String> {
    let (notes, joined) = joined(reads, &record.name, &[record])?.pop().unwrap_or_default();
    let working = record.working(&joined.live, notes.as_ref());
    Ok(record.derive(&ConvoyJoins { works: &joined.works, working: &working, notes: notes.as_ref() }))
}

/// [`phases`], for a list of many convoys: `None` where a record of `record`'s crew cannot be read,
/// so that it costs the other convoys nothing.
pub fn phases_known(reads: &dyn LifecycleReads, record: &ConvoyRecord) -> Result<Option<ConvoyReading>, String> {
    match phases(reads, record) {
        Ok(phases) => Ok(Some(phases)),
        Err(error) if refused_by(reads, &crew_codes(reads), &error).is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Each of `records`, the launches named `name`, with its home's notes and what it is joined with;
/// they share one read of their joins.
pub(crate) fn joined(
    reads: &dyn LifecycleReads,
    name: &str,
    records: &[&ConvoyRecord],
) -> Result<Vec<(Option<ConvoyNotes>, Joined)>, String> {
    let convoys = reads.convoys()?;
    let (vessels, terminals, feeders) = (reads.vessels()?, reads.terminals()?, reads.feeders().ok());
    // Each work's newest launch at each home, read by key in one read: only the newest is joined.
    let homes: BTreeSet<&str> = records.iter().map(|record| record.home.as_str()).collect();
    let works: BTreeSet<&str> =
        records.iter().flat_map(|record| record.admission.workflow_snapshot.vessels.iter().map(|work| work.name.as_str())).collect();
    let wanted: Vec<(String, String)> = homes
        .iter()
        .flat_map(|home| works.iter().map(|work| (home.to_string(), crate::vessel_resource_name(crate::convoy::launch_of(name), work))))
        .collect();
    let launches = vessels.newest_of_each(name, &wanted)?;
    // A standing convoy's works are relaunched in place (#4957): which crew launch a work's
    // newest vessel launch serves is read from every launch of it.
    let every = if records.iter().any(|record| record.standing()) { vessels.of_convoy(name)? } else { Vec::new() };
    let mut joined_vessels = BTreeSet::new();
    for record in records {
        for work in &record.admission.workflow_snapshot.vessels {
            let newest = launches
                .iter()
                .filter(|vessel| vessel.convoy_home == record.home && vessel.work() == work.name)
                .max_by_key(|vessel| (vessel.requested_at, vessel.launch_number()));
            if let Some(vessel) = newest {
                joined_vessels.insert(vessel.name.clone());
            }
        }
    }
    // The joined launches' terminal sessions, in one read, and their feeders.
    let joined_vessels: Vec<String> = joined_vessels.into_iter().collect();
    let mut sessions: BTreeMap<String, Seats> = joined_vessels.iter().map(|vessel| (vessel.clone(), Seats::default())).collect();
    if !joined_vessels.is_empty() {
        for session in terminals.of_vessels(&joined_vessels)? {
            if let Some(held) = session.vessel.as_ref().and_then(|vessel| sessions.get_mut(vessel)) {
                held.terminals.push(session);
            }
        }
        if let Some(feeders) = feeders {
            for (vessel, held) in &mut sessions {
                held.feeders = feeders.of_vessel(vessel)?;
            }
        }
    }
    Ok(records
        .iter()
        .map(|record| {
            let notes = (record.home == convoys.home()).then(|| convoys.memory().get(&record.name));
            let joined = join(record, notes.as_ref(), &launches, &every, |vessel| sessions.get(vessel).cloned().unwrap_or_default());
            (notes, joined)
        })
        .collect())
}

/// Every launch of each terminal session and feeder held for one Vessel launch.
#[derive(Clone, Default)]
struct Seats {
    terminals: Vec<TerminalRecord>,
    feeders: Vec<FeederRecord>,
}

/// What one launch is joined with.
#[derive(Default)]
pub(crate) struct Joined {
    /// Each work's newest Vessel launch, by work. A work with none has never had one.
    pub(crate) works: BTreeMap<String, WorkFacts>,
    /// The seats `(work, role)` whose newest terminal or feeder launch is realised.
    pub(crate) live: BTreeSet<(String, String)>,
}

/// What `record` is joined with: its convoy's Vessel `launches` and each launch's seats from
/// `seats_of`, its home's `notes` telling which crew agents are wanted running. A standing
/// convoy's work whose newest launch serves an earlier crew launch than the one its relaunches
/// call for, among `every` launch of the convoy, reads as gone: its next launch replaces it.
fn join(
    record: &ConvoyRecord,
    notes: Option<&ConvoyNotes>,
    launches: &[VesselRecord],
    every: &[VesselRecord],
    seats_of: impl Fn(&str) -> Seats,
) -> Joined {
    let mut joined = Joined::default();
    for requirement in &record.admission.workflow_snapshot.vessels {
        if record.standing() {
            let own: Vec<VesselRecord> = every.iter().filter(|vessel| vessel.convoy_home == record.home).cloned().collect();
            let work = WorkLaunches::of(&requirement.name, &own, record.relaunches(&requirement.name));
            if work.stale() {
                let message = format!("relaunching as {}", launch_name(&requirement.name, work.current()));
                let facts =
                    WorkFacts { reading: VesselReading::Gone, ready_at: None, started_at: None, finished_at: None, message: Some(message) };
                joined.works.insert(requirement.name.clone(), facts);
                continue;
            }
        }
        // A work replaced at another home has a launch at each: the newest requested serves it.
        let Some(vessel) = launches
            .iter()
            .filter(|vessel| vessel.convoy_home == record.home && vessel.work() == requirement.name)
            .max_by_key(|vessel| (vessel.requested_at, vessel.launch_number()))
        else {
            continue;
        };
        let Seats { terminals, feeders } = seats_of(&vessel.name);
        for session in newest_launches(terminals.iter().cloned()).into_values() {
            if matches!(session.reading, LifecycleReading::Ready { .. }) {
                joined.live.insert((requirement.name.clone(), session.role));
            }
        }
        for feeder in newest_feeder_launches(&feeders).into_iter().filter(|feeder| feeder.is_running()) {
            if let Some(role) = feeder.role() {
                joined.live.insert((requirement.name.clone(), role.to_owned()));
            }
        }
        let interrupted = vessel.interrupted_roles(requirement, &terminals, &feeders, |index| {
            requirement.crew.get(index).is_some_and(|member| record.wanted_running(&requirement.name, &member.role, notes))
        });
        let facts = WorkFacts {
            reading: VesselReading::At(vessel.phase_with(&interrupted)),
            ready_at: vessel.environment().is_some().then_some(vessel.since),
            started_at: Some(vessel.requested_at),
            finished_at: None,
            message: interrupted_message(&interrupted).or_else(|| vessel.reading.reason()),
        };
        joined.works.insert(requirement.name.clone(), facts);
    }
    joined
}
