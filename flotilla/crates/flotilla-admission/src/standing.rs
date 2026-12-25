//! A standing role's restart decision, from its running values (#3108 retirement, #4957).
//!
//! A standing role keeps one convoy and relaunches its crew in place (#4957). The role's admitting
//! home folds each crew launch's end into its running values once ([`fold`]), and the decision is
//! read from those values and the open standing attention ([`derive`]); no launch is walked or
//! kept for it:
//! - **Strikes** count the failed launches in a row under one admitted configuration, by when they
//!   ended. A convoy that ended any other way (delivered, abandoned by an operator) ends the run,
//!   as a person's acknowledgement of the hold does. A failed launch that ran for [`RESET_AFTER`]
//!   or more is the first strike of a new run, and one under another configuration starts one
//!   too. A role that now declares a configuration other than its strikes' has none.
//! - **Backoff** runs from the last strike's end, by [`PROVISIONING_RETRY_BACKOFF`] at the strike
//!   count.
//! - **Hold**: [`STRIKE_LIMIT`] strikes hold the role, its convoy open with no crew running, until
//!   a person rolls the role, acknowledges the hold or reconciles it now. A roll or an
//!   acknowledgement ends the run.
//!
//! Its ends are folded by when they ended, not by launch number: a crew's vessel launches at two
//! homes number apart.

use chrono::{DateTime, Duration, Utc};
use flotilla_resources::{standing_roles::RunningValues, PROVISIONING_RETRY_BACKOFF};

/// A failed launch that ran this long is still a strike, the first of a new run.
pub const RESET_AFTER: Duration = Duration::minutes(10);
/// Consecutive strikes that hold the role for a person.
pub const STRIKE_LIMIT: u32 = 3;

/// How a launch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Its crew's vessel failed, or its convoy did: a strike, unless another rule ends the run.
    Failed,
    /// An operator abandoned its convoy.
    Operator,
    /// Its convoy delivered.
    Delivered,
}

/// One launch's end: a crew launch's failed vessel, or the end of the convoy it ran in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnd {
    /// What ended, named once: a failed vessel launch `<launch>@<home>`, or a convoy's name.
    pub launch: String,
    /// An ended convoy's launch number, which a role folded per convoy before #4957 counted by.
    pub number: Option<u64>,
    /// The configuration it was admitted under.
    pub config: String,
    /// When it was requested.
    pub admitted_at: DateTime<Utc>,
    /// How and when it ended.
    pub ending: Ending,
    pub finished_at: DateTime<Utc>,
    /// Why, when it says.
    pub reason: Option<String>,
}

impl LaunchEnd {
    fn ran_long(&self) -> bool {
        self.finished_at - self.admitted_at >= RESET_AFTER
    }

    /// Whether `values` already count it: it is the last folded, or ended before that one, two that
    /// ended at once in the order of their names. A role folded per convoy before #4957 counted
    /// ends by their convoy's launch number.
    fn counted(&self, values: &RunningValues) -> bool {
        let last = values.counted_launch.as_deref();
        match values.counted_through {
            Some(through) => last.map_or(self.finished_at < through, |last| (self.finished_at, self.launch.as_str()) <= (through, last)),
            None => {
                last == Some(self.launch.as_str()) || self.number.zip(values.counted).is_some_and(|(number, counted)| number <= counted)
            }
        }
    }
}

/// `values` with `end` folded in: a Failed end is a strike, continuing the run under its own
/// configuration unless it ran long; any other end ends the run. An end already counted, or one
/// that ended before the last counted, changes nothing.
pub fn fold(values: &RunningValues, end: &LaunchEnd) -> RunningValues {
    if end.counted(values) {
        return values.clone();
    }
    let mut next = RunningValues {
        counted_launch: Some(end.launch.clone()),
        counted_through: Some(end.finished_at),
        counted: end.number.or(values.counted),
        ..values.clone()
    };
    if end.ending == Ending::Failed {
        let continues = values.strike_config.as_deref() == Some(end.config.as_str()) && !end.ran_long();
        next.strikes = if continues { values.strikes + 1 } else { 1 };
        next.strike_config = Some(end.config.clone());
        next.backoff_from = Some(end.finished_at);
        next.last_failure = end.reason.clone();
    } else {
        next.strikes = 0;
    }
    next
}

/// The open standing attention about the role's hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HoldAttention {
    /// Whether one is raised and unsettled.
    pub open: bool,
    /// Whether a person acknowledged the hold on the role's last strike: the run ends, by
    /// [`acknowledge`].
    pub acknowledged: bool,
}

/// `values` once a person acknowledged the role's hold or rolled its failed crew: the run ends, so
/// the next launch starts from no strikes.
pub fn acknowledge(values: &RunningValues) -> RunningValues {
    RunningValues { strikes: 0, ..values.clone() }
}

/// What the role does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Its crew is running.
    Running,
    /// Launch its crew now: relaunch it in its convoy, or admit a convoy where it has none.
    Admit,
    /// Launch it at this time.
    BackOff { until: DateTime<Utc> },
    /// Held for a person; `raise` when no attention is open yet.
    Held { raise: bool },
}

/// The role's strike run and its decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandingReading {
    pub strikes: u32,
    pub decision: Decision,
}

/// A standing role as every host reads it: derived from its running values, its convoy, its hold
/// attention and its project's declaration, with the refusal note of the host that admits it when
/// that is the reading host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandingRole {
    /// Its convoy: the open one, or the ended one it is held on.
    pub convoy: Option<String>,
    pub hold: Option<StandingHold>,
    /// Consecutive failed launches in its current strike run.
    pub strikes: u32,
    /// When it will next try to admit: its backoff, or the reading host's refusal note.
    pub next_attempt: Option<DateTime<Utc>>,
    /// Why it is not running as declared, the most pressing first.
    pub last_failure: Option<String>,
}

/// Why a standing role is held for a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandingHold {
    /// Its ended convoy's backing could not be verified dead.
    BackingUnverified,
    /// Its strike run reached the limit.
    RestartLimit,
}

/// Reads a standing role from its running values, whether its crew is `live` (running), the
/// configuration it declares now, its hold attention, and `now`. `forced` is an operator's
/// reconcile-now: it admits whatever the strikes say.
pub fn derive(
    values: &RunningValues,
    live: bool,
    declared_config: &str,
    attention: HoldAttention,
    now: DateTime<Utc>,
    forced: bool,
) -> StandingReading {
    if live {
        return StandingReading { strikes: 0, decision: Decision::Running };
    }
    let strikes = if values.strike_config.as_deref() == Some(declared_config) { values.strikes } else { 0 };
    let decision = if forced || strikes == 0 {
        Decision::Admit
    } else if strikes >= STRIKE_LIMIT {
        Decision::Held { raise: !attention.open }
    } else {
        let finished_at = values.backoff_from.expect("a strike has ended");
        let until = finished_at + Duration::from_std(PROVISIONING_RETRY_BACKOFF.delay(strikes)).expect("the backoff fits chrono");
        if until > now {
            Decision::BackOff { until }
        } else {
            Decision::Admit
        }
    };
    StandingReading { strikes, decision }
}

#[cfg(test)]
mod tests;
