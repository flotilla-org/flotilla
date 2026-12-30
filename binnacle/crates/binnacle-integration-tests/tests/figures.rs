//! What a watch sends besides its rows: a `count` gives the rows' Totals,
//! and a `values` a column's Distinct Values.

mod support;

use binnacle_core::{
    Axis, Blanks, Condition, ConditionState, DistinctQuery, DistinctValue, FilterSpec,
    Value as Listed, ViewSpec,
};
use binnacle_described::{DescribedSource, Message, Scope, Wire};
use binnacle_memory::PumpSource;
use binnacle_testkit::Scenario;
use serde_json::json;
use support::{Table, VIEWPORT, feed, scenario};

/// A convoys stream of `n` Running rows, its phase filterable.
fn convoys(n: usize) -> Vec<Message> {
    let table = json!({"type": "table", "schema": {"primaryKey": ["name"], "fields": [
        {"name": "name", "type": "string", "whereOperators": ["==", "in"]},
        {"name": "phase", "type": "string", "whereOperators": ["==", "in", "has"]}
    ]}});
    let rows: Vec<_> = (0..n)
        .map(|i| json!({"name": format!("c{i:02}"), "phase": "Running"}))
        .collect();
    let rows = json!({"type": "rows", "cursor": null, "rows": rows});
    [table, rows, json!({"type": "synced"})]
        .iter()
        .map(|m| Message::from_json(m).unwrap())
        .collect()
}

/// Feeds `messages`, taking each request between them as a host does.
fn stream(s: &mut Scenario<Table>, messages: Vec<Message>) {
    for message in messages {
        feed(s, message);
        s.source.0.poll_request();
    }
}

/// A scenario over the convoys stream of `n` rows.
fn fed(n: usize) -> Scenario<Table> {
    let mut s = scenario(DescribedSource::new("convoys", Scope::new("flotilla")));
    s.source.0.poll_request();
    stream(&mut s, convoys(n));
    assert_eq!(s.source.0.row_count(), n);
    s
}

fn count(count: u64, total: Option<u64>) -> Message {
    Message::Count {
        count,
        total,
        estimate: false,
    }
}

fn values(entries: &[(Option<&str>, u64)], more: bool) -> Message {
    Message::Values {
        field: "phase".into(),
        values: (entries.iter())
            .map(|(v, n)| (v.map_or(Wire::Null, |v| Wire::Text(v.into())), *n))
            .collect(),
        more,
        whole: false,
        sequence: None,
    }
}

#[test]
fn the_rows_totals_are_the_total_a_count_gives() {
    let mut s = fed(12);
    // A total the host has not yet handed the Grid gives way to the next.
    let _ = s.source.0.receive(count(12, Some(100)));
    feed(&mut s, count(12, Some(340)));
    assert_eq!(s.source.0.totals().rows, Some(340));
    let snapshot = s.frame(VIEWPORT);
    assert_eq!(snapshot.total(Axis::Rows), Some(340));
    assert_eq!(binnacle_ratatui::row_count(&snapshot), "12 of 340 rows");
    let phase = s.source.0.column_key("phase").unwrap();
    let running = Condition::one_of(phase, vec![Listed::Text("Running".into())]);
    s.input(|g| g.add_slicer(running));
    let snapshot = s.frame(VIEWPORT);
    assert_eq!(binnacle_ratatui::row_count(&snapshot), "12 of 340 rows");
    s.source.0.poll_request();
    feed(&mut s, count(12, Some(341)));
    let snapshot = s.frame(VIEWPORT);
    assert_eq!(binnacle_ratatui::row_count(&snapshot), "12 of 341 rows");
    assert_eq!(snapshot.slicers()[0].1, ConditionState::Applied, "kept");
}

#[test]
fn a_new_table_forgets_the_last_total_and_distinct_values() {
    let mut s = fed(3);
    feed(&mut s, count(3, Some(340)));
    feed(&mut s, values(&[(Some("Landing"), 2)], false));
    stream(&mut s, convoys(3));
    let snapshot = s.frame(VIEWPORT);
    assert_eq!(binnacle_ratatui::row_count(&snapshot), "3 rows");
    let phase = s.source.0.column_key("phase").unwrap();
    let listed = (s
        .source
        .distinct(Axis::Rows, phase, &DistinctQuery::new(10)))
    .unwrap();
    let texts: Vec<_> = listed.values.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(texts, ["Running"], "from the rows held");
}

// A stream that goes on from where the last one was cut gives its lists
// afresh, with no table before them.
#[test]
fn a_whole_list_takes_the_place_of_the_one_held() {
    let mut s = fed(3);
    let phase = s.source.0.column_key("phase").unwrap();
    let running = Condition::one_of(phase, vec![Listed::Text("Running".into())]);
    let filter = FilterSpec::default().with_conditions(vec![running].into());
    let filtered = ViewSpec::default().with_filter(Axis::Rows, filter);
    s.source.0.view(&filtered);
    s.source.0.poll_request();
    let mut again = convoys(3);
    again.insert(
        1,
        values(&[(Some("Running"), 7), (Some("Landing"), 2)], false),
    );
    stream(&mut s, again);
    let mut whole = values(&[(Some("Running"), 8)], false);
    let Message::Values { whole: all, .. } = &mut whole else {
        unreachable!("a list")
    };
    *all = true;
    feed(&mut s, whole);
    let listed = (s
        .source
        .distinct(Axis::Rows, phase, &DistinctQuery::new(10)))
    .unwrap();
    let texts: Vec<_> = listed.values.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(texts, ["Running"]);
}

#[test]
fn the_rows_after_the_first_table_wait_for_the_watch_that_asks_for_values() {
    let mut s = scenario(DescribedSource::new("convoys", Scope::new("flotilla")));
    s.source.0.poll_request();
    for message in convoys(3) {
        feed(&mut s, message);
    }
    assert!(s.source.0.has_request());
    assert_eq!(s.source.0.row_count(), 0, "the old stream's rows");
}

#[test]
fn a_count_from_an_older_server_without_a_total_leaves_the_totals_as_the_rows_held() {
    let mut s = fed(12);
    feed(&mut s, count(12, Some(340)));
    feed(&mut s, count(5, None));
    assert_eq!(s.source.0.totals().rows, Some(12));
    let snapshot = s.frame(VIEWPORT);
    assert_eq!(binnacle_ratatui::row_count(&snapshot), "12 rows");
    feed(&mut s, count(12, Some(340)));
    let negative = json!({"type": "count", "count": 12, "total": -1});
    assert_eq!(Message::from_json(&negative).unwrap(), count(12, None));
    feed(&mut s, count(12, Some(5)));
    assert_eq!(s.source.0.totals().rows, Some(12), "never fewer than held");
}

#[test]
fn a_filtered_columns_distinct_values_are_the_servers_with_its_counts() {
    let mut s = fed(3);
    let phase = s.source.0.column_key("phase").unwrap();
    let running = Condition::one_of(phase, vec![Listed::Text("Running".into())]);
    let filter = FilterSpec::default().with_conditions(vec![running].into());
    s.source
        .0
        .view(&ViewSpec::default().with_filter(Axis::Rows, filter));
    s.source.0.poll_request();
    let mut again = convoys(3);
    again.insert(
        1,
        values(
            &[(Some("Running"), 7), (Some("Landing"), 2), (None, 1)],
            false,
        ),
    );
    stream(&mut s, again);
    let value = |text: &str, count| DistinctValue {
        text: text.into(),
        count: Some(count),
    };
    let query = DistinctQuery::new(10);
    let listed = s.source.distinct(Axis::Rows, phase, &query).unwrap();
    assert_eq!(listed.values, [value("Landing", 2), value("Running", 7)]);
    assert_eq!(listed.blanks, Some(Blanks::Counted(1)));
    assert!(!listed.partial);
    assert!(listed.narrowed);
    let cols = s.source.distinct(Axis::Cols, phase, &query);
    assert_ne!(cols.map(|d| d.values), Some(listed.values), "not a field's");
    let searched = DistinctQuery::new(10).search("land");
    let listed = s.source.distinct(Axis::Rows, phase, &searched).unwrap();
    assert_eq!(listed.values, [value("Landing", 2)]);
    assert_eq!(listed.blanks, None, "a search lists no blanks");
    let listed = s
        .source
        .distinct(Axis::Rows, phase, &DistinctQuery::new(1))
        .unwrap();
    assert_eq!(listed.values, [value("Landing", 2)]);
    assert!(listed.partial, "the cap");
    feed(
        &mut s,
        values(&[(Some("Landing"), 0), (Some("Running"), 9)], true),
    );
    let listed = s.source.distinct(Axis::Rows, phase, &query).unwrap();
    assert_eq!(listed.values, [value("Running", 9)]);
    assert!(listed.partial, "there were more");
    feed(&mut s, values(&[], false));
    assert!(
        !s.source
            .distinct(Axis::Rows, phase, &query)
            .unwrap()
            .partial
    );
}
