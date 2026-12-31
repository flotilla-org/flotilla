//! Round trips against fixtures written by flotilla-protocol's own types at
//! flotilla 2d820d5990f2cc1ba6e1f653dfb1d012390ec729 (`tests/fixtures/README.md`).
use rigging_verbs::wire::{Accepted, Invocation, Invoked, Status, new_invocation_id};
use serde::{Serialize, de::DeserializeOwned};

fn round_trip<T: Serialize + DeserializeOwned>(fixture: &str) -> T {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let value: T = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&value).unwrap(), text.trim_end(), "{fixture}");
    value
}

#[test]
fn invocations_round_trip() {
    let invocation: Invocation = round_trip("invocation.json");
    assert_eq!(invocation.subjects.len(), 2);
    let bare: Invocation = round_trip("invocation-no-params.json");
    assert!(bare.params.is_empty());
}

#[test]
fn an_invocation_without_params_has_none_and_an_unknown_field_is_ignored() {
    let bare: Invocation = serde_json::from_str(r#"{"invocation":"i","subjects":["convoy:c"]}"#).unwrap();
    assert!(bare.params.is_empty());
    let later: Invocation = serde_json::from_str(r#"{"invocation":"i","subjects":["convoy:c"],"verb":"x"}"#).unwrap();
    assert_eq!(later, bare);
}

#[test]
fn every_status_round_trips_with_its_field() {
    let invoked: Invoked = round_trip("invoked.json");
    let statuses: Vec<_> = invoked.outcomes.iter().map(|outcome| outcome.status).collect();
    assert_eq!(statuses, [Status::Done, Status::Done, Status::NotApplicable, Status::Refused, Status::Failed]);
    assert_eq!(invoked.outcomes[2].condition.as_deref(), Some(".status.phase != Landed"));
}

// flotilla#4217's 202 answer is not on flotilla main yet, so it has no captured
// fixture; this is the shape its owner ruling gives.
#[test]
fn an_accepted_answer_round_trips() {
    let text = r#"{"invocation":"0b9c3f4e-7a51-4c2d-9e8f-1a2b3c4d5e6f","command":"3f2a8c1e-0d4b-4e7a-9c5f-6b1d2e3f4a5b"}"#;
    let accepted: Accepted = serde_json::from_str(text).unwrap();
    assert_eq!(serde_json::to_string(&accepted).unwrap(), text);
}

#[test]
fn invocation_ids_are_version_4_uuids_from_the_given_randomness() {
    let id = new_invocation_id([0xff; 16]);
    assert_eq!(id, "ffffffff-ffff-4fff-bfff-ffffffffffff");
    assert_ne!(new_invocation_id([0; 16]), id);
}
