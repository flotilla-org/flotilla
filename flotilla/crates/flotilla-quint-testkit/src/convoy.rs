//! Decoding `machines/convoy.qnt`'s values into the engine's convoy types, shared by trace replay
//! and graph conformance. Every sum is decoded strictly: a tag the spec does not declare panics,
//! naming it, rather than standing in for a default.
//!
//! Value mapping:
//! - A seat is the [`SeatName`] whose role is the spec's text and whose discriminator is empty.
//! - The project, a promise's target and a supervisor are addresses ([`address`]).
//! - A duty's terms are its note.
//! - A promise's label is `p{id}`: the spec names promises by id, and a label is per-convoy data
//!   it does not model.

use flotilla_schema::{Frozen, Text};
use flotilla_state_machines::machines::convoy::{
    AdmissionBytes, AdmittedPromise, Authority, ConvoyRequest, Duty, DutyId, DutyScope, Priority, PromiseId, PromiseKinds, PromiseSource,
    Seat, SeatName, Terms,
};
use serde_json::{json, Value};

use crate::itf::{address, number, pairs, payload, set, tag, text};

/// A small non-negative model integer: an id, a priority or a count.
pub fn id(v: &Value) -> u32 {
    u32::try_from(number(v)).unwrap_or_else(|_| panic!("small non-negative model integer, found {v}"))
}

pub fn seat(v: &Value) -> SeatName {
    SeatName::new(text(v), "")
}

/// A seat as the spec's text: its role. Model seats have no discriminator.
pub fn seat_text(seat: &SeatName) -> Value {
    assert!(seat.seat.is_empty(), "model seats have no discriminator: {seat:?}");
    json!(seat.role)
}

/// A map keyed by text: TLC prints it as a record (`{"a": ..}`), the simulator as an ITF map
/// (`{"#map": [["a", ..]]}`), and either prints an empty one as an empty sequence.
pub fn text_keyed(v: &Value) -> Vec<(&str, &Value)> {
    match v {
        Value::Object(fields) if !fields.contains_key("#map") => fields.iter().map(|(key, value)| (key.as_str(), value)).collect(),
        _ => pairs(v).iter().map(|p| (text(&p[0]), &p[1])).collect(),
    }
}

pub fn source_of(v: &Value) -> PromiseSource {
    match tag(v) {
        "Template" => PromiseSource::Template,
        "Dispatch" => PromiseSource::Dispatch,
        "Crew" => PromiseSource::Crew,
        other => panic!("promise source {other}"),
    }
}

pub fn authority_of(v: &Value) -> Authority {
    match tag(v) {
        "Operator" => Authority::Operator,
        "ConvoySupervisor" => Authority::ConvoySupervisor,
        "Dispatcher" => Authority::Dispatcher,
        "Owner" => Authority::Owner,
        "OwnerSupervisor" => Authority::OwnerSupervisor,
        other => panic!("authority {other}"),
    }
}

pub fn scope_of(v: &Value) -> DutyScope {
    match tag(v) {
        "Lifetime" => DutyScope::Lifetime,
        "WhileOpen" => DutyScope::WhileOpen { promises: set(payload(v)).iter().map(|p| PromiseId(id(p))).collect() },
        other => panic!("duty scope {other}"),
    }
}

/// A duty, `{owner, scope, terms}`.
pub fn duty_of(v: &Value) -> Duty {
    Duty {
        owner: seat(&v["owner"]),
        scope: scope_of(&v["scope"]),
        terms: Terms { note: Some(text(&v["terms"]).into()), ..Terms::default() },
    }
}

/// The parent of a seat: `Root` is none, `Under(seat)` that seat.
pub fn parent_of(v: &Value) -> Option<SeatName> {
    match tag(v) {
        "Root" => None,
        "Under" => Some(seat(payload(v))),
        other => panic!("seat parent {other}"),
    }
}

/// A seat named `name` as admission takes it: the spec's `{parent, supervisedBy}`, fresh.
pub fn seat_of(name: &str, v: &Value) -> Seat {
    Seat {
        failed: None,
        retired: false,
        replacements: 0,
        role: name.into(),
        seat: Text::default(),
        parent: parent_of(&v["parent"]),
        supervised_by: address(&v["supervisedBy"]),
    }
}

/// A promise as admitted, `{promise: {kind, target}, source, owner}`, under id `id`; a promise
/// record's other fields are not read.
pub fn admitted_promise_of(id: PromiseId, v: &Value) -> AdmittedPromise {
    AdmittedPromise {
        label: format!("p{}", id.0),
        kind: text(&v["promise"]["kind"]).into(),
        target: address(&v["promise"]["target"]),
        source: source_of(&v["source"]),
        owner: seat(&v["owner"]),
    }
}

/// The request that admits `v`'s `{project, priority, promises, duties, seats}` as a launch of
/// `launch_of`: either an admission request or an admitted convoy's parts. Its seats come parents
/// first, as admission takes them; its workflow, admission document and kinds are fixed, and it
/// holds no branches, none of which the spec models.
pub fn request_of(v: &Value, launch_of: &str) -> ConvoyRequest {
    let promises = pairs(&v["promises"])
        .iter()
        .map(|p| {
            let promise = PromiseId(id(&p[0]));
            (promise, admitted_promise_of(promise, &p[1]))
        })
        .collect();
    let duties = pairs(&v["duties"]).iter().map(|p| (DutyId(id(&p[0])), duty_of(&p[1]))).collect();
    let mut seats: Vec<Seat> = text_keyed(&v["seats"]).into_iter().map(|(name, seat)| seat_of(name, seat)).collect();
    seats.sort_by_key(|seat| seat.parent.is_some());
    // The spec's convoy without a seat is one whose crew has not started: it wants a configuration.
    let crewed = !seats.is_empty();
    let document = || Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze");
    ConvoyRequest {
        wanted: (!crewed).then(document),
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: launch_of.into(),
        workflow_ref: crewed.then(|| "w".into()),
        admission: crewed.then(document),
        project: address(&v["project"]),
        promises,
        duties,
        seats,
        priority: Priority(id(&v["priority"])),
        kinds: crewed.then(kinds),
        features: Default::default(),
    }
}

/// The promise kinds every request and configuration carries: the spec models none.
pub fn kinds() -> Frozen<PromiseKinds> {
    Frozen::new(PromiseKinds::default()).expect("freeze")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::itf::{map_of, unit, variant};

    // Behaviour: a text-keyed map reads the same whether TLC printed it as a record, the
    // simulator as an ITF map, or either as the empty sequence.
    #[test]
    fn text_keyed_reads_records_maps_and_empty_sequences() {
        let seat = json!({ "parent": variant("Root", unit()) });
        let record = json!({ "a": seat });
        let map = map_of([(json!("a"), seat.clone())]);
        assert_eq!(text_keyed(&record), vec![("a", &seat)]);
        assert_eq!(text_keyed(&map), vec![("a", &seat)]);
        assert!(text_keyed(&json!([])).is_empty());
    }

    // Behaviour: a tag the spec does not declare panics naming it, rather than decoding as a
    // default variant.
    #[test]
    #[should_panic(expected = "promise source Stray")]
    fn an_unknown_promise_source_panics() {
        source_of(&variant("Stray", unit()));
    }

    #[test]
    #[should_panic(expected = "authority Stray")]
    fn an_unknown_authority_panics() {
        authority_of(&variant("Stray", unit()));
    }

    #[test]
    #[should_panic(expected = "duty scope Stray")]
    fn an_unknown_duty_scope_panics() {
        scope_of(&variant("Stray", unit()));
    }

    #[test]
    #[should_panic(expected = "seat parent Stray")]
    fn an_unknown_seat_parent_panics() {
        parent_of(&variant("Stray", unit()));
    }
}
