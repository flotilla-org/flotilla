//! What is asked of the engine's records in place ([`EngineRead`]): whether this home holds a
//! vessel, whether a convoy is over, and which convoys have not retired. Each is written once, over
//! any state, and reads the few fields it needs of the records its indexes select.
//!
//! A record's field this build cannot read is never taken for an absent record: it is refused, or
//! counted as the reader says.

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::{store::MemoryReading, stream::Service};
use flotilla_resources::{
    convoy_records::{ListedConvoy, ListedRecord, Over},
    launch_name::LaunchName,
};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record, RefIn},
    ReadError,
};
use flotilla_state_machines::machines::{
    agent_session::StartedBy,
    convoy::{ConvoyLabel, ConvoySpec, Seat},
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
