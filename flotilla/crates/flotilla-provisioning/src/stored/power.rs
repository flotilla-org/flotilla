//! EnvironmentPower: whether an Environment launch's backing runs or is suspended, and since when.

use flotilla_engine_store::archive::Companion;
use flotilla_schema::{Stored, Timestamp};

use super::environment::Environment;

/// Whether one launch of an Environment runs or is suspended: kind code `ep`, a plain record named
/// and homed as the launch it describes (`name#n` at the provider's host). The launch's home
/// writes it each time a suspend or resume it asked for settles, so a launch never suspended has
/// none. It archives and expunges with its launch.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "EnvironmentPower", code = "ep")]
pub struct EnvironmentPower {
    pub state: PowerState,
    /// When the provider settled into `state`, as the home observed it.
    pub since: Timestamp,
}

impl Companion for EnvironmentPower {
    type Owner = Environment;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Stored)]
pub enum PowerState {
    #[store(code = "ru")]
    Running,
    /// Suspended at the home's request, memory kept.
    #[store(code = "su")]
    Suspended,
}
