//! What a build does with one input: the text and CBOR it writes back, and which damaged copies of
//! the input it refuses. This file names no description, so the build that recorded the fixture
//! (serde's derives, at 81b727a583) and the build under test run the same code.

use flotilla_protocol::{Command, CommandValue, StepStatus};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recorded {
    pub root: String,
    /// The value read.
    pub input: Value,
    /// The JSON text written back.
    pub json: String,
    /// SHA-256 of the CBOR written back.
    pub cbor: String,
    /// SHA-256 over [`damage`]'s outcomes.
    pub damaged: String,
}

pub fn record(root: &str, input: Value) -> Recorded {
    match root {
        "Command" => record_as::<Command>(root, input),
        "CommandValue" => record_as::<CommandValue>(root, input),
        "StepStatus" => record_as::<StepStatus>(root, input),
        other => panic!("no root {other}"),
    }
}

fn record_as<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(root: &str, input: Value) -> Recorded {
    let value: T = serde_json::from_value(input.clone()).unwrap_or_else(|error| panic!("{root} {input}: {error}"));
    let json = serde_json::to_string(&value).expect("write JSON");
    let limits = flotilla_cbor::Limits::default();
    let cbor = flotilla_cbor::to_vec(&value, &limits).expect("write CBOR");
    // The input has its keys in alphabetical order and the text in the type's own, CBOR shortest first.
    assert_eq!(serde_json::from_str::<T>(&input.to_string()).expect("read the input's text"), value);
    assert_eq!(serde_json::from_str::<T>(&json).expect("read JSON"), value);
    assert_eq!(flotilla_cbor::from_slice::<T>(&cbor, &limits).expect("read CBOR"), value);
    assert_eq!(serde_json::to_value(&value).expect("write a value"), serde_json::from_str::<Value>(&json).expect("read a value"));
    let damaged = damage::<T>(&input).join("\n");
    Recorded { root: root.into(), input, json, cbor: hex::encode(Sha256::digest(cbor)), damaged: hex::encode(Sha256::digest(damaged)) }
}

type Edit<'a> = &'a dyn Fn(&mut serde_json::Map<String, Value>);

/// Every key of every object in `input`, in turn, left out, null, of another type, and beside a key
/// nothing knows: what is written back of each, or that it is refused.
pub fn damage<T: Serialize + DeserializeOwned>(input: &Value) -> Vec<String> {
    let mut outcomes = Vec::new();
    for path in keys(input, "") {
        let (parent, key) = path.rsplit_once('/').expect("a path has a key");
        let key = key.replace("~1", "/").replace("~0", "~");
        let edits: [(&str, Edit<'_>); 4] = [
            ("without", &|map| drop(map.remove(&key))),
            ("null", &|map| drop(map.insert(key.clone(), Value::Null))),
            ("mistyped", &|map| drop(map.insert(key.clone(), Value::Bool(true)))),
            ("extended", &|map| drop(map.insert("not known".into(), serde_json::json!({"a": [1, "b"]})))),
        ];
        for (name, edit) in edits {
            let mut copy = input.clone();
            edit(copy.pointer_mut(parent).and_then(Value::as_object_mut).expect("the key's object"));
            let outcome = match serde_json::from_value::<T>(copy) {
                Ok(value) => serde_json::to_string(&value).expect("write JSON"),
                Err(_) => "refused".into(),
            };
            outcomes.push(format!("{name} {path}: {outcome}"));
        }
    }
    outcomes
}

fn keys(value: &Value, at: &str) -> Vec<String> {
    match value {
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, value)| {
                let path = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                let below = keys(value, &path);
                std::iter::once(path).chain(below)
            })
            .collect(),
        Value::Array(items) => items.iter().enumerate().flat_map(|(index, item)| keys(item, &format!("{at}/{index}"))).collect(),
        _ => Vec::new(),
    }
}
