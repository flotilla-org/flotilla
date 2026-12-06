//! ProcessLaunchFacts: what one launch of a Process (a feeder) was given, fixed when it was
//! realised.

use flotilla_schema::Stored;

/// The facts fixed for one launch of a Process: kind code `pf`, a plain record named and homed as
/// the launch it describes (`name#n` at its environment's host), as a TerminalSession launch's
/// `tf` is. The Process controller writes it in the transaction of that launch's Realise edge and
/// nothing updates it. It archives and expunges with its launch.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ProcessLaunchFacts", code = "pf")]
pub struct ProcessLaunchFacts {
    /// The harness home the feeder ran its harness with, where the harness keeps its session
    /// logs: what the session-log shipper follows.
    pub harness_home: String,
}
