//! A convoy's crew relaunched in place (#4957): which vessel launch of a work serves the convoy's
//! current crew launch.
//!
//! A standing role keeps one convoy. A roll, or a failure once its backoff has passed, relaunches
//! the crew inside it, and so does a resume of any convoy's crew whose vessels were lost up to
//! [`LOST_LAUNCH_LIMIT`]: the convoy's `Relaunch` edge counts each relaunched seat's relaunches, and
//! the work's next vessel launch is requested in place of its current one. The convoy records only
//! that count; which vessel launch serves which crew launch is read from the work's vessel launches
//! at every home, in the order they were requested:
//! - a launch that ended Lost is replaced within the same crew launch (the vessel requester's own
//!   retry, with its backoff), so it moves the count on by nothing;
//! - [`LOST_LAUNCH_LIMIT`] launches lost in a row close a crew launch: no more are requested for it,
//!   and the count starts afresh in the next;
//! - every other launch that ended (failed, gave up, released) closed a crew launch, so the next
//!   vessel launch serves the next crew launch.
//!
//! So a work's newest vessel launch serves crew launch `1 + closed`, where `closed` counts the
//! crew launches closed before it. With `relaunches` counted on the convoy, the
//! current crew launch is `relaunches + 1`: a newest launch serving an earlier one is stale, and is
//! released (when live) and replaced; one serving the current crew launch is kept, or, once it
//! failed, waits for the standing role to relaunch it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use flotilla_protocol::LifecycleReading;

use crate::{
    checkout_path::environment_carries_home,
    checkout_records::{latest_launches, CheckoutHolder, CheckoutRecord},
    convoy_reads::{self, ConvoyRead},
    crew_sessions::launches_in,
    lifecycle_reads::LifecycleReads,
    vessel_records::VesselRecord,
    CheckoutSpec,
};

/// How many launches of a work may be lost in a row before no more are requested: a work whose
/// every launch is lost is not chased for ever.
pub const LOST_LAUNCH_LIMIT: u32 = 5;

/// The name a work's crew launch `number` is told by: `<work>#<number>`.
pub fn launch_name(work: &str, number: u32) -> String {
    format!("{work}#{number}")
}

/// One work's vessel launches as its convoy's crew launches read them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkLaunches {
    /// The relaunches the convoy counted for the work: the most any of its seats counts.
    pub relaunches: u32,
    /// Its newest vessel launch at any home, by request time.
    pub newest: Option<VesselRecord>,
    /// The crew launch the newest serves; 1 when there is none.
    pub serving: u32,
    /// The launches lost in a row up to the newest, all serving its crew launch.
    pub lost: u32,
}

impl WorkLaunches {
    /// The work's launches among `launches` (any home's, any work's), with the convoy's
    /// `relaunches` for it.
    pub fn of(work: &str, launches: &[VesselRecord], relaunches: u32) -> WorkLaunches {
        let mut own: Vec<&VesselRecord> = launches.iter().filter(|launch| launch.work() == work).collect();
        own.sort_by_key(|launch| (launch.requested_at, launch.launch_number(), launch.home.clone()));
        let (mut serving, mut lost, mut closed) = (1u32, 0, false);
        for launch in &own {
            if closed {
                (serving, lost) = (serving.saturating_add(1), 0);
            }
            lost = if matches!(launch.reading, LifecycleReading::Lost { .. }) { lost + 1 } else { 0 };
            closed = closes(launch) || lost == LOST_LAUNCH_LIMIT;
        }
        WorkLaunches { relaunches, newest: own.last().map(|launch| (*launch).clone()), serving, lost }
    }

    /// Work `work` of `convoy`, with its launches among `launches`, which may be any convoy's.
    pub fn of_convoy(convoy: &ConvoyRead, work: &str, launches: &[VesselRecord]) -> WorkLaunches {
        let own = |launch: &&VesselRecord| launch.convoy == convoy.name() && launch.convoy_home == convoy.launch.home;
        let own: Vec<VesselRecord> = launches.iter().filter(own).cloned().collect();
        WorkLaunches::of(work, &own, convoy.launch.relaunches(work))
    }

    /// Whether the current crew launch lost as many vessels in a row as it may: no more are
    /// requested for it until it is relaunched.
    pub fn spent(&self) -> bool {
        self.lost >= LOST_LAUNCH_LIMIT && !self.stale()
    }

    /// The relaunches after which the newest vessel launch serves an earlier crew launch.
    pub fn until_replaced(&self) -> u32 {
        self.serving.saturating_sub(self.relaunches)
    }

    /// The crew launch the convoy wants running: `relaunches + 1`.
    pub fn current(&self) -> u32 {
        self.relaunches.saturating_add(1)
    }

    /// Whether the newest vessel launch serves an earlier crew launch than the current one: a
    /// relaunch was ordered after it was requested, so it is released and replaced.
    pub fn stale(&self) -> bool {
        self.newest.is_some() && self.serving < self.current()
    }

    /// When and why the current crew launch's vessel failed, once it did: the standing role's
    /// strike, which waits for its relaunch.
    pub fn failed(&self) -> Option<(DateTime<Utc>, String)> {
        let newest = self.newest.as_ref().filter(|_| !self.stale())?;
        match &newest.reading {
            LifecycleReading::Failed { reason } | LifecycleReading::GaveUp { cause: reason, .. } => Some((newest.since, reason.clone())),
            _ => None,
        }
    }
}

/// How one work of a standing convoy runs its current crew launch, as its ensure reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewLaunch {
    pub work: String,
    /// The current crew launch's number: `<work>#<number>`.
    pub number: u32,
    pub state: CrewLaunchState,
}

/// Where a work's current crew launch stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrewLaunchState {
    /// Its vessel is requested, provisioning or running, or is being replaced for it.
    Running,
    /// Its vessel failed: a strike, waiting for the standing role to relaunch it.
    Failed {
        /// The vessel launch that failed, `<launch>@<home>`: what the role's fold counts once.
        vessel: String,
        /// When that vessel launch was requested, and when it failed.
        requested_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        reason: String,
    },
}

/// Each work of convoy `convoy` at `home` (`None` for this one) as its current crew launch runs,
/// from its record's relaunches and its works' vessel launches at every home. None when no home
/// holds it.
pub fn crew_launches(reads: &dyn LifecycleReads, convoy: &str, home: Option<&str>) -> Result<Option<Vec<CrewLaunch>>, String> {
    let Some(record) = reads.convoys()?.get(convoy, home)? else { return Ok(None) };
    let launches: Vec<VesselRecord> =
        reads.vessels()?.of_convoy(convoy)?.into_iter().filter(|launch| launch.convoy_home == record.home).collect();
    Ok(Some(
        record
            .seats
            .keys()
            .map(|work| {
                let work_launches = WorkLaunches::of(work, &launches, record.relaunches(work));
                // A failed seat fails the crew launch as its failed vessel does, whatever its vessel
                // reads: the Relaunch edge clears the verdict, so one still held is the current
                // crew launch's, as the convoy's view reads it.
                let newest = work_launches.newest.as_ref().filter(|_| !work_launches.stale());
                // Where the log no longer holds the verdict's time, it came no earlier than the
                // current launch was requested.
                let not_before = newest.map_or(record.admitted_at, |newest| newest.requested_at.max(record.admitted_at));
                let seat_failed = record
                    .seats
                    .get(work)
                    .into_iter()
                    .flat_map(|seats| seats.values())
                    .find_map(|seat| seat.failed.as_ref().map(|reason| (seat.failed_at.unwrap_or(not_before), reason.clone())));
                let state = match (work_launches.failed().or(seat_failed), newest) {
                    (Some((ended_at, reason)), Some(newest)) => CrewLaunchState::Failed {
                        vessel: format!("{}@{}", newest.name, newest.home),
                        requested_at: newest.requested_at,
                        ended_at,
                        reason,
                    },
                    // A seat failed before its work's vessel launch was requested.
                    (Some((ended_at, reason)), None) => CrewLaunchState::Failed {
                        vessel: format!("{}@{}", launch_name(work, work_launches.current()), record.home),
                        requested_at: ended_at,
                        ended_at,
                        reason,
                    },
                    _ => CrewLaunchState::Running,
                };
                CrewLaunch { work: work.clone(), number: work_launches.current(), state }
            })
            .collect(),
    ))
}

/// Why `launch` was lost, as its environment recorded it, or else as its own record says; `None`
/// where it was not lost.
pub fn loss_of(reads: &dyn LifecycleReads, launch: &VesselRecord) -> Result<Option<VesselLoss>, String> {
    let LifecycleReading::Lost { reason } = &launch.reading else { return Ok(None) };
    let recorded = reads.environments()?.held(&launch.name)?.into_iter().find_map(|environment| match environment.reading {
        LifecycleReading::Lost { reason } if environment.home == launch.home => reason,
        _ => None,
    });
    Ok(Some(VesselLoss { at: launch.since, reason: recorded.or_else(|| reason.clone()) }))
}

/// A vessel launch that was lost: when, and why where its home recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VesselLoss {
    pub at: DateTime<Utc>,
    pub reason: Option<String>,
}

/// The losses that led to `launch`: its work's launches just before it, back to the last that ended
/// otherwise, oldest first.
pub fn losses_before(reads: &dyn LifecycleReads, launch: &VesselRecord) -> Result<Vec<VesselLoss>, String> {
    let mut earlier = work_launches(reads, launch)?;
    earlier.retain(|other| requested(other) < requested(launch));
    earlier.sort_by_key(|other| std::cmp::Reverse(requested(other)));
    let mut losses = Vec::new();
    for other in &earlier {
        let Some(loss) = loss_of(reads, other)? else { break };
        losses.push(loss);
    }
    losses.reverse();
    Ok(losses)
}

/// Why each work of `convoy` whose vessel was lost or could not be made is being given another, by
/// work, from the convoy's `launches`: none once its vessel is up, nor once no more are asked for.
pub fn trying_again(
    reads: &dyn LifecycleReads,
    convoy: &ConvoyRead,
    launches: &[VesselRecord],
) -> Result<BTreeMap<String, String>, String> {
    let mut waits = BTreeMap::new();
    for requirement in &convoy.workflow().vessels {
        let work = WorkLaunches::of_convoy(convoy, &requirement.name, launches);
        let Some(newest) = work.newest.as_ref().filter(|newest| !newest.reading.is_ready()) else { continue };
        if work.stale() || work.spent() || convoy.work.get(&requirement.name).is_some_and(|work| work.phase.is_terminal()) {
            continue;
        }
        let why = match &newest.reading {
            LifecycleReading::Lost { .. } => loss_of(reads, newest)?,
            reading if reading.ended() => None,
            _ => {
                let retried = reads.environments()?.held(&newest.name)?.into_iter().find_map(|environment| match environment.reading {
                    LifecycleReading::Retrying { cause, .. } if environment.home == newest.home => Some(cause),
                    _ => None,
                });
                match retried {
                    Some(cause) => Some(VesselLoss { at: newest.since, reason: Some(cause) }),
                    None => losses_before(reads, newest)?.pop(),
                }
            }
        };
        if let Some(loss) = why {
            let reason = loss.reason.unwrap_or_else(|| "its vessel was lost".to_owned());
            waits.insert(requirement.name.clone(), format!("trying again: {reason}"));
        }
    }
    Ok(waits)
}

/// Each work of `convoy` still open that lost as many vessels in a row as it may
/// ([`WorkLaunches::spent`]), from the convoy's `launches`: when the last was lost, and why no more are asked for.
pub fn given_up(
    reads: &dyn LifecycleReads,
    convoy: &ConvoyRead,
    launches: &[VesselRecord],
) -> Result<BTreeMap<String, VesselLoss>, String> {
    let mut spent = BTreeMap::new();
    for requirement in &convoy.workflow().vessels {
        let work = WorkLaunches::of_convoy(convoy, &requirement.name, launches);
        if convoy.work.get(&requirement.name).is_some_and(|work| work.phase.is_terminal()) {
            continue;
        }
        let Some(newest) = work.newest.as_ref().filter(|_| work.spent()) else { continue };
        let Some(loss) = loss_of(reads, newest)? else { continue };
        let why = loss.reason.unwrap_or_else(|| "nothing says why".to_owned());
        let reason = format!("Its last {} vessels were lost or could not be made, and no more are asked for. The last: {why}", work.lost);
        spent.insert(requirement.name.clone(), VesselLoss { at: loss.at, reason: Some(reason) });
    }
    Ok(spent)
}

/// Every launch, at any home, of the work `launch` is of.
fn work_launches(reads: &dyn LifecycleReads, launch: &VesselRecord) -> Result<Vec<VesselRecord>, String> {
    let mut launches = reads.vessels()?.of_convoy(&launch.convoy)?;
    launches.retain(|other| (&other.convoy_home, &other.launch_of) == (&launch.convoy_home, &launch.launch_of));
    Ok(launches)
}

/// What a work's launches are ordered by.
fn requested(launch: &VesselRecord) -> (DateTime<Utc>, u64, String) {
    (launch.requested_at, launch.launch_number(), launch.home.clone())
}

/// Whether this home's environment `environment` ended, a later launch of its work runs in its place,
/// and no checkout was ever made in it. One that held a checkout may hold work no one else does.
pub fn replaced(reads: &dyn LifecycleReads, environment: &str) -> Result<bool, String> {
    let Some(ended) = reads.environments()?.get(environment, None)?.filter(|environment| environment.reading.ended()) else {
        return Ok(false);
    };
    let Some(vessel) = ended.vessel else { return Ok(false) };
    let Some(launch) = reads.vessels()?.get(&vessel, None)? else { return Ok(false) };
    if !succeeded(environment, &launch, &work_launches(reads, &launch)?) {
        return Ok(false);
    }
    let made = reads.checkouts()?.in_environment(environment, None)?;
    Ok(made.found.is_empty() && made.unreadable.is_empty())
}

/// What a crew's vessel held when it was lost under it: work in it may exist nowhere else, and nobody
/// looked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftUnseen {
    /// The latest vessel launch of its work its crew went on in; none where it has gone on in no other.
    pub went_on: Option<VesselRecord>,
    /// Whether a live vessel at another home may be the one meant: neither is touched.
    pub namesake: bool,
    /// The roles of the crew that ran in it.
    pub crew: BTreeSet<String>,
    pub checkouts: Vec<LostCheckout>,
    /// When the vessel was lost, and why where its home recorded it.
    pub loss: VesselLoss,
}

impl LeftUnseen {
    /// Whether every convoy with a checkout in it has ended: no crew is left to hear of it.
    pub fn over(&self) -> bool {
        self.checkouts.iter().all(|checkout| checkout.over)
    }

    /// Whether no crew comes back to it, nor works in its namesake: it went on in another vessel, or its
    /// convoy has ended.
    pub fn abandoned(&self) -> bool {
        !self.namesake && (self.went_on.is_some() || self.over())
    }

    /// The convoy its crew went on in, where a message finds it: one names a convoy by its name alone, which
    /// may find another home's first.
    pub fn told_in(&self, reads: &dyn LifecycleReads) -> Result<Option<ConvoyRead>, String> {
        let Some(vessel) = &self.went_on else { return Ok(None) };
        Ok(convoy_reads::get(reads, &vessel.convoy)?.filter(|convoy| convoy.launch.home == vessel.convoy_home))
    }
}

/// A convoy's checkout that was in a lost vessel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostCheckout {
    pub convoy: String,
    /// Whether its convoy has ended: its crew goes on no more.
    pub over: bool,
    pub record: CheckoutRecord,
}

/// How environment `environment` is said to have ended where it stopped and its provider holds it still,
/// before why it did.
pub fn stopped(environment: &str) -> String {
    format!("environment {environment} stopped")
}

/// What was left unseen in this home's environment `environment`; none where it was not lost, and where no
/// crew worked in a checkout of its own there.
pub fn left_unseen(reads: &dyn LifecycleReads, environment: &str) -> Result<Option<LeftUnseen>, String> {
    let Some(lost) = reads.environments()?.get(environment, None)? else { return Ok(None) };
    let LifecycleReading::Lost { reason } = lost.reading else { return Ok(None) };
    let Some(vessel) = lost.vessel else { return Ok(None) };
    let Some(launch) = reads.vessels()?.get(&vessel, None)? else { return Ok(None) };
    let crew: BTreeSet<_> = launches_in(reads, environment)?.iter().map(|session| session.role().to_owned()).collect();
    if crew.is_empty() {
        return Ok(None);
    }
    // Another home's convoy of the same name numbers its vessels alike too.
    let namesake = namesake(environment, &launch, &reads.vessels()?.of_convoy(&launch.convoy)?);
    let mut later = work_launches(reads, &launch)?;
    later.retain(|other| requested(other) > requested(&launch));
    later.sort_by_key(requested);
    let mut went_on = None;
    for later in later.into_iter().rev() {
        let held = reads.environments()?.held(&later.name)?;
        if later.reading.is_ready() || held.iter().any(|environment| environment.home == later.home && environment.launch.is_some()) {
            went_on = Some(later);
            break;
        }
    }
    let made = reads.checkouts()?.in_environment(environment, None)?;
    if let Some(unread) = made.unreadable.first() {
        return Err(format!("a checkout in it does not read: {unread}"));
    }
    let mut checkouts = Vec::new();
    for record in latest_launches(made.found).into_values() {
        // One adopted where it was found is not the crew's own.
        if matches!(record.spec, CheckoutSpec::Observed(_)) {
            continue;
        }
        let Some(CheckoutHolder::Convoy { name: convoy, home }) = record.holder.clone() else { continue };
        // Its vessel's convoy is its own: one an earlier build stored does not say at which home.
        let home = home.as_deref().unwrap_or(&launch.convoy_home);
        let over = convoy_reads::held_at(reads, &convoy, Some(home))?.is_none_or(|convoy| convoy.is_over());
        checkouts.push(LostCheckout { convoy, over, record });
    }
    let loss = VesselLoss { at: launch.since, reason };
    Ok((!checkouts.is_empty()).then_some(LeftUnseen { went_on, namesake, crew, checkouts, loss }))
}

/// Whether a live one of `launches` at another home has `launch`'s name, as each home numbers its own, and
/// `launch`'s environment `environment`, as an earlier build named it, the same label at a provider both
/// homes use: which of the two a backing is cannot be told.
fn namesake(environment: &str, launch: &VesselRecord, launches: &[VesselRecord]) -> bool {
    !environment_carries_home(environment, &launch.home)
        && launches.iter().any(|other| other.home != launch.home && other.name == launch.name && !other.reading.ended())
}

/// Whether a later one of its work's `launches` runs in the place of `launch`, whose environment is
/// `environment`, and it has no live namesake.
fn succeeded(environment: &str, launch: &VesselRecord, launches: &[VesselRecord]) -> bool {
    !namesake(environment, launch, launches)
        && launches.iter().any(|other| requested(other) > requested(launch) && other.reading.is_ready())
}

/// Whether a vessel launch that reads `reading` ended and closed its crew launch: any end but Lost,
/// whose crew works on in its next vessel.
pub fn closed(reading: &LifecycleReading) -> bool {
    reading.ended() && !matches!(reading, LifecycleReading::Lost { .. })
}

fn closes(launch: &VesselRecord) -> bool {
    closed(&launch.reading)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::checkout_path::environment_name;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().expect("time")
    }

    fn launch(home: &str, n: u64, requested: i64, reading: LifecycleReading) -> VesselRecord {
        VesselRecord {
            name: format!("c-w#{n}"),
            home: home.into(),
            convoy: "c".into(),
            convoy_home: "kiwi".into(),
            launch_of: "c-w".into(),
            host: "h".into(),
            requested_at: at(requested),
            since: at(requested + 1),
            reading,
            realisation: None,
            units: Default::default(),
        }
    }

    fn failed() -> LifecycleReading {
        LifecycleReading::Failed { reason: "boom".into() }
    }

    fn lost() -> LifecycleReading {
        LifecycleReading::Lost { reason: None }
    }

    // #6197: as many lost in a row as may be close their crew launch: nothing more is due until a
    // relaunch, and then the count starts afresh.
    #[test]
    fn launches_lost_up_to_the_limit_close_their_crew_launch() {
        let lost = |n: u32| (1..=n).map(|n| launch("kiwi", n.into(), n.into(), lost())).collect::<Vec<_>>();
        let limit = LOST_LAUNCH_LIMIT;
        assert!(!WorkLaunches::of("w", &lost(limit - 1), 0).spent());
        let spent = WorkLaunches::of("w", &lost(limit), 0);
        assert!(spent.spent() && !spent.stale());
        assert_eq!(spent.until_replaced(), 1);
        let again = WorkLaunches::of("w", &lost(limit), 1);
        assert!(again.stale() && !again.spent(), "relaunched: the next launch is due");
        let after = WorkLaunches::of("w", &lost(limit + 1), 1);
        assert_eq!((after.serving, after.lost, after.stale(), after.spent()), (2, 1, false, false));
        assert!(WorkLaunches::of("w", &lost(2 * limit), 1).spent(), "and spent again");

        // A launch released under it closed a crew launch no relaunch was counted for.
        let mut released = vec![launch("kiwi", 1, 0, LifecycleReading::Released)];
        released.extend((2..=limit + 1).map(|n| launch("kiwi", n.into(), n.into(), LifecycleReading::Lost { reason: None })));
        let spent = WorkLaunches::of("w", &released, 0);
        assert!(spent.spent());
        assert!(WorkLaunches::of("w", &released, spent.until_replaced()).stale());
    }

    // Behaviour: a work's newest vessel launch serves the crew launch after those its earlier
    // launches closed; a lost launch closes none, since its replacement serves the same crew
    // launch. Its order is by request time, whichever home holds it.
    #[test]
    fn lost_launches_serve_the_same_crew_launch_and_other_ends_close_it() {
        let held = vec![
            launch("kiwi", 1, 0, LifecycleReading::Released),
            launch("feta", 7, 10, lost()),
            launch("kiwi", 3, 20, failed()),
            launch("kiwi", 4, 30, LifecycleReading::InProgress),
        ];
        let work = WorkLaunches::of("w", &held, 2);
        assert_eq!((work.serving, work.current()), (3, 3));
        assert_eq!(work.newest.as_ref().map(|newest| newest.name.as_str()), Some("c-w#4"));
        assert!(!work.stale());
        assert_eq!(WorkLaunches::of("other", &held, 0).newest, None, "another work's launches are not its own");
    }

    // Behaviour: a launch is succeeded once a later one of its work runs, at any home, unless a live
    // launch at another home has its name.
    #[test]
    fn a_launch_is_succeeded_once_a_later_one_not_of_its_name_runs() {
        let ready = || LifecycleReading::Ready { identity: "env".into() };
        let gone = launch("kiwi", 2, 10, lost());
        let succeeded_by = |other: VesselRecord| succeeded("env-work-1", &gone, &[gone.clone(), other]);
        assert!(succeeded_by(launch("kiwi", 3, 20, ready())));
        assert!(succeeded_by(launch("feta", 1, 20, ready())), "at another home");
        assert!(!succeeded_by(launch("kiwi", 3, 20, LifecycleReading::InProgress)), "it does not run yet");
        assert!(!succeeded_by(launch("kiwi", 1, 0, ready())), "an earlier one");
        assert!(!succeeded_by(launch("feta", 2, 20, ready())), "another home's of its name");
        let own = environment_name(&gone.name, &gone.home);
        let namesake = launch("feta", 2, 20, ready());
        assert!(succeeded(&own, &gone, &[gone.clone(), namesake]), "its environment's name says it is this home's");
    }

    // Behaviour: a relaunch ordered after the newest launch was requested makes it stale; once
    // replaced, the next launch serves the current crew launch.
    #[test]
    fn a_relaunch_makes_the_newest_launch_stale_until_it_is_replaced() {
        let live = vec![launch("kiwi", 1, 0, LifecycleReading::InProgress)];
        assert!(!WorkLaunches::of("w", &live, 0).stale());
        assert!(WorkLaunches::of("w", &live, 1).stale(), "rolled: the live launch serves the earlier crew launch");
        let replaced = vec![launch("kiwi", 1, 0, LifecycleReading::Released), launch("kiwi", 2, 5, LifecycleReading::InProgress)];
        assert!(!WorkLaunches::of("w", &replaced, 1).stale());
        assert!(!WorkLaunches::of("w", &[], 4).stale(), "a work with no launch has nothing to replace");
    }

    // Behaviour: the current crew launch's failed vessel is its failure, with when and why, until
    // the standing role relaunches it; a stale failed launch is no current failure.
    #[test]
    fn the_current_launchs_failure_waits_for_its_relaunch() {
        let held = vec![launch("kiwi", 1, 0, failed())];
        assert_eq!(WorkLaunches::of("w", &held, 0).failed(), Some((at(1), "boom".into())));
        assert_eq!(WorkLaunches::of("w", &held, 1).failed(), None, "relaunched: the next launch is due");
        let gave_up = vec![launch("kiwi", 1, 0, LifecycleReading::GaveUp { cause: "no room".into(), may_pass: false })];
        assert_eq!(WorkLaunches::of("w", &gave_up, 0).failed(), Some((at(1), "no room".into())));
        assert_eq!(WorkLaunches::of("w", &[launch("kiwi", 1, 0, lost())], 0).failed(), None);
    }
}
