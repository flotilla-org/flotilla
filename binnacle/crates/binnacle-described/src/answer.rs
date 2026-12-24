//! What the verb route answers, read in one place for every run of a verb:
//! a Described Table's row menu and a host that runs one on a subject.

use rigging_verbs::wire::{Accepted, Invoked, Outcome, Status};

/// What an answer to an `InvokeVerb` or a `FollowCommand` says.
#[derive(Clone, Debug, PartialEq)]
pub enum VerbAnswer {
    /// The server carries the run on as this command.
    Accepted(String),
    /// The subjects' outcomes so far.
    Outcomes(Vec<Outcome>),
    /// No subject ran, or the answer can't be read, and why.
    Failed(String),
}

impl VerbAnswer {
    /// Reads HTTP `status` and its `body`.
    pub fn read(status: u16, body: &[u8]) -> VerbAnswer {
        let read = match status {
            202 => serde_json::from_slice::<Accepted>(body)
                .ok()
                .map(|accepted| VerbAnswer::Accepted(accepted.command)),
            200 => serde_json::from_slice::<Invoked>(body)
                .ok()
                .map(|invoked| VerbAnswer::Outcomes(invoked.outcomes)),
            _ => None,
        };
        read.unwrap_or_else(|| {
            let error = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
            VerbAnswer::Failed(match error["message"].as_str() {
                Some(message) => format!("the server answered {status}: {message}"),
                None => format!("the server answered {status}"),
            })
        })
    }
}

/// Why `outcome`'s subject wasn't done, or `None` where it was.
pub fn not_done(outcome: &Outcome) -> Option<String> {
    let (why, bare) = match outcome.status {
        Status::Done => return None,
        Status::NotApplicable => (&outcome.condition, "not applicable"),
        Status::Refused => (&outcome.reason, "refused"),
        Status::Failed => (&outcome.error, "failed"),
    };
    Some(why.clone().unwrap_or_else(|| bare.into()))
}

/// Random bytes from std's per-process keys, for an invocation id.
pub fn std_random() -> [u8; 16] {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let state = RandomState::new();
    let mut random = [0; 16];
    for (half, bytes) in random.chunks_mut(8).enumerate() {
        let mut hasher = state.build_hasher();
        hasher.write_usize(half);
        bytes.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    random
}
