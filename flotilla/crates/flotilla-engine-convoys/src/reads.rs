//! What is asked of the engine's records in place ([`EngineRead`]): whether this home holds a
//! vessel, whether a convoy is over, and which convoys have not retired. Each is written once, over
//! any state, and reads the few fields it needs of the records its indexes select.
//!
//! A record's field this build cannot read is never taken for an absent record: it is refused, or
//! counted as the reader says.

use std::{borrow::Cow, collections::BTreeSet};

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::{address_in, awaiting::STALL};
use flotilla_engine_store::{store::MemoryReading, stream::Service};
use flotilla_resources::{
    convoy::admission::{admitted_role, admitted_works},
    convoy_records::{ConvoyPlacement, ListedConvoy, ListedRecord, Over},
    launch_name::LaunchName,
};
use flotilla_schema::{
    read::{thaw, EngineRead, HeldRecord, Record, RefIn},
    CreatedAt, IndexQuery, ReadError,
};
use flotilla_state_machines::machines::{
    agent_session::StartedBy,
    awaiting_reply::AwaitingReplySpec,
    convoy::{AbandonCause, AdmissionBytes, ConvoyLabel, ConvoySpec, ConvoyState, Seat},
    lifecycle::{Ending, LifecycleLabel, LifecycleState},
    vessel::VesselSpec,
};

/// `ask` over the records as they are now, this home's writes in them.
pub(crate) fn in_place<T>(service: &Service, ask: impl FnOnce(&MemoryReading<'_>) -> T) -> Result<T, String> {
    service.with_reader(|store| Ok(ask(&store.read()?.in_place()))).map_err(|error| format!("the engine's records: {error}"))
}

/// Whether the convoy `name` is over, and the home whose copy says so: `here`'s, else the lexically
/// first that holds one; `None` when none does.
pub fn over_named(read: &impl EngineRead, name: &str, here: &str) -> Result<Option<(String, Over)>, ReadError> {
    let mut nearest = None;
    for copy in read.named::<ConvoySpec>(name)? {
        let copy = copy?;
        let nearer = |held: &Record<ConvoySpec, _>| (copy.home() != here, copy.home()) < (held.home() != here, held.home());
        if nearest.as_ref().is_none_or(nearer) {
            nearest = Some(copy);
        }
    }
    let Some(convoy) = nearest else { return Ok(None) };
    Ok(Some((convoy.home().to_owned(), over_of(read, &convoy)?)))
}

/// The home and name of every convoy not yet retired, at `home` or, where none is given, at every
/// home: by home, then name. One whose state this build does not know is among them.
pub fn unretired_names(read: &impl EngineRead, home: Option<&str>) -> Result<Vec<(String, String)>, ReadError> {
    let mut names = Vec::new();
    let mut take = |convoy: &Record<ConvoySpec, _>| {
        if home.is_none_or(|home| home == convoy.home()) {
            names.push((convoy.home().to_owned(), convoy.name().to_owned()));
        }
    };
    for convoy in read.walk(ConvoySpec::unretired())? {
        take(&convoy?);
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        take(&convoy?);
    }
    names.sort_unstable();
    Ok(names)
}

/// The home and name of every convoy that has not ended, at every home: by home, then name. One
/// whose state this build does not know is among them.
pub fn open_names(read: &impl EngineRead) -> Result<Vec<(String, String)>, ReadError> {
    let mut names = Vec::new();
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        if is(convoy.get(ConvoySpec::STATE), ConvoyLabel::Open)? {
            names.push((convoy.home().to_owned(), convoy.name().to_owned()));
        }
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        let convoy = convoy?;
        names.push((convoy.home().to_owned(), convoy.name().to_owned()));
    }
    names.sort_unstable();
    Ok(names)
}

/// The home and name of each convoy `query` selects that has not retired, in its index's order.
pub fn unretired_of(read: &impl EngineRead, query: IndexQuery<'_, ConvoySpec>) -> Result<Vec<(String, String)>, ReadError> {
    let mut names = Vec::new();
    for convoy in read.walk(query)? {
        let convoy = convoy?;
        if !is(convoy.get(ConvoySpec::STATE), ConvoyLabel::Retired)? {
            names.push((convoy.home().to_owned(), convoy.name().to_owned()));
        }
    }
    Ok(names)
}

/// Whether `field` reads and is `value`.
pub(crate) fn is<T: PartialEq>(field: Result<T, ReadError>, value: T) -> Result<bool, ReadError> {
    match field {
        Ok(field) => Ok(field == value),
        Err(ReadError::Unreadable { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The convoys homed at `home` that have ended and not retired, by name. One whose state does not
/// read is not known to have ended.
pub fn ended_at(read: &impl EngineRead, home: &str) -> Result<BTreeSet<String>, ReadError> {
    let mut ended = BTreeSet::new();
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        if convoy.home() == home && convoy.get(ConvoySpec::STATE)? != ConvoyLabel::Open {
            ended.insert(convoy.name().to_owned());
        }
    }
    Ok(ended)
}

/// The home and name of each convoy at `homes`, admitted at `since` or later, that failed, and of
/// each that has retired, which may have: its record no longer says how it ended. Whether it has
/// retired is told with it. One that does not read is passed over.
pub fn may_have_failed_since<'h>(
    read: &impl EngineRead,
    homes: impl Iterator<Item = &'h str>,
    since: CreatedAt,
) -> Result<Vec<(String, String, bool)>, ReadError> {
    let mut names = Vec::new();
    for home in homes {
        for convoy in read.every_at::<ConvoySpec>(home)? {
            let convoy = convoy?;
            let retired = || {
                if convoy.created()?.is_none_or(|created| created < since) {
                    return Ok(None);
                }
                Ok(match convoy.get(ConvoySpec::STATE)? {
                    ConvoyLabel::Open | ConvoyLabel::Delivered => None,
                    ConvoyLabel::Abandoned => {
                        let failed = convoy.datum(ConvoySpec::STATE, ConvoyState::CAUSE)? == Some(AbandonCause::Failed);
                        failed.then_some(false)
                    }
                    ConvoyLabel::Retired => Some(true),
                })
            };
            match retired() {
                Ok(Some(retired)) => names.push((home.to_owned(), convoy.name().to_owned(), retired)),
                Ok(None) | Err(ReadError::Unreadable { .. }) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(names)
}

/// The role `convoy` was admitted for, stored with it; its admission says it for one admitted before
/// roles were stored. `None` when that does not decode.
pub fn role<'c>(read: &impl EngineRead, convoy: &'c Record<ConvoySpec, impl HeldRecord>) -> Result<Option<Cow<'c, str>>, ReadError> {
    match convoy.get(ConvoySpec::ROLE)? {
        Some(role) if !role.is_empty() => return Ok(Some(role.into())),
        _ => {}
    }
    let Some(admission) = convoy.get(ConvoySpec::ADMISSION)? else { return Ok(Some(Cow::Borrowed(""))) };
    let Some(document) = read.document(admission)? else { return Ok(None) };
    let Ok(document) = thaw::<AdmissionBytes>(&document) else { return Ok(None) };
    Ok(admitted_role(document.bytes()).map(Cow::Owned))
}

/// A convoy that holds a role, or may.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holding {
    pub home: String,
    pub name: String,
    pub created: Option<CreatedAt>,
    /// The project it is in, by name; the error of one whose project or role does not read.
    pub project: Result<String, ReadError>,
}

/// The convoys at `homes` admitted for `role` in `project`, or in any when `None`, ended or not. No
/// index names a convoy by its role.
pub fn holding<'h>(
    read: &impl EngineRead,
    homes: impl Iterator<Item = &'h str>,
    wanted: &str,
    project: Option<&str>,
) -> Result<Vec<Holding>, ReadError> {
    let mut found = Vec::new();
    for home in homes {
        for convoy in read.every_at::<ConvoySpec>(home)? {
            let convoy = convoy?;
            let holds = || {
                // One whose role does not read is still told apart by its project.
                let holds = role(read, &convoy).map(|role| role.as_deref() == Some(wanted));
                if matches!(holds, Ok(false)) {
                    return Ok(None);
                }
                let address = address_in(convoy.get(ConvoySpec::PROJECT)?.as_str(), &convoy, "project")?;
                let Some(held_in) = address.get(AddressKind::Project).filter(|held_in| !held_in.is_empty()) else { return Ok(None) };
                if project.is_some_and(|project| project != held_in) {
                    return Ok(None);
                }
                holds.map(|_| Some(held_in.to_owned()))
            };
            let project = match holds() {
                Ok(None) => continue,
                Ok(Some(project)) => Ok(project),
                Err(error @ ReadError::Unreadable { .. }) => Err(error),
                Err(error) => return Err(error),
            };
            found.push(Holding { home: home.to_owned(), name: convoy.name().to_owned(), created: convoy.created()?, project });
        }
    }
    Ok(found)
}

/// Whether an open convoy was stored without its role, or one does not say. Part of shim
/// `convoy-unstored-role`.
pub fn unstored_roles(read: &impl EngineRead) -> Result<bool, ReadError> {
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        if convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open && without_role(&convoy)? {
            return Ok(true);
        }
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        if without_role(&convoy?)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The open convoys of `project` stored without their role, by home and name. Part of shim
/// `convoy-unstored-role`.
pub fn open_without_role(read: &impl EngineRead, project: &Address) -> Result<Vec<(String, String)>, ReadError> {
    let mut names = Vec::new();
    for convoy in read.walk(ConvoySpec::open_by_project(project))? {
        let convoy = convoy?;
        if without_role(&convoy)? {
            names.push((convoy.home().to_owned(), convoy.name().to_owned()));
        }
    }
    Ok(names)
}

fn without_role(convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<bool, ReadError> {
    match convoy.get(ConvoySpec::ROLE) {
        Ok(role) => Ok(role.is_none()),
        Err(ReadError::Unreadable { .. }) => Ok(true),
        Err(error) => Err(error),
    }
}

/// The convoy a stall record is about, where it is about one or one of its seats; `None` for any
/// other record, and one no longer held.
pub fn stalled_convoy(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<String>, ReadError> {
    let Some(stall) = read.get::<AwaitingReplySpec>(name, home)? else { return Ok(None) };
    if stall.get(AwaitingReplySpec::KIND_)? != STALL {
        return Ok(None);
    }
    let subject = stall.get(AwaitingReplySpec::SUBJECT)?.map(|subject| address_in(subject.as_str(), &stall, "subject")).transpose()?;
    Ok(subject.and_then(|subject| subject.get(AddressKind::Convoy).map(str::to_owned)))
}

/// Every convoy not yet retired, at every home, by home then name.
pub fn unretired(read: &impl EngineRead) -> Result<Vec<ListedConvoy>, ReadError> {
    let mut listed = Vec::new();
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        listed.push(ListedConvoy { name: convoy.name().to_owned(), home: convoy.home().to_owned(), read: listed_record(&convoy)? });
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        let convoy = convoy?;
        listed.push(ListedConvoy { name: convoy.name().to_owned(), home: convoy.home().to_owned(), read: None });
    }
    listed.sort_unstable_by(|a, b| (&a.home, &a.name).cmp(&(&b.home, &b.name)));
    Ok(listed)
}

/// Every home's convoy `name`, retired or not.
pub fn copies(read: &impl EngineRead, name: &str) -> Result<Vec<ListedConvoy>, ReadError> {
    let mut copies = Vec::new();
    for convoy in read.named::<ConvoySpec>(name)? {
        let convoy = convoy?;
        copies.push(ListedConvoy { name: name.to_owned(), home: convoy.home().to_owned(), read: listed_record(&convoy)? });
    }
    Ok(copies)
}

/// What a listing tells of `convoy`; `None` when some of it does not read.
fn listed_record(convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<Option<ListedRecord>, ReadError> {
    let read = || {
        let project: Option<Address> = convoy.get(ConvoySpec::PROJECT)?.as_str().parse().ok();
        Ok(ListedRecord {
            open: convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open,
            project: project.as_ref().and_then(|project| project.get(AddressKind::Project)).unwrap_or_default().to_owned(),
            title: convoy.get(ConvoySpec::TITLE)?.map(str::to_owned),
            started_by: convoy.get(ConvoySpec::STARTED_BY.then_some(StartedBy::SESSION))?.map(|session| session.as_str().to_owned()),
        })
    };
    match read() {
        Ok(record) => Ok(Some(record)),
        Err(ReadError::Unreadable { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// A convoy's placement, or the home and name of one some of which does not read.
pub type PlacementRead = Result<ConvoyPlacement<Over>, (String, String)>;

/// Where the works are placed of every convoy that has not ended, at every home, or of each named
/// `name`, ended or not.
pub fn placements(read: &impl EngineRead, name: Option<&str>) -> Result<Vec<PlacementRead>, ReadError> {
    let mut placed = Vec::new();
    let mut take = |convoy: &Record<ConvoySpec, _>| {
        let identity = || (convoy.home().to_owned(), convoy.name().to_owned());
        match placement(read, convoy) {
            Ok(Some(ConvoyPlacement { over: Over::Ended, .. })) if name.is_none() => {}
            Ok(read) => placed.push(read.ok_or_else(identity)),
            Err(ReadError::Unreadable { .. }) => placed.push(Err(identity())),
            Err(error) => return Err(error),
        }
        Ok(())
    };
    if let Some(name) = name {
        for convoy in read.named::<ConvoySpec>(name)? {
            take(&convoy?)?;
        }
        return Ok(placed);
    }
    for convoy in read.walk(ConvoySpec::unretired())? {
        take(&convoy?)?;
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        let convoy = convoy?;
        placed.push(Err((convoy.home().to_owned(), convoy.name().to_owned())));
    }
    Ok(placed)
}

/// `None` when its admission does not decode. One that has ended is told so, its works too.
fn placement(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<Option<ConvoyPlacement<Over>>, ReadError> {
    let over = over_of(read, convoy)?;
    let works = match convoy.get(ConvoySpec::ADMISSION)? {
        None => Some(Vec::new()),
        Some(admission) => read
            .document(admission)?
            .and_then(|document| thaw::<AdmissionBytes>(&document).ok().and_then(|document| admitted_works(document.bytes()))),
    };
    Ok(works.map(|works| ConvoyPlacement { name: convoy.name().to_owned(), home: convoy.home().to_owned(), over, works }))
}

/// Whether the convoy `name` at `home` is over; `None` when it is not held.
pub fn over(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<Over>, ReadError> {
    let Some(convoy) = read.get::<ConvoySpec>(name, home)? else { return Ok(None) };
    over_of(read, &convoy).map(Some)
}

fn over_of(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<Over, ReadError> {
    if convoy.get(ConvoySpec::STATE)? != ConvoyLabel::Open {
        return Ok(Over::Ended);
    }
    for seat in convoy.rows(ConvoySpec::SEATS)? {
        if seat.get(Seat::FAILED)?.is_some() {
            return Ok(Over::AsItsWorksRead);
        }
    }
    for vessel in read.walk(VesselSpec::of_convoy(RefIn::new(convoy.name(), convoy.home())))? {
        let vessel = vessel?;
        if may_have_failed(&vessel)? && newest_there(read, &vessel)? {
            return Ok(Over::AsItsWorksRead);
        }
    }
    Ok(Over::Open)
}

/// Whether a vessel reads as failed, or would once its retry policy is asked: a try of it failed.
fn may_have_failed(vessel: &Record<VesselSpec, impl HeldRecord>) -> Result<bool, ReadError> {
    Ok(match vessel.get(VesselSpec::STATE)? {
        LifecycleLabel::Requested => vessel.datum(VesselSpec::STATE, LifecycleState::FAILURES)?.is_none_or(|failures| failures > 0),
        LifecycleLabel::Gone => vessel.datum(VesselSpec::STATE, LifecycleState::ENDING)? == Some(Ending::FAILED),
        LifecycleLabel::GaveUp => true,
        LifecycleLabel::Realised | LifecycleLabel::Releasing => false,
    })
}

/// Whether `home` holds a vessel: a launch of a work there, its newest, neither released nor, having
/// ended otherwise, of a convoy that is over. One whose state does not read counts: it is there, and
/// its crew may be at work. So does one of a convoy not known to be over. `works_over` says whether
/// the open convoy of that name and home, whose works decide it, is over ([`Over::AsItsWorksRead`]).
pub fn holds_vessel(
    read: &impl EngineRead,
    home: &str,
    works_over: impl Fn(&str, &str) -> Result<bool, ReadError>,
) -> Result<bool, ReadError> {
    if !read.holds_any::<VesselSpec>(home)? {
        return Ok(false);
    }
    for vessel in read.undeclared::<VesselSpec>()? {
        if vessel?.home() == home {
            return Ok(true);
        }
    }
    for vessel in read.walk(VesselSpec::live())? {
        let vessel = vessel?;
        if vessel.home() == home && counted(newest_there(read, &vessel))? {
            return Ok(true);
        }
    }
    // What is left ended, or was replaced: a retired convoy is over, so only the others hold any.
    for convoy in read.walk(ConvoySpec::unretired())? {
        if holds_ended(read, home, &convoy?, &works_over)? {
            return Ok(true);
        }
    }
    for convoy in read.undeclared::<ConvoySpec>()? {
        if holds_ended(read, home, &convoy?, &works_over)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether no later launch of `vessel`'s work is held at its home.
fn newest_there(read: &impl EngineRead, vessel: &Record<VesselSpec, impl HeldRecord>) -> Result<bool, ReadError> {
    let number = LaunchName::number_of(vessel.name());
    for other in read.walk(VesselSpec::by_launch(vessel.get(VesselSpec::CONVOY)?, vessel.get(VesselSpec::LAUNCH_OF)?))? {
        let other = other?;
        if other.home() == vessel.home() && LaunchName::number_of(other.name()) > number {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `home` holds a vessel of `convoy` that ended and was not released, `convoy` not being over.
fn holds_ended(
    read: &impl EngineRead,
    home: &str,
    convoy: &Record<ConvoySpec, impl HeldRecord>,
    works_over: impl Fn(&str, &str) -> Result<bool, ReadError>,
) -> Result<bool, ReadError> {
    let mut ended = false;
    for vessel in read.walk(VesselSpec::of_convoy(RefIn::new(convoy.name(), convoy.home())))? {
        let vessel = vessel?;
        ended = vessel.home() == home && counted(unreleased(&vessel))? && counted(newest_there(read, &vessel))?;
        if ended {
            break;
        }
    }
    if !ended {
        return Ok(false);
    }
    match over_of(read, convoy) {
        Ok(Over::Ended) => Ok(false),
        Ok(Over::Open) => Ok(true),
        Ok(Over::AsItsWorksRead) => Ok(!works_over(convoy.name(), convoy.home())?),
        // One that does not read is not known to be over.
        Err(ReadError::Unreadable { .. }) => Ok(true),
        Err(error) => Err(error),
    }
}

/// Whether a vessel is anything but released.
fn unreleased(vessel: &Record<VesselSpec, impl HeldRecord>) -> Result<bool, ReadError> {
    Ok(vessel.datum(VesselSpec::STATE, LifecycleState::ENDING)? != Some(Ending::RELEASED))
}

/// What is asked of a vessel, which counts when it does not read.
fn counted(asked: Result<bool, ReadError>) -> Result<bool, ReadError> {
    match asked {
        Err(ReadError::Unreadable { .. }) => Ok(true),
        asked => asked,
    }
}
