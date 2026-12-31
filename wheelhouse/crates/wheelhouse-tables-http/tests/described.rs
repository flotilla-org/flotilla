//! A described table as a host drives it, against binnacle's fake table
//! server in-process: its link parses back to what made it; rows arrive
//! under their described headers and wake the host, once until it looks;
//! live changes apply in place under the sort; an unknown table says so;
//! and a stream that ends is read again.
use binnacle_core::{Axis, Condition, ConditionState, Edge, Key, SortColumn, SortSpec, Value as Listed, ViewSpec, Viewport};
use binnacle_described::{Field, Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Running, Step};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wheelhouse_tables::Metrics;
use wheelhouse_tables_http::{ServedLink, ServedTable};

const METRICS: Metrics = Metrics { line: 20.0, digit: 8.0 };
const WAIT: Duration = Duration::from_secs(10);

/// Ten generated rows keyed by `id`, in the `flotilla` namespace.
fn fake() -> Running {
    FakeTables::new().table(FakeTable::generated("crews", 10)).start().expect("the fake starts")
}

fn link(fake: &Running, table: &str) -> ServedLink {
    let url = format!("{}/tables/{table}?namespace=flotilla", fake.url().expect("a TCP fake"));
    ServedLink::parse(&url).expect("the link parses")
}

/// A table open on `link`, and how often it woke its host.
struct Host {
    table: ServedTable,
    grid: binnacle_core::Grid,
    woken: mpsc::Receiver<()>,
}

impl Host {
    fn open(link: &ServedLink) -> Host {
        let (wake, woken) = mpsc::channel();
        let wake = std::sync::Mutex::new(wake);
        let (table, grid) = ServedTable::open(
            link,
            METRICS,
            0,
            Box::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        )
        .expect("the table opens");
        Host { table, grid, woken }
    }

    /// One frame, as the native View draws it.
    fn frame(&mut self) {
        self.table.tick(&mut self.grid, Duration::ZERO);
        self.table.pump(&mut self.grid, |_| {});
        self.table.fill(&mut self.grid, Viewport::new(2000.0, 2000.0));
    }

    /// Draws a frame each time the table wakes its host, until `done`.
    fn until(&mut self, what: &str, done: impl Fn(&mut Host) -> bool) {
        let deadline = Instant::now() + WAIT;
        self.frame();
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if self.woken.recv_timeout(left).is_err() {
                panic!("no wake in time for {what}; status {:?}, shown {:?}", self.table.status(), self.ids());
            }
            self.frame();
        }
    }

    /// The columns shown, in order: those pinned leading, the strip's,
    /// then those pinned trailing.
    fn cols(&mut self) -> Vec<Key> {
        let snapshot = self.grid.snapshot();
        let items = (snapshot.pinned(Axis::Cols, Edge::Leading).iter())
            .chain(snapshot.strip(Axis::Cols))
            .chain(snapshot.pinned(Axis::Cols, Edge::Trailing));
        items.filter_map(|c| c.key).collect()
    }

    fn headers(&mut self) -> Vec<String> {
        self.cols().into_iter().map(|k| self.table.header(Axis::Cols, k, 0)).collect()
    }

    fn column(&mut self, header: &str) -> Key {
        self.cols().into_iter().find(|&k| self.table.header(Axis::Cols, k, 0) == header).expect(header)
    }

    /// The ids of the rows shown, in order; empty before the columns come.
    fn ids(&mut self) -> Vec<String> {
        let cols = self.cols();
        let snapshot = self.grid.snapshot();
        let Some(&id) = cols.iter().find(|&&k| self.table.header(Axis::Cols, k, 0) == "ID") else {
            return Vec::new();
        };
        let rows: Vec<Key> = snapshot.strip(Axis::Rows).iter().filter_map(|r| r.key).collect();
        rows.into_iter().map(|r| self.table.cell(r, id).text).collect()
    }
}

fn row(id: i64, name: &str) -> binnacle_described::Row {
    [("id".to_owned(), Wire::Int(id.into())), ("name".to_owned(), Wire::Text(name.into()))].into()
}

#[test]
fn rows_arrive_under_their_described_headers_and_wake_the_host() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    assert_eq!(host.table.status().as_deref(), Some("Connecting…"));
    host.until("the rows", |h| h.ids().len() == 10);
    // Laid out as binnacle lays out a described table: the key, then the
    // state, pinned leading, and the object column (Spec) hidden.
    assert_eq!(host.headers(), ["ID", "Phase", "Name", "Started", "Load"]);
    let snapshot = host.grid.snapshot();
    assert_eq!(snapshot.pins(Axis::Cols, Edge::Leading).count(), 2, "ID and Phase are pinned");
    assert_eq!(host.ids(), ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    assert_eq!(host.table.status(), None, "synced, so nothing to say");
    // The source said what the columns support, so the Grid offers find
    // and the quick filter.
    let snapshot = host.grid.snapshot();
    assert!(snapshot.find_support().is_some() && snapshot.quick_filter(Axis::Rows).is_some());
    // The rows draw as binnacle formats them: a null is ∅, a number sits
    // at the end of its cell.
    let (name, id) = (host.column("Name"), host.column("ID"));
    let rows: Vec<Key> = host.grid.snapshot().strip(Axis::Rows).iter().filter_map(|r| r.key).collect();
    assert_eq!(host.table.cell(rows[1], name).text, "row-00001");
    assert_eq!(host.table.cell(rows[7], name).text, "∅");
    assert_eq!(host.table.cell(rows[1], id).align, wheelhouse_tables::Align::Right);
}

/// A table that shows relative dates changes by itself as time passes: its
/// revision, which tells a host to read its text again, moves at the time
/// its tick said, and not before, with no data coming.
#[test]
fn relative_dates_move_the_revision_when_the_table_said() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("rows", |h| h.ids().len() == 10);
    let now = Duration::from_secs(100);
    let wake = host.table.tick(&mut host.grid, now).expect("relative dates wake the host");
    let at = host.table.revision();
    host.table.tick(&mut host.grid, now + wake / 2);
    assert_eq!(host.table.revision(), at, "not yet");
    host.table.tick(&mut host.grid, now + wake);
    assert!(host.table.revision() > at, "when it said");
}

/// Rows that come move the revision at the tick that takes them in, with
/// no Effect answered and no time passing.
#[test]
fn rows_that_come_move_the_revision() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    while host.woken.try_recv().is_ok() {}
    let at = host.table.revision();
    fake.push(Step::Upsert { table: "crews".into(), row: row(42, "late") });
    // Frames as the host draws them, the revision read straight after the
    // tick, before any Effect is answered.
    let deadline = Instant::now() + WAIT;
    loop {
        host.table.tick(&mut host.grid, Duration::ZERO);
        if host.table.revision() != at {
            break;
        }
        host.table.pump(&mut host.grid, |_| {});
        assert_eq!(host.table.revision(), at, "nothing to answer");
        host.table.fill(&mut host.grid, Viewport::new(2000.0, 2000.0));
        let left = deadline.saturating_duration_since(Instant::now());
        host.woken.recv_timeout(left).expect("the upsert wakes the host");
    }
    host.until("the upsert shown", |h| h.ids().iter().any(|id| id == "42"));
}

#[test]
fn a_host_that_has_not_looked_is_woken_once() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.frame();
    host.woken.recv_timeout(WAIT).expect("a wake for the first message");
    // The rest of the snapshot comes while the host does not look: it is
    // not woken again for each.
    std::thread::sleep(Duration::from_millis(300));
    assert!(host.woken.try_recv().is_err(), "woken again before looking");
    host.until("the rows", |h| h.ids().len() == 10);
}

#[test]
fn live_changes_apply_in_place_under_the_sort() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    let id = host.column("ID");
    host.grid.request_view(ViewSpec::default().with_sort(Axis::Rows, SortSpec::new(vec![SortColumn::descending(id)])));
    host.frame();
    host.frame();
    assert_eq!(host.ids(), ["9", "8", "7", "6", "5", "4", "3", "2", "1", "0"]);
    fake.push(Step::Upsert { table: "crews".into(), row: row(42, "late") });
    fake.push(Step::Delete { table: "crews".into(), key: vec![Wire::Int(5.into())] });
    host.until("the upsert and the delete", |h| h.ids().first().map(String::as_str) == Some("42") && h.ids().len() == 10);
    assert_eq!(host.ids(), ["42", "9", "8", "7", "6", "4", "3", "2", "1", "0"]);
}

/// A field the server gave no title is headed by its name, and shown.
#[test]
fn an_untitled_field_is_headed_by_its_name() {
    let field = |json: serde_json::Value| Field::from_properties(json.as_object().unwrap().clone()).unwrap();
    let schema = Schema {
        fields: vec![
            field(serde_json::json!({"name": "id", "type": "integer", "title": "ID", "roles": ["key"]})),
            field(serde_json::json!({"name": "buildVersion", "type": "string"})),
            field(serde_json::json!({"name": "name", "type": "string", "title": "Name"})),
        ],
        primary_key: vec!["id".into()],
        foreign_keys: Vec::new(),
        subject: None,
        about: Vec::new(),
        facets: Vec::new(),
    };
    let rows = (0..3).map(|i| {
        let mut row = row(i, &format!("n{i}"));
        row.insert("buildVersion".into(), Wire::Text(format!("v{i}")));
        row
    });
    let table = FakeTable::new("versions", schema).with_rows(rows.collect()).in_namespace("flotilla");
    let fake = FakeTables::new().table(table).start().expect("the fake starts");
    let mut host = Host::open(&link(&fake, "versions"));
    host.until("the rows", |h| h.ids().len() == 3);
    assert_eq!(host.headers(), ["ID", "Build version", "Name"]);
}

#[test]
fn an_unknown_table_says_so() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "nope"));
    host.until("the failure", |h| h.table.status().is_some_and(|s| s.starts_with("Couldn't")));
    let status = host.table.status().unwrap();
    assert!(status.contains("HTTP 404"), "{status}");
    assert!(host.ids().is_empty());
}

#[test]
fn a_stream_that_ends_is_read_again() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    // The stream ends, and a row goes while it is down: the read again
    // drops it.
    fake.push(Step::End);
    fake.push(Step::Delete { table: "crews".into(), key: vec![Wire::Int(3.into())] });
    host.until("the resync", |h| h.ids().len() == 9 && h.table.status().is_none());
    assert_eq!(host.ids(), ["0", "1", "2", "4", "5", "6", "7", "8", "9"]);
    // The watch, again for the columns' Distinct Values once they are
    // described, then once more after the end; the verbs tables' watches
    // are their own.
    let targets: Vec<String> = fake.requests().into_iter().map(|r| r.target).filter(|t| t.starts_with("/tables/crews/")).collect();
    assert_eq!(targets.len(), 3, "{targets:?}");
    assert!(!targets[0].contains("values=") && targets[1].contains("values=") && targets[2] == targets[1], "{targets:?}");
}

/// A filter set from the column menu goes to the server as a `where`
/// clause, and the watch opened again for it replaces the one before:
/// only one stays open, so the source never takes messages of two streams.
#[test]
fn a_menu_filter_reopens_the_watch_with_its_where_in_place_of_the_last() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    let kept: Vec<String> = (FakeTable::generated("crews", 10).rows.into_iter())
        .filter(|r| r["phase"] != Wire::Text("Running".into()))
        .map(|r| match &r["id"] {
            Wire::Int(id) => id.to_string(),
            id => panic!("{id:?}"),
        })
        .collect();
    assert!(!kept.is_empty() && kept.len() < 10, "{kept:?}");
    let phase = host.column("Phase");
    assert!(host.table.open_menu(&host.grid, phase));
    host.until("the checklist", |h| h.table.menu_view(&h.grid).is_some_and(|v| v.listed));
    let view = host.table.menu_view(&host.grid).unwrap();
    let running = view.values.iter().position(|v| v.label == "Running").expect("Running is listed");
    host.table.menu_tick(&mut host.grid, running + 1);
    host.until("the rows kept", |h| h.ids() == kept && h.table.status().is_none());
    // The request reaches the fake on the watch's own thread.
    let deadline = Instant::now() + WAIT;
    while !fake.requests().last().is_some_and(|r| r.target.contains("&where=")) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let last = fake.requests().pop().unwrap().target;
    assert!(last.ends_with("&where=%21has%28phase%29%20%7C%7C%20%21%28phase%20in%20%5B%22Running%22%5D%29"), "{last}");
    host.until("the rows kept, from the server", |h| h.ids() == kept && h.table.status().is_none());
    // A change makes the fake write to every watch, and drop those whose
    // reader went.
    while fake.watches() != 1 && Instant::now() < deadline {
        fake.push(Step::Upsert { table: "crews".into(), row: row(42, "late") });
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fake.watches(), 1, "the watches before were dropped");
}

/// A link written from its parts, each percent-encoded as a server would.
fn written(endpoint: &Endpoint, table: &str, namespace: Option<&str>, wheres: &[String]) -> String {
    fn encode(text: &str) -> String {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    let base = match endpoint {
        Endpoint::Tcp(base) => base.clone(),
        Endpoint::Unix(path) => format!("http+unix://{}", encode(&path.to_string_lossy())),
        Endpoint::Pipe(_) | Endpoint::Open(_) => unreachable!("a link names neither"),
    };
    let mut query: Vec<String> = namespace.map(|n| format!("namespace={}", encode(n))).into_iter().collect();
    query.extend(wheres.iter().map(|w| format!("where={}", encode(w))));
    let query = if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) };
    format!("{base}/tables/{}{query}", encode(table))
}

#[hegel::test(test_cases = 200)]
fn a_link_parses_back_to_what_wrote_it(tc: hegel::TestCase) {
    use hegel::generators::{self as gs, Generator};
    let text = || gs::text().min_size(1).max_size(12);
    let endpoint = if tc.draw(gs::booleans()) {
        let port = tc.draw(gs::integers::<u16>());
        let prefix = tc.draw(gs::sampled_from(vec!["", "/api", "/v1/fleet"]));
        Endpoint::Tcp(format!("http://127.0.0.1:{port}{prefix}"))
    } else {
        Endpoint::Unix(PathBuf::from(format!("/tmp/{}", tc.draw(text()))))
    };
    let table = tc.draw(text().filter(|t: &String| !t.contains('/')));
    let namespace = tc.draw(gs::optional(text()));
    let wheres = tc.draw(gs::vecs(text()).max_size(3));
    let ServedLink { endpoint: read, link } =
        ServedLink::parse(&written(&endpoint, &table, namespace.as_deref(), &wheres)).expect("parses");
    assert_eq!(read, endpoint);
    assert_eq!(link.table, table);
    assert_eq!(link.namespace, namespace.unwrap_or_else(|| "default".into()));
    assert_eq!(link.wheres, wheres);
}

#[test]
fn what_is_no_table_link_parses_to_nothing() {
    for text in [
        "records",
        "https://example.com/tables/crews",
        "http:///tables/crews",
        "http://host/crews",
        "http://host/tables/",
        "http://host/tables/a/b",
        "http+unix:///tables/crews",
        "http://host/tables/%zz",
        "http://host/tables/crews%2",
        "http://host/tables/%ff",
        "http://host/tables/crews?where=%e2%82",
    ] {
        assert_eq!(ServedLink::parse(text), None, "{text}");
    }
}

#[test]
fn a_plus_in_a_query_is_a_space_and_an_escaped_one_is_a_plus() {
    let link = ServedLink::parse("http://host/tables/crews?where=a+%3E+1&where=b%2Bc").expect("parses").link;
    assert_eq!(link.wheres, ["a > 1", "b+c"]);
}

#[test]
fn a_copy_takes_the_dates_and_units_as_drawn() {
    use binnacle_core::{Action, FocusStep};
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    let (started, load) = (host.column("Started"), host.column("Load"));
    let rows: Vec<Key> = host.grid.snapshot().strip(Axis::Rows).iter().filter_map(|r| r.key).collect();
    host.grid.set_focus(rows[1], started);
    host.frame();
    host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: true, extend: true });
    host.grid.action(Action::MoveFocus { axis: Axis::Cols, by: FocusStep::Item, forward: true, extend: true });
    host.frame();

    host.grid.action(Action::Copy);
    host.frame();
    let copied = host.table.take_copy().expect("a copy");
    let drawn = |h: &Host, r: Key| format!("{}\t{}", h.table.cell(r, started).text, h.table.cell(r, load).text);
    assert_eq!(copied, format!("{}\n{}", drawn(&host, rows[1]), drawn(&host, rows[2])));
    // Not the wire's values: an RFC 3339 time and a bare number.
    let lines: Vec<(&str, &str)> = copied.lines().filter_map(|l| l.split_once('\t')).collect();
    assert_eq!(lines.iter().map(|l| l.1).collect::<Vec<_>>(), ["3.7%", "7.4%"]);
    assert!(lines.iter().all(|l| !l.0.is_empty() && !l.0.contains(':')), "{copied}");
}

#[test]
fn grouped_rows_copy_led_by_their_labels() {
    use binnacle_core::{Action, Grouping, Level, Placement};
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    let phase = host.column("Phase");
    let mut grouping = Grouping::rows_by(phase);
    grouping.row_levels = vec![Level::Field { field: phase, subtotal: Placement::After, bucket: None }];
    grouping.rows.grand_total = Placement::After;
    let spec = host.grid.applied_view().clone().with_grouping(Some(grouping));
    host.grid.request_view(spec);
    host.frame();
    host.grid.action(Action::SelectAll);
    host.grid.action(Action::Copy);
    host.frame();
    let copied = host.table.take_copy().expect("a copy");
    // A Summary Item's row leads with its label, a Leaf's with its number,
    // as the row header band draws them.
    let lines: Vec<Vec<&str>> = copied.lines().map(|l| l.split('\t').collect()).collect();
    let summaries: Vec<&str> = lines.iter().map(|l| l[0]).filter(|l| l.parse::<u64>().is_err()).collect();
    let phases = ["(null)", "Done", "Pending", "Running", "Stalled"];
    let want: Vec<String> = (phases.iter()).flat_map(|p| [p.to_string(), format!("{p} total")]).chain(["Grand total".to_owned()]).collect();
    let mut sorted = summaries.clone();
    sorted.sort_by_key(|l| want.iter().position(|w| w == l));
    assert_eq!(sorted, want, "{copied}");
    assert_eq!(lines.len(), want.len() + 10, "and the ten rows");
    for (i, line) in lines.iter().enumerate() {
        match phases.contains(&line[0]) {
            // Its Subtotal draws the figures, so the Group Item copies none.
            true => assert!(line[1..].iter().all(|c| c.is_empty()), "line {i} of {copied}"),
            false => assert!(summaries.contains(&line[0]) || line[0] == (i + 1).to_string(), "line {i} of {copied}"),
        }
    }
}

/// flotillad restarts without the column a person filtered by: the rows
/// follow, and the filter is said not to apply (wheelhouse#994).
#[test]
fn a_filter_on_a_column_a_restart_removed_is_not_applied_and_the_rows_follow() {
    let fake = fake();
    let mut host = Host::open(&link(&fake, "crews"));
    host.until("the rows", |h| h.ids().len() == 10);
    let phase = host.column("Phase");
    let running = Condition::one_of(phase, vec![Listed::Text("Running".into())]).not(true);
    host.grid.add_condition(Axis::Rows, running.clone());
    host.until("the rows kept", |h| h.ids().len() < 10 && h.table.status().is_none());
    fake.push(Step::End);
    fake.push(Step::RemoveField { table: "crews".into(), name: "phase".into() });
    fake.push(Step::Delete { table: "crews".into(), key: vec![Wire::Int(3.into())] });
    host.until("every row there is", |h| h.ids().len() == 9 && !h.headers().contains(&"Phase".to_owned()));
    let says = "The filter on phase isn't applied: the table no longer has that column";
    host.until("the filter not applied", |h| h.table.status().as_deref() == Some(says));
    assert_eq!(host.grid.snapshot().conditions(Axis::Rows), [(running, ConditionState::NotApplied)]);
    fake.push(Step::Upsert { table: "crews".into(), row: row(42, "late") });
    host.until("a change since", |h| h.ids().len() == 10);
}
