//! End to end: a facet table behind the fake table server, over HTTP. Each
//! row's Facets are its Open Row Actions, one per presentation, and
//! choosing one, or Activate falling through to one, emits `FacetOpened`.

mod support;
#[path = "support/transport.rs"]
mod transport;

use std::collections::BTreeMap;

use binnacle_core::{Action, Effect, FacetOpening, FacetSubject, Key};
use binnacle_described::{DescribedSource, Row, Schema, Scope, Wire};
use binnacle_described_http::{Blocking, Endpoint, Options};
use binnacle_testkit::Scenario;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Running};
use serde_json::json;
use support::{Table, VIEWPORT, scenario};
use transport::until_synced;

/// Terminal launches with two routes to their terminal (a cleat session
/// while Running, a jackstay while Idle), a shell command and a link.
fn launches() -> Schema {
    Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string"},
            {"name": "address", "type": "string"},
            {"name": "agent_session", "type": "string"},
            {"name": "session_id", "type": "string"},
            {"name": "host", "type": "string"},
            {"name": "jack", "type": "string"},
            {"name": "port", "type": "integer"},
            {"name": "link", "type": "string"},
            {"name": "phase", "type": "string", "roles": ["state"]},
            {"name": "message", "type": "string"},
        ],
        "primaryKey": ["name"],
        "subject": {"kind": "terminal", "field": "address"},
        "foreignKeys": [
            {"fields": "agent_session", "reference": {"resource": "agentsessions", "fields": "metadata.name"}, "relation": "facet-of"},
        ],
        "facets": [
            {"recipe": "cleat-session", "label": "Terminal", "presentation": "terminal",
             "endpoint": {"session": "session_id", "host": "host"},
             "reachable": ["Running"], "reason": "message"},
            {"recipe": "jackstay", "label": "Jackstay", "presentation": "terminal",
             "endpoint": {"target": "jack"}, "reachable": ["Idle"], "reason": "message"},
            {"recipe": "command", "presentation": "shell",
             "argv": ["flotilla", "attach", "{address}", "--port={port}"]},
            {"recipe": "url", "endpoint": {"url": "link"}, "reachable": ["Running"]},
        ],
    }))
    .unwrap()
}

fn row(cells: &[(&str, Wire)]) -> Row {
    (cells.iter())
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

fn text(s: &str) -> Wire {
    Wire::Text(s.into())
}

/// `a` Running as a Facet of agent session `s1`, `b` Idle, `c` Failed
/// saying why, `d` Failed silently with no port.
fn rows() -> Vec<Row> {
    vec![
        row(&[
            ("name", text("a")),
            ("address", text("terminal:a")),
            ("agent_session", text("s1")),
            ("session_id", text("c1")),
            ("host", text("h1")),
            ("port", Wire::Int(7)),
            ("link", text("https://a")),
            ("phase", text("Running")),
        ]),
        row(&[
            ("name", text("b")),
            ("address", text("terminal:b")),
            ("jack", text("jb")),
            ("port", Wire::Int(8)),
            ("phase", text("Idle")),
        ]),
        row(&[
            ("name", text("c")),
            ("address", text("terminal:c")),
            ("port", Wire::Int(9)),
            ("phase", text("Failed")),
            ("message", text("crashed")),
        ]),
        row(&[
            ("name", text("d")),
            ("address", text("terminal:d")),
            ("phase", text("Failed")),
        ]),
    ]
}

/// A scenario synced from the fake, which must outlive it.
fn synced() -> (Running, Scenario<Table>) {
    let table = FakeTable::new("launches", launches()).with_rows(rows());
    let fake = FakeTables::new().table(table).start().unwrap();
    let transport = Blocking::new(Options::new(Endpoint::Tcp(fake.url().unwrap()))).unwrap();
    let mut s = scenario(DescribedSource::new("launches", Scope::new("flotilla")));
    until_synced(&mut s, &transport);
    (fake, s)
}

fn key(s: &Scenario<Table>, name: &str) -> Key {
    s.source.0.row_key(&[text(name)]).unwrap()
}

fn focus(s: &mut Scenario<Table>, name: &str) {
    let row = key(s, name);
    let col = s.source.0.column_key("name").unwrap();
    s.input(|g| g.set_focus(row, col));
    s.frame(VIEWPORT);
}

/// The row menu's entries on row `name`, as they read.
fn menu(s: &mut Scenario<Table>, name: &str) -> Vec<String> {
    focus(s, name);
    s.input(|g| g.action(Action::OpenRowMenu));
    s.effects();
    let snapshot = s.frame(VIEWPORT);
    let menu = snapshot.row_menu().expect("the row menu is open");
    menu.entries.iter().map(|e| e.text()).collect()
}

/// What choosing the entry at `index` of row `name`'s menu emits.
fn choose(s: &mut Scenario<Table>, name: &str, index: usize) -> Vec<Effect> {
    menu(s, name);
    s.input(|g| g.choose_row_action(index));
    s.effects()
}

fn opened(subject: Option<FacetSubject>, presentation: &str, opening: FacetOpening) -> Effect {
    Effect::FacetOpened {
        subject,
        presentation: Some(presentation.into()),
        opening,
    }
}

fn agent_session() -> Option<FacetSubject> {
    Some(FacetSubject::Related {
        resource: Some("agentsessions".into()),
        fields: vec![("metadata.name".into(), "s1".into())],
    })
}

fn endpoint(recipe: &str, fields: &[(&str, &str)]) -> FacetOpening {
    FacetOpening::Endpoint {
        recipe: recipe.into(),
        fields: (fields.iter())
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

#[test]
fn each_presentation_is_one_entry_labelled_and_greyed_with_its_reason() {
    let (_fake, mut s) = synced();
    assert_eq!(menu(&mut s, "a"), ["Terminal", "shell", "url"]);
    assert_eq!(
        menu(&mut s, "b"),
        ["Terminal", "shell", "url (unreachable)"],
        "the terminal's second route reaches it"
    );
    assert_eq!(
        menu(&mut s, "c"),
        ["Terminal (crashed)", "shell", "url (unreachable)"]
    );
    assert_eq!(
        menu(&mut s, "d"),
        ["Terminal (unreachable)", "url (unreachable)"],
        "no port, so no shell"
    );
}

#[test]
fn choosing_one_opens_its_first_reachable_route_on_the_facet_of_subject_else_the_rows() {
    let (_fake, mut s) = synced();
    let cleat = endpoint("cleat-session", &[("host", "h1"), ("session", "c1")]);
    assert_eq!(
        choose(&mut s, "a", 0),
        [opened(agent_session(), "terminal", cleat)]
    );
    let own = Some(FacetSubject::Address("terminal:b".into()));
    let jackstay = endpoint("jackstay", &[("target", "jb")]);
    assert_eq!(choose(&mut s, "b", 0), [opened(own, "terminal", jackstay)]);
    let argv = ["flotilla", "attach", "terminal:a", "--port=7"].map(String::from);
    assert_eq!(
        choose(&mut s, "a", 1),
        [opened(
            agent_session(),
            "shell",
            FacetOpening::Command(argv.into())
        )]
    );
}

#[test]
fn activate_falls_through_to_the_first_reachable_facet_else_activates() {
    let (_fake, mut s) = synced();
    let activate = |s: &mut Scenario<Table>, name: &str| {
        focus(s, name);
        s.input(|g| g.action(Action::Activate));
        s.effects()
    };
    let cleat = endpoint("cleat-session", &[("host", "h1"), ("session", "c1")]);
    let effects = activate(&mut s, "a");
    assert!(effects.contains(&opened(agent_session(), "terminal", cleat)));
    let argv = ["flotilla", "attach", "terminal:c", "--port=9"].map(String::from);
    let own = Some(FacetSubject::Address("terminal:c".into()));
    let effects = activate(&mut s, "c");
    assert!(
        effects.contains(&opened(own, "shell", FacetOpening::Command(argv.into()))),
        "{effects:?}"
    );
    let effects = activate(&mut s, "d");
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Activated { .. })),
        "{effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::FacetOpened { .. }))
    );
}
