//! The convoy launches whose composed phases may have changed: a launch's phases are composed from
//! its own record, its seats' stall records, its vessels, their sessions and feeders, and the notes
//! its home holds in memory ([`flotilla_resources::convoy_compose`]). Each is followed by its port's
//! cursor, and the notes by their count, so a pass reads only what changed.

use std::{
    collections::BTreeSet,
    sync::{Mutex, PoisonError},
};

use flotilla_resources::{
    engine_records::UnloggedRead,
    lifecycle_reads::{ChangeCursor, LifecycleReads, RecordChange},
};

type Cursor = Box<dyn ChangeCursor<RecordChange>>;

/// What the launches' phases are composed from, followed from where it was opened.
pub(crate) struct PhaseChanges {
    /// In a lock only so that its holder is `Sync`.
    cursors: Mutex<Cursors>,
    notes: UnloggedRead,
}

struct Cursors {
    convoys: Cursor,
    vessels: Cursor,
    terminals: Cursor,
    /// None where this home serves no feeders.
    feeders: Option<Cursor>,
}

impl std::fmt::Debug for PhaseChanges {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PhaseChanges").field("notes", &self.notes).finish_non_exhaustive()
    }
}

/// The launches one pass found changed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Changed {
    Launches(BTreeSet<String>),
    /// Any launch may have changed: some change could not be named.
    Any,
}

impl PhaseChanges {
    /// Follows the changes from now; none where a kind they are read from cannot be followed.
    pub(crate) fn open(reads: &dyn LifecycleReads) -> Option<Self> {
        let convoys = reads.convoys().ok()?;
        let cursors = Cursors {
            convoys: convoys.cursor()?,
            vessels: reads.vessels().ok()?.cursor()?,
            terminals: reads.terminals().ok()?.cursor()?,
            feeders: match reads.feeders() {
                Ok(feeders) => Some(feeders.cursor()?),
                Err(_) => None,
            },
        };
        Some(Self { cursors: Mutex::new(cursors), notes: convoys.memory().notes_read() })
    }

    /// The launches changed since the last pass, by convoy record name. Where nothing `wants` a
    /// launch, the changes are passed over unread.
    pub(crate) fn pass(&mut self, reads: &dyn LifecycleReads, wants: bool) -> Result<Changed, String> {
        let cursors = self.cursors.get_mut().unwrap_or_else(PoisonError::into_inner);
        let memory = reads.convoys()?.memory();
        // Read before the names: a change between the two is named again, never missed.
        let notes = memory.notes_read();
        let noted = memory.noted_since(Some(&self.notes));
        self.notes = notes;
        let (convoys, vessels, terminals) = (cursors.convoys.pass()?, cursors.vessels.pass()?, cursors.terminals.pass()?);
        let feeders = cursors.feeders.as_mut().map(|feeders| feeders.pass()).transpose()?.unwrap_or_default();
        if !wants {
            return Ok(Changed::Launches(BTreeSet::new()));
        }
        let (Ok(mut launches), Some(convoys), Some(mut vessels), Some(terminals), Some(feeders)) =
            (noted, named(convoys), named(vessels), named(terminals), named(feeders))
        else {
            return Ok(Changed::Any);
        };
        launches.extend(convoys.into_iter().map(|(name, _)| name));
        for (terminal, home) in terminals {
            let vessel = reads.terminals()?.get(&terminal, Some(&home))?.and_then(|terminal| terminal.vessel);
            vessels.extend(vessel.map(|vessel| (vessel, home)));
        }
        for (feeder, home) in feeders {
            let feeder = reads.feeders()?.at(&feeder, &home)?;
            vessels.extend(feeder.map(|feeder| (feeder.vessel, home)));
        }
        for (vessel, home) in vessels {
            launches.extend(reads.vessels()?.get(&vessel, Some(&home))?.map(|vessel| vessel.convoy));
        }
        Ok(Changed::Launches(launches))
    }
}

/// The records `changes` names, each with its home; none where any record may have changed.
fn named(changes: Vec<RecordChange>) -> Option<BTreeSet<(String, String)>> {
    changes
        .into_iter()
        .map(|change| match change {
            RecordChange::Changed { name, home } => Some((name, home)),
            RecordChange::Rescanned => None,
        })
        .collect()
}
