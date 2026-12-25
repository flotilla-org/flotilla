//! The convoys every home lists, held once for a reader that reads them all again and again: the
//! first read lists them, and each read after takes in what was written since the last, reading
//! only the convoys it changed. What changes a convoy's reading is its own record, its works'
//! vessel launches with their crew sessions, and this home's notes on it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
};

use crate::{
    convoy_reads::{self, ConvoyRead},
    crew_sessions,
    engine_records::UnloggedRead,
    lifecycle_reads::{ChangeCursor, LifecycleReads, RecordChange},
};

/// The convoys held, each shared with every reader of them.
pub type SharedConvoys = Arc<Vec<Arc<ConvoyRead>>>;

/// The convoys of one read port, held between reads.
#[derive(Default)]
pub struct HeldConvoys {
    state: Mutex<Option<Held>>,
}

struct Held {
    convoys: Cursor,
    vessels: Cursor,
    sessions: Cursor,
    notes: UnloggedRead,
    /// Each home's launches of each name.
    held: BTreeMap<String, Vec<Arc<ConvoyRead>>>,
    /// The convoys that changed and could not be read yet: they are held as last read.
    unread: BTreeSet<String>,
    listing: SharedConvoys,
}

type Cursor = Box<dyn ChangeCursor<RecordChange>>;

impl HeldConvoys {
    /// Every convoy listed now, at every home, as [`convoy_reads::listed`] reads them. A port with
    /// no log to follow is listed afresh.
    pub fn listed(&self, reads: &dyn LifecycleReads) -> Result<SharedConvoys, String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = state.as_mut() {
            match held.changed(reads) {
                Ok(Some(changed)) => return Ok(held.take_in(reads, changed)),
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, "held convoys: the changes did not read; listing them again"),
            }
        }
        *state = None;
        // Followed before it is listed, so no change between the two is missed.
        let followed = Held::follow(reads)?;
        let listed = convoy_reads::listed(reads)?.convoys.into_iter().map(Arc::new).collect::<Vec<_>>();
        let Some(mut held) = followed else { return Ok(Arc::new(listed)) };
        for convoy in listed {
            held.held.entry(convoy.name().to_owned()).or_default().push(convoy);
        }
        held.list();
        Ok(Arc::clone(&state.insert(held).listing))
    }
}

impl Held {
    /// Follows what changes a convoy's reading from now on; none where the port holds no log.
    fn follow(reads: &dyn LifecycleReads) -> Result<Option<Self>, String> {
        let notes = reads.convoys()?.memory().notes_read();
        let (Some(convoys), Some(vessels), Some(sessions)) =
            (reads.convoys()?.cursor(), reads.vessels()?.cursor(), crew_sessions::cursor(reads)?)
        else {
            return Ok(None);
        };
        let (held, unread, listing) = Default::default();
        Ok(Some(Self { convoys, vessels, sessions, notes, held, unread, listing }))
    }

    /// The convoys written since the last read; none where any may have been.
    fn changed(&mut self, reads: &dyn LifecycleReads) -> Result<Option<BTreeSet<String>>, String> {
        let memory = reads.convoys()?.memory();
        let read = memory.notes_read();
        let Ok(mut changed) = memory.noted_since(Some(&self.notes)) else { return Ok(None) };
        self.notes = read;
        // Every cursor passes, whatever another tells.
        let convoys = written(&mut self.convoys)?;
        let vessels = written(&mut self.vessels)?;
        let sessions = written(&mut self.sessions)?;
        let (Some(convoys), Some(mut vessels), Some(sessions)) = (convoys, vessels, sessions) else {
            return Ok(None);
        };
        changed.extend(convoys.into_iter().map(|(name, _)| name));
        // A crew session is of a vessel launch at its own home. One no longer held cannot say whose
        // it was.
        for (session, home) in sessions {
            let Some(session) = crew_sessions::launch(reads, &session, Some(&home))? else { return Ok(None) };
            vessels.extend(session.vessel().map(|vessel| (vessel.to_owned(), home)));
        }
        for (vessel, home) in vessels {
            let Some(vessel) = reads.vessels()?.get(&vessel, Some(&home))? else { return Ok(None) };
            changed.insert(vessel.convoy);
        }
        Ok(Some(changed))
    }

    /// Reads each convoy of `changed` again, and each that could not be read before.
    fn take_in(&mut self, reads: &dyn LifecycleReads, mut changed: BTreeSet<String>) -> SharedConvoys {
        changed.append(&mut self.unread);
        if changed.is_empty() {
            return Arc::clone(&self.listing);
        }
        for name in changed {
            match convoy_reads::current(reads, &name) {
                Ok(read) => {
                    let listed: Vec<_> = read.convoys.into_iter().map(Arc::new).collect();
                    if listed.is_empty() {
                        self.held.remove(&name);
                    } else {
                        self.held.insert(name, listed);
                    }
                }
                Err(error) => {
                    tracing::warn!(convoy = name, %error, "a convoy that changed cannot be read; it is held as last read");
                    self.unread.insert(name);
                }
            }
        }
        self.list();
        Arc::clone(&self.listing)
    }

    fn list(&mut self) {
        self.listing = Arc::new(self.held.values().flatten().cloned().collect());
    }
}

/// The records `cursor` tells were written, by name and home; none where any may have been.
fn written(cursor: &mut Cursor) -> Result<Option<Vec<(String, String)>>, String> {
    let changes = cursor.pass()?.into_iter();
    Ok(changes
        .map(|change| match change {
            RecordChange::Changed { name, home } => Some((name, home)),
            RecordChange::Rescanned => None,
        })
        .collect())
}
