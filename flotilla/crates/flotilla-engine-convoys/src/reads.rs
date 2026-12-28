//! What is asked of the engine's records in place ([`EngineRead`]): whether this home holds a
//! vessel, and whether a convoy is over. Each is written once, over any state, and reads the few
//! fields it needs of the records its indexes select.
//!
//! A record's field this build cannot read is never taken for an absent record: it is refused, or
//! counted as the reader says.

use flotilla_resources::launch_name::LaunchName;
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record, RefIn},
    ReadError,
};
use flotilla_state_machines::machines::{
    convoy::{ConvoyLabel, ConvoySpec, Seat},
    lifecycle::{Ending, LifecycleLabel, LifecycleState},
    vessel::VesselSpec,
};

/// Whether a convoy is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// It ended.
    Ended,
    /// It is open, and nothing of it failed.
    Open,
    /// It is open, and a seat or a work's vessel of it failed or may have: it is over as its works'
    /// phases say, which read its crew's sessions too.
    AsItsWorksRead,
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
pub fn holds_vessel<E: From<ReadError>>(
    read: &impl EngineRead,
    home: &str,
    works_over: impl Fn(&str, &str) -> Result<bool, E>,
) -> Result<bool, E> {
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
fn holds_ended<E: From<ReadError>>(
    read: &impl EngineRead,
    home: &str,
    convoy: &Record<ConvoySpec, impl HeldRecord>,
    works_over: impl Fn(&str, &str) -> Result<bool, E>,
) -> Result<bool, E> {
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
        Err(error) => Err(error.into()),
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
