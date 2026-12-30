//! ProcessLaunchFacts: what one launch of a Process (a feeder) was given, fixed when it was
//! realised.

use flotilla_engine_store::archive::Companion;
use flotilla_schema::{Described, Stored};

use super::{process::Process, terminal_facts::AgentLaunch, SAME_RECORD};

/// The facts fixed for one launch of a Process: kind code `pf`, a plain record named and homed as
/// the launch it describes (`name#n` at its environment's host), as a TerminalSession launch's
/// `tf` is. The Process controller writes it in the transaction of that launch's Realise edge and
/// nothing updates it. It archives and expunges with its launch.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ProcessLaunchFacts", code = "pf")]
pub struct ProcessLaunchFacts {
    /// The harness the feeder ran, as a terminal launch records its agent's: the session-log
    /// shipper reads the same shape for both launch kinds.
    #[store(flatten)]
    pub agent: AgentLaunch,
}

impl ProcessLaunchFacts {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Process details", holds: "The agent program and version each background process was started with." },
        Described::Link { table: "process", fields: SAME_RECORD },
    ];
}

impl Companion for ProcessLaunchFacts {
    type Owner = Process;
}
