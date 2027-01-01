//! The verb route's wire (#4182 rulings 6 and 7, #4197): `POST /verbs/{name}` takes an
//! [`Invocation`] and answers an [`Invoked`], one [`Outcome`] per subject. The types are
//! `rigging-verbs`', which every service's verbs and their clients share.
use rigging_old_names::Was;
pub use rigging_verbs::wire::{read_outcome, Invocation, Invoked, NotDone, Outcome, Status};

use crate::versions::SETTLE_AND_RESOLVE;

pub mod command;

/// The old names of verbs, and of a parameter, that flotilla's own clients also call: those that call
/// by name, and so must know which name a daemon older than they are has.
pub const SUPERVISE: Was = Was { name: "convoy.supervise", since: SETTLE_AND_RESOLVE };
pub const PROMISE_VERDICT: Was = Was { name: "convoy.promise_verdict", since: SETTLE_AND_RESOLVE };
pub const RULING: Was = Was { name: "ruling", since: SETTLE_AND_RESOLVE };

/// What a caller of `verb` is told whose request was sent and not answered, for reason `why`: the
/// daemon may have done it, and says so by its answer alone.
pub fn unanswered(verb: &str, invocation: &str, why: &str) -> String {
    let done = match verb {
        "message.send" => format!(
            "the message may have been accepted. Sent again, it may arrive twice; repeated as invocation `{invocation}`, it is sent once"
        ),
        _ => "it may have been carried out".to_owned(),
    };
    format!("{verb} got no answer ({why}): {done}")
}
