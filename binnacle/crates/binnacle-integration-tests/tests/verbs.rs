//! End to end: a server's verbs behind the fake table server, over HTTP.
//! The `verbs` and `verbs_params` fixtures follow flotillad's layout; each
//! row's menu offers its subject kind's verbs, and invoking one posts it,
//! marks its targets and reads back each subject's outcome.

mod support;
#[path = "support/transport.rs"]
mod transport;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use binnacle_core::{Action, ActionMark, Effect, Key, ParamValue};
use binnacle_described::{
    DescribedSource, HostRequest, Listing, Message, Row, Schema, Scope, Verbs, Wire,
};
use binnacle_described_http::{Blocking, Endpoint, Event, Options};
use binnacle_testkit::Scenario;
use binnacle_testkit::fake_tables::{
    Addr, FakeTable, FakeTables, Request, Response, Running, Step, fetch, send,
};
use rigging_verbs::wire::Invocation;
use serde_json::json;
use support::{Table, VIEWPORT, column_down, feed, scenario};
use transport::until_synced;

fn fixture(name: &str) -> FakeTable {
    FakeTable::from_fixture(support::path(&format!("{name}.ndjson"))).unwrap()
}

fn text(s: &str) -> Wire {
    Wire::Text(s.into())
}

fn row(name: &str, address: &str, phase: &str) -> Row {
    Row::from([
        ("name".into(), text(name)),
        ("address".into(), text(address)),
        ("status.phase".into(), text(phase)),
    ])
}

fn schema() -> Schema {
    Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string"},
            {"name": "address", "type": "string"},
            {"name": "status.phase", "type": "string", "roles": ["state"]},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap()
}

/// Convoys `a`, `c`, `d` and `e` Running and `b` Landed.
fn convoys() -> FakeTable {
    let rows = ["a", "b", "c", "d", "e"].map(|n| {
        let phase = if n == "b" { "Landed" } else { "Running" };
        row(n, &format!("convoy:{n}"), phase)
    });
    FakeTable::new("convoys", schema())
        .with_rows(rows.into())
        .with_subject("convoy", "address")
}

/// A convoy and a vessel, each row's kind its address's.
fn fleet() -> FakeTable {
    let rows = vec![
        row("x", "project:p/convoy:x", "Running"),
        row("y", "vessel:y", "Running"),
    ];
    FakeTable::new("fleet", schema())
        .with_rows(rows)
        .with_mixed_subject("address")
}

/// Vessels `v1` and `v2` of convoy `a`, and `v3` of convoy `c`.
fn vessels() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string"},
            {"name": "address", "type": "string"},
            {"name": "convoy", "type": "string"},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    let rows = [("v1", "a"), ("v2", "a"), ("v3", "c")].map(|(name, convoy)| {
        Row::from([
            ("name".into(), text(name)),
            ("address".into(), text(&format!("vessel:{name}"))),
            ("convoy".into(), text(&format!("convoy:{convoy}"))),
        ])
    });
    FakeTable::new("vessels", schema)
        .with_rows(rows.into())
        .with_subject("vessel", "address")
}

/// Notes of their own kind, each about a convoy and, but for `loose`, a
/// crew member of it.
fn notes() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string"},
            {"name": "address", "type": "string"},
            {"name": "convoy", "type": "string"},
            {"name": "subject", "type": "string"},
        ],
        "primaryKey": ["name"],
        "about": [{"kind": "convoy", "field": "convoy",
                   "fills": {"role": {"field": "subject", "segment": "role"}}}],
    }))
    .unwrap();
    let rows = [
        ("coder", "convoy:a", "convoy:a/role:co%2Fder"),
        ("tester", "convoy:a", "convoy:a/role:tester"),
        ("again", "convoy:c", "convoy:c/vessel:v/role:tester"),
        ("elsewhere", "convoy:a", "convoy:ab/role:tester"),
        ("loose", "convoy:a", "convoy:a"),
    ]
    .map(|(name, convoy, subject)| {
        Row::from([
            ("name".into(), text(name)),
            ("address".into(), text(&format!("note:{name}"))),
            ("convoy".into(), text(convoy)),
            ("subject".into(), text(subject)),
        ])
    });
    FakeTable::new("notes", schema)
        .with_rows(rows.into())
        .with_subject("note", "address")
}

fn invocation(request: &Request) -> Invocation {
    serde_json::from_slice(&request.body).unwrap()
}

fn answer(status: u16, body: serde_json::Value) -> (u16, Vec<u8>) {
    (status, serde_json::to_vec(&body).unwrap())
}

/// Abandon answers by subject: `a` done, `b` not applicable, `c`
/// refused, `d` failed. Look answers what the convoy holds. Split goes on
/// as command `c1`, which has no outcome the first time it is read and
/// names the new convoy after. Assign is done; the vessels are there to
/// pick from.
fn server(table: FakeTable) -> Running {
    let reads = Arc::new(AtomicUsize::new(0));
    FakeTables::new()
        .table(table)
        .table(vessels())
        .table(fixture("verbs"))
        .table(fixture("verbs_params"))
        .route("POST", "/verbs/convoy.abandon", |request| {
            let invocation = invocation(request);
            let outcomes: Vec<_> = (invocation.subjects.iter())
                .map(|subject| match subject.as_str() {
                    "convoy:a" => json!({"subject": subject, "status": "done"}),
                    "convoy:b" => json!({"subject": subject, "status": "not_applicable",
                                         "condition": ".status.phase != Landed"}),
                    "convoy:c" => {
                        json!({"subject": subject, "status": "refused", "reason": "policy"})
                    }
                    "convoy:e" => json!({"subject": subject, "status": "refused"}),
                    _ => json!({"subject": subject, "status": "failed", "error": "crashed"}),
                })
                .collect();
            answer(
                200,
                json!({"invocation": invocation.invocation, "outcomes": outcomes}),
            )
        })
        .route("POST", "/verbs/convoy.look", |request| {
            let invocation = invocation(request);
            let outcomes = [json!({"subject": invocation.subjects[0], "status": "done",
                                   "result": {"held": 3}})];
            answer(
                200,
                json!({"invocation": invocation.invocation, "outcomes": outcomes}),
            )
        })
        .route("POST", "/verbs/convoy.assign", |request| {
            let invocation = invocation(request);
            let outcomes: Vec<_> = (invocation.subjects.iter())
                .map(|subject| json!({"subject": subject, "status": "done"}))
                .collect();
            answer(
                200,
                json!({"invocation": invocation.invocation, "outcomes": outcomes}),
            )
        })
        .route("POST", "/verbs/convoy.split", |request| {
            let invocation = invocation(request).invocation;
            answer(202, json!({"invocation": invocation, "command": "c1"}))
        })
        .route("GET", "/v1/commands/c1", move |_| {
            let outcomes = match reads.fetch_add(1, Ordering::SeqCst) {
                0 => json!([]),
                _ => json!([{"subject": "convoy:a", "status": "done", "result": "convoy:a2"}]),
            };
            answer(200, json!({"invocation": "i", "outcomes": outcomes}))
        })
        .start()
        .unwrap()
}

/// What a host does: a watch per table, verbs posted and commands read,
/// each answer fed back.
struct Host {
    fake: Option<Running>,
    addr: Addr,
    url: String,
    watches: Vec<(String, Blocking)>,
    synced: HashSet<String>,
    effects: Vec<Effect>,
}

impl Host {
    fn new(fake: Running) -> Host {
        Host {
            addr: fake.addr().clone(),
            url: fake.url().unwrap(),
            fake: Some(fake),
            watches: Vec::new(),
            synced: HashSet::new(),
            effects: Vec::new(),
        }
    }

    fn open(&mut self, request: HostRequest) {
        let HostRequest::OpenWatch(watch) = &request else {
            panic!("{request:?}")
        };
        let table = watch.table.clone();
        let transport = Blocking::new(Options::new(Endpoint::Tcp(self.url.clone()))).unwrap();
        transport.open(request);
        self.watches.retain(|(t, _)| *t != table);
        self.watches.push((table, transport));
    }

    fn requests(&self) -> Vec<Request> {
        self.fake.as_ref().unwrap().requests()
    }

    /// Serves what `verbs` and the scenario's source ask until `done`.
    fn run(
        &mut self,
        s: &mut Scenario<Table>,
        verbs: &Verbs,
        done: impl Fn(&Host, &mut Scenario<Table>) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(self, s) {
            assert!(Instant::now() < deadline, "not done in time");
            while let Some(request) = verbs.poll_request() {
                self.open(request);
            }
            while let Some(request) = s.source.0.poll_request() {
                let (invocation, answer) = match &request {
                    HostRequest::InvokeVerb(verb) => {
                        let headers = [("content-type", "application/json")];
                        let answer = send(&self.addr, "POST", &verb.path(), &headers, &verb.body());
                        (verb.invocation.clone(), answer)
                    }
                    HostRequest::FollowCommand(command) => {
                        let answer = fetch(&self.addr, &command.path(), &[]);
                        (command.invocation.clone(), answer)
                    }
                    _ => {
                        self.open(request);
                        continue;
                    }
                };
                match answer {
                    Ok(Response { status, body, .. }) => {
                        (s.source.0).verb_answered(&mut s.grid, &invocation, status, &body)
                    }
                    Err(_) => s.source.0.verb_lost(&mut s.grid, &invocation),
                }
            }
            let events: Vec<_> = (self.watches.iter())
                .filter_map(|(t, w)| Some((t.clone(), w.recv_timeout(Duration::from_millis(5))?)))
                .collect();
            for (table, event) in events {
                let Event::Message(message) = event else {
                    continue;
                };
                if matches!(message, Message::Synced { .. }) {
                    self.synced.insert(table.clone());
                }
                match table.starts_with("verbs") {
                    true => {
                        verbs.receive(&table, message);
                        s.source.0.declare(&mut s.grid);
                    }
                    false => {
                        feed(s, message);
                    }
                }
            }
            self.effects.extend(s.effects());
        }
    }
}

fn synced(table: FakeTable) -> (Host, Scenario<Table>, Verbs) {
    let name = table.name.clone();
    let mut host = Host::new(server(table));
    let verbs = Verbs::new(Scope::new("flotilla"));
    let mut s = scenario(DescribedSource::new(name, Scope::new("flotilla")).verbs(verbs.clone()));
    host.run(&mut s, &verbs, |h, _| h.synced.len() == 3);
    (host, s, verbs)
}

fn key(s: &Scenario<Table>, name: &str) -> Key {
    s.source.0.row_key(&[text(name)]).unwrap()
}

/// The row menu's entries on row `name`, as they read; it stays open.
fn menu(s: &mut Scenario<Table>, name: &str) -> Vec<String> {
    let (row, col) = (key(s, name), s.source.0.column_key("name").unwrap());
    s.input(|g| {
        g.close_row_menu();
        g.set_focus(row, col);
        g.action(Action::OpenRowMenu);
    });
    entries(s)
}

fn entries(s: &mut Scenario<Table>) -> Vec<String> {
    let snapshot = s.frame(VIEWPORT);
    let menu = snapshot.row_menu().expect("the row menu is open");
    menu.entries.iter().map(|e| e.text()).collect()
}

fn mark(s: &mut Scenario<Table>, name: &str) -> Option<ActionMark> {
    let row = key(s, name);
    s.grid.snapshot().action_mark(row).cloned()
}

fn failed(reason: &str) -> Option<ActionMark> {
    Some(ActionMark::Failed {
        reason: reason.into(),
    })
}

fn invoke(s: &mut Scenario<Table>, verb: &str, names: &[&str]) {
    let rows: Vec<Key> = names.iter().map(|n| key(s, n)).collect();
    assert!(s.source.0.invoke(&mut s.grid, verb, &rows, &[]));
}

#[test]
fn a_table_shows_its_kinds_verbs_once_the_catalogue_syncs_and_as_it_changes() {
    let mut host = Host::new(server(convoys()));
    let verbs = Verbs::new(Scope::new("flotilla"));
    let held: Vec<_> = std::iter::from_fn(|| verbs.poll_request()).collect();
    let source = DescribedSource::new("convoys", Scope::new("flotilla")).verbs(verbs.clone());
    let mut s = scenario(source);
    host.run(&mut s, &verbs, |h, _| h.synced.contains("convoys"));
    let row = key(&s, "a");
    s.input(|g| {
        g.set_focus(row, Key(0));
        g.action(Action::OpenRowMenu);
    });
    let no_menu = s.frame(VIEWPORT).row_menu().is_none();
    assert!(no_menu, "no verbs before the catalogue syncs, so no menu");

    held.into_iter().for_each(|request| host.open(request));
    host.run(&mut s, &verbs, |h, _| h.synced.len() == 3);
    assert_eq!(menu(&mut s, "a"), ["Abandon", "Look", "Split"]);

    let hold = json!({"name": "convoy.hold", "subject": "convoy", "label": "Hold",
        "default": false, "effect": "write", "idempotent": true, "picks": "one",
        "when": [], "reads": [], "source": "builtin"});
    let row = (hold.as_object().unwrap().iter())
        .map(|(k, v)| (k.clone(), Wire::from_json(v)))
        .collect();
    let fake = host.fake.as_ref().unwrap();
    fake.push(Step::Upsert {
        table: "verbs".into(),
        row,
    });
    host.run(&mut s, &verbs, |_, s| entries(s).len() == 4);
    assert_eq!(
        entries(&mut s),
        ["Abandon", "Hold", "Look", "Split"],
        "the open menu took it"
    );
}

#[test]
fn each_row_of_a_mixed_table_takes_its_own_kinds_verbs() {
    let (_host, mut s, _verbs) = synced(fleet());
    assert_eq!(menu(&mut s, "x"), ["Abandon", "Look", "Split"]);
    assert_eq!(menu(&mut s, "y"), ["Stop"]);
}

#[test]
fn a_row_failing_a_verbs_when_greys_it_with_the_condition() {
    let (_host, mut s, _verbs) = synced(convoys());
    assert_eq!(
        menu(&mut s, "b"),
        ["Abandon (.status.phase != Landed)", "Look", "Split"]
    );
}

#[test]
fn invoking_from_the_menu_posts_the_form_and_marks_the_target_until_done() {
    let (mut host, mut s, verbs) = synced(convoys());
    menu(&mut s, "a");
    s.input(|g| {
        g.choose_row_action(0);
        g.fill_param(0, "stale");
        g.submit_params();
        g.confirm_row_action(true);
    });
    let effects = s.effects();
    let Some(Effect::ActionInvoked {
        action,
        rows,
        values,
    }) = effects.last()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(
        values,
        &[("reason".to_string(), ParamValue::Text("stale".into()))]
    );
    assert!(s.source.0.invoke(&mut s.grid, action, rows, values));
    let pending = Some(ActionMark::Pending { progress: None });
    assert_eq!(mark(&mut s, "a"), pending);

    host.run(&mut s, &verbs, |_, s| mark(s, "a").is_none());
    let posted = host
        .requests()
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    let posted = invocation(&posted);
    assert_eq!(posted.subjects, ["convoy:a"]);
    assert_eq!(
        posted.params,
        *json!({"reason": "stale"}).as_object().unwrap()
    );
}

#[test]
fn each_outcome_but_done_marks_its_target_failed_with_why_or_its_status() {
    let (mut host, mut s, verbs) = synced(convoys());
    invoke(&mut s, "convoy.abandon", &["a", "b", "c", "d", "e"]);
    host.run(&mut s, &verbs, |_, s| {
        mark(s, "e").is_some_and(|m| m != ActionMark::Pending { progress: None })
    });
    assert_eq!(
        ["a", "b", "c", "d", "e"].map(|n| mark(&mut s, n)),
        [
            None,
            failed(".status.phase != Landed"),
            failed("policy"),
            failed("crashed"),
            failed("refused"),
        ]
    );
}

#[test]
fn a_202_is_followed_through_its_command_until_the_result_names_a_subject_to_open() {
    let (mut host, mut s, verbs) = synced(convoys());
    invoke(&mut s, "convoy.split", &["a"]);
    host.run(&mut s, &verbs, |h, _| !h.effects.is_empty());
    assert_eq!(
        host.effects,
        [Effect::Opened {
            subject: "convoy:a2".into()
        }]
    );
    assert_eq!(mark(&mut s, "a"), None);
    let follows = host
        .requests()
        .iter()
        .filter(|r| r.target == "/v1/commands/c1")
        .count();
    assert_eq!(follows, 2, "read again while the subject had no outcome");
}

#[test]
fn a_result_naming_no_subject_is_reported_whole_and_a_read_verb_marks_only_a_failure() {
    let (mut host, mut s, verbs) = synced(convoys());
    invoke(&mut s, "convoy.look", &["a"]);
    assert_eq!(mark(&mut s, "a"), None);
    host.run(&mut s, &verbs, |h, _| !h.effects.is_empty());
    let posted = host
        .requests()
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    assert_eq!(
        host.effects,
        [Effect::ActionResult {
            action: "convoy.look".into(),
            invocation: invocation(&posted).invocation,
            subject: "convoy:a".into(),
            result: r#"{"held":3}"#.into(),
        }]
    );
    host.fake = None;
    invoke(&mut s, "convoy.look", &["a"]);
    host.run(&mut s, &verbs, |_, s| mark(s, "a").is_some());
    assert_eq!(mark(&mut s, "a"), failed("lost contact"));
}

#[test]
fn a_verb_on_rows_with_no_subject_sends_nothing() {
    let (_, mut s, _verbs) = synced(convoys());
    while s.source.0.poll_request().is_some() {}
    assert!(s.source.0.invoke(&mut s.grid, "convoy.abandon", &[], &[]));
    assert!(!s.source.0.has_request());
}

#[test]
fn a_transport_error_marks_each_target_still_pending_lost_contact() {
    let (mut host, mut s, verbs) = synced(convoys());
    host.fake = None;
    invoke(&mut s, "convoy.abandon", &["a", "c"]);
    host.run(&mut s, &verbs, |_, s| {
        mark(s, "c") == failed("lost contact")
    });
    assert_eq!(mark(&mut s, "a"), failed("lost contact"));
}

#[test]
fn each_invocation_id_takes_the_sources_random_bytes() {
    let mut s =
        scenario(DescribedSource::new("convoys", Scope::new("flotilla")).random(|| [7; 16]));
    let verbs = Verbs::new(Scope::new("flotilla"));
    let mut host = Host::new(server(convoys()));
    s.source.0.set_verbs(verbs.clone());
    host.run(&mut s, &verbs, |h, _| h.synced.len() == 3);
    while s.source.0.poll_request().is_some() {}
    invoke(&mut s, "convoy.look", &["a"]);
    let Some(HostRequest::InvokeVerb(posted)) = s.source.0.poll_request() else {
        panic!("no verb posted")
    };
    assert_eq!(
        posted.invocation,
        rigging_verbs::wire::new_invocation_id([7; 16])
    );
}

/// A catalogue row as the fake holds it.
fn catalogue_row(row: serde_json::Value) -> Row {
    (row.as_object().unwrap().iter())
        .map(|(k, v)| (k.clone(), Wire::from_json(v)))
        .collect()
}

#[test]
fn a_subject_param_picks_from_the_invoking_convoys_vessels_and_sends_the_pick() {
    let (mut host, mut s, verbs) = synced(convoys());
    let fake = host.fake.as_ref().unwrap();
    fake.push(Step::Upsert {
        table: "verbs".into(),
        row: catalogue_row(json!({"name": "convoy.assign", "subject": "convoy",
            "label": "Assign", "default": false, "effect": "write", "idempotent": true,
            "picks": "one", "when": [], "reads": [], "source": "builtin"})),
    });
    fake.push(Step::Upsert {
        table: "verbs_params".into(),
        row: catalogue_row(json!({"verb": "convoy.assign", "name": "vessel",
            "label": "Vessel", "type": "vessel", "required": true, "default": null,
            "options": null, "pick_view": null, "pick_where": "convoy == row.subject"})),
    });
    host.run(&mut s, &verbs, |_, s| menu(s, "a").len() == 4);
    assert_eq!(menu(&mut s, "a"), ["Abandon", "Assign", "Look", "Split"]);
    s.input(|g| {
        g.choose_row_action(1);
        g.pick_subject(0);
    });
    let effects = s.effects();
    let Some(Effect::PickSubject(pick)) = effects.last() else {
        panic!("{effects:?}")
    };
    assert_eq!(pick.subject.as_deref(), Some("convoy:a"));

    let listing = fetch(&host.addr, "/tables", &[]).unwrap().body;
    let listing = Listing::from_json_bytes(&listing).unwrap();
    let mut picker = scenario(s.source.0.picker(pick, &listing).expect("a picker"));
    let transport = Blocking::new(Options::new(Endpoint::Tcp(host.url.clone()))).unwrap();
    until_synced(&mut picker, &transport);
    assert_eq!(column_down(&mut picker, "name"), ["v1", "v2"]);

    let v2 = picker.source.0.row_key(&[text("v2")]).unwrap();
    let address = picker.source.0.row_subject(v2).unwrap().to_owned();
    s.input(|g| {
        g.fill_param(0, &address);
        g.submit_params();
    });
    let effects = s.effects();
    let Some(Effect::ActionInvoked {
        action,
        rows,
        values,
    }) = effects.last()
    else {
        panic!("{effects:?}")
    };
    assert!(s.source.0.invoke(&mut s.grid, action, rows, values));
    host.run(&mut s, &verbs, |_, s| mark(s, "a").is_none());
    let posted = (host.requests().into_iter())
        .find(|r| r.method == "POST")
        .unwrap();
    assert_eq!(
        invocation(&posted).params,
        *json!({"vessel": "vessel:v2"}).as_object().unwrap()
    );
}

/// Adds verb `convoy.assign`, which requires a role and picks a vessel, to
/// the server, and waits for all of it.
fn assign_to_a_role(host: &mut Host, s: &mut Scenario<Table>, verbs: &Verbs) {
    let fake = host.fake.as_ref().unwrap();
    fake.push(Step::Upsert {
        table: "verbs".into(),
        row: catalogue_row(json!({"name": "convoy.assign", "subject": "convoy",
            "label": "Assign", "default": true, "effect": "write", "idempotent": true,
            "picks": "each", "when": [], "reads": [], "source": "builtin"})),
    });
    for (name, ty, pick) in [
        ("role", "string", None),
        ("vessel", "vessel", Some("convoy == row.subject")),
    ] {
        fake.push(Step::Upsert {
            table: "verbs_params".into(),
            row: catalogue_row(json!({"verb": "convoy.assign", "name": name,
                "label": name, "type": ty, "required": true, "default": null,
                "options": null, "pick_view": null, "pick_where": pick})),
        });
    }
    host.run(s, verbs, |_, _| {
        verbs.catalogue(|catalogue| catalogue.params("convoy.assign").count()) == Some(2)
    });
}

#[test]
fn a_row_offers_the_verbs_of_what_it_is_about_where_it_gives_what_they_need() {
    let (mut host, mut s, verbs) = synced(notes());
    assign_to_a_role(&mut host, &mut s, &verbs);
    assert_eq!(
        menu(&mut s, "coder"),
        ["Abandon", "Assign", "Look", "Split"]
    );
    for lacking in ["loose", "elsewhere"] {
        assert_eq!(menu(&mut s, lacking), ["Abandon", "Look", "Split"]);
    }
    menu(&mut s, "coder");
    s.input(|g| {
        g.choose_row_action(1);
        g.pick_subject(0);
    });
    let effects = s.effects();
    let Some(Effect::PickSubject(pick)) = effects.last() else {
        panic!("the one parameter asked for is the vessel: {effects:?}")
    };
    let listing = fetch(&host.addr, "/tables", &[]).unwrap().body;
    let listing = Listing::from_json_bytes(&listing).unwrap();
    let mut picker = scenario(s.source.0.picker(pick, &listing).expect("a picker"));
    let transport = Blocking::new(Options::new(Endpoint::Tcp(host.url.clone()))).unwrap();
    until_synced(&mut picker, &transport);
    assert_eq!(column_down(&mut picker, "name"), ["v1", "v2"]);
}

#[test]
fn a_verb_runs_on_what_the_rows_are_about_with_what_each_gives() {
    let (mut host, mut s, verbs) = synced(notes());
    assign_to_a_role(&mut host, &mut s, &verbs);
    let rows = ["coder", "tester", "again", "loose"].map(|name| key(&s, name));
    let vessel = [("vessel".to_owned(), ParamValue::Text("v1".into()))];
    assert!((s.source.0).invoke(&mut s.grid, "convoy.assign", &rows, &vessel));
    assert_eq!(mark(&mut s, "loose"), None, "it gives no role");
    host.run(&mut s, &verbs, |_, s| {
        ["coder", "tester", "again"]
            .iter()
            .all(|name| mark(s, name).is_none())
    });
    let mut posted: Vec<_> = (host.requests().iter().filter(|r| r.method == "POST"))
        .map(invocation)
        .map(|run| (run.subjects, serde_json::Value::from(run.params)))
        .collect();
    posted.sort_by_key(|(subjects, _)| subjects.len());
    assert_eq!(
        posted,
        [
            (
                vec!["convoy:a".to_owned()],
                json!({"role": "co/der", "vessel": "v1"})
            ),
            (
                vec!["convoy:a".to_owned(), "convoy:c".to_owned()],
                json!({"role": "tester", "vessel": "v1"})
            ),
        ]
    );
}
