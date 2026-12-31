//! Which messages waiting for a person stop telling them anything before they are read: one that
//! only makes sense while its convoy runs, once it ended, and one a later message says again. And
//! whether what one tells of still holds after a person acknowledged it.

use std::collections::BTreeMap;

use flotilla_address::{Address, Kind};
use flotilla_resources::Stalls;
use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::{
        consumer::ConsumerKind,
        message::{Expectation, Message, MessageSpec, MessageState, Relation},
    },
    Resource,
};

use super::{
    attention::convoy_of,
    roles::{FleetRoles, CAPABILITIES, STALL_JUDGE, TURN_RULES},
};

/// What a message to a person tells them, as far as that can end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tells {
    /// The convoy it only makes sense while it runs. A message about what follows a convoy's end
    /// (why it failed, its reclaim), or about a standing role, outlives the convoy and has none.
    pub while_running: Option<Address>,
    /// What it is about, and where or in which convoy: a later message about the same says it
    /// again.
    same: Option<(Address, Address)>,
    /// Whether that later message replaces this one here; an attention's writer replaces its own.
    replaced: bool,
    /// The seat or convoy whose stall it tells of: the one cause that can be read once it is
    /// acknowledged.
    pub stall: Option<Address>,
}

/// The latest message seen that says one thing.
#[derive(Debug)]
struct Said {
    name: String,
    admitted: u64,
    replaced: bool,
}

/// The latest open message seen that says each thing.
#[derive(Debug, Default)]
pub struct Told {
    said: BTreeMap<(Address, Address), Said>,
    /// What each of those messages says.
    says: BTreeMap<String, (Address, Address)>,
}

impl Tells {
    /// What message `name` of `spec`, in a person's inbox, tells; none when it cannot end.
    pub fn of(roles: &FleetRoles, name: &str, spec: &MessageSpec) -> Option<Self> {
        let role = roles.role_of(&spec.sender);
        let subject = spec.subject().map(|reference| &reference.address);
        if let Some(receiver) = flotilla_inbox::undelivered_to(name, spec) {
            let while_running = convoy_of(&receiver);
            return Some(Self { while_running, same: Some((receiver, spec.inbox.clone())), replaced: true, stall: None });
        }
        let convoy = subject.and_then(convoy_of).or_else(|| spec.references.iter().find_map(|reference| convoy_of(&reference.address)));
        // Shim `stall-escalation-message`: a stall an earlier build sent a person as its seat's own
        // message, one per stop. Its last says what the seat waits on until the seat stops again.
        if spec.relation == Relation::Supervisor && spec.expectation == Expectation::Nothing {
            let from = role.is_none() && spec.sender.get(Kind::Convoy).is_some();
            let about = if from { spec.sender.clone() } else { convoy.clone()? };
            return (from || role == Some(STALL_JUDGE.name)).then(|| Self {
                while_running: convoy.clone(),
                stall: Some(about.clone()),
                same: convoy.map(|convoy| (about, convoy)),
                replaced: true,
            });
        }
        // A stall is about a seat or its convoy; about a vessel, the stall judge says why the convoy failed.
        if role == Some(STALL_JUDGE.name) && subject.is_some_and(|subject| subject.kind() == Kind::Vessel) {
            return None;
        }
        // A message its convoy ended without taking up is told of once that has ended.
        if role == Some(TURN_RULES.name) && subject.is_some_and(|subject| subject.kind() == Kind::Message) {
            return None;
        }
        let runs = [CAPABILITIES, STALL_JUDGE, TURN_RULES].iter().any(|sender| role == Some(sender.name));
        let stall = subject.filter(|_| role == Some(STALL_JUDGE.name)).cloned();
        let same = stall.clone().zip(convoy.clone());
        runs.then_some(Self { while_running: convoy, same, replaced: false, stall })
    }

    /// Whether the stall it tells of, acknowledged at `acknowledged`, still holds among `stalls`,
    /// its running convoy's: a seat that carried on and stopped again is another stall.
    pub fn still_holds(&self, stalls: &Stalls, acknowledged: Timestamp) -> bool {
        self.stall.as_ref().is_some_and(|about| {
            let role = (about.kind() == Kind::Role).then(|| about.name());
            stalls
                .iter()
                .any(|stall| stall.seat().map(|(_, role)| role) == role && acknowledged >= Timestamp::from_datetime(&stall.began_at))
        })
    }
}

/// When a person acknowledged `message`, which settled it: a settled message's time is when it
/// settled.
pub fn acknowledged(message: &Resource<Message>) -> Option<Timestamp> {
    matches!(message.state(), MessageState::Settled { receiver: Some(receiver), .. } if receiver.kind == ConsumerKind::Person)
        .then(|| message.since())
}

impl Told {
    /// Notes message `name`, admitted as `admitted`, which `tells`: the one of two that say the
    /// same which the later replaces, and on whose authority.
    pub fn note(&mut self, tells: &Tells, name: &str, admitted: u64) -> Option<(String, Address)> {
        let same = tells.same.clone()?;
        let mut later = Said { name: name.to_owned(), admitted, replaced: tells.replaced };
        let earlier = self.said.remove(&same).filter(|held| held.name != name).map(|mut held| {
            if held.admitted > later.admitted {
                std::mem::swap(&mut held, &mut later);
            }
            self.says.remove(&held.name);
            held
        });
        let authority = same.0.clone();
        self.says.insert(later.name.clone(), same.clone());
        self.said.insert(same, later);
        earlier.filter(|earlier| earlier.replaced).map(|earlier| (earlier.name, authority))
    }

    /// Message `name` ended: it says nothing now.
    pub fn forget(&mut self, name: &str) {
        if let Some(same) = self.says.remove(name) {
            self.said.remove(&same);
        }
    }
}
