//! A Described Table's subject: the address kind of what each row is
//! about (named, or read from each row's address), and the field holding
//! each row's address.

use std::collections::BTreeMap;

use binnacle_described::{
    DescribedSource, HostRequest, Message, Received, Schema, Scope, Wire, address_kind,
};
use hegel::TestCase;
use hegel::generators as gs;
use serde_json::{Value as Json, json};

/// A source told of a table with `id`, `address` and `count` fields, the
/// description's `subject` set to `subject` when it is not null.
fn described(subject: Json) -> DescribedSource {
    let mut source = DescribedSource::new("convoys", Scope::new("flotilla"));
    assert!(matches!(
        source.poll_request(),
        Some(HostRequest::OpenWatch(_))
    ));
    let mut schema = json!({
        "fields": [
            {"name": "id", "type": "integer"},
            {"name": "address", "type": "string"},
            {"name": "count", "type": "integer"},
        ],
        "primaryKey": ["id"],
    });
    if !subject.is_null() {
        schema["subject"] = subject;
    }
    receive(&mut source, json!({"type": "table", "schema": schema}));
    source
}

fn receive(source: &mut DescribedSource, message: Json) {
    let message = Message::from_json(&message).unwrap();
    assert!(matches!(source.receive(message), Received::Applied(_)));
}

fn row_key(source: &DescribedSource, id: i64) -> binnacle_core::Key {
    source.row_key(&[Wire::Int(id.into())]).unwrap()
}

#[test]
fn a_subject_names_the_kind_and_each_rows_address() {
    let mut source = described(json!({"kind": "convoy", "field": "address"}));
    receive(
        &mut source,
        json!({"type": "rows", "rows": [
            {"id": 1, "address": "wheelhouse/c1", "count": 3},
            {"id": 2, "address": "wheelhouse/c2"},
        ]}),
    );
    let address = source.column_key("address").unwrap();
    assert_eq!(source.subject(), Some((Some("convoy"), address)));
    assert_eq!(
        source.row_subject(row_key(&source, 1)),
        Some("wheelhouse/c1")
    );
    assert_eq!(
        source.row_subject(row_key(&source, 2)),
        Some("wheelhouse/c2")
    );
    assert_eq!(source.row_subject(binnacle_core::Key(u64::MAX)), None);
    // The subject column is an ordinary column, shown like the others.
    assert_eq!(source.columns().len(), 3);
    assert_eq!(source.columns()[1].key(), address);
}

#[test]
fn a_subject_naming_no_kind_reads_each_rows_kind_from_its_address() {
    let mut source = described(json!({"field": "address"}));
    receive(
        &mut source,
        json!({"type": "rows", "rows": [
            {"id": 1, "address": "project:p/convoy:c"},
            {"id": 2, "address": "host:h/convoy:c/role:r/session:s"},
            {"id": 3, "address": "project:p/issue:o%2Fr%2F7"},
            {"id": 4, "address": "wheelhouse/c1"},
            {"id": 5, "address": null},
            {"id": 6},
        ]}),
    );
    let address = source.column_key("address").unwrap();
    assert_eq!(source.subject(), Some((None, address)));
    let kinds = (1..=6)
        .map(|id| source.row_subject_kind(row_key(&source, id)))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            Some("convoy"),
            Some("session"),
            Some("issue"),
            None,
            None,
            None
        ]
    );
    assert_eq!(
        source.row_subject(row_key(&source, 2)),
        Some("host:h/convoy:c/role:r/session:s")
    );
    assert_eq!(source.row_subject_kind(binnacle_core::Key(u64::MAX)), None);
}

#[test]
fn a_subject_naming_its_kind_gives_it_for_every_addressed_row() {
    let mut source = described(json!({"kind": "convoy", "field": "address"}));
    receive(
        &mut source,
        json!({"type": "rows", "rows": [
            {"id": 1, "address": "host:h/convoy:c/role:r/session:s"},
            {"id": 2, "address": null},
        ]}),
    );
    assert_eq!(source.row_subject_kind(row_key(&source, 1)), Some("convoy"));
    assert_eq!(source.row_subject_kind(row_key(&source, 2)), None);
}

#[test]
fn a_subject_naming_no_kind_is_written_without_the_key_and_read_back() {
    let fields = json!([{"name": "id", "type": "integer"}, {"name": "subject", "type": "string"}]);
    for subject in [
        json!({"field": "subject"}),
        json!({"kind": "convoy", "field": "subject"}),
    ] {
        let wire = json!({"fields": fields, "primaryKey": ["id"], "subject": subject});
        let schema = Schema::from_json(&wire).unwrap();
        assert_eq!(
            schema.subject.as_ref().unwrap().kind.as_deref(),
            subject.get("kind").and_then(Json::as_str)
        );
        let written = schema.to_json();
        assert_eq!(written["subject"], subject);
        assert_eq!(Schema::from_json(&written).unwrap(), schema);
    }
    // An empty kind is none, so it can't pass for a kind.
    let wire = json!({"fields": fields, "primaryKey": ["id"],
                      "subject": {"kind": "", "field": "subject"}});
    let schema = Schema::from_json(&wire).unwrap();
    assert_eq!(schema.subject.as_ref().unwrap().kind, None);
    assert_eq!(schema.to_json()["subject"], json!({"field": "subject"}));
}

#[test]
fn an_address_kind_is_its_last_segments() {
    for (address, kind) in [
        ("project:p/convoy:c", Some("convoy")),
        ("host:h/convoy:c/role:r/session:s", Some("session")),
        ("convoy:c", Some("convoy")),
        ("repo:org%2Frepo", Some("repo")),
        ("project:p/issue:a:b", Some("issue")),
        // A trailing qualifier, in either spelling, is no kind (rigging#91).
        ("convoy:c/role:r/artifact:k/about:demo", Some("artifact")),
        ("convoy:c/role:r/artifact:k/of:demo", Some("artifact")),
        ("about:demo", None),
        ("wheelhouse/c1", None),
        ("project:p/", None),
        ("project:p/:c", None),
        ("", None),
    ] {
        assert_eq!(address_kind(address), kind, "{address}");
    }
}

// An address of segments `kind:name`, each name free of `/`, is of its last
// segment's kind.
#[hegel::test(test_cases = 200)]
fn an_address_of_segments_is_of_the_last_ones_kind(tc: TestCase) {
    let kind = || gs::text().alphabet("abcdefgh-_").min_size(1).max_size(5);
    let name = || gs::text().exclude_characters("/").max_size(5);
    let segments = tc.draw(
        gs::vecs(gs::tuples!(kind(), name()))
            .min_size(1)
            .max_size(4),
    );
    let address = (segments.iter())
        .map(|(kind, name)| format!("{kind}:{name}"))
        .collect::<Vec<_>>()
        .join("/");
    let last = &segments.last().unwrap().0;
    assert_eq!(address_kind(&address), Some(last.as_str()));
}

#[test]
fn a_table_without_a_subject_or_naming_an_unknown_field_has_none() {
    for subject in [
        Json::Null,
        json!({"kind": "convoy", "field": "nowhere"}),
        json!({"field": "nowhere"}),
        json!({"kind": "convoy"}),
        json!({"kind": 7, "field": "address"}),
        json!("convoy"),
    ] {
        let mut source = described(subject.clone());
        receive(
            &mut source,
            json!({"type": "rows", "rows": [{"id": 1, "address": "wheelhouse/c1"}]}),
        );
        assert_eq!(source.subject(), None, "{subject}");
        assert_eq!(source.schema().unwrap().subject, None, "{subject}");
        assert_eq!(source.row_subject(row_key(&source, 1)), None, "{subject}");
        assert_eq!(source.row_count(), 1, "{subject}: the table still loads");
        assert_eq!(source.columns().len(), 3, "{subject}");
    }
}

/// A subject address as a row may carry it: text, null, another type, or
/// left out (`None`).
#[hegel::composite]
fn address(tc: &TestCase) -> Option<Wire> {
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => None,
        1 => Some(Wire::Null),
        2 => Some(Wire::Int(tc.draw(gs::integers::<i64>()).into())),
        3 => Some(Wire::Bool(tc.draw(gs::booleans()))),
        4 => Some(Wire::Array(vec![Wire::Text("a".into())])),
        _ => Some(Wire::Text(tc.draw(gs::text().max_size(6)))),
    }
}

// Each row's subject is its subject field's value when that is text, and
// none otherwise, and its kind the one named or else its address's, through
// rows, upserts and a later `table` message that changes the subject; a
// subject naming a field the table lacks is none.
#[hegel::test(test_cases = 200)]
fn each_rows_subject_is_its_fields_text(tc: TestCase) {
    let fields = ["address", "count", "nowhere"];
    let subject = |tc: &TestCase| {
        let kinded = tc.draw(gs::booleans());
        tc.draw(gs::optional(gs::sampled_from(fields.to_vec())))
            .map(|field| match kinded {
                true => json!({"kind": "convoy", "field": field}),
                false => json!({"field": field}),
            })
            .unwrap_or(Json::Null)
    };
    let mut source = described(subject(&tc));
    let mut model: BTreeMap<i64, BTreeMap<&str, Wire>> = BTreeMap::new();
    let mut held = |tc: &TestCase, source: &mut DescribedSource, id: i64, upsert: bool| {
        let mut row = serde_json::Map::new();
        row.insert("id".into(), json!(id));
        let mut values = BTreeMap::new();
        for name in ["address", "count"] {
            if let Some(value) = tc.draw(address()) {
                row.insert(name.into(), value.to_json());
                values.insert(name, value);
            }
        }
        model.insert(id, values);
        let message = match upsert {
            true => json!({"type": "upsert", "key": [id], "row": row}),
            false => json!({"type": "rows", "rows": [row]}),
        };
        receive(source, message);
    };
    for id in 0..tc.draw(gs::integers::<i64>().max_value(4).min_value(0)) {
        held(&tc, &mut source, id, false);
    }
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
        let id = tc.draw(gs::integers::<i64>().min_value(0).max_value(5));
        held(&tc, &mut source, id, true);
    }
    let check = |source: &DescribedSource, subject: &Json| {
        let field = (subject.get("field").and_then(Json::as_str)).filter(|f| *f != "nowhere");
        let kind = subject.get("kind").and_then(Json::as_str);
        let want = field.map(|f| (kind, source.column_key(f).unwrap()));
        assert_eq!(source.subject(), want, "{subject}");
        for (id, values) in &model {
            let want = field.and_then(|f| values.get(f)).and_then(Wire::as_str);
            let row = row_key(source, *id);
            assert_eq!(source.row_subject(row), want, "{subject}");
            let want_kind = want.and_then(|address| kind.or(address_kind(address)));
            assert_eq!(source.row_subject_kind(row), want_kind, "{subject}");
        }
    };
    let first = source.schema().unwrap().to_json();
    check(&source, first.get("subject").unwrap_or(&Json::Null));
    let subject = subject(&tc);
    let mut schema = first.clone();
    match subject.is_null() {
        true => schema.as_object_mut().unwrap().remove("subject"),
        false => schema
            .as_object_mut()
            .unwrap()
            .insert("subject".into(), subject.clone()),
    };
    receive(&mut source, json!({"type": "table", "schema": schema}));
    check(&source, &subject);
}
