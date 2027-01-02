//! Hibernation: a crew whose vessel its home let go on purpose, to be given another when there is
//! something for it to do.

use flotilla_schema::{Described, Stored, Text, Timestamp};
use flotilla_state_machines::machines::convoy::ConvoyId;

use super::SAME_RECORD;

/// That the crew of one vessel launch hibernates: kind code `hb`, a plain record named and homed as
/// that launch (`<convoy>-<work>#<n>` at its host's home), which alone writes it.
///
/// It is written before the vessel is released, so a vessel that ends with one was let go and not
/// lost. While its crew is not woken no further vessel is asked for. It outlives the vessel's and
/// the environment's own records, which archive a week after they end, and while it is there the
/// crew's AgentSessions aboard that vessel are held, so that their conversation still opens and
/// resumes. Its home deletes it once its convoy is over.
///
/// It speaks for its work only while no later vessel launch of that work exists: an earlier build,
/// which does not know it, asks for one.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "Hibernation",
    code = "hb",
    // A convoy's, and of those a work's: what the vessel requester and a crew's listing ask.
    index(name = "by_work", eq(convoy, launch_of))
)]
pub struct Hibernation {
    /// The convoy the crew serves, at its own home.
    pub convoy: ConvoyId,
    /// What the vessel is a launch of, `<convoy>-<work>`, as its Vessel has it.
    #[store(intern = "ln")]
    pub launch_of: Text,
    /// The environment that was let go, whose terminals' recordings its host keeps under this name.
    pub environment: Text,
    /// When its home decided to let the vessel go.
    pub since: Timestamp,
    /// When the crew was woken: from then on its work needs a vessel as any does, and waits for room
    /// as any does. None while it hibernates.
    pub woken: Option<Timestamp>,
}

impl Hibernation {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Hibernated crews",
            holds: "The crews that gave up their vessel while they had nothing to do, and since when. Each gets another when it is woken.",
        },
        Described::Link { table: "vessel", fields: SAME_RECORD },
    ];
}
