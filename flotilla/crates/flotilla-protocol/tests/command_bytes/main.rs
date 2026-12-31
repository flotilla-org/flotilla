//! The commands' bytes, held to what serde's derives wrote before `Shaped` replaced them (#4539).
//!
//! `recorded.jsonl` holds values and what the build before did with each. They are replayed as they
//! were recorded, so what was written once stays readable and is written back the same. A field that
//! is left out when absent, or a new variant, changes none of them.
//!
//! It fails when a change to a command type changes what an old value gives: a field always written,
//! renamed or removed. If that is meant, record again and review the difference, where nothing but
//! your change should show:
//!
//! ```text
//! buck2 test //flotilla:flotilla-protocol-test-command_bytes -- --env RECORD=$PWD/flotilla/crates/flotilla-protocol/tests/command_bytes/recorded.jsonl
//! ```
//!
//! Recording also takes in the fields and variants added since, which are not held until then.

mod recorded;

use std::collections::BTreeSet;

use flotilla_protocol::{Command, CommandValue, StepStatus};
use flotilla_schema::shape::{Body, Choice, Field, HasShape, Payload, Shape, Tagging};
use recorded::{record, Recorded};
use serde_json::{json, Map, Value};

/// Makes a value of a shape. Every choice in it takes its variant number `round`, and one inside
/// another's variant that divided by the outer's count, so counting `round` up reaches them all.
struct Sample {
    round: usize,
    /// Every field, or only those that must be there.
    full: bool,
    seen: BTreeSet<(&'static str, &'static str)>,
}

impl Sample {
    fn value(&mut self, shape: &Shape) -> Value {
        match shape.body {
            Body::Bool => json!(true),
            Body::Int { signed, bits } => json!(if signed { -5 } else { 1_i64 << (bits.min(42) - 2) }),
            Body::Float => json!(2.5),
            Body::Text => json!(match shape.name {
                "Address" => "host:feta/terminal:t1",
                "EnvironmentId" => ["host:h1", "prov:e1"][self.round % 2],
                "ViewAddress" => "overview",
                _ => "some \"text\"/é",
            }),
            Body::Time => json!("2026-12-27T01:02:03.450Z"),
            Body::Uuid => json!("67e55044-10b1-426f-9247-bb680e5fe0c8"),
            Body::Json | Body::Any => json!({"any": [1, null, -2.5, {"thing": "x"}]}),
            Body::Optional(inner) => self.value(inner),
            Body::List(item) | Body::Set(item) => json!([self.value(item)]),
            Body::Tuple(places) => places.iter().map(|place| self.value(place)).collect(),
            // Every key a command holds is text that takes this.
            Body::Map(_, value) => json!({"a key": self.value(value)}),
            Body::Record(fields) => Value::Object(self.record(fields)),
            Body::Choice(choice) => {
                let (round, count) = (self.round, choice.variants.len());
                self.round = round / count;
                let value = self.choice(shape.name, &choice, round % count);
                self.round = round;
                value
            }
        }
    }

    fn record(&mut self, fields: &[Field]) -> Map<String, Value> {
        let mut map = Map::new();
        for field in fields {
            if field.flatten {
                map.extend(self.value(field.shape).as_object().expect("a flattened map").clone());
            } else if self.full || field.missing == flotilla_schema::shape::Missing::Refused {
                map.insert(field.name.into(), self.value(field.shape));
            }
        }
        map
    }

    fn choice(&mut self, name: &'static str, choice: &Choice, index: usize) -> Value {
        let variant = &choice.variants[index];
        self.seen.insert((name, variant.name));
        let payload = match variant.payload {
            Payload::Nothing => None,
            Payload::One(shape) => Some(self.value(shape)),
            Payload::Record(fields) => Some(Value::Object(self.record(fields))),
        };
        match (choice.tagging, payload) {
            (Tagging::Outside, None) => json!(variant.name),
            (Tagging::Outside, Some(payload)) => json!({variant.name: payload}),
            (Tagging::Apart { tag, content: _ }, None) => json!({tag: variant.name}),
            (Tagging::Apart { tag, content }, Some(payload)) => json!({tag: variant.name, content: payload}),
            (Tagging::Beside { tag }, payload) => {
                let mut map = payload.map_or_else(Map::new, |payload| payload.as_object().expect("a map beside its tag").clone());
                assert!(map.insert(tag.into(), json!(variant.name)).is_none(), "{name}::{} has a field named as its tag", variant.name);
                Value::Object(map)
            }
        }
    }
}

/// The variants of every choice a shape holds.
fn variants(shape: &Shape, into: &mut BTreeSet<(&'static str, &'static str)>) {
    match shape.body {
        Body::Optional(inner) | Body::List(inner) | Body::Set(inner) => variants(inner, into),
        Body::Map(key, value) => {
            variants(key, into);
            variants(value, into);
        }
        Body::Tuple(places) => places.iter().for_each(|place| variants(place, into)),
        Body::Record(record) => record.iter().for_each(|field| variants(field.shape, into)),
        Body::Choice(choice) => {
            for variant in choice.variants {
                into.insert((shape.name, variant.name));
                match variant.payload {
                    Payload::Nothing => {}
                    Payload::One(shape) => variants(shape, into),
                    Payload::Record(record) => record.iter().for_each(|field| variants(field.shape, into)),
                }
            }
        }
        _ => {}
    }
}

fn inputs() -> Vec<(&'static str, Value)> {
    let (mut inputs, mut seen, mut all) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
    let Body::Record(command) = Command::SHAPE.body else { panic!("a command is a record") };
    let action = command.iter().find(|field| field.flatten).expect("a command's action").shape;
    for (root, shape) in [("Command", action), ("CommandValue", CommandValue::SHAPE), ("StepStatus", StepStatus::SHAPE)] {
        variants(shape, &mut all);
        let Body::Choice(choice) = shape.body else { panic!("{root} is a choice") };
        for index in 0..choice.variants.len() {
            for full in [true, false] {
                for round in 0..60 {
                    let mut sample = Sample { round, full, seen: BTreeSet::new() };
                    let mut value = sample.choice(shape.name, &choice, index);
                    if root == "Command" {
                        let beside: Vec<Field> = command.iter().filter(|field| !field.flatten).copied().collect();
                        let beside = sample.record(&beside);
                        value.as_object_mut().expect("an action is a map").extend(beside);
                    }
                    if round == 0 || !sample.seen.is_subset(&seen) {
                        inputs.push((root, value));
                    }
                    seen.append(&mut sample.seen);
                }
            }
        }
    }
    assert_eq!(all.difference(&seen).collect::<Vec<_>>(), Vec::<&(&str, &str)>::new(), "variants no input reaches");
    inputs
}

#[test]
fn commands_keep_their_bytes_and_what_they_refuse() {
    let recorded = include_str!("recorded.jsonl").lines().map(|line| serde_json::from_str::<Recorded>(line).expect("a recording"));
    if std::env::var_os("RECORD").is_none() {
        recorded.for_each(|recorded| assert_eq!(record(&recorded.root, recorded.input.clone()), recorded));
    }
}

// Behaviour: every variant a command holds, those added since the recording too, reads back as it
// was written, in JSON and CBOR.
#[test]
fn every_variant_is_read_back_as_written() {
    let recorded: Vec<Recorded> = inputs().into_iter().map(|(root, input)| record(root, input)).collect();
    if let Some(file) = std::env::var_os("RECORD") {
        let lines: String = recorded.iter().map(|recorded| serde_json::to_string(recorded).expect("a recording") + "\n").collect();
        std::fs::write(file, lines).expect("write the recordings");
    }
}
