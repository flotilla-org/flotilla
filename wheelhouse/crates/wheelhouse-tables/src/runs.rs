//! The verbs a [`crate::Provider`] was asked to run on its subjects: each is
//! sent on the verb route a described table's row menu uses, in a slot of
//! its own, and ends as one [`Answer`].

use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::Duration;

use binnacle_described::{CommandRequest, HostRequest, VerbRequest};
use binnacle_described_http::Event;
use rigging_verbs::wire::{new_invocation_id, Accepted, Invoked, Status};

use crate::subjects::{Subject, Subjects};
use crate::watcher::{refusal, Came, Watcher};

/// The first slot a run is served in, past any table's.
const FIRST: u64 = 1 << 32;

/// How long a subject may take to change once the fleet says a verb is
/// done, as another home's rows come through this one's. After that, the
/// verb is taken to have changed nothing.
const SETTLE: Duration = Duration::from_secs(5);

/// Who asked for a run, for the host to find them by: a window and its
/// core's request there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub window: u64,
    pub request: u64,
}

/// What came of a run: the fleet did it and its subject changed, or why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub ticket: Ticket,
    pub outcome: Result<(), String>,
}

struct Run {
    slot: u64,
    ticket: Ticket,
    invocation: String,
    subject: Subject,
    /// The subject's state when the verb was sent.
    before: Option<String>,
    stage: Stage,
}

enum Stage {
    Asked,
    /// The fleet carries it on as this command.
    Following(String),
    /// The fleet says it is done; the subject is yet to change.
    Done,
    /// It is done, and the subject had [`SETTLE`] to change.
    Waited,
}

/// What an answer from the verb route says of a run.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    Done,
    Follow(String),
    Not(String),
}

#[derive(Default)]
pub(crate) struct Runs {
    running: Vec<Run>,
    ended: Vec<Answer>,
    started: u64,
}

impl Runs {
    /// Whether `slot` is one of a run's.
    pub(crate) fn holds(slot: u64) -> bool {
        slot >= FIRST
    }

    pub(crate) fn start(&mut self, ticket: Ticket, verb: &str, subject: Subject, reason: &str, subjects: &Subjects, watcher: &Watcher) {
        let slot = FIRST + self.started;
        self.started += 1;
        let invocation = new_invocation_id(random());
        let request = VerbRequest {
            name: verb.to_owned(),
            invocation: invocation.clone(),
            subjects: vec![subject.address.clone()],
            params: [("reason".to_owned(), reason.into())].into_iter().collect(),
        };
        watcher.invoke(slot, HostRequest::InvokeVerb(request));
        let before = subjects.state(&subject).map(str::to_owned);
        self.running.push(Run { slot, ticket, invocation, subject, before, stage: Stage::Asked });
    }

    pub(crate) fn refuse(&mut self, ticket: Ticket, why: String) {
        self.ended.push(Answer { ticket, outcome: Err(why) });
    }

    /// Takes what came for the run in `slot`.
    pub(crate) fn came(&mut self, slot: u64, came: Came, watcher: &Watcher) {
        let Some(at) = self.running.iter().position(|run| run.slot == slot) else { return };
        let run = &mut self.running[at];
        let said = match came {
            Came::Waited => {
                run.stage = Stage::Waited;
                return;
            }
            Came::Event(Event::Answered { status, body, .. }) => {
                let command = match &run.stage {
                    Stage::Following(command) => Some(command.as_str()),
                    _ => None,
                };
                said(status, &body, &run.subject.address, command)
            }
            // It may have been done all the same.
            Came::Event(Event::Lost { why, .. }) => Said::Not(format!("no answer came from the fleet ({why})")),
            Came::Event(Event::Unserved(why)) => Said::Not(why.to_string()),
            _ => return,
        };
        match said {
            Said::Done => {
                run.stage = Stage::Done;
                watcher.wait(slot, SETTLE);
            }
            Said::Follow(command) => {
                watcher.invoke(
                    slot,
                    HostRequest::FollowCommand(CommandRequest { invocation: run.invocation.clone(), command: command.clone() }),
                );
                run.stage = Stage::Following(command);
            }
            Said::Not(why) => {
                let ticket = self.running.remove(at).ticket;
                self.refuse(ticket, why);
            }
        }
    }

    /// Ends the runs the fleet did, as their subjects now are.
    pub(crate) fn settle(&mut self, subjects: &Subjects) {
        let ended = &mut self.ended;
        self.running.retain(|run| {
            if !matches!(run.stage, Stage::Done | Stage::Waited) {
                return true;
            }
            let outcome = match (subjects.state(&run.subject), &run.before) {
                (Some(now), Some(before)) if now == before => match run.stage {
                    Stage::Waited => Err(format!("the fleet answered that it was done, but it is still {now}")),
                    _ => return true,
                },
                _ => Ok(()),
            };
            ended.push(Answer { ticket: run.ticket, outcome });
            false
        });
    }

    pub(crate) fn answers(&mut self) -> Vec<Answer> {
        std::mem::take(&mut self.ended)
    }

    pub(crate) fn end(&mut self) {
        for run in std::mem::take(&mut self.running) {
            self.refuse(run.ticket, "its subscription closed before the fleet answered".into());
        }
    }
}

/// What HTTP `status` and `body` say of the run on `address`, which the
/// fleet carries on as `command` if it has said so.
fn said(status: u16, body: &[u8], address: &str, command: Option<&str>) -> Said {
    let unread = || Said::Not(format!("the fleet's answer couldn't be read (HTTP {status})"));
    match status {
        202 => serde_json::from_slice::<Accepted>(body).map_or_else(|_| unread(), |accepted| Said::Follow(accepted.command)),
        200 => {
            let Ok(invoked) = serde_json::from_slice::<Invoked>(body) else { return unread() };
            let Some(outcome) = invoked.outcomes.into_iter().find(|outcome| outcome.subject == address) else {
                return command
                    .map_or_else(|| Said::Not("the fleet's answer says nothing of it".into()), |command| Said::Follow(command.to_owned()));
            };
            let why = |said: &str, why: Option<String>| Said::Not(why.map_or_else(|| said.to_owned(), |why| format!("{said}: {why}")));
            match outcome.status {
                Status::Done => Said::Done,
                Status::NotApplicable => why("it doesn't apply", outcome.condition),
                Status::Refused => why("the fleet refused", outcome.reason),
                Status::Failed => why("the fleet couldn't", outcome.error),
            }
        }
        _ => Said::Not(format!("the fleet refused: {}", refusal(Some(status), body))),
    }
}

/// Random bytes from std's per-process keys.
fn random() -> [u8; 16] {
    let state = RandomState::new();
    let half = |n: u8| {
        let mut hasher = state.build_hasher();
        hasher.write_u8(n);
        hasher.finish()
    };
    ((u128::from(half(0)) << 64) | u128::from(half(1))).to_le_bytes()
}
