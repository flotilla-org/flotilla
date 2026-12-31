//! The verbs a [`crate::Provider`] was asked to run on its subjects: each is
//! sent on the verb route a described table's row menu uses, in a slot of
//! its own, and ends as one [`Answer`].

use binnacle_described::{not_done, param_json, CommandRequest, Event, HostRequest, VerbAnswer, VerbRequest};
use rigging_verbs::wire::new_invocation_id;

use crate::port::{Came, Port, Slot};
use crate::row_menu::Asked;
use crate::Random;

/// The first slot a run is served in, past any table's.
const FIRST: Slot = 1 << 32;

/// Who asked for a run, for the host to find them by: a window and its
/// core's request there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub window: u64,
    pub request: u64,
}

/// What came of a run: the fleet says it did it, or why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub ticket: Ticket,
    pub outcome: Result<(), String>,
}

struct Run {
    slot: Slot,
    ticket: Ticket,
    invocation: String,
    address: String,
    /// The command the fleet carries it on as, once it has said so.
    command: Option<String>,
}

pub(crate) struct Runs {
    random: Random,
    running: Vec<Run>,
    ended: Vec<Answer>,
    started: u64,
}

impl Runs {
    pub(crate) fn new(random: Random) -> Runs {
        Runs { random, running: Vec::new(), ended: Vec::new(), started: 0 }
    }

    /// Whether `slot` is one of a run's.
    pub(crate) fn holds(slot: Slot) -> bool {
        slot >= FIRST
    }

    pub(crate) fn start(&mut self, ticket: Ticket, asked: Asked, port: &mut Port) {
        let slot = FIRST + self.started;
        self.started += 1;
        let invocation = new_invocation_id((self.random)());
        let request = VerbRequest {
            name: asked.verb,
            invocation: invocation.clone(),
            subjects: vec![asked.subject.address.clone()],
            params: asked.params.iter().map(|(name, value)| (name.clone(), param_json(value))).collect(),
        };
        port.invoke(slot, HostRequest::InvokeVerb(request));
        self.running.push(Run { slot, ticket, invocation, address: asked.subject.address, command: None });
    }

    pub(crate) fn refuse(&mut self, ticket: Ticket, why: String) {
        self.ended.push(Answer { ticket, outcome: Err(why) });
    }

    /// Takes what came for the run in `slot`.
    pub(crate) fn came(&mut self, slot: Slot, came: Came, port: &mut Port) {
        let Some(at) = self.running.iter().position(|run| run.slot == slot) else { return };
        let run = &mut self.running[at];
        let outcome = match came {
            Came::Event(Event::Answered { status, body, .. }) => match VerbAnswer::read(status, &body) {
                VerbAnswer::Accepted(command) => {
                    run.command = Some(command);
                    None
                }
                VerbAnswer::Outcomes(outcomes) => {
                    outcomes.iter().find(|outcome| outcome.subject == run.address).map(|outcome| not_done(outcome).map_or(Ok(()), Err))
                }
                VerbAnswer::Failed(why) => Some(Err(why)),
            },
            // It may have been done all the same.
            Came::Event(Event::Lost { why, .. }) => Some(Err(format!("no answer came from the fleet ({why})"))),
            Came::Event(Event::Unserved(why)) => Some(Err(why.to_string())),
            _ => return,
        };
        let outcome = match (outcome, &run.command) {
            (Some(outcome), _) => outcome,
            (None, Some(command)) => {
                let request = CommandRequest { invocation: run.invocation.clone(), command: command.clone() };
                port.invoke(slot, HostRequest::FollowCommand(request));
                return;
            }
            (None, None) => Err("no outcome".into()),
        };
        let ticket = self.running.remove(at).ticket;
        self.ended.push(Answer { ticket, outcome });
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
