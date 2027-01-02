//! Convoys joined with what their readers ask of them: a launch's phase, each work's and each
//! seat's state, and what this home notes of it. Each is read from the engine's records as it is
//! asked for, and this keeps nothing: the leaf engine, which judges every open convoy, holds what it
//! read and reads again only what changed.
//!
//! A listing holds the launches that have not retired. A read by a launch's own name finds a
//! retired one too, with how it ended.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use chrono::{DateTime, Utc};
use flotilla_protocol::{Relationship, Subject};

use crate::{
    convoy::view::ConvoyReading,
    convoy_compose::joined,
    convoy_records::{
        ConvoyEnd, ConvoyJoins, ConvoyListing, ConvoyNotes, ConvoyPlacement, ConvoyRecord, Ending, Over, PlacementListing,
        UnreadableLaunch, WorkFacts,
    },
    lifecycle_reads::LifecycleReads,
    promises::Promise,
    unreadable::{crew_codes, no_launch, refused_by},
    ConvoyAttention, ConvoyPhase, CrewWorkPhase, CrewWorkState, StallEvidenceSource, StalledCondition, TurnDeliveryStatus, WorkPhase,
    WorkState, WorkflowSnapshot,
};

/// A convoy as one launch of it reads here.
#[derive(Clone, Debug, PartialEq)]
pub struct ConvoyRead {
    pub launch: ConvoyRecord,
    /// Whether this home holds the launch.
    pub here: bool,
    pub phase: ConvoyPhase,
    /// Each work's state, by work.
    pub work: BTreeMap<String, WorkState>,
    /// Each seat's state, by work, then role.
    pub crew: BTreeMap<String, BTreeMap<String, CrewWorkState>>,
    /// What this home observes of it; empty for another home's, whose notes are its own.
    pub notes: ConvoyNotes,
}

/// The convoys a read found: those read, and the launches that could not be, with why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConvoyReads {
    pub convoys: Vec<ConvoyRead>,
    pub unreadable: Vec<UnreadableLaunch>,
}

impl ConvoyReads {
    /// The convoys, refused, naming one, where any could not be read.
    pub fn all(self) -> Result<Vec<ConvoyRead>, String> {
        no_launch(&self.unreadable)?;
        Ok(self.convoys)
    }
}

impl ConvoyRead {
    /// `launch` with the phases and states derived from its `works` and the seats `working`, as a
    /// home with `notes` on it reads it; `here` says whether this home holds it.
    pub fn derived(
        launch: ConvoyRecord,
        works: &BTreeMap<String, WorkFacts>,
        working: &BTreeSet<(String, String)>,
        notes: Option<ConvoyNotes>,
        here: bool,
    ) -> Self {
        let phases = launch.derive(&ConvoyJoins { works, working, notes: notes.as_ref() });
        let mut notes = notes.unwrap_or_default();
        // An over convoy has no open stall, whatever its home had noted.
        if phases.phase.is_terminal() {
            notes.stalls.clear();
            notes.waiting.clear();
        }
        Self {
            here,
            phase: phases.phase,
            work: launch.work_states(&phases, works),
            crew: launch.crew_states(&phases, &notes),
            notes,
            launch,
        }
    }

    pub fn name(&self) -> &str {
        &self.launch.name
    }

    pub fn role(&self) -> &str {
        self.launch.role()
    }

    /// The home that holds it, where that is not this one.
    pub fn origin(&self) -> Option<&str> {
        (!self.here).then_some(self.launch.home.as_str())
    }

    /// The state it reads in, as a message about it names it: a digest of everything read, so any
    /// change of what is read gives another. It names a state, not an order.
    pub fn revision(&self) -> String {
        // FNV-1a: the same in every process, unlike the standard library's hashers.
        let digest = format!("{self:?}")
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3));
        // Kept to 63 bits and never 0, so it parses as any other version does.
        (digest >> 1).max(1).to_string()
    }

    /// The workflow admission froze for it.
    pub fn workflow(&self) -> &WorkflowSnapshot {
        self.launch.workflow()
    }

    pub fn is_over(&self) -> bool {
        self.phase.is_terminal()
    }

    /// Its phase, each work's and each crew member's.
    pub fn phases(&self) -> ConvoyReading {
        let crew = |crew: &BTreeMap<String, CrewWorkState>| crew.iter().map(|(role, state)| (role.clone(), state.phase)).collect();
        ConvoyReading {
            phase: self.phase,
            work: self.work.iter().map(|(work, state)| (work.clone(), state.phase)).collect(),
            crew: self.crew.iter().map(|(work, roles)| (work.clone(), crew(roles))).collect(),
        }
    }

    /// Its open stalls; an over convoy has none.
    pub fn stalls(&self) -> impl Iterator<Item = &StalledCondition> {
        self.notes.stalls.iter()
    }

    /// The oldest of its open stalls.
    pub fn stalled(&self) -> Option<&StalledCondition> {
        self.notes.stalls.oldest()
    }

    /// What asks for attention of it; nothing does once it landed.
    pub fn attention(&self) -> Option<&ConvoyAttention> {
        self.notes.attention.as_ref().filter(|_| self.phase != ConvoyPhase::Landed)
    }

    /// The disposition it was delivered with.
    pub fn disposition(&self) -> Option<&str> {
        match self.launch.ended.as_ref()?.held()? {
            (ConvoyEnd::Delivered { disposition }, _) => Some(disposition),
            _ => None,
        }
    }

    /// Why it ended undelivered, or that how it ended is not held here; that it has not started,
    /// while its crew has not. Its end records why it failed a moment after its work's failure
    /// shows it Failed: until then, why its work did.
    pub fn message(&self) -> Option<Cow<'_, str>> {
        let Some(ended) = &self.launch.ended else {
            return match self.phase {
                ConvoyPhase::Failed => self.failed_work_reason().map(Cow::from),
                _ => (!self.launch.started()).then_some(ConvoyRecord::NOT_STARTED.into()),
            };
        };
        match ended {
            Ending::Held(ConvoyEnd::Delivered { .. }, _) => None,
            Ending::Held(ConvoyEnd::Failed { reason } | ConvoyEnd::Abandoned { reason } | ConvoyEnd::NotDeclared { reason }, _) => {
                Some(reason.into())
            }
            Ending::NotHeld => Some(ConvoyRecord::END_NOT_HELD.into()),
        }
    }

    /// Why one that reads Failed failed: the first failed work's reason, as its vessel or failed
    /// seat says it, if either does, after the work's name in a convoy of several. Its end keeps it after the
    /// vessel that said it is gone.
    pub fn failed_work_reason(&self) -> Option<String> {
        for (name, work) in self.work.iter().filter(|(_, work)| work.phase == WorkPhase::Failed) {
            let seat = self.crew.get(name).into_iter().flatten().find(|(_, crew)| crew.phase == CrewWorkPhase::Failed);
            let reason = seat
                .and_then(|(role, crew)| crew.message.as_deref().map(|message| format!("crew {role} failed: {message}")))
                .or_else(|| work.message.clone());
            if let Some(reason) = reason {
                return Some(if self.work.len() > 1 { format!("work {name} failed: {reason}") } else { reason });
            }
        }
        None
    }

    /// When it ended, where that is held here.
    pub fn finished_at(&self) -> Option<DateTime<Utc>> {
        self.launch.ended.as_ref()?.held().map(|(_, at)| at)
    }

    /// Every promise its seats own.
    pub fn promises(&self) -> impl Iterator<Item = &Promise> {
        self.launch.promises.values().flat_map(BTreeMap::values).flatten()
    }

    /// Whether any subject it produces matches `matches`, for callers that compare subjects by
    /// address rather than spelling.
    pub fn produces_any(&self, matches: impl Fn(&Subject) -> bool) -> bool {
        self.launch.subjects.iter().any(|entry| entry.relationship == Relationship::Produces && matches(&entry.subject))
    }

    /// The deliveries held, each as the attention it raises.
    pub fn turn_delivery_holds(&self) -> Vec<ConvoyAttention> {
        self.notes.turn_deliveries.values().filter_map(TurnDeliveryStatus::held).collect()
    }

    /// Whether `attention` comes from turn delivery rather than settlement. A new advisory source of
    /// delivery is named here unless it is already a key of `turn_deliveries`.
    pub fn is_turn_delivery_attention(&self, attention: &ConvoyAttention) -> bool {
        self.notes.turn_deliveries.contains_key(&attention.source)
            || matches!(attention.source.as_str(), ConvoyAttention::QUEUED_TURN_SOURCE | ConvoyAttention::MISSING_TURN_HOOK_SOURCE)
    }

    /// Whether seat `(vessel, role)`'s claim is settled, so only an operator's explicit intent
    /// reopens it: it is Done, and the convoy is Landing or every promise in it is terminal.
    pub fn crew_claim_is_settled(&self, vessel: &str, role: &str) -> bool {
        self.seat(vessel, role).is_some_and(|state| state.phase == CrewWorkPhase::Done)
            && (self.phase == ConvoyPhase::Landing || self.promises().all(|promise| promise.state.terminal()))
    }

    /// It with `notes` in place of its notes: each seat's state shows what they say of it. Its
    /// phases are as they were read.
    pub fn noted(mut self, notes: ConvoyNotes) -> Self {
        for (work, role, state) in
            self.crew.iter_mut().flat_map(|(work, roles)| roles.iter_mut().map(move |(role, state)| (work, role, state)))
        {
            let noted = notes.seat(work, role);
            state.task_assigned = noted.task_assigned;
            state.pending_follow_up = noted.pending_follow_up;
            state.resumed_at = noted.resumed_at;
            state.resume_brief_id = noted.resume_brief_id;
            if state.phase == CrewWorkPhase::Stalled {
                state.message = noted.stall_report.or(state.message.take());
            }
        }
        self.notes = notes;
        self
    }

    /// What the crew reported when it declared `stall`: none for an inferred stall, where no crew
    /// declared anything.
    pub fn stall_report(&self, stall: &StalledCondition) -> Option<&str> {
        let (work, role) = stall.seat().filter(|_| stall.source == StallEvidenceSource::Crew)?;
        let state = self.seat(work, role)?;
        state.message.as_deref().filter(|_| state.phase == CrewWorkPhase::Stalled)
    }

    /// The one work with a seat for `role`; none where several have one, or none does.
    pub fn sole_work_of(&self, role: &str) -> Option<&str> {
        let mut works = self.crew.iter().filter(|(_, roles)| roles.contains_key(role)).map(|(work, _)| work.as_str());
        works.next().filter(|_| works.next().is_none())
    }

    /// The state of seat `(work, role)`.
    pub fn seat(&self, work: &str, role: &str) -> Option<&CrewWorkState> {
        self.crew.get(work)?.get(role)
    }
}

/// Launch `name` as `home` holds it, or as [`get`] finds it where its home is not known.
pub fn held_at(reads: &dyn LifecycleReads, name: &str, home: Option<&str>) -> Result<Option<ConvoyRead>, String> {
    match home {
        Some(home) => Ok(named(reads, name, Some(home))?.all()?.pop()),
        None => get(reads, name),
    }
}

/// Launch `name` as this home holds it, else as the lexically first home that does, retired or not.
/// One that cannot be read is an error saying why.
pub fn get(reads: &dyn LifecycleReads, name: &str) -> Result<Option<ConvoyRead>, String> {
    let here = reads.convoys()?.home();
    let ConvoyListing { mut records, mut unreadable } = reads.convoys()?.named(name, None)?;
    records.sort_by(|a, b| (a.home != here, &a.home).cmp(&(b.home != here, &b.home)));
    unreadable.sort_by(|a, b| (a.home != here, &a.home).cmp(&(b.home != here, &b.home)));
    if let Some(launch) = unreadable.first() {
        let first = records.first().is_none_or(|read| (launch.home != here, &launch.home) < (read.home != here, &read.home));
        if first {
            return Err(launch.to_string());
        }
    }
    records.truncate(1);
    Ok(of_launches(reads, records)?.pop())
}

/// Whether launch `name`, as [`get`] finds it, is over; `None` when no home holds it. Its works are
/// read only where its record and its vessels leave it to them.
pub fn is_over(reads: &dyn LifecycleReads, name: &str) -> Result<Option<bool>, String> {
    let Some((home, over)) = reads.convoys()?.over(name)? else { return Ok(None) };
    Ok(Some(match over {
        Over::Ended => true,
        Over::Open => false,
        Over::AsItsWorksRead => works_over(reads, name, &home)?,
    }))
}

/// Whether the works of launch `name` of `home` make it over. One not read here is not known to be.
fn works_over(reads: &dyn LifecycleReads, name: &str, home: &str) -> Result<bool, String> {
    Ok(named(reads, name, Some(home))?.convoys.pop().is_some_and(|convoy| convoy.is_over()))
}

/// Where the works are placed of every convoy that is not over, at every home, or of each held under
/// `name`, over or not. A convoy is read whole only where its works decide whether it is over.
pub fn placements(reads: &dyn LifecycleReads, name: Option<&str>) -> Result<PlacementListing, String> {
    let PlacementListing { placements, unreadable } = reads.convoys()?.placements(name)?;
    let mut read = PlacementListing { placements: Vec::with_capacity(placements.len()), unreadable };
    for ConvoyPlacement { name: convoy, home, over, works } in placements {
        let over = match over {
            Over::Ended => true,
            Over::Open => false,
            Over::AsItsWorksRead => works_over(reads, &convoy, &home)?,
        };
        if name.is_some() || !over {
            read.placements.push(ConvoyPlacement { name: convoy, home, over, works });
        }
    }
    Ok(read)
}

/// Whether this home holds a vessel, as [`ConvoyRecords::holds_vessel`] says: only its own hold its
/// host awake.
pub fn holds_vessel(reads: &dyn LifecycleReads) -> Result<bool, String> {
    reads.convoys()?.holds_vessel(&|name, home| works_over(reads, name, home))
}

/// Launch `name` of this home, retired or not. One that cannot be read is an error saying why.
pub fn here(reads: &dyn LifecycleReads, name: &str) -> Result<Option<ConvoyRead>, String> {
    Ok(named(reads, name, Some(reads.convoys()?.home()))?.all()?.pop())
}

/// Launch `name` as [`get`] reads it; none held is an error naming it.
pub fn held(reads: &dyn LifecycleReads, name: &str) -> Result<ConvoyRead, String> {
    get(reads, name)?.ok_or_else(|| format!("convoy {name} is not held here"))
}

/// The project of launch `name` as [`get`] finds it, whether or not the rest of it can be read.
pub fn project_of(reads: &dyn LifecycleReads, name: &str) -> Result<Option<String>, String> {
    let convoys = reads.convoys()?;
    let here = convoys.home();
    let mut copies = convoys.copies(name)?;
    copies.sort_unstable_by_key(|copy| (copy.home != here, copy.home.clone()));
    let Some(copy) = copies.into_iter().next() else { return Ok(None) };
    if let Some(record) = copy.read {
        return Ok(Some(record.project));
    }
    let ConvoyListing { records, unreadable } = convoys.named(name, Some(&copy.home))?;
    let read = records.into_iter().map(|launch| launch.project);
    let mut held = read.chain(unreadable.into_iter().map(|launch| launch.project));
    Ok(held.next())
}

/// Every home's launch `name`, or `home`'s alone, retired or not.
pub fn named(reads: &dyn LifecycleReads, name: &str, home: Option<&str>) -> Result<ConvoyReads, String> {
    of(reads, reads.convoys()?.named(name, home)?)
}

/// Every home's launch `name` that has not retired, as a listing holds them.
pub fn current(reads: &dyn LifecycleReads, name: &str) -> Result<ConvoyReads, String> {
    let ConvoyListing { mut records, mut unreadable } = reads.convoys()?.named(name, None)?;
    records.retain(|launch| !launch.retired);
    unreadable.retain(|launch| !launch.retired);
    of(reads, ConvoyListing { records, unreadable })
}

/// Every convoy listed, at every home.
pub fn listed(reads: &dyn LifecycleReads) -> Result<ConvoyReads, String> {
    of(reads, reads.convoys()?.every()?)
}

/// Every convoy that is not over, at every home.
pub fn live(reads: &dyn LifecycleReads) -> Result<ConvoyReads, String> {
    live_among(reads, reads.convoys()?.open()?)
}

/// The convoys of `project` that are not over, at every home.
pub fn live_in(reads: &dyn LifecycleReads, project: &str) -> Result<ConvoyReads, String> {
    live_among(reads, reads.convoys()?.open_in(project)?)
}

/// The convoys holding `role` in `project` that are not over, at every home.
pub fn live_of_role(reads: &dyn LifecycleReads, project: &str, role: &str) -> Result<ConvoyReads, String> {
    live_among(reads, reads.convoys()?.open_of_role(project, role)?)
}

/// A launch that has ended is over whatever it is joined with, so only the others are joined.
fn live_among(reads: &dyn LifecycleReads, mut listing: ConvoyListing) -> Result<ConvoyReads, String> {
    listing.records.retain(|launch| launch.ended.is_none());
    let mut read = of(reads, listing)?;
    read.convoys.retain(|convoy| !convoy.is_over());
    Ok(read)
}

/// One of each name among `convoys`: this home's, else the lexically first home's.
pub fn one_of_each(mut convoys: Vec<ConvoyRead>) -> Vec<ConvoyRead> {
    convoys.sort_by(|a, b| (a.name(), !a.here, &a.launch.home).cmp(&(b.name(), !b.here, &b.launch.home)));
    convoys.dedup_by(|later, kept| later.name() == kept.name());
    convoys
}

/// `launch`, read as it is.
pub fn of_launch(reads: &dyn LifecycleReads, launch: ConvoyRecord) -> Result<ConvoyRead, String> {
    let name = launch.name.clone();
    of_launches(reads, vec![launch])?.pop().ok_or_else(|| format!("convoy {name} did not read"))
}

/// Each launch of `listing`, read; the launches of one name share one read of what they are joined
/// with. One whose crew's records cannot be read is unreadable, as what it is doing is not known,
/// and costs the others nothing (#5339).
pub fn of(reads: &dyn LifecycleReads, listing: ConvoyListing) -> Result<ConvoyReads, String> {
    let mut read = ConvoyReads { convoys: Vec::new(), unreadable: listing.unreadable };
    let mut by_name = BTreeMap::<String, Vec<ConvoyRecord>>::new();
    for launch in listing.records {
        by_name.entry(launch.name.clone()).or_default().push(launch);
    }
    let here = reads.convoys()?.home();
    for (name, launches) in by_name {
        let joins = match joined(reads, &name, &launches.iter().collect::<Vec<_>>()) {
            Ok(joins) => joins,
            Err(error) if refused_by(reads, &crew_codes(reads), &error).is_some() => {
                read.unreadable.extend(launches.iter().map(|launch| launch.unread(error.clone())));
                continue;
            }
            Err(error) => return Err(error),
        };
        read.convoys.extend(launches.into_iter().zip(joins).map(|(launch, (notes, joins))| {
            let working = launch.working(&joins.live, notes.as_ref());
            let here = launch.home == here;
            ConvoyRead::derived(launch, &joins.works, &working, notes, here)
        }));
    }
    Ok(read)
}

/// `launches`, each read as it is: refused, naming it, where one cannot be.
pub fn of_launches(reads: &dyn LifecycleReads, launches: Vec<ConvoyRecord>) -> Result<Vec<ConvoyRead>, String> {
    of(reads, ConvoyListing { records: launches, unreadable: Vec::new() })?.all()
}

/// Launch `name` of `project`, held at this home and admitted to run `workflow`, for tests: open,
/// owing what `workflow` gives it, with no Vessel yet.
#[cfg(test)]
pub(crate) fn sample(name: &str, workflow: WorkflowSnapshot) -> ConvoyRead {
    let spec = crate::ConvoySpec::builder().workflow_ref("work".into()).project_ref("flotilla".into()).role("worker".into()).build();
    let admission = crate::AdmissionDocument::of(name, &spec, workflow);
    let record = ConvoyRecord::admitting(name, "kiwi", spec, admission, crate::clock::fixed()).expect("a launch name");
    ConvoyRead::derived(record, &BTreeMap::new(), &BTreeSet::new(), None, true)
}

/// The workflow with one work, `work`, whose first agent of `roles` starts with it, for tests.
#[cfg(test)]
pub(crate) fn sample_workflow(roles: &[&str]) -> WorkflowSnapshot {
    let agent = |role: &&str| {
        crate::CrewSpec::builder()
            .role((*role).to_owned())
            .source(crate::CrewSource::Agent { selector: crate::Selector::for_capability("code"), prompt: None, brief_template: None })
            .build()
    };
    WorkflowSnapshot {
        cascade: None,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
        vessels: vec![crate::VesselRequirement::builder().name("work".to_owned()).crew(roles.iter().map(agent).collect()).build()],
    }
}
