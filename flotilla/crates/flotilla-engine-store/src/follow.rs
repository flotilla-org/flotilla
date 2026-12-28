//! Following the decided store's log for chosen kinds (#3824 layer 1): what a write checks was
//! written since a position, read inside its own transaction. Every other reader follows the
//! views' change index ([`crate::views::ViewCursor`]).

use std::collections::{BTreeMap, BTreeSet};

use flotilla_schema::{Identity, KindCode};
use flotilla_schema_sqlite::{stream::Service, LogReads, StoreError};

/// What one pass of a follower found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Followed {
    /// A resource of a followed kind was written (created, edited, moved, deleted or expunged).
    Changed(Identity),
    /// This home's state moved without entries to read: reread its resources of the kinds.
    Rescan(String),
}

/// What a reader that read through some sequences has missed since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resumed {
    /// The resources of the followed kinds written since, in each home's order, and the
    /// sequences they were read through.
    Followed { changed: Vec<Identity>, through: BTreeMap<String, u64> },
    /// The log no longer holds what was written since, or never held it here: why.
    Expired(String),
}

/// Each home `service` holds's last sequence: where a reader reading now starts from.
pub fn position_on(service: &Service) -> Result<BTreeMap<String, u64>, StoreError> {
    let homes = service.homes();
    service.with_reader(|store| {
        let mut read = store.read()?;
        homes.iter().map(|home| Ok((home.clone(), read.last_sequence(home)?))).collect()
    })
}

/// The resources of `kinds` written on `homes` since `at`, each home's sequence a reader read
/// through, in the same read as the sequences they are read through. A home `at` does not name
/// is read from the start of its log. Expired when a home's log does not continue from where the
/// reader left it: caught up from a snapshot, expunged past it, or reset behind it.
pub fn since(
    read: &mut impl LogReads,
    kinds: impl IntoIterator<Item = KindCode>,
    homes: &[String],
    at: &BTreeMap<String, u64>,
) -> Result<Resumed, StoreError> {
    let kinds: BTreeSet<KindCode> = kinds.into_iter().collect();
    let mut changed = Vec::new();
    let mut through = BTreeMap::new();
    for home in homes {
        let last = read.last_sequence(home)?;
        let cursor = at.get(home).copied().unwrap_or(0);
        if cursor > last {
            return Ok(Resumed::Expired(format!("{home}'s log was reset behind sequence {cursor}")));
        }
        if cursor < read.resume_floor(home)? || !flotilla_schema_sqlite::stream::continues(read, home, cursor, last)? {
            return Ok(Resumed::Expired(format!(
                "{home}'s log no longer holds what followed sequence {cursor}: it was caught up from a snapshot or expunged"
            )));
        }
        let mut after = cursor;
        while after < last {
            let page = read.changes_since(home, after, PAGE)?;
            let Some(end) = page.last().map(|event| event.home_seq) else {
                // A home's sequence moves without entries for an empty change (a launch number
                // reserved), which wrote nothing. A cursor behind a snapshot or an expunge is
                // below the floor; `wrote_nothing` finds a gap in another home's log, which
                // `append` accepts.
                let empty = home == read.home() || flotilla_schema_sqlite::stream::wrote_nothing(read, home, after, last)?;
                if empty && read.resume_floor(home)? <= after {
                    after = last;
                    break;
                }
                return Ok(Resumed::Expired(format!("{home}'s log moved without entries to read: it was caught up from a snapshot")));
            };
            changed.extend(page.into_iter().filter(|event| kinds.contains(&event.kind)).map(|event| Identity {
                kind: event.kind,
                name: event.name,
                home: event.home,
            }));
            after = end;
        }
        through.insert(home.clone(), after);
    }
    Ok(Resumed::Followed { changed, through })
}

/// Entries read per page.
const PAGE: u32 = 256;
