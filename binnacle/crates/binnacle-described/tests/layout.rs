//! A Described Table's default presentation and its IDs: the generic
//! default Layout, a default view loaded by field name, a user's Layout
//! over both, and Nested columns that stay in reach of filters and find.

mod support;

use std::collections::BTreeMap;

use binnacle_core::{Axis, Condition, Edge, FilterSpec, Key, SortDirection, TextQuery, ViewSpec};
use binnacle_described::{
    DescribedSource, Field, FieldType, Message, RowsMessage, Schema, Scope, TableMessage, Wire,
    deterministic_cbor,
};
use binnacle_layout::{EdgePins, IdMap, JsonId, Layout, Pins, Sizes};
use binnacle_memory::PumpSource;
use binnacle_testkit::Scenario;
use hegel::TestCase;
use hegel::generators as gs;
use support::{Table, column_down, replay, scenario};

type Doc = Layout<JsonId, JsonId>;

fn id(name: &str) -> JsonId {
    JsonId::from(name)
}

fn ids(names: &[&str]) -> Vec<JsonId> {
    names.iter().map(|n| id(n)).collect()
}

fn hosts() -> Scenario<Table> {
    scenario(replay("rows-hosts.ndjson"))
}

fn crews() -> Scenario<Table> {
    scenario(replay("crews.ndjson"))
}

const NESTED: [&str; 5] = [
    "metadata.labels",
    "metadata.annotations",
    "status.conditions",
    "spec",
    "status",
];

fn restore(s: &mut Scenario<Table>, layout: &Doc) {
    layout.restore(&mut s.grid, &s.source.0);
    s.frame(support::VIEWPORT);
}

fn names(s: &Scenario<Table>, keys: impl IntoIterator<Item = Key>) -> Vec<String> {
    (keys.into_iter())
        .map(|k| s.source.0.column(k).unwrap().name().to_owned())
        .collect()
}

fn shown_columns(s: &mut Scenario<Table>) -> Vec<String> {
    let snapshot = s.frame(support::VIEWPORT);
    let keys: Vec<Key> = snapshot.drawn(Axis::Cols).filter_map(|i| i.key).collect();
    names(s, keys)
}

fn hidden_columns(s: &mut Scenario<Table>) -> Vec<String> {
    let keys = s.frame(support::VIEWPORT).hidden(Axis::Cols).to_vec();
    names(s, keys)
}

fn pinned(s: &mut Scenario<Table>) -> Vec<String> {
    let keys: Vec<Key> = s
        .frame(support::VIEWPORT)
        .pins(Axis::Cols, Edge::Leading)
        .collect();
    names(s, keys)
}

fn view_doc() -> Doc {
    let json = include_bytes!("fixtures/hosts-view.json");
    Doc::from_json(json).unwrap()
}

#[test]
fn the_default_layout_hides_the_nested_columns_and_pins_key_then_state() {
    let mut s = hosts();
    let layout = s.source.0.default_layout();
    restore(&mut s, &layout);
    let mut hidden = hidden_columns(&mut s);
    hidden.sort();
    let mut want = NESTED.to_vec();
    want.sort();
    assert_eq!(hidden, want, "the chooser offers them");
    assert_eq!(pinned(&mut s), ["metadata.name", "status.phase"]);
    let shown = shown_columns(&mut s);
    assert!(NESTED.iter().all(|n| !shown.contains(&n.to_string())));
}

#[test]
fn the_default_layout_lists_a_field_with_both_roles_once() {
    let mut source = DescribedSource::new("t", Scope::new("n"));
    let mut both = Field::new("a", FieldType::String);
    both.roles = vec!["state".into(), "key".into()];
    let mut state = Field::new("b", FieldType::String);
    state.roles = vec!["state".into()];
    let mut key = Field::new("c", FieldType::String);
    key.roles = vec!["key".into()];
    source.receive(Message::Table(TableMessage {
        schema: Schema {
            fields: vec![state, both, key, Field::new("d", FieldType::Array)],
            primary_key: vec!["c".into()],
            foreign_keys: Vec::new(),
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    }));
    let layout = source.default_layout();
    assert_eq!(layout.pins.unwrap().cols.leading, ids(&["a", "c", "b"]));
    assert_eq!(layout.view.unwrap().cols.hidden, ids(&["d"]));
}

/// A source described with `(name, type, roles)` columns and `key`.
fn described(columns: &[(&str, &str, &[&str])], key: &[&str]) -> DescribedSource {
    let mut source = DescribedSource::new("t", Scope::new("n"));
    let fields = (columns.iter())
        .map(|(name, kind, roles)| {
            let mut field = Field::new(*name, FieldType::from_name(kind));
            field.roles = roles.iter().map(|r| r.to_string()).collect();
            field
        })
        .collect();
    source.receive(Message::Table(TableMessage {
        schema: Schema {
            fields,
            primary_key: key.iter().map(|k| k.to_string()).collect(),
            foreign_keys: Vec::new(),
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    }));
    source
}

/// The columns a table opens with hidden, and those pinned leading.
fn opens(source: &DescribedSource) -> (Vec<JsonId>, Vec<JsonId>) {
    let layout = source.default_layout();
    (
        layout.view.unwrap().cols.hidden,
        layout.pins.unwrap().cols.leading,
    )
}

#[test]
fn a_caption_leads_and_takes_the_place_of_the_key() {
    let source = described(
        &[
            ("home", "string", &["key"]),
            ("id", "string", &[]),
            ("where", "address", &["key"]),
            ("phase", "string", &["state"]),
            ("untitled", "string", &[]),
            ("words", "string", &["caption"]),
        ],
        &["home", "id"],
    );
    let (hidden, leading) = opens(&source);
    assert_eq!(hidden, ids(&["home", "id", "where"]));
    assert_eq!(leading, ids(&["words", "phase"]));
}

#[test]
fn a_table_with_columns_never_opens_with_none() {
    // Its key is all there is to read: it stays.
    let (hidden, leading) = opens(&described(
        &[("at", "address", &[]), ("spec", "object", &[])],
        &["at"],
    ));
    assert_eq!(hidden, ids(&["spec"]));
    assert_eq!(leading, ids(&["at"]));
    // With no key either, everything does.
    let (hidden, _) = opens(&described(&[("spec", "object", &[])], &[]));
    assert_eq!(hidden, ids(&[]));
}

#[test]
fn an_untitled_column_is_headed_by_its_name_as_words() {
    let source = described(&[("metadata.resourceVersion", "string", &[])], &[]);
    assert_eq!(source.columns()[0].header(), "Metadata resource version");
    assert_eq!(source.columns()[0].title(), None);
}

#[test]
fn a_quick_filter_on_text_only_in_a_hidden_nested_column_keeps_that_row() {
    let mut s = crews();
    let layout = s.source.0.default_layout();
    restore(&mut s, &layout);
    assert!(hidden_columns(&mut s).contains(&"spec".to_owned()));
    s.input(|g| g.set_quick_filter(Axis::Rows, Some(TextQuery::new("rust"))));
    assert_eq!(column_down(&mut s, "name"), ["alpha"]);
    let applied = s.frame(support::VIEWPORT).applied_view().clone();
    let quick = applied.axis(Axis::Rows).filter.quick.clone().unwrap();
    assert_eq!(
        quick.searches,
        binnacle_core::Searched::Shown,
        "reported as asked"
    );
}

// A new zone builds the rows again with no view after, so only the
// widening on that build keeps the Nested column searched. A `table`
// message views again after its build, which widens on its own.
#[test]
fn a_quick_filter_on_a_hidden_nested_column_holds_when_the_zone_changes() {
    let mut source = support::replay("crews.ndjson");
    let spec = source.column_key("spec").unwrap();
    let mut asked = ViewSpec::default().with_filter(
        Axis::Rows,
        FilterSpec::default().with_quick(Some(TextQuery::new("rust"))),
    );
    asked.axis_mut(Axis::Cols).hidden = vec![spec];
    source.view(&asked);
    let alpha = source.row_key(&[Wire::Text("alpha".into())]).unwrap();
    let mut source = source.zone(binnacle_format::FixedOffset(3600));
    let window = source.window(Axis::Rows, 0..source.count(Axis::Rows));
    assert_eq!(window.keys, [alpha]);
}

#[test]
fn a_text_condition_on_a_hidden_nested_column_filters_the_rows() {
    let mut s = crews();
    let layout = s.source.0.default_layout();
    restore(&mut s, &layout);
    let spec = s.source.0.column_key("spec").unwrap();
    let condition = Condition::text(spec, TextQuery::new("rust"));
    s.input(|g| g.add_condition(Axis::Rows, condition));
    assert_eq!(column_down(&mut s, "name"), ["alpha"]);
}

#[test]
fn a_default_view_loaded_by_field_name_sets_the_order_hidden_columns_and_sort() {
    let mut s = hosts();
    let layout = s.source.0.presentation(Some(&view_doc()), None);
    restore(&mut s, &layout);
    // The view sets no pins, so the generic ones stay and lead the order.
    let arranged = s.grid.arranged(Axis::Cols).to_vec();
    assert_eq!(
        names(&s, arranged),
        ["metadata.creationTimestamp", "metadata.name"]
    );
    let shown = shown_columns(&mut s);
    assert_eq!(
        shown[..3],
        [
            "metadata.name",
            "status.phase",
            "metadata.creationTimestamp"
        ]
    );
    let mut hidden = hidden_columns(&mut s);
    hidden.sort();
    let mut want = NESTED.to_vec();
    want.push("metadata.resourceVersion");
    want.sort();
    assert_eq!(hidden, want);
    let snapshot = s.frame(support::VIEWPORT);
    let sort = snapshot
        .applied_view()
        .axis(Axis::Rows)
        .sort
        .columns()
        .to_vec();
    let created = s.source.0.column_key("metadata.creationTimestamp").unwrap();
    assert_eq!(sort.len(), 1);
    assert_eq!(sort[0].key, created);
    assert_eq!(sort[0].direction, SortDirection::Descending);
    assert_eq!(pinned(&mut s), ["metadata.name", "status.phase"]);
}

#[test]
fn a_user_layout_with_only_sizes_keeps_the_views_parts_and_wins_per_column() {
    let s = hosts();
    let user = Doc {
        sizes: Some(Sizes {
            rows: Vec::new(),
            cols: vec![(id("metadata.name"), 31.0)],
        }),
        ..Doc::default()
    };
    let mut view = view_doc();
    view.sizes = Some(Sizes {
        rows: Vec::new(),
        cols: vec![(id("metadata.name"), 12.0), (id("spec"), 14.0)],
    });
    let layout = s.source.0.presentation(Some(&view), Some(&user));
    assert_eq!(layout.view, view.view);
    assert_eq!(layout.order, view.order);
    assert_eq!(
        layout.sizes.unwrap().cols,
        [(id("metadata.name"), 31.0), (id("spec"), 14.0)]
    );
    assert_eq!(layout.pins, s.source.0.default_layout().pins);
}

#[test]
fn the_ladder_puts_shared_rungs_between_the_view_and_the_user_and_the_instance_on_top() {
    let s = hosts();
    let sized = |cols: Vec<(JsonId, f64)>| Doc {
        sizes: Some(Sizes {
            rows: Vec::new(),
            cols,
        }),
        ..Doc::default()
    };
    let mut view = view_doc();
    view.sizes = Some(Sizes {
        rows: Vec::new(),
        cols: vec![
            (id("metadata.name"), 12.0),
            (id("spec"), 14.0),
            (id("status.phase"), 9.0),
        ],
    });
    let team = sized(vec![(id("spec"), 20.0), (id("status.phase"), 21.0)]);
    let project = sized(vec![(id("spec"), 30.0)]);
    let user = sized(vec![(id("metadata.name"), 31.0)]);
    let instance = Doc {
        pins: Some(Pins::default()),
        ..sized(vec![(id("metadata.name"), 40.0)])
    };
    let layout = s.source.0.presentation_ladder(binnacle_layout::Rungs {
        source: Some(view.clone()),
        shared: vec![team, project],
        area: Some(user.clone()),
        instance: Some(instance),
        ..binnacle_layout::Rungs::default()
    });
    assert_eq!(
        layout.sizes.unwrap().cols,
        [
            (id("metadata.name"), 40.0),
            (id("spec"), 30.0),
            (id("status.phase"), 21.0)
        ]
    );
    // The view's parts the rungs above leave unset stay; the instance's
    // pins replace the generic ones.
    assert_eq!(layout.view, view.view);
    assert_eq!(layout.pins, Some(Pins::default()));
    // The ladder of the view and the user alone is the two-rung layering.
    let two = s.source.0.presentation_ladder(binnacle_layout::Rungs {
        source: Some(view.clone()),
        area: Some(user.clone()),
        ..binnacle_layout::Rungs::default()
    });
    assert_eq!(two, s.source.0.presentation(Some(&view), Some(&user)));
}

#[test]
fn a_user_layout_with_only_pins_changes_only_the_pins() {
    let mut s = hosts();
    let user = Doc {
        pins: Some(Pins {
            cols: EdgePins {
                leading: ids(&["metadata.namespace"]),
                ..EdgePins::default()
            },
            ..Pins::default()
        }),
        ..Doc::default()
    };
    let layout = s.source.0.presentation(Some(&view_doc()), Some(&user));
    restore(&mut s, &layout);
    assert_eq!(pinned(&mut s), ["metadata.namespace"]);
    let mut hidden = hidden_columns(&mut s);
    hidden.sort();
    assert_eq!(hidden.len(), 6);
    assert_eq!(shown_columns(&mut s)[0], "metadata.namespace");
    let layout_view = s.source.0.presentation(Some(&view_doc()), None).view;
    assert_eq!(
        s.source.0.presentation(Some(&view_doc()), Some(&user)).view,
        layout_view
    );
}

#[test]
fn a_default_view_naming_unknown_columns_loads_and_keeps_them_on_save() {
    let json = br#"{"version":2,"view":{"rows":{"sort":[{"id":"nosuch","direction":"ascending"},{"id":"metadata.name","direction":"descending"}]},"cols":{"hidden":["nosuch","spec"]}},"order":{"cols":["nosuch","metadata.status","metadata.name"]}}"#;
    let view = Doc::from_json(json).unwrap();
    let mut s = hosts();
    let layout = s.source.0.presentation(Some(&view), None);
    restore(&mut s, &layout);
    assert_eq!(hidden_columns(&mut s), ["spec"]);
    let snapshot = s.frame(support::VIEWPORT);
    assert_eq!(
        snapshot
            .applied_view()
            .axis(Axis::Rows)
            .sort
            .columns()
            .len(),
        1
    );
    assert_eq!(shown_columns(&mut s)[0], "metadata.name");
    let saved = Doc::read(&mut s.grid, &s.source.0).keeping(&layout, &s.source.0);
    let view = saved.view.unwrap();
    assert!(view.cols.hidden.contains(&id("nosuch")));
    assert!(view.rows.sort.iter().any(|c| c.id == id("nosuch")));
    assert!(saved.order.unwrap().cols.unwrap().contains(&id("nosuch")));
}

/// A table with a primary key of `parts` (an integer field for each true,
/// else a string), its rows keyed by `tuples`.
fn keyed(parts: &[bool], tuples: &[Vec<Wire>]) -> DescribedSource {
    let mut source = DescribedSource::new("t", Scope::new("n"));
    let name = |i: usize| format!("k{i}");
    let fields = (parts.iter().enumerate())
        .map(|(i, &int)| {
            let kind = if int {
                FieldType::Integer
            } else {
                FieldType::String
            };
            Field::new(name(i), kind)
        })
        .chain([Field::new("value", FieldType::String)])
        .collect();
    source.receive(Message::Table(TableMessage {
        schema: Schema {
            fields,
            primary_key: (0..parts.len()).map(name).collect(),
            foreign_keys: Vec::new(),
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    }));
    let rows = (tuples.iter())
        .map(|t| {
            let mut row: BTreeMap<String, Wire> = (t.iter().enumerate())
                .map(|(i, w)| (name(i), w.clone()))
                .collect();
            row.insert("value".into(), Wire::Text("v".into()));
            row
        })
        .collect();
    source.receive(Message::Rows(RowsMessage {
        rows,
        cursor: None,
        partial: false,
        sequence: None,
    }));
    source
}

/// One primary-key part: often from a few values, so rows share them and
/// a drawn tuple is sometimes held, else any float (NaN and infinities
/// among them) or any integer CBOR can carry.
fn part(tc: &TestCase) -> Wire {
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => Wire::Float(tc.draw(gs::floats::<f64>())),
        1 => Wire::Int(tc.draw(gs::integers::<i128>())),
        2 => Wire::Int(tc.draw(gs::sampled_from(vec![
            i128::from(u64::MAX),
            i128::from(u64::MAX) + 1,
            i128::from(i64::MIN),
            i128::from(i64::MIN) - 1,
        ]))),
        3 => Wire::Float(tc.draw(gs::sampled_from(vec![f64::NAN, f64::INFINITY, 1.5]))),
        4 => Wire::Int(i128::from(
            tc.draw(gs::integers::<i8>().min_value(-2).max_value(2)),
        )),
        _ => tc.draw(gs::sampled_from(vec![
            Wire::Null,
            Wire::Bool(true),
            Wire::Text("a".into()),
            Wire::Text("b".into()),
        ])),
    }
}

/// Whether JSON carries `part` exactly, so an ID made of it reads back as
/// it.
fn carried(part: &Wire) -> bool {
    match part {
        Wire::Int(i) => i64::try_from(*i).is_ok() || u64::try_from(*i).is_ok(),
        Wire::Float(x) => x.is_finite(),
        _ => true,
    }
}

fn json_id(tuple: &[Wire]) -> JsonId {
    JsonId::new(serde_json::Value::Array(
        tuple.iter().map(Wire::to_json).collect(),
    ))
    .unwrap()
}

#[hegel::test(test_cases = 300)]
fn row_and_column_ids_round_trip_and_unknown_ids_name_nothing(tc: TestCase) {
    let parts = tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(3));
    let rows = tc.draw(gs::integers::<usize>().max_value(6));
    let tuple = |tc: &TestCase| (0..parts.len()).map(|_| part(tc)).collect::<Vec<_>>();
    let tuples: Vec<Vec<Wire>> = (0..rows).map(|_| tuple(&tc)).collect();
    let source = keyed(&parts, &tuples);
    let held: BTreeMap<Vec<u8>, Key> = (tuples.iter())
        .map(|t| {
            let key = source.row_key(t).unwrap();
            (deterministic_cbor(&Wire::Array(t.clone())), key)
        })
        .collect();
    for tuple in &tuples {
        let key = source.row_key(tuple).unwrap();
        let cbor = deterministic_cbor(&Wire::Array(tuple.clone()));
        assert_eq!(source.row_identity(key), Some(&cbor[..]));
        let id = IdMap::row_id(&source, key);
        if tuple.iter().all(carried) {
            assert_eq!(id, Some(json_id(tuple)));
            assert_eq!(IdMap::row_key(&source, &json_id(tuple)), Some(key));
        } else {
            assert_eq!(id, None, "{tuple:?} has no ID that names it");
        }
    }
    for tuple in &tuples {
        // The same arity, one part a value no row has.
        let mut lacking = tuple.clone();
        let at = tc.draw(gs::integers::<usize>().max_value(parts.len() - 1));
        lacking[at] = Wire::Text("nosuch".into());
        assert_eq!(IdMap::row_key(&source, &json_id(&lacking)), None);
    }
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
        let id = json_id(&tuple(&tc));
        let serde_json::Value::Array(read) = id.value() else {
            unreachable!()
        };
        let read: Vec<Wire> = read.iter().map(Wire::from_json).collect();
        let want = held.get(&deterministic_cbor(&Wire::Array(read))).copied();
        assert_eq!(IdMap::row_key(&source, &id), want);
    }
    for column in source.columns() {
        let name = id(column.name());
        let key = source.col_key(&name).unwrap();
        assert_eq!(key, column.key());
        assert_eq!(source.col_id(key), Some(name));
    }
    let lacking = JsonId::from("nosuch");
    assert_eq!(source.col_key(&lacking), None);
    assert_eq!(
        source.col_key(&JsonId::new(serde_json::json!(3)).unwrap()),
        None
    );
    assert_eq!(source.col_id(Key(u64::MAX >> 1)), None);
    assert_eq!(IdMap::row_id(&source, Key(u64::MAX >> 1)), None);
}

#[test]
fn the_rows_of_a_table_with_no_primary_key_have_no_ids_so_a_layout_pins_none() {
    let mut s = scenario(keyed(&[], &[vec![], vec![], vec![]]));
    let keys = s.source.0.row_keys().to_vec();
    assert_eq!(keys.len(), 3);
    s.input(|g| g.pin(Axis::Rows, Edge::Leading, keys[2]));
    let pinned: Vec<Key> = (s.frame(support::VIEWPORT))
        .pins(Axis::Rows, Edge::Leading)
        .collect();
    assert_eq!(pinned, [keys[2]], "the Grid pins it");
    for &key in &keys {
        assert_eq!(IdMap::row_id(&s.source.0, key), None);
    }
    for n in 0..3 {
        let ordinal = JsonId::new(serde_json::json!([n])).unwrap();
        assert_eq!(IdMap::row_key(&s.source.0, &ordinal), None);
    }
    let saved = Doc::read(&mut s.grid, &s.source.0);
    let pins = saved.pins.unwrap_or_default();
    assert!(pins.rows.leading.is_empty() && pins.rows.trailing.is_empty());
}

#[test]
fn identity_columns_are_hidden_under_a_default_view_too_unless_its_order_names_them() {
    let mut fields = vec![
        Field::new("name", FieldType::String),
        Field::new("home", FieldType::String),
        Field::new("revision", FieldType::String),
    ];
    fields[0].roles = vec!["key".into()];
    fields[1].roles = vec!["identity".into()];
    fields[2].roles = vec!["identity".into()];
    let mut source = DescribedSource::new("t", Scope::new("n"));
    source.receive(Message::Table(TableMessage {
        schema: Schema {
            fields,
            primary_key: vec!["name".into()],
            foreign_keys: Vec::new(),
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    }));
    let hidden = |layout: Doc| layout.view.unwrap().cols.hidden;
    assert_eq!(hidden(source.default_layout()), ids(&["home", "revision"]));
    let view = br#"{"version":2,"view":{"rows":{"sort":[{"id":"name","direction":"ascending"}]}},"order":{"cols":["name","home"]}}"#;
    let view = Doc::from_json(view).unwrap();
    let shown = source.presentation(Some(&view), None);
    assert_eq!(hidden(shown), ids(&["revision"]));
}
