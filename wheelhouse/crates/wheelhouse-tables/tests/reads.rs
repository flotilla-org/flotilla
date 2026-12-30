//! A table and a provider over a connection the test holds: what each asks
//! for, what it does with what comes, and the dates it draws, with no
//! socket, thread or clock.
mod support;

use std::time::Duration;

use binnacle_core::{Action, Axis, Edge, Grid, Key, Viewport};
use binnacle_described::{decode_json_line, Event, HostRequest, Message, VerbRequest};
use binnacle_format::Timestamp;
use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::Sidebar;
use wheelhouse_tables::{Acting, Ask, Came, Convoy, Link, Metrics, Provider, Reads, Refused, Slot, StateRead, Subject, Table, Ticket};

const METRICS: Metrics = Metrics { line: 20.0, digit: 8.0 };
const HOUR: i64 = 3600;

fn random() -> [u8; 16] {
    [7; 16]
}

fn message(json: Json) -> Came {
    Came::Event(Event::Message(decode_json_line(json.to_string().as_bytes()).expect("a message")))
}

/// A whole table, as a watch opens it.
fn opened(schema: Json, rows: Vec<Json>) -> Vec<Came> {
    let mut all = vec![message(json!({"type": "table", "schema": schema})), message(json!({"type": "rows", "rows": rows}))];
    all.push(Came::Event(Event::Message(Message::Synced { sequence: Some(1) })));
    all
}

fn asks(reads: &mut impl Reads) -> Vec<(Slot, Ask)> {
    std::iter::from_fn(|| reads.poll_ask()).collect()
}

/// The slot each table is watched in.
fn watch_of(asks: &[(Slot, Ask)], table: &str) -> Slot {
    let found = asks.iter().rev().find(|(_, ask)| matches!(ask, Ask::Watch(HostRequest::OpenWatch(watch)) if watch.table == table));
    found.unwrap_or_else(|| panic!("no watch of {table} in {asks:?}")).0
}

fn give(reads: &mut impl Reads, slot: Slot, all: Vec<Came>) {
    all.into_iter().for_each(|came| reads.receive(slot, came));
}

fn verb_run(asks: Vec<(Slot, Ask)>) -> (Slot, VerbRequest) {
    let runs = asks.into_iter().filter_map(|(slot, ask)| match ask {
        Ask::Invoke(HostRequest::InvokeVerb(run)) => Some((slot, run)),
        _ => None,
    });
    let [run] = <[_; 1]>::try_from(runs.collect::<Vec<_>>()).expect("one run");
    run
}

fn frame(table: &mut Table, grid: &mut Grid, at: i64) -> Option<Duration> {
    table.pump(grid, |_| {});
    let wake = table.tick(grid, Duration::from_secs(at as u64), Timestamp::from_unix_nanos(i128::from(at) * 1_000_000_000));
    table.pump(grid, |_| {});
    table.fill(grid, Viewport::new(2000.0, 2000.0));
    wake
}

fn text_under(table: &Table, grid: &mut Grid, header: &str) -> String {
    let snapshot = grid.snapshot();
    let mut cols = snapshot.pinned(Axis::Cols, Edge::Leading).iter().chain(snapshot.strip(Axis::Cols)).filter_map(|c| c.key);
    let col = cols.find(|&key| table.header(Axis::Cols, key, 0) == header).expect(header);
    let row: Key = snapshot.strip(Axis::Rows).iter().find_map(|r| r.key).expect("a row");
    table.cell(row, col).text
}

#[test]
fn a_table_draws_its_dates_at_the_time_it_is_given_and_runs_its_rows_verbs() {
    let link = Link::subscribed("flotilla:/tables/boats?namespace=harbour", "person:me").unwrap();
    let (mut table, mut grid) = Table::open_described(&link, METRICS, 0, random);
    frame(&mut table, &mut grid, HOUR);
    let first = asks(&mut table);
    let rows = watch_of(&first, "boats");

    let schema = json!({"fields": [
        {"name": "name", "type": "string", "title": "Name"},
        {"name": "address", "type": "string"},
        {"name": "since", "type": "datetime", "title": "Since", "roles": ["time"]},
    ], "primaryKey": ["name"], "subject": {"kind": "boat", "field": "address"}});
    give(&mut table, rows, opened(schema, vec![json!({"name": "a", "address": "boat:a", "since": "1970-01-01T00:00:00Z"})]));
    let verbs = json!({"fields": [
        {"name": "name", "type": "string"}, {"name": "subject", "type": "string"}, {"name": "label", "type": "string"},
        {"name": "default", "type": "boolean"}, {"name": "effect", "type": "string"}, {"name": "idempotent", "type": "boolean"},
        {"name": "picks", "type": "string"}, {"name": "when", "type": "array", "items": {"type": "string"}},
        {"name": "reads", "type": "array", "items": {"type": "string"}}, {"name": "source", "type": "string"},
    ], "primaryKey": ["name"]});
    let launch = json!({"name": "boat.launch", "subject": "boat", "label": "Launch", "default": true, "effect": "write",
        "idempotent": true, "picks": "one", "when": [], "reads": [], "source": "builtin"});
    give(&mut table, watch_of(&first, "verbs"), opened(verbs, vec![launch]));
    let params = json!({"fields": [
        {"name": "verb", "type": "string"}, {"name": "name", "type": "string"}, {"name": "label", "type": "string"},
        {"name": "type", "type": "string"}, {"name": "required", "type": "boolean"},
    ], "primaryKey": ["verb", "name"]});
    give(&mut table, watch_of(&first, "verbs_params"), opened(params, vec![]));

    let wake = frame(&mut table, &mut grid, HOUR).expect("its dates change by themselves");
    frame(&mut table, &mut grid, HOUR);
    let hour_old = text_under(&table, &mut grid, "Since");
    let before = table.revision();
    frame(&mut table, &mut grid, HOUR + wake.as_secs() as i64);
    assert!(table.revision() > before, "a host reads the text again when it said");
    frame(&mut table, &mut grid, 3 * HOUR);
    let older = text_under(&table, &mut grid, "Since");
    assert!(hour_old.contains('1') && older.contains('3') && hour_old != older, "{hour_old:?}, then {older:?}");

    table.select("boat:a");
    table.poll_selection(&mut grid);
    grid.action(Action::Cancel);
    frame(&mut table, &mut grid, 3 * HOUR);
    asks(&mut table);
    let press = table.acts().buttons.iter().position(|button| button.label == "Launch").expect("Launch is offered");
    table.press(&mut grid, press, "").expect("it runs");
    let (slot, run) = verb_run(asks(&mut table));
    assert_eq!((run.name.as_str(), run.subjects.as_slice()), ("boat.launch", ["boat:a".to_owned()].as_slice()));
    assert!(matches!(table.acting(&mut grid), Acting::Pending));
    // Pressed twice, it is sent once.
    assert!(table.press(&mut grid, press, "").is_err());
    assert_eq!(asks(&mut table), []);
    let body = json!({"invocation": run.invocation, "outcomes": [{"subject": "boat:a", "status": "refused", "reason": "it leaks"}]});
    let answer = Event::Answered { invocation: run.invocation, status: 200, body: body.to_string().into_bytes() };
    table.receive(slot, Came::Event(answer));
    frame(&mut table, &mut grid, 3 * HOUR);
    assert!(matches!(table.acting(&mut grid), Acting::Failed(why) if why.contains("it leaks")));
    table.press(&mut grid, press, "").expect("it can be tried again");
}

// A listing that is none is said, where the page would else wait for ever.
#[test]
fn a_provider_says_its_listing_cannot_be_read() {
    let mut provider = Provider::new(random);
    let (listing, _) = asks(&mut provider)[0];
    provider.receive(listing, Came::Read(b"<html>".to_vec()));
    provider.poll();
    assert!(provider.status().is_some() && !provider.connected());
    provider.receive(listing, Came::Read(br#"{"kinds": []}"#.to_vec()));
    provider.poll();
    assert_eq!(provider.status(), None);
}

#[test]
fn a_provider_watches_what_is_listed_and_says_what_came_of_a_run() {
    let mut provider = Provider::new(random);
    let mut sidebar = Sidebar::new(TEMPLATE).unwrap();
    let reads = asks(&mut provider);
    let read = |path: &str| reads.iter().find(|(_, ask)| *ask == Ask::Read(path.into(), Duration::ZERO)).expect(path).0;
    let listed = json!({"kinds": [
        {"kind": "Project", "root": "projects", "tables": ["projects"], "subjects": ["projects"]},
        {"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"]},
    ]});
    provider.receive(read("/tables"), Came::Read(listed.to_string().into_bytes()));
    provider.receive(read("/"), Came::Read(json!({"person": "person:me"}).to_string().into_bytes()));
    sidebar.apply(1, PROVIDER, provider.poll()).unwrap();
    assert!(provider.link("flotilla:/tables/convoys?reader=to").is_some_and(|link| link.wheres == [r#"to == "person:me""#]));

    let watches = asks(&mut provider);
    give(&mut provider, watch_of(&watches, "projects"), opened(description("projects"), vec![project("wheelhouse", "Wheelhouse")]));
    provider.poll().into_iter().for_each(|patch| drop(sidebar.apply(1, PROVIDER, vec![patch])));
    assert!(!provider.connected(), "the convoys haven't come");
    let rows = vec![convoy("c1", "wheelhouse", "coder", "Active")];
    give(&mut provider, watch_of(&watches, "convoys"), opened(description("convoys"), rows));
    sidebar.apply(1, PROVIDER, provider.poll()).unwrap();
    assert!(provider.connected());
    assert_eq!(shown(&sidebar), tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder")]));

    let ticket = Ticket { window: 1, request: 2 };
    let subject = Subject { kind: "convoy".into(), address: "project:wheelhouse/convoy:c1".into() };
    provider.run(ticket, "convoy.dismiss", subject, "done with");
    let (slot, run) = verb_run(asks(&mut provider));
    provider.receive(slot, Came::Event(Event::Lost { invocation: run.invocation, why: "it closed".into() }));
    provider.poll();
    let [answer] = <[_; 1]>::try_from(provider.answers()).expect("one answer");
    assert_eq!((answer.ticket, answer.outcome), (ticket, Err("no answer came from the fleet (it closed)".into())));
}

/// A subject that has retired is in no listing: its state is read from its
/// row by its address, from the table that states its kind.
#[test]
fn a_provider_reads_a_subjects_state_by_its_address() {
    let mut provider = Provider::new(random);
    let listing = asks(&mut provider)[0].0;
    let listed = json!({"kinds": [{"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"]}]});
    provider.receive(listing, Came::Read(listed.to_string().into_bytes()));
    provider.poll();
    let watch = watch_of(&asks(&mut provider), "convoys");
    give(&mut provider, watch, opened(description("convoys"), vec![]));
    provider.poll();
    asks(&mut provider);

    let subject = Subject { kind: "convoy".into(), address: "project:wheelhouse/convoy:c1".into() };
    let answered = |rows: Vec<Json>| {
        let lines = [json!({"type": "table", "schema": description("convoys")}), json!({"type": "rows", "rows": rows})];
        Came::Read(lines.map(|line| format!("{line}\n")).concat().into_bytes())
    };
    let refused = Came::Refused(Refused { status: 404, why: "no".into() });
    let cases = [
        (answered(vec![convoy("c1", "wheelhouse", "coder", "Landed")]), Some(("Landed", "coder"))),
        (answered(vec![]), None),
        (Came::Read(b"<html>".to_vec()), None),
        (refused, None),
    ];
    for (request, (came, said)) in cases.into_iter().enumerate() {
        let ticket = Ticket { window: 1, request: request as u64 };
        provider.read_state(ticket, &subject);
        let asked = asks(&mut provider);
        let [(slot, Ask::Read(path, Duration::ZERO))] = asked.as_slice() else { panic!("{asked:?}") };
        assert_eq!(
            path,
            "/tables/convoys/rows?format=jsonl&namespace=flotilla&where=address%20%3D%3D%20%22project%3Awheelhouse%2Fconvoy%3Ac1%22"
        );
        let closed = if matches!(came, Came::Refused(_)) { vec![(*slot, Ask::Close)] } else { vec![] };
        provider.receive(*slot, came);
        provider.poll();
        assert_eq!(asks(&mut provider), closed, "a refused read isn't asked again");
        assert_eq!(
            provider.states(),
            [StateRead { ticket, state: said.map(|(state, _)| state.into()), title: said.map(|(_, title)| title.into()), convoy: None }]
        );
    }
    // No table states a kind it hasn't: nothing is asked.
    let ticket = Ticket { window: 1, request: 9 };
    provider.read_state(ticket, &Subject { kind: "vessel".into(), address: "vessel:v".into() });
    assert_eq!((asks(&mut provider), provider.states()), (vec![], vec![StateRead { ticket, state: None, title: None, convoy: None }]));
}

/// A convoy that has retired is named by its row, and its crew by their
/// launches, which stay: the last in each role.
#[test]
fn a_provider_reads_who_worked_in_a_convoy_that_retired() {
    let mut provider = Provider::new(random);
    let listing = asks(&mut provider)[0].0;
    let listed = json!({"kinds": [
        {"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"]},
        {"kind": "TerminalSession", "root": "terminal_session", "tables": ["terminal_session"], "facets": ["terminal_session"]},
    ]});
    provider.receive(listing, Came::Read(listed.to_string().into_bytes()));
    provider.poll();
    let watch = watch_of(&asks(&mut provider), "convoys");
    give(&mut provider, watch, opened(description("convoys"), vec![]));
    provider.poll();
    asks(&mut provider);

    let answered = |table: &str, rows: Vec<Json>| {
        let lines = [json!({"type": "table", "schema": description(table)}), json!({"type": "rows", "rows": rows})];
        Came::Read(lines.map(|line| format!("{line}\n")).concat().into_bytes())
    };
    let ticket = Ticket { window: 0, request: 3 };
    provider.read_state(ticket, &Subject { kind: "convoy".into(), address: "project:wheelhouse/convoy:coder".into() });
    let slot = asks(&mut provider)[0].0;
    let mut row = convoy("fix#8", "wheelhouse", "coder", "Landed");
    row["home"] = json!("feta");
    provider.receive(slot, answered("convoys", vec![row]));
    provider.poll();
    let [read] = <[_; 1]>::try_from(provider.states()).unwrap();
    let named = Convoy { home: "feta".into(), name: "fix#8".into() };
    assert_eq!(read.convoy.as_ref(), Some(&named));

    provider.read_crew(ticket, &named);
    let asked = asks(&mut provider);
    let [(slot, Ask::Read(path, Duration::ZERO))] = asked.as_slice() else { panic!("{asked:?}") };
    let query = "format=jsonl&namespace=flotilla&columns=agent_session,role&where=convoy%20%3D%3D%20%22fix%238%22";
    assert_eq!(path, &format!("/tables/terminal_session/rows?{query}"));
    let launch = |role: &str, session: Option<&str>| json!({"role": role, "agent_session": session, "convoy": "fix#8"});
    let rows = [("coder", Some("c#9")), ("coder", Some("c#11")), ("reviewer", Some("r#10")), ("dev", None)];
    provider.receive(*slot, answered("terminal_session", rows.map(|(role, session)| launch(role, session)).into()));
    provider.poll();
    let [read] = <[_; 1]>::try_from(provider.crews()).unwrap();
    let session = |role: &str, name: &str| format!("host:feta/convoy:fix%238/role:{role}/session:{name}");
    let (coder, reviewer) = (session("coder", "c%2311"), session("reviewer", "r%2310"));
    let found: Vec<_> = read.crew.sessions.iter().map(|member| (member.label.as_str(), member.address.as_str(), member.running)).collect();
    assert_eq!((read.ticket, found), (ticket, vec![("coder", coder.as_str(), false), ("reviewer", &reviewer, false)]));
    assert_eq!(read.crew.newest.map(|member| member.address).as_ref(), Some(&coder));
    assert_eq!(Convoy::of_session(&coder), Some(named));
}
