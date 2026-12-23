//! A Described Table as an Item Source: its description carries its
//! foreign keys as Relations (`parent`, `facet-of` and a plain reference
//! column), its rows as a snapshot plus deltas equal a fresh snapshot after
//! any run of stream messages, each row's parent is the held row its key
//! names, and its grouped queries answer as the same engine does over its
//! snapshot in an `ItemStore`.

use std::collections::BTreeMap;

use binnacle_core::{AggregateValue, Condition, Value};
use binnacle_described::{
    DescribedSource, Field, FieldType, ForeignKey, Message, Relation, Row, RowsMessage, Schema,
    Scope, TableMessage, Wire,
};
use binnacle_group::items::{
    Attribute, Body, GroupBy, ItemSource, ItemStore, Query, Structure, apply,
};
use hegel::TestCase;
use hegel::generators as gs;

const HOSTS: [&str; 3] = ["alpha", "beta", "gamma"];

fn fk(field: &str, resource: Option<&str>, to: &str, relation: Option<Relation>) -> ForeignKey {
    ForeignKey {
        fields: vec![field.into()],
        resource: resource.map(String::from),
        reference_fields: vec![to.into()],
        relation,
    }
}

fn table() -> Message {
    Message::Table(TableMessage {
        schema: Schema {
            fields: vec![
                Field::new("id", FieldType::Integer),
                Field::new("parent", FieldType::Integer),
                Field::new("opens", FieldType::Integer),
                Field::new("project", FieldType::String),
                Field::new("host", FieldType::String),
                Field::new("load", FieldType::Integer),
            ],
            primary_key: vec!["id".into()],
            foreign_keys: vec![
                fk("parent", None, "id", Some(Relation::Parent)),
                fk("opens", None, "id", Some(Relation::FacetOf)),
                fk("project", Some("projects"), "name", None),
            ],
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    })
}

#[derive(Clone, Debug)]
struct Drawn {
    id: i64,
    parent: Option<i64>,
    host: Option<usize>,
    load: i64,
}

fn row(d: &Drawn) -> Row {
    BTreeMap::from([
        ("id".to_owned(), Wire::Int(d.id.into())),
        (
            "parent".to_owned(),
            d.parent.map_or(Wire::Null, |p| Wire::Int(p.into())),
        ),
        ("opens".to_owned(), Wire::Null),
        ("project".to_owned(), Wire::Text("p".into())),
        (
            "host".to_owned(),
            d.host.map_or(Wire::Null, |h| Wire::Text(HOSTS[h].into())),
        ),
        ("load".to_owned(), Wire::Int(d.load.into())),
    ])
}

#[hegel::composite]
fn drawn(tc: &TestCase) -> Drawn {
    Drawn {
        id: tc.draw(gs::integers::<i64>().max_value(15)),
        parent: tc.draw(gs::optional(gs::integers::<i64>().max_value(17))),
        host: tc.draw(gs::optional(gs::integers::<usize>().max_value(2))),
        load: tc.draw(gs::integers::<i64>().min_value(0).max_value(9)),
    }
}

#[hegel::composite]
fn message(tc: &TestCase) -> Message {
    match tc.draw(gs::integers::<u8>().max_value(9)) {
        0..=2 => Message::Rows(RowsMessage {
            rows: tc
                .draw(gs::vecs(drawn()).max_size(5))
                .iter()
                .map(row)
                .collect(),
            cursor: None,
            partial: false,
            sequence: None,
        }),
        3..=5 => {
            let d = tc.draw(drawn());
            Message::Upsert {
                key: vec![Wire::Int(d.id.into())],
                row: row(&d),
            }
        }
        6 | 7 => Message::Delete {
            key: vec![Wire::Int(
                tc.draw(gs::integers::<i64>().max_value(15)).into(),
            )],
        },
        8 => Message::Resync,
        _ => Message::Synced { sequence: None },
    }
}

fn source() -> DescribedSource {
    let mut source = DescribedSource::new("sessions", Scope::new("lab"));
    source.receive(table());
    source
}

#[test]
fn the_description_carries_the_foreign_keys_as_relations() {
    let source = source();
    let description = source.description();
    let key = |name| source.column_key(name).unwrap();
    let parent = description.parent().expect("a parent relation");
    assert_eq!(parent.field, key("parent"));
    let facet_of = description.relation(&Relation::FacetOf).unwrap();
    assert_eq!(facet_of.field, key("opens"));
    let reference = &description.relations[2];
    assert!(reference.is_reference());
    assert_eq!(
        (reference.field, reference.resource.as_deref()),
        (key("project"), Some("projects"))
    );
    let attribute = |name| {
        let at = description.field_at(key(name)).unwrap();
        description.fields[at].attribute
    };
    assert_eq!(attribute("host"), Attribute::Categorical);
    assert_eq!(attribute("load"), Attribute::Continuous);
}

#[hegel::test(test_cases = 200)]
fn snapshot_plus_deltas_is_a_fresh_snapshot_and_queries_agree(tc: TestCase) {
    let mut source = source();
    let mut copy = Vec::new();
    let mut since = source.snapshot(&mut copy);
    let mut deltas = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4)) {
        for message in tc.draw(gs::vecs(message()).max_size(8)) {
            source.receive(message);
        }
        if tc.draw(gs::integers::<u8>().max_value(9)) == 0 {
            // The table again: one that changes the columns starts the
            // deltas again, and the client takes a snapshot.
            source.receive(table());
        }
        match source.deltas(since, &mut deltas) {
            Some(to) => {
                since = to;
                apply(&mut copy, &deltas);
            }
            None => since = source.snapshot(&mut copy),
        }
        let mut fresh = Vec::new();
        source.snapshot(&mut fresh);
        assert_eq!(copy, fresh);
    }

    // Each item's parent is the row its key names, by the Key that row has
    // whether or not it is held: the Key it has where it is held.
    let parent_field = source.column_key("parent").unwrap();
    let parent = source.description().relation_at(parent_field).unwrap();
    let id_at = source.description().field_at(parent_field).unwrap();
    for item in &copy {
        let named = item.values[id_at].first().map(|v| match v {
            Value::Text(t) => t.parse::<i64>().unwrap(),
            Value::Blank => unreachable!("a blank is no value"),
        });
        assert_eq!(item.related[parent].is_some(), named.is_some());
        if let Some(held) = named.and_then(|p| source.row_key(&[Wire::Int(p.into())])) {
            assert_eq!(item.related[parent], Some(held));
        }
    }

    // The table answers grouped queries as the engine does over its items.
    let key = |name| source.column_key(name).unwrap();
    let structure = Structure {
        slicers: match tc.draw(gs::booleans()) {
            true => {
                vec![Condition::one_of(key("host"), vec![Value::Text("alpha".into())]).not(true)]
            }
            false => Vec::new(),
        },
        levels: match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => vec![GroupBy::field(key("host"))],
            1 => vec![GroupBy::relation(key("parent"))],
            _ => vec![
                GroupBy::relation(key("parent")),
                GroupBy::field(key("host")),
            ],
        },
        values: vec![
            AggregateValue::new(None, "count"),
            AggregateValue::new(Some(key("load")), "sum"),
        ],
        ..Structure::default()
    };
    let mut store = ItemStore::new(source.description().clone());
    store.describe(source.description().clone(), copy.clone());
    let query = Query::new(structure);
    let answered = source.query(&query);
    assert_eq!(answered, store.query(&query));
    let Body::Groups(groups) = answered.body else {
        panic!("groups were due")
    };
    for group in &groups.groups {
        assert_eq!(source.query(&group.members), store.query(&group.members));
    }
}
