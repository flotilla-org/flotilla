#![allow(dead_code)]

use rigging_verbs::{Catalogue, Fields, Verb};
use serde_json::{Value, json};

pub fn fields(value: Value) -> Fields {
    value.as_object().expect("an object").clone()
}

/// A `verbs` row as flotillad's catalogue writes it.
pub fn verb_row(name: &str, subject: &str, default: bool, when: &[&str]) -> Fields {
    fields(json!({
        "name": name,
        "subject": subject,
        "label": "Abandon",
        "help": "Stop the convoy and tear its vessels down",
        "key": "a",
        "default": default,
        "effect": "destructive",
        "idempotent": true,
        "picks": "each",
        "when": when,
        "confirm": "Abandon {name}?",
        "reads": ["status.phase"],
        "result_subject": null,
        "source": "builtin",
        "broken": null,
    }))
}

pub fn verb(when: &[&str]) -> Verb {
    let mut catalogue = Catalogue::new();
    catalogue.upsert_verb(verb_row("convoy.abandon", "convoy", false, when)).unwrap();
    catalogue.verb("convoy.abandon").unwrap().clone()
}
