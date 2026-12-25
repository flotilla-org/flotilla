//! The StandingRole port (#3108 retirement): a standing role's running values, folded from each
//! launch's end by the home that admits the role, so nothing walks or keeps old launches to count
//! strikes or time a backoff.
//!
//! The record is named by its ConvoyEnsure and written only by its admitting home's ensure pass,
//! under the ensure's reconciliation lock. Other homes read its replica.

use chrono::{DateTime, Utc};

/// A standing role's running values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningValues {
    /// Launches in a row that failed under `strike_config`; a failed launch that ran past the
    /// reset window is the first of a new run.
    pub strikes: u32,
    /// The admitted configuration the strikes were counted under: a role that now declares
    /// another has no strikes.
    pub strike_config: Option<String>,
    /// When the last strike ended: the backoff runs from here.
    pub backoff_from: Option<DateTime<Utc>>,
    /// The last strike's reason.
    pub last_failure: Option<String>,
    /// The launch number of the last convoy whose end is folded in: a role folded per convoy
    /// before #4957 counted by it, and it is kept for the ends that role has not folded yet.
    pub counted: Option<u64>,
    /// The launch whose end was folded in last (#4957): a failed vessel launch, `<launch>@<home>`,
    /// or an ended convoy's name.
    pub counted_launch: Option<String>,
    /// When that launch ended: an end before it is already folded in.
    pub counted_through: Option<DateTime<Utc>>,
}

/// The StandingRole port.
#[async_trait::async_trait]
pub trait StandingRoles: Send + Sync {
    /// Role `ensure`'s values, from the home whose copy counted the latest end: a role that moved
    /// home counts on from its earlier home's. `None` before its first fold.
    async fn get(&self, ensure: &str) -> Result<Option<RunningValues>, String>;
    /// Writes role `ensure`'s values at this home: only its admitting home's ensure pass does.
    async fn put(&self, ensure: &str, values: &RunningValues) -> Result<(), String>;
}
