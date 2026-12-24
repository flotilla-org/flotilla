//! A burst of stream messages taken in one batch
//! ([`DescribedSource::receive_all`]) against a twin source that takes them
//! one at a time ([`DescribedSource::receive`]): a grouped axis is worked
//! out again once and answered one `Reset`, where the twin regroups and
//! resets per message; an ungrouped source answers what the twin does. A
//! Grid fed either shows the same.

mod support;

use std::collections::BTreeMap;

use binnacle_core::{AggregateValue, Axis, ChangeNotice, Grouping, Key, Level, ViewSpec, Viewport};
use binnacle_described::{
    DescribedSource, Field, FieldType, HostRequest, Message, Received, Row, RowsMessage, Schema,
    Scope, TableMessage, Wire,
};
use binnacle_testkit::Scenario;
use hegel::TestCase;
use hegel::generators as gs;
use support::Table;

const PHASES: [&str; 3] = ["Running", "Stalled", "Done"];
const KINDS: [&str; 2] = ["build", "test"];

fn table(extra: bool) -> Message {
    let mut fields = vec![
        Field::new("id", FieldType::Integer),
        Field::new("phase", FieldType::String),
        Field::new("kind", FieldType::String),
        Field::new("load", FieldType::Integer),
    ];
    if extra {
        fields.push(Field::new("note", FieldType::String));
    }
    Message::Table(TableMessage {
        schema: Schema {
            fields,
            primary_key: vec!["id".into()],
            foreign_keys: Vec::new(),
            subject: None,
            about: Vec::new(),
            facets: Vec::new(),
        },
        incarnation: None,
        table: None,
        sequence: None,
    })
}

fn row(id: i64, phase: Option<&str>, kind: &str, load: i64) -> Row {
    BTreeMap::from([
        ("id".to_owned(), Wire::Int(id.into())),
        (
            "phase".to_owned(),
            phase.map_or(Wire::Null, |p| Wire::Text(p.into())),
        ),
        ("kind".to_owned(), Wire::Text(kind.into())),
        ("load".to_owned(), Wire::Int(load.into())),
    ])
}

fn rows(rows: Vec<Row>) -> Message {
    Message::Rows(RowsMessage {
        rows,
        cursor: None,
        partial: false,
        sequence: None,
    })
}

fn upsert(row: Row) -> Message {
    Message::Upsert {
        key: vec![row["id"].clone()],
        row,
    }
}

fn delete(id: i64) -> Message {
    Message::Delete {
        key: vec![Wire::Int(id.into())],
    }
}

/// How the rows are viewed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Ungrouped,
    /// The rows grouped by phase, with a count and the sum of load.
    Grouped,
    /// Grouped by phase, the columns by kind.
    Pivot,
}

fn grouping(source: &DescribedSource, shape: Shape) -> Option<Grouping> {
    let key = |n| source.column_key(n).unwrap();
    let mut grouping = Grouping::rows_by(key("phase"));
    grouping.values.push(AggregateValue::of(key("load"), "sum"));
    match shape {
        Shape::Ungrouped => return None,
        Shape::Grouped => {}
        Shape::Pivot => grouping.col_levels = vec![Level::field(key("kind"))],
    }
    Some(grouping)
}

/// Tall enough to draw every row and group.
const TALL: Viewport = Viewport {
    width: 40.0 * 21.0,
    height: 401.0,
};

/// A source holding rows 0 to 3, synced, viewed as `shape`, under a Grid.
fn held(shape: Shape) -> Scenario<Table> {
    let mut source = DescribedSource::new("t", Scope::new("n"));
    assert!(matches!(
        source.poll_request(),
        Some(HostRequest::OpenWatch(_))
    ));
    source.receive(table(false));
    source.receive(rows(vec![
        row(0, Some("Running"), "build", 1),
        row(1, Some("Running"), "test", 2),
        row(2, Some("Stalled"), "build", 3),
        row(3, None, "test", 4),
    ]));
    source.receive(Message::Synced { sequence: None });
    let grouping = grouping(&source, shape);
    let mut s = support::scenario(source);
    if let Some(grouping) = grouping {
        s.input(|g| g.request_view(ViewSpec::default().with_grouping(Some(grouping))));
    }
    s.frame(TALL);
    s
}

/// Hands the Grid the notices, as a host does.
fn hand_over(s: &mut Scenario<Table>, notices: Vec<(Axis, ChangeNotice)>) {
    let Scenario { grid, source, .. } = s;
    source.0.declare(grid);
    if let Some((spec, totals)) = source.0.poll_view() {
        grid.view_changed(spec, totals);
    }
    for (axis, notice) in notices {
        grid.notify(axis, notice);
    }
    s.frame(TALL);
}

/// What the source shows on each axis, Summary Items' figures included,
/// and what its Grid draws. A group's Key is named by where it first
/// shows: a group that empties and fills again within a burst keeps its
/// Key in a batch, where one message at a time gives it a new one.
fn shown(s: &mut Scenario<Table>) -> String {
    let mut groups: Vec<Key> = Vec::new();
    let mut name = |key: Key| match key.0 & (1 << 63) {
        0 => format!("{key:?}"),
        _ => {
            let at = groups.iter().position(|&g| g == key).unwrap_or_else(|| {
                groups.push(key);
                groups.len() - 1
            });
            format!("group {at}")
        }
    };
    let snapshot = s.frame(TALL);
    let mut out = String::new();
    for axis in Axis::ALL {
        let drawn: Vec<String> = (snapshot.drawn(axis))
            .map(|i| i.key.map_or("pending".into(), &mut name))
            .collect();
        out += &format!("drawn {axis:?} {drawn:?}\n");
    }
    let source = &mut s.source.0;
    for axis in Axis::ALL {
        let window = source.window(axis, 0..source.count(axis));
        let outlines = (window.outlines.iter().flatten())
            .map(|o| {
                let ancestors: Vec<String> = o.ancestors.iter().map(|&k| name(k)).collect();
                format!(
                    "{:?} {} {:?} {ancestors:?} {:?}",
                    o.kind, o.depth, o.open, o.group
                )
            })
            .collect::<Vec<_>>();
        out += &format!("{axis:?} {outlines:?}\n");
        for key in window.keys {
            out += &format!("  {}", name(key));
            if let Some(summary) = source.summary(key) {
                out += &format!(" {summary:?}");
            }
            out += "\n";
        }
    }
    out
}

/// The `Reset` a batch answers on a grouped source: the rows, and the
/// columns too on a pivot.
fn resets(source: &DescribedSource, shape: Shape) -> Vec<(Axis, ChangeNotice)> {
    let axes: &[Axis] = match shape {
        Shape::Ungrouped => &[],
        Shape::Grouped => &[Axis::Rows],
        Shape::Pivot => &Axis::ALL,
    };
    (axes.iter())
        .map(|&axis| (axis, ChangeNotice::Reset(source.count(axis))))
        .collect()
}

#[hegel::composite]
fn message(tc: &TestCase) -> Message {
    let id = || tc.draw(gs::integers::<i64>().min_value(0).max_value(6));
    let drawn_row = || {
        let phase = tc.draw(gs::sampled_from(vec![None, Some(0), Some(1), Some(2)]));
        row(
            id(),
            phase.map(|p| PHASES[p]),
            tc.draw(gs::sampled_from(KINDS.to_vec())),
            tc.draw(gs::integers::<i64>().min_value(-3).max_value(9)),
        )
    };
    match tc.draw(gs::integers::<u8>().max_value(10)) {
        0..=3 => upsert(drawn_row()),
        4..=6 => delete(id()),
        7 => {
            let n = tc.draw(gs::integers::<usize>().max_value(3));
            rows((0..n).map(|_| drawn_row()).collect())
        }
        8 => Message::Resync,
        9 => Message::Synced { sequence: None },
        _ => table(tc.draw(gs::booleans())),
    }
}

#[hegel::test(test_cases = 300)]
fn a_burst_regroups_once_where_one_message_at_a_time_regroups_per_message(tc: TestCase) {
    let shape = tc.draw(gs::sampled_from(vec![
        Shape::Ungrouped,
        Shape::Grouped,
        Shape::Pivot,
    ]));
    let burst = tc.draw(gs::vecs(message()).max_size(12));
    let (mut batch, mut twin) = (held(shape), held(shape));
    let (before, twin_before) = (batch.source.0.regroups(), twin.source.0.regroups());

    let mut each = Vec::new();
    for message in burst.clone() {
        let Received::Applied(notices) = twin.source.0.receive(message) else {
            panic!("applied")
        };
        each.extend(notices.clone());
        hand_over(&mut twin, notices);
    }
    let burst_tables = burst.iter().any(|m| matches!(m, Message::Table(_)));
    let all = batch.source.0.receive_all(burst);
    assert!(all.unhandled.is_empty());
    let regroups = batch.source.0.regroups() - before;
    let twin_regroups = twin.source.0.regroups() - twin_before;
    match shape {
        Shape::Ungrouped => {
            assert_eq!(regroups, 0);
            assert_eq!(all.notices, each, "the notices the twin gave, in order");
        }
        _ => {
            assert_eq!(
                regroups,
                twin_regroups.min(1),
                "once, where the twin regrouped"
            );
            // A `table` answers its own notices, as it does one at a time.
            let want = match twin_regroups {
                0 => Vec::new(),
                _ => resets(&batch.source.0, shape),
            };
            if !burst_tables {
                assert_eq!(all.notices, want, "one round of notices");
            }
        }
    }
    hand_over(&mut batch, all.notices);
    assert_eq!(shown(&mut batch), shown(&mut twin));
}

#[test]
fn a_burst_of_upserts_and_deletes_on_grouped_rows_regroups_once() {
    let burst = vec![
        upsert(row(4, Some("Done"), "build", 5)),
        upsert(row(0, Some("Stalled"), "build", 6)),
        delete(1),
        upsert(row(5, Some("Running"), "test", 7)),
        delete(3),
        upsert(row(2, Some("Done"), "test", 8)),
    ];
    let (mut batch, mut twin) = (held(Shape::Grouped), held(Shape::Grouped));
    let before = batch.source.0.regroups();
    for message in burst.clone() {
        let Received::Applied(notices) = twin.source.0.receive(message) else {
            panic!("applied")
        };
        assert_eq!(
            notices,
            resets(&twin.source.0, Shape::Grouped),
            "per message"
        );
        hand_over(&mut twin, notices);
    }
    let all = batch.source.0.receive_all(burst);
    assert_eq!(batch.source.0.regroups() - before, 1);
    assert_eq!(all.notices, resets(&batch.source.0, Shape::Grouped));
    hand_over(&mut batch, all.notices);
    assert_eq!(shown(&mut batch), shown(&mut twin));
}

#[test]
fn a_table_amid_a_burst_on_a_pivot_shows_what_one_at_a_time_shows() {
    let burst = vec![
        upsert(row(4, Some("Done"), "build", 5)),
        delete(1),
        table(true),
        upsert(row(5, Some("Running"), "test", 7)),
        delete(0),
    ];
    let (mut batch, mut twin) = (held(Shape::Pivot), held(Shape::Pivot));
    let before = batch.source.0.regroups();
    for message in burst.clone() {
        let Received::Applied(notices) = twin.source.0.receive(message) else {
            panic!("applied")
        };
        hand_over(&mut twin, notices);
    }
    let all = batch.source.0.receive_all(burst);
    assert_eq!(batch.source.0.regroups() - before, 1);
    hand_over(&mut batch, all.notices);
    assert_eq!(shown(&mut batch), shown(&mut twin));
}
