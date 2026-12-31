//! What a table has selected, as a View that follows it is told
//! (docs/core/sidebar-design/following-panels.md).
#[path = "support/served.rs"]
mod served;

use std::sync::Arc;

use binnacle_core::{Action, Axis, Edge, FocusStep, SortColumn, SortSpec, ViewSpec};
use binnacle_described::{encoded, Listing, Row, Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{fetch, FakeTable, FakeTables, Running, Step};
use serde_json::json;
use served::{convoy, convoys, server, Host};
use wheelhouse_tables::Link;
use wheelhouse_tables_http::ServedLink;

fn address(name: &str) -> String {
    format!("project:p/convoy:{name}")
}

/// Convoys a, b and c, the row of `focus` selected.
fn open(focus: &str) -> (binnacle_testkit::fake_tables::Running, Host) {
    let fake = server(convoys().with_rows(["a", "b", "c"].map(|name| convoy(name, "Running", "Under way")).to_vec()));
    let mut host = Host::open(&fake, "convoys");
    host.table.select(&address(focus));
    host.until("the selected row", |h| polled(h) && h.table.selected().is_some());
    (fake, host)
}

fn polled(host: &mut Host) -> bool {
    let changed = host.table.poll_selection(&mut host.grid);
    if host.table.settling() {
        host.frame();
        return host.table.poll_selection(&mut host.grid) || changed;
    }
    changed
}

fn selected(host: &Host) -> Option<String> {
    host.table.selected().map(|item| item.address.clone())
}

fn delete(name: &str) -> Step {
    Step::Delete { table: "convoys".into(), key: vec![Wire::Text(name.into())] }
}

fn down(host: &mut Host) {
    host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: true, extend: false });
    host.frame();
}

#[test]
fn a_row_is_selected_by_its_address_as_what_it_is_about() {
    let (_fake, mut host) = open("b");
    let item = host.table.selected().unwrap();
    assert_eq!((item.address.as_str(), item.title.as_str()), ("project:p/convoy:b", "b"));
    assert_eq!(item.about, [("convoy".to_owned(), address("b"))]);
    assert_eq!(item.text, "**Name** b\n\n**Status phase** Running\n\n**Message** Under way");
    host.frame();
    assert!(!polled(&mut host), "nothing changed");
    down(&mut host);
    assert!(polled(&mut host));
    assert_eq!(selected(&host), Some(address("c")));
}

// Behaviour: a change to the selected row is reported, one to another isn't.
#[test]
fn only_a_change_to_the_selected_item_is_reported() {
    let (fake, mut host) = open("b");
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("a", "Running", "Elsewhere") });
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("b", "Running", "Landed") });
    host.until("the change", polled);
    assert!(host.table.selected().unwrap().text.ends_with("Landed"));
}

// Behaviour: an item that leaves by another's doing stays selected until the
// user moves on, or chooses the row focus fell to.
#[hegel::test(test_cases = 8)]
fn an_item_that_leaves_by_itself_stays_selected(tc: hegel::TestCase) {
    let (fake, mut host) = open("b");
    fake.push(delete("b"));
    host.until("the row to leave", |h| {
        assert!(!polled(h), "still the item it was");
        h.grid.snapshot().count(Axis::Rows) == 2
    });
    host.frame();
    assert!(!polled(&mut host));
    assert_eq!(selected(&host), Some(address("b")));
    if tc.draw(hegel::generators::booleans()) {
        host.table.choose();
        assert!(polled(&mut host));
        assert_eq!(selected(&host), Some(address("c")));
    } else {
        host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: false, extend: false });
        host.frame();
        assert!(polled(&mut host));
        assert_eq!(selected(&host), Some(address("a")));
    }
}

// Behaviour: once an item dealt with here leaves, the one now in its place
// is selected, else the one before, else nothing.
#[test]
fn after_an_item_is_dealt_with_the_next_is_selected() {
    let (fake, mut host) = open("b");
    for (gone, next) in [("b", Some("c")), ("c", Some("a")), ("a", None)] {
        host.until("the verbs", |h| h.table.act("convoy.land", &[], &mut h.grid));
        fake.push(delete(gone));
        host.until("the next", polled);
        assert_eq!(selected(&host), next.map(address), "after {gone}");
    }
}

/// Quays, and the berths at them: a server's own names, none of them known
/// here. A berth's `quay` is a quay's `code`.
// Behaviour: a table narrowed by a variable shows the rows of what it holds,
// and every row while it holds nothing, sorted as the person sorted it and
// with what they selected still selected.
#[test]
fn a_table_is_narrowed_by_a_variable_in_place() {
    let rows =
        [("a", "Running"), ("b", "Landing"), ("c", "Running"), ("d", "Failed")].map(|(name, phase)| convoy(name, phase, "")).to_vec();
    let fake = server(convoys().with_rows(rows));
    let scope = encoded(r#"status.phase == bind.phase && name != "c""#);
    let url = format!("{}/tables/convoys?namespace=flotilla&scope={scope}", fake.url().unwrap());
    let mut host = Host::open_link(&ServedLink::parse(&url).unwrap());
    host.table.select(&address("b"));
    host.until("the rows no variable narrows", |h| polled(h) && h.grid.snapshot().count(Axis::Rows) == 3);
    let name = host.grid.snapshot().pinned(Axis::Cols, Edge::Leading)[0].key.unwrap();
    host.grid.request_view(ViewSpec::default().with_sort(Axis::Rows, SortSpec::new(vec![SortColumn::descending(name)])));
    host.frame();
    host.frame();
    let shown = |h: &mut Host| -> Vec<String> {
        let rows: Vec<_> = h.grid.snapshot().strip(Axis::Rows).iter().filter_map(|row| row.key).collect();
        rows.into_iter().map(|row| h.table.cell(row, name).text).collect()
    };
    assert_eq!(shown(&mut host), ["d", "b", "a"]);
    // The row chosen goes, focus falls twice, and the row comes back beside
    // the one focus fell to, then alone.
    let all = vec!["d", "b", "a"];
    for (phase, narrowed) in [
        (Some("Running"), vec!["a"]),
        (Some("Failed"), vec!["d"]),
        (None, all.clone()),
        (Some("Running"), vec!["a"]),
        (Some("Landing"), vec!["b"]),
        (None, all),
    ] {
        host.table.bind(|name| phase.filter(|_| name == "phase"));
        host.until("its rows", |h| {
            assert!(!polled(h), "only a person selects");
            shown(h) == narrowed
        });
        assert_eq!(selected(&host), Some(address("b")));
    }
}

fn harbour() -> Running {
    let row =
        |fields: serde_json::Value| -> Row { fields.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Wire::from_json(v))).collect() };
    let quays = json!({
        "fields": [
            {"name": "code", "type": "string", "whereOperators": ["=="]},
            {"name": "title", "type": "string", "title": "Title", "roles": ["caption"]},
            {"name": "waterDepth", "type": "integer"},
            {"name": "survey", "type": "object"},
        ],
        "primaryKey": ["code"],
    });
    let berths = json!({
        "fields": [
            {"name": "number", "type": "integer"},
            {"name": "quay", "type": "string", "whereOperators": ["=="]},
        ],
        "primaryKey": ["number"],
        "foreignKeys": [{"fields": ["quay"], "reference": {"resource": "quays", "fields": ["code"]}}],
    });
    let quay = |code: &str, title: &str| row(json!({"code": code, "title": title, "waterDepth": 9, "survey": {"by": "hand"}}));
    let berth = |number: u32, quay: Option<&str>| row(json!({"number": number, "quay": quay}));
    let table = |name: &str, schema: serde_json::Value| FakeTable::new(name, Schema::from_json(&schema).unwrap());
    FakeTables::new()
        .table(table("quays", quays).with_rows(vec![quay("n/1", "North (old)")]).saying("Quays", "Where ships tie up."))
        .table(table("berths", berths).with_rows(vec![berth(1, Some("n/1")), berth(2, None)]))
        .start()
        .expect("the fake starts")
}

/// The table `link` names, as a provider that has read the listing has it.
fn follow(fake: &Running, link: &str) -> Host {
    let listing = Listing::from_json_bytes(&fetch(fake.addr(), "/tables", &[]).unwrap().body).unwrap();
    let link = Link { listing: Arc::new(listing), ..Link::subscribed(link, "person:me").expect("a subscribed link") };
    Host::open_link(&ServedLink { endpoint: Endpoint::Tcp(fake.url().unwrap()), link })
}

/// What the first row says, once it is selected.
fn first(host: &mut Host) -> String {
    host.focus_first();
    host.until("the first row selected", |h| polled(h) || h.table.selected().is_some());
    host.table.selected().unwrap().text.clone()
}

/// The targets of the Markdown links in `text`.
fn targets(text: &str) -> Vec<&str> {
    text.split("](").skip(1).map(|rest| rest.split(')').next().unwrap()).collect()
}

// Behaviour: a row says its fields and links to the rows it is joined to, in
// either direction, and following a link shows just those.
#[test]
fn a_row_links_to_the_rows_it_is_joined_to_either_way() {
    let fake = harbour();
    let mut quays = follow(&fake, "flotilla:/tables/quays?namespace=flotilla");
    let text = first(&mut quays);
    assert_eq!(
        text,
        "**Title** North \\(old\\)\n\n**Water depth** 9\n\n**Linked**\n\n- [Berths](flotilla:/tables/berths?namespace=flotilla&where=quay%20%3D%3D%20%22n%2F1%22)"
    );
    let mut berths = follow(&fake, targets(&text)[0]);
    let text = first(&mut berths);
    assert_eq!(berths.grid.snapshot().count(Axis::Rows), 1, "the berth at no quay is left out");
    assert!(text.starts_with("**Number** 1\n\n**Quay** n\\/1\n\n**Linked**\n\n- [Quays\\: n\\/1]("), "{text}");
    let mut back = follow(&fake, targets(&text)[0]);
    first(&mut back);
    assert_eq!(back.table.selected().unwrap().title, "North (old)");
}

// Behaviour: a row that names nothing links to nothing.
#[test]
fn a_row_with_no_links_says_only_its_fields() {
    let fake = harbour();
    let mut berths = follow(&fake, "flotilla:/tables/berths?namespace=flotilla&where=number%20%3D%3D%202");
    assert!(targets(&first(&mut berths)).is_empty());
}

// Behaviour: a link to a row that has gone shows no rows, not every row.
#[test]
fn a_link_to_a_row_that_has_gone_shows_none() {
    let fake = harbour();
    let mut berths = follow(&fake, "flotilla:/tables/berths?namespace=flotilla");
    let text = first(&mut berths);
    fake.push(Step::Delete { table: "quays".into(), key: vec![Wire::Text("n/1".into())] });
    let mut quays = follow(&fake, targets(&text)[0]);
    quays.until("an answer", |h| h.table.status().is_none());
    assert_eq!(quays.grid.snapshot().count(Axis::Rows), 0);
}

/// Tables as flotillad describes them, recorded from one (their rows too).
fn flotilla() -> Running {
    let recorded: serde_json::Value = serde_json::from_str(include_str!("data/flotilla-tables.json")).unwrap();
    let tables = recorded.as_object().unwrap().iter().map(|(name, table)| {
        let rows = table["rows"].as_array().unwrap().iter();
        let rows = rows.map(|row| row.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Wire::from_json(v))).collect());
        FakeTable::new(name, Schema::from_json(&table["schema"]).unwrap()).with_rows(rows.collect())
    });
    tables.fold(FakeTables::new(), FakeTables::table).start().expect("the fake starts")
}

// Behaviour: real tables lead to one another by what they declare, whether a
// name joins them or a home and a name do. Nothing names either pair.
#[test]
fn flotillas_own_tables_lead_to_each_other_and_back() {
    let fake = flotilla();
    for (from, to) in [("projects", "convoys"), ("clone", "checkout")] {
        let mut host = follow(&fake, &format!("flotilla:/tables/{from}?namespace=flotilla"));
        let text = first(&mut host);
        let mut there = follow(&fake, targets(&text).into_iter().find(|link| link.contains(&format!("/{to}?"))).expect(&text));
        let back = first(&mut there);
        assert_eq!(there.table.status(), None, "{from} to {to}");
        let mut again = follow(&fake, targets(&back).into_iter().find(|link| link.contains(&format!("/{from}?"))).expect(&back));
        assert_eq!(first(&mut again), text, "{to} back to {from}");
        assert_eq!(again.grid.snapshot().count(Axis::Rows), 1);
    }
}

// Behaviour: a row without its table's first caption is titled by the next.
#[test]
fn a_row_is_titled_by_the_caption_it_has() {
    let fake = flotilla();
    let mut convoys = follow(&fake, "flotilla:/tables/convoys?namespace=flotilla");
    first(&mut convoys);
    // `spec.title` is null, `spec.role` isn't.
    assert_eq!(convoys.table.selected().unwrap().title, "ours");
    assert!(!convoys.table.selected().unwrap().text.contains('∅'));
}
