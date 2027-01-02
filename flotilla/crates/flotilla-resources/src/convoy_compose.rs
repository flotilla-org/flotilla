//! What a convoy launch is read with: its works' newest Vessel launches and their sessions, and,
//! at its own home, that home's notes (#3108, #4412 C). Joining takes no lock and waits for
//! nothing beyond the reads it makes, so a keyed reader never waits on another reader.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    convoy::view::{ConvoyReading, VesselReading},
    convoy_records::{ConvoyJoins, ConvoyNotes, ConvoyRecord, WorkFacts},
    crew_sessions::{self, newest_launches, CrewLaunch},
    lifecycle_reads::LifecycleReads,
    relaunches::{launch_name, WorkLaunches},
    unreadable::{crew_codes, refused_by},
    vessel_records::{interrupted_message, VesselRecord},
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
    let vessels = reads.vessels()?;
    // Each work's newest launch at each home, read by key in one read: only the newest is joined.
    let homes: BTreeSet<&str> = records.iter().map(|record| record.home.as_str()).collect();
    let works: BTreeSet<&str> = records.iter().flat_map(|record| record.workflow().vessels.iter().map(|work| work.name.as_str())).collect();
    let wanted: Vec<(String, String)> = homes
        .iter()
        .flat_map(|home| works.iter().map(|work| (home.to_string(), crate::vessel_resource_name(crate::convoy::launch_of(name), work))))
        .collect();
    let launches = vessels.newest_of_each(name, &wanted)?;
    // A work is relaunched in place (#4957): which crew launch its newest vessel launch serves is
    // read from every launch of it.
    let every = if records.iter().any(|record| relaunched(record)) { vessels.of_convoy(name)? } else { Vec::new() };
    let mut joined_vessels = BTreeSet::new();
    for record in records {
        for work in &record.workflow().vessels {
            let newest = launches
                .iter()
                .filter(|vessel| vessel.convoy_home == record.home && vessel.work() == work.name)
                .max_by_key(|vessel| (vessel.requested_at, vessel.launch_number()));
            if let Some(vessel) = newest {
                joined_vessels.insert(vessel.name.clone());
            }
        }
    }
    // The launches of the joined launches' crew sessions, in one read.
    let joined_vessels: Vec<String> = joined_vessels.into_iter().collect();
    let mut sessions = BTreeMap::<String, Vec<CrewLaunch>>::new();
    if !joined_vessels.is_empty() {
        for launch in crew_sessions::launches_aboard_each(reads, &joined_vessels)? {
            if let Some(vessel) = launch.vessel().map(str::to_owned) {
                sessions.entry(vessel).or_default().push(launch);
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

/// Whether any work of `record` was relaunched: until one is, no vessel launch serves an earlier crew
/// launch than the current one.
fn relaunched(record: &ConvoyRecord) -> bool {
    record.seats.keys().any(|work| record.relaunches(work) > 0)
}

/// What one launch is joined with.
#[derive(Default)]
pub(crate) struct Joined {
    /// Each work's newest Vessel launch, by work. A work with none has never had one.
    pub(crate) works: BTreeMap<String, WorkFacts>,
    /// The seats `(work, role)` whose session's newest launch is realised.
    pub(crate) live: BTreeSet<(String, String)>,
}

/// What `record` is joined with: its convoy's Vessel `launches` and every launch of the crew sessions
/// held for each from `sessions_of`, its home's `notes` telling which crew agents are wanted running. A
/// work whose newest launch serves an earlier crew launch than the one its relaunches
/// call for, among `every` launch of the convoy, reads as gone: its next launch replaces it.
fn join(
    record: &ConvoyRecord,
    notes: Option<&ConvoyNotes>,
    launches: &[VesselRecord],
    every: &[VesselRecord],
    sessions_of: impl Fn(&str) -> Vec<CrewLaunch>,
) -> Joined {
    let mut joined = Joined::default();
    for requirement in &record.workflow().vessels {
        if relaunched(record) {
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
        let sessions = sessions_of(&vessel.name);
        let running = newest_launches(sessions.iter().cloned()).into_values().filter(CrewLaunch::is_running);
        joined.live.extend(running.map(|session| (requirement.name.clone(), session.role().to_owned())));
        let interrupted = vessel.interrupted_roles(requirement, &sessions, |index| {
            requirement.crew.get(index).is_some_and(|member| record.wanted_running(&requirement.name, &member.role, notes))
        });
        let facts = WorkFacts {
            reading: VesselReading::At(vessel.phase_with(&interrupted)),
            ready_at: vessel.environment().is_some().then_some(vessel.since),
            started_at: Some(vessel.requested_at),
            finished_at: None,
            // A lost vessel's crew sessions went with it: its own reason says why.
            message: match &vessel.reading {
                flotilla_protocol::LifecycleReading::Lost { reason: Some(reason) } => Some(reason.clone()),
                reading => interrupted_message(&interrupted).or_else(|| reading.reason()),
            },
        };
        joined.works.insert(requirement.name.clone(), facts);
    }
    joined
}
