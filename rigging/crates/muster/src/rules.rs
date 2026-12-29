//! Who may make which change to a roster. This one function is where permissions go when they come.

use rigging_address::Kind;

use crate::{PersonId, Refusal, Worker, ids::PERSON, open::RosterOffer};

const PROJECT: Kind = Kind::new("project");

/// Whether `author`, who is in the fleet, may make a change holding `offer`. It is asked of what
/// the author had seen, so every keeper gives one answer. Today anyone in the fleet may do
/// anything, except that only a person adds an agent or service that works for them.
pub(crate) fn may_change(author: &PersonId, offer: Option<&RosterOffer>) -> Result<(), Refusal> {
    match offer {
        Some(RosterOffer::Worker(offer)) => match person_worked_for(&offer.offer)? {
            Some(person) if person != *author => Err(Refusal::OnlyTheyCanAdd(person)),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

/// The person a worker works for, or none if it works for a project.
pub(crate) fn person_worked_for(worker: &Worker) -> Result<Option<PersonId>, Refusal> {
    let bad = || Refusal::BadWorksFor(worker.works_for.clone());
    match worker.works_for.kind() {
        PERSON => PersonId::from_address(&worker.works_for).map(Some).ok_or_else(bad),
        PROJECT if worker.works_for.about().is_none() => Ok(None),
        _ => Err(bad()),
    }
}
