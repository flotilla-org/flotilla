//! A resource table's position, which a cursor resumes from (#3108), read from the views' change
//! index.
//!
//! One position per table kind, shared by every subscription to it, keeps for each home the
//! home's watermark at the read that found a change of the kind's stored kinds. The position is
//! their sum, so it moves exactly when a write that can change the table's rows is read, and a
//! write to any other kind leaves it where it was. A position starts at each home's watermark
//! now, so after a daemon restart a client's position is not found again: one resync per client
//! per restart.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_engine_store::views::{ViewRead, Views};
use flotilla_schema::KindCode;
use flotilla_schema_sqlite::stream::Service;

/// A table kind's position: `sequence`, within the history counted by `resets`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    pub sequence: u64,
    /// How often a home's watermark fell (a replica restored afresh) since this daemon started:
    /// positions from before a fall count another history.
    pub resets: u64,
}

/// Every resource table kind's position, for this daemon's life.
#[derive(Default)]
pub(crate) struct Positions(Mutex<BTreeMap<String, KindPosition>>);

/// What one kind's reads have found.
struct KindPosition {
    /// Per home, its watermark at the read that last found a change of the kind.
    touched: BTreeMap<String, u64>,
    /// Per home, its watermark at the last read.
    seen: BTreeMap<String, u64>,
    resets: u64,
}

impl Positions {
    /// `kind`'s position now, its stored kinds `codes`. Read before the rows: every read of the
    /// rows after it holds at least the writes it counts.
    pub(crate) async fn read(self: &Arc<Self>, service: &Arc<Service>, kind: &str, codes: Vec<KindCode>) -> Result<Position, String> {
        let (positions, service, kind) = (Arc::clone(self), Arc::clone(service), kind.to_owned());
        let read = move || {
            // Read under the lock, so no pass reads watermarks older than the pass before it's.
            let mut kinds = positions.0.lock().unwrap_or_else(PoisonError::into_inner);
            let read = Views::of(&service.store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
            Ok(kinds.entry(kind).or_insert_with(|| KindPosition::start(&read)).pass(&read, &codes))
        };
        tokio::task::spawn_blocking(move || super::decided::within_routes(read)).await.map_err(|error| error.to_string())?
    }
}

impl KindPosition {
    fn start(read: &ViewRead) -> Self {
        let seen = read.watermarks();
        Self { touched: seen.clone(), seen, resets: 0 }
    }

    fn pass(&mut self, read: &ViewRead, codes: &[KindCode]) -> Position {
        let now = read.watermarks();
        let mut at = self.seen.clone();
        let mut fell = false;
        for (home, watermark) in &now {
            match at.get(home) {
                // A home first read, or one restored behind where it was, is followed from now.
                None => {}
                Some(seen) if seen > watermark => fell = true,
                Some(_) => continue,
            }
            at.insert(home.clone(), *watermark);
            self.touched.insert(home.clone(), *watermark);
        }
        if fell {
            self.resets += 1;
        }
        match read.changed_since(codes, &at) {
            Ok(since) => {
                for identity in since.changed {
                    self.touched.insert(identity.home.clone(), now[&identity.home]);
                }
            }
            // A home loaded afresh from a checkpoint names no change before it: each home that
            // moved is touched.
            Err(_) => {
                for (home, watermark) in &now {
                    if at.get(home) != Some(watermark) {
                        self.touched.insert(home.clone(), *watermark);
                    }
                }
            }
        }
        self.seen = now;
        Position { sequence: self.touched.values().sum(), resets: self.resets }
    }
}
