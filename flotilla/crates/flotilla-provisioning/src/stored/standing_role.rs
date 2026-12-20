//! A standing role's running values on the engine: a plain record (a spec and no machine) named by
//! its ConvoyEnsure, homed where the ensure is admitted and written only by that home's ensure
//! pass, under the ensure's reconciliation lock. The pass folds each generation's end into it once,
//! so nothing walks or holds old generations to count strikes or time a backoff.

use flotilla_schema::{KindRegistry, RegistryError, Stored, Text, Timestamp};

/// One standing role's strike count and backoff: kind code `sr`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Stored)]
#[store(kind = "StandingRole", code = "sr")]
pub struct StandingRoleRecord {
    /// Generations in a row that ended Failed under `strike_config`; one that ran past the reset
    /// window is the first of a new run. At the limit the role is held.
    pub strikes: u32,
    /// The configuration the strikes were counted under; a launch under another resets them.
    pub strike_config: Option<Text>,
    /// When the last strike ended: the backoff runs from here.
    pub backoff_from: Option<Timestamp>,
    /// The last strike's reason.
    pub last_failure: Option<Text>,
    /// The launch number of the last generation whose end is folded in. Read only for a role
    /// whose ends were folded per generation, before #4957; `counted_launch` replaces it.
    pub counted: Option<u64>,
    /// The crew launch whose end was folded in last (#4957): a standing role keeps one convoy and
    /// counts each launch of its crew in it, named `<vessel launch>@<its home>`. Additive: absent
    /// on a role whose ends were folded per generation.
    pub counted_launch: Option<Text>,
    /// When that launch ended: an end at or before it is already folded in (#4957). Launches
    /// at two vessel homes number apart, so the fold orders them by when they ended.
    pub counted_through: Option<Timestamp>,
}

/// Registers StandingRole into `registry` under its code, `sr`: a plain kind.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<StandingRoleRecord>()
}

/// StandingRole alone, for its DDL snapshot.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}
