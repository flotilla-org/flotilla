//! A sidebar row's menu, over a fleet whose tables and verbs the test serves:
//! what it offers comes from them, and what it runs goes back to them.
mod support;

use std::time::Duration;

use binnacle_core::Grid;
use binnacle_described::{Event, VerbRequest};
use binnacle_format::Timestamp;
use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::item_actions::MenuAction;
use wheelhouse_core::presentation::VerbRun;
use wheelhouse_core::{EntityRef, Sidebar};
use wheelhouse_tables::{Act, Ask, Came, Ended, Link, Metrics, Owner, Provider, Reads, RowMenu, Slot, Subject, Table};

/// A fleet with convoys, and berths, a kind nothing in Wheelhouse names.
struct Fleet {
    provider: Provider,
    sidebar: Sidebar,
    asked: Vec<(Slot, Ask)>,
}

fn berth(name: &str, state: &str) -> Json {
    json!({"name": name, "caption": format!("Berth {name}"), "project": "wheelhouse", "state": state,
        "address": format!("project:wheelhouse/berth:{name}")})
}

impl Fleet {
    fn new(convoy_phase: &str) -> Fleet {
        let mut fleet = Fleet { provider: Provider::new(random), sidebar: Sidebar::new(TEMPLATE).unwrap(), asked: vec![] };
        fleet.turn();
        let listed = json!({"kinds": [
            {"kind": "Project", "root": "projects", "tables": ["projects"], "subjects": ["projects"]},
            {"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"]},
            {"kind": "Berth", "root": "berths", "tables": ["berths"], "subjects": ["berths"]},
        ]});
        let listing = fleet.asked.iter().find(|(_, ask)| *ask == Ask::Read("/tables".into(), Duration::ZERO)).unwrap().0;
        fleet.provider.receive(listing, Came::Read(listed.to_string().into_bytes()));
        fleet.turn();
        let field = |name: &str, roles: &[&str]| json!({"name": name, "type": "string", "roles": roles});
        let berths = json!({
            "fields": [field("name", &[]), field("caption", &["caption"]), field("project", &[]), field("state", &["state"]), field("address", &[])],
            "primaryKey": ["name"],
            "subject": {"kind": "berth", "field": "address"},
            "foreignKeys": [{"fields": ["project"], "reference": {"resource": "projects", "fields": ["metadata.name"]}, "relation": "parent"}],
        });
        for (table, schema, rows) in [
            ("projects", description("projects"), vec![project("wheelhouse", "Wheelhouse")]),
            ("convoys", description("convoys"), vec![convoy("c1", "wheelhouse", "coder", convoy_phase)]),
            ("berths", berths, vec![berth("a", "Free"), berth("b", "Taken")]),
        ] {
            give(&mut fleet.provider, watch_of(&fleet.asked, table), opened(schema, rows));
        }
        fleet.turn();
        assert!(fleet.provider.connected());
        fleet
    }

    /// What the host does when something came.
    fn turn(&mut self) {
        self.sidebar.apply(1, PROVIDER, self.provider.poll()).unwrap();
        for answer in self.provider.answers() {
            self.sidebar.complete(answer.ticket.request, answer.outcome.map(|()| None));
        }
        self.asked = asks(&mut self.provider);
    }

    /// The menu of the row named `label`, once its owner has said what can be
    /// done.
    fn menu(&mut self, kind: &str, label: &str) -> RowMenu {
        let entity = self.entity(kind, label);
        self.provider.read_verbs();
        let mut menu = RowMenu::open(&self.sidebar, &entity);
        menu.read(&self.sidebar, Owner::Fleet(Some(&self.provider)));
        if !menu.wait().is_empty() {
            assert!(menu.acts().is_empty());
            self.turn();
            serve_verbs(&mut self.provider, &self.asked);
            self.turn();
            assert!(menu.read(&self.sidebar, Owner::Fleet(Some(&self.provider))));
        }
        assert_eq!(menu.wait(), "");
        menu
    }

    fn entity(&self, kind: &str, label: &str) -> EntityRef {
        find(&self.sidebar, kind, label).expect("its row").entity.clone()
    }

    fn says(&self, kind: &str, label: &str) -> Option<VerbRun> {
        find(&self.sidebar, kind, label).expect("its row").verb_run.clone()
    }

    /// Chooses `label` in the menu, with `given` for its fields.
    fn run(&mut self, menu: &RowMenu, label: &str, given: &[&str]) -> Result<(Slot, VerbRequest), String> {
        let asked = menu.run(&mut self.sidebar, act(menu, label), given, vec![])?;
        self.provider.run(1, asked);
        Ok(verb_run(asks(&mut self.provider)))
    }

    fn answer(&mut self, (slot, run): (Slot, VerbRequest), outcome: Json) {
        let mut whole = json!({"subject": run.subjects[0]});
        whole.as_object_mut().unwrap().extend(outcome.as_object().unwrap().clone());
        let body = json!({"invocation": run.invocation, "outcomes": [whole]});
        let answer = Event::Answered { invocation: run.invocation, status: 200, body: body.to_string().into_bytes() };
        self.provider.receive(slot, Came::Event(answer));
        self.turn();
    }
}

fn serve_verbs(provider: &mut Provider, asked: &[(Slot, Ask)]) {
    let going = [".status.phase != Landed", ".status.phase != Abandoned"];
    let verbs = vec![
        verb(
            "convoy.abandon",
            "Abandon",
            "destructive",
            json!({"person_when": going, "confirm": "Abandon {metadata.name}? Its crew stops."}),
        ),
        verb("convoy.rename", "Rename", "write", json!({"person_when": going})),
        verb("convoy.explain", "Explain", "read", json!({})),
        verb("convoy.report", "Report", "write", json!({"crew_only": true})),
        verb("convoy.nudge", "Nudge", "write", json!({"unlisted": true})),
        verb("berth.sell", "Sell", "destructive", json!({"order": 2})),
        verb("berth.lease", "Lease", "destructive", json!({"order": 1})),
        verb("berth.dredge", "Dredge", "write", json!({"when": [".state == Free"]})),
        verb("berth.scuttle", "Scuttle", "destructive", json!({"help": "Sinks what is moored there"})),
        verb("berth.paint", "Paint", "write", json!({})),
    ];
    let params = vec![param("convoy.rename", "title", "Title", "string"), param("berth.paint", "coats", "Coats", "integer")];
    give_verbs(provider, asked, verbs, params);
}

fn labels(menu: &RowMenu) -> Vec<&str> {
    menu.items().iter().map(|item| item.label.as_ref()).collect()
}

fn act(menu: &RowMenu, label: &str) -> usize {
    let item = menu.items().iter().find(|item| item.label == label).unwrap_or_else(|| panic!("no {label} in {:?}", labels(menu)));
    let MenuAction::Verb(act) = item.action else { panic!("{label} is no verb") };
    act
}

fn done() -> Json {
    json!({"status": "done"})
}

#[test]
fn a_convoys_menu_offers_what_its_phase_allows() {
    let mut fleet = Fleet::new("Active");
    let menu = fleet.menu("convoy", "coder");
    assert_eq!(labels(&menu), ["Open", "Open in split", "Rename…", "Abandon…"]);
    let question = |menu: &RowMenu| menu.acts()[act(menu, "Abandon…")].confirm.clone();
    assert_eq!(question(&menu), "Abandon c1? Its crew stops.");
    let mut fleet = Fleet::new("Failed");
    let menu = fleet.menu("convoy", "coder");
    assert!(labels(&menu).contains(&"Abandon…"), "one that failed can be abandoned");
}

/// The verbs' watch is opened by the first menu, and kept.
#[test]
fn no_menu_no_catalogue() {
    let mut fleet = Fleet::new("Active");
    let watches = |asked: &[(Slot, Ask)]| asked.iter().filter(|(_, ask)| format!("{ask:?}").contains("verbs")).count();
    fleet.turn();
    assert_eq!(watches(&fleet.asked), 0);
    let entity = fleet.entity("convoy", "coder");
    let mut menu = RowMenu::open(&fleet.sidebar, &entity);
    fleet.provider.read_verbs();
    fleet.turn();
    assert_eq!(watches(&fleet.asked), 2);
    menu.read(&fleet.sidebar, Owner::Fleet(Some(&fleet.provider)));
    assert_eq!((labels(&menu), menu.wait()), (vec!["Open", "Open in split"], "Reading what can be done…"));
    let asked = std::mem::take(&mut fleet.asked);
    serve_verbs(&mut fleet.provider, &asked);
    fleet.turn();
    fleet.menu("berth", "Berth a");
    fleet.turn();
    assert_eq!(watches(&fleet.asked), 0, "a second menu asks for nothing");
}

#[test]
fn a_kind_nothing_here_names_has_its_own_verbs() {
    let mut fleet = Fleet::new("Active");
    let free = fleet.menu("berth", "Berth a");
    assert_eq!(labels(&free), ["Dredge", "Paint…", "Scuttle…", "Lease…", "Sell…"], "in the order its owner gives");
    let scuttle = &free.acts()[act(&free, "Scuttle…")];
    assert_eq!(scuttle.confirm, "Sinks what is moored there", "one that destroys asks, though its server gave no question");
    let taken = fleet.menu("berth", "Berth b");
    assert_eq!(labels(&taken), ["Paint…", "Scuttle…", "Lease…", "Sell…"]);
    // Its row changes while its menu is open.
    let mut open = free;
    let (slot, _) = fleet.run(&open, "Dredge", &[]).map(|(slot, run)| (slot, run.name)).unwrap();
    assert!(slot > 0);
    assert!(open.read(&fleet.sidebar, Owner::Fleet(Some(&fleet.provider))), "its row waits for it");
    assert!(!open.read(&fleet.sidebar, Owner::Fleet(Some(&fleet.provider))));
}

#[test]
fn a_verb_runs_with_its_fields_and_its_row_says_how_it_goes() {
    let mut fleet = Fleet::new("Active");
    let menu = fleet.menu("berth", "Berth a");
    let fields = |act: &Act| act.fields.iter().map(|field| field.label.clone()).collect::<Vec<_>>();
    assert_eq!(fields(&menu.acts()[act(&menu, "Paint…")]), ["Coats"]);
    let refused = fleet.run(&menu, "Paint…", &["many"]).unwrap_err();
    assert!(refused.contains("not a number"), "{refused}");
    assert_eq!(fleet.says("berth", "Berth a"), None, "nothing ran");

    let run = fleet.run(&menu, "Paint…", &["2"]).unwrap();
    assert_eq!((run.1.name.as_str(), &run.1.subjects[..]), ("berth.paint", &["project:wheelhouse/berth:a".to_owned()][..]));
    assert_eq!(json!(run.1.params), json!({"coats": 2}));
    assert_eq!(fleet.says("berth", "Berth a"), Some(VerbRun::Pending));
    assert_eq!(fleet.says("berth", "Berth b"), None);
    fleet.answer(run, json!({"status": "refused", "reason": "it is raining"}));
    assert_eq!(fleet.says("berth", "Berth a"), Some(VerbRun::Refused { why: "it is raining".into() }));
    let again = fleet.run(&menu, "Paint…", &["2"]).unwrap();
    fleet.answer(again, done());
    assert_eq!(fleet.says("berth", "Berth a"), None);
}

/// What was typed is kept until it is done, and a refusal until it is read.
#[test]
fn a_refusal_keeps_what_was_typed_and_goes_once_read() {
    let mut fleet = Fleet::new("Active");
    let menu = fleet.menu("berth", "Berth a");
    fleet.sidebar.set_draft("coats", "2");
    let paint = |fleet: &mut Fleet| {
        let asked = menu.run(&mut fleet.sidebar, act(&menu, "Paint…"), &["2"], vec!["coats".into()])?;
        fleet.provider.run(1, asked);
        Ok::<_, String>(verb_run(asks(&mut fleet.provider)))
    };
    let run = paint(&mut fleet).unwrap();
    assert!(paint(&mut fleet).is_err(), "asked twice, it is sent once");
    fleet.answer(run, json!({"status": "failed", "error": "no paint"}));
    assert_eq!(fleet.sidebar.draft("coats"), "2");
    fleet.sidebar.clear_refusal(menu.entity());
    assert_eq!(fleet.says("berth", "Berth a"), None);
    let run = paint(&mut fleet).unwrap();
    fleet.answer(run, done());
    assert_eq!(fleet.sidebar.draft("coats"), "");
}

#[test]
fn a_refusal_outlives_its_row() {
    let errors = |fleet: &Fleet| fleet.sidebar.snapshot().errors.iter().map(|error| error.message.clone()).collect::<Vec<_>>();
    for answered_first in [true, false] {
        let mut fleet = Fleet::new("Active");
        let menu = fleet.menu("berth", "Berth a");
        let run = fleet.run(&menu, "Dredge", &[]).unwrap();
        let refused = json!({"status": "refused", "reason": "silted up"});
        if answered_first {
            fleet.answer(run, refused);
            assert_eq!(errors(&fleet), [""; 0], "its row says it");
            fleet.sidebar.retract_provider(PROVIDER);
        } else {
            fleet.sidebar.retract_provider(PROVIDER);
            assert_eq!(errors(&fleet), [""; 0]);
            fleet.sidebar.complete(1, Err("silted up".into()));
        }
        assert_eq!(errors(&fleet), ["silted up"], "answered first: {answered_first}");
    }
}

/// A table a section lists, served by the test, whose rows are of `kind`.
struct Listed {
    table: Table,
    grid: Grid,
    sidebar: Sidebar,
    kind: &'static str,
    now: Duration,
    asked: Vec<(Slot, Ask)>,
}

const WINDOW: u64 = 7;

/// A row about a convoy, whose verbs are not its own.
fn listed(kind: &str, name: &str, state: &str) -> Json {
    json!({"address": format!("{kind}:{name}"), "caption": format!("About {name}"), "state": state, "convoy": "project:p/convoy:c"})
}

impl Listed {
    fn new(kind: &'static str, verbs: Vec<Json>, params: Vec<Json>, rows: Vec<Json>) -> Listed {
        let link = Link::read("/tables/listed?rows=list", None).unwrap();
        let (table, grid) = Table::open_described(&link, Metrics { line: 20.0, digit: 8.0 }, 0, random);
        let mut listed = Listed { table, grid, sidebar: Sidebar::new(TEMPLATE).unwrap(), kind, now: Duration::ZERO, asked: vec![] };
        listed.turn();
        let field = |name: &str, roles: &[&str]| json!({"name": name, "type": "string", "roles": roles});
        let schema = json!({
            "fields": [field("address", &[]), field("caption", &["caption"]), field("state", &[]), field("convoy", &[])],
            "primaryKey": ["address"],
            "subject": {"kind": kind, "field": "address"},
            "about": [{"kind": "convoy", "field": "convoy"}],
        });
        let asked = std::mem::take(&mut listed.asked);
        give(&mut listed.table, watch_of(&asked, "listed"), opened(schema, rows));
        give_verbs(&mut listed.table, &asked, verbs, params);
        listed.turn();
        listed
    }

    fn turn(&mut self) {
        self.now += Duration::from_millis(16);
        self.table.tick(&mut self.grid, self.now, Timestamp::from_unix_nanos(0));
        self.table.pump(&mut self.grid, |_| ());
        self.asked.extend(asks(&mut self.table));
    }

    fn menu(&self, name: &str) -> RowMenu {
        let subject = Subject { kind: self.kind.into(), address: format!("{}:{name}", self.kind) };
        let mut menu = RowMenu::open_in_table(subject, true);
        assert!(menu.read(&self.sidebar, Owner::Table(Some(&self.table))));
        menu
    }

    fn run(&mut self, menu: &RowMenu, label: &str, given: &[&str]) -> Result<(), String> {
        let drafts = given.iter().map(|_| "words".to_owned()).collect();
        menu.run_in_table(&mut self.table, &mut self.grid, WINDOW, act(menu, label), given, drafts)?;
        self.turn();
        Ok(())
    }

    /// Answers the one run sent since the last.
    fn answer(&mut self, outcome: Json) -> VerbRequest {
        let (slot, run) = verb_run(std::mem::take(&mut self.asked));
        let mut whole = json!({"subject": run.subjects[0]});
        whole.as_object_mut().unwrap().extend(outcome.as_object().unwrap().clone());
        let body = json!({"invocation": run.invocation, "outcomes": [whole]}).to_string().into_bytes();
        self.table.receive(slot, Came::Event(Event::Answered { invocation: run.invocation.clone(), status: 200, body }));
        self.turn();
        run
    }

    fn says(&mut self, name: &str) -> String {
        let address = format!("{}:{name}", self.kind);
        format!("{:?}", self.table.acting_on(&mut self.grid, &address))
    }

    fn refusals(&mut self) -> Vec<(u64, String, String)> {
        let count = self.table.read_refusals(&mut self.grid);
        let read = |at| self.table.refusal(&mut self.grid, at).map(|r| (r.position, r.address.to_owned(), r.why.to_owned()));
        (0..count).map_while(read).collect()
    }

    fn leave(&mut self, name: &str) {
        let gone = message(json!({"type": "delete", "key": [format!("{}:{name}", self.kind)]}));
        let watch = 0;
        give(&mut self.table, watch, vec![gone]);
        self.turn();
    }
}

fn letters(rows: Vec<Json>) -> Listed {
    let verbs = vec![
        verb("letter.reply", "Reply", "write", json!({"person_when": [".state == waiting"]})),
        verb("letter.file", "File", "write", json!({})),
        verb("letter.resend", "Resend", "write", json!({"when": [".state == lost"]})),
        verb("letter.sort", "Sort", "write", json!({"unlisted": true})),
        verb("convoy.abandon", "Abandon", "destructive", json!({})),
    ];
    Listed::new("letter", verbs, vec![param("letter.reply", "words", "What to say", "text")], rows)
}

#[test]
fn a_tables_row_has_its_own_verbs_and_not_those_of_what_it_is_about() {
    let mut list = letters(vec![listed("letter", "a", "waiting"), listed("letter", "b", "lost")]);
    assert_eq!(labels(&list.menu("a")), ["Open", "File", "Reply…"]);
    assert_eq!(labels(&list.menu("b")), ["Open", "File", "Resend"]);
    assert_eq!(list.table.selected_row(), None, "reading them selects nothing");
    let kinds: Vec<_> = list.table.lines(0..9).iter().map(|line| line.kind.clone()).collect();
    assert_eq!(kinds, ["letter", "letter"]);
    // Another table, of something else.
    let moorings = Listed::new("mooring", vec![verb("mooring.slip", "Slip", "write", json!({}))], vec![], vec![listed("mooring", "a", "")]);
    assert_eq!(labels(&moorings.menu("a")), ["Open", "Slip"]);
    let mut unopened = RowMenu::open_in_table(Subject { kind: "mooring".into(), address: "mooring:a".into() }, false);
    unopened.read(&moorings.sidebar, Owner::Table(Some(&moorings.table)));
    assert_eq!(labels(&unopened), ["Slip"], "a row whose click does nothing has no Open");
}

#[test]
fn a_tables_row_runs_an_act_once_and_says_how_it_goes() {
    let mut list = letters(vec![listed("letter", "a", "waiting"), listed("letter", "b", "waiting")]);
    let menu = list.menu("b");
    assert_eq!(list.run(&menu, "Reply…", &[" "]).unwrap_err(), "What to say is needed");
    list.run(&menu, "Reply…", &["Heave to"]).unwrap();
    assert!(list.run(&menu, "Reply…", &["Heave to"]).is_err(), "asked twice, it is sent once");
    assert_eq!((list.says("a"), list.says("b")), ("Some(Idle)".into(), "Some(Pending)".into()));
    assert_eq!(list.table.ended(&mut list.grid, WINDOW), None);
    let run = list.answer(json!({"status": "refused", "reason": "the ink is wet"}));
    assert_eq!(
        (run.name.as_str(), &run.subjects[..], json!(run.params)),
        ("letter.reply", &["letter:b".to_owned()][..], json!({"words": "Heave to"}))
    );
    assert_eq!(list.refusals(), [(1, "letter:b".to_owned(), "the ink is wet".to_owned())]);
    assert_eq!(list.table.ended(&mut list.grid, WINDOW), None, "its row says it");

    list.table.clear_refusal(&mut list.grid, "letter:b");
    assert_eq!((list.refusals(), list.says("b")), (vec![], "Some(Idle)".to_owned()));
    assert_eq!(list.table.ended(&mut list.grid, WINDOW), None, "read, it was still not done: what was typed stays");

    list.run(&menu, "Reply…", &["Heave to"]).unwrap();
    list.answer(done());
    assert_eq!(list.table.ended(&mut list.grid, WINDOW + 1), None, "another window's");
    assert_eq!(list.table.ended(&mut list.grid, WINDOW), Some(Ended::Done { drafts: vec!["words".into()] }));
    assert_eq!(list.table.ended(&mut list.grid, WINDOW), None);
}

#[test]
fn a_tables_row_that_leaves_keeps_an_open_forms_act_and_tells_its_refusal() {
    for answered_first in [true, false] {
        let mut list = letters(vec![listed("letter", "a", "waiting"), listed("letter", "b", "waiting")]);
        let mut menu = list.menu("a");
        list.run(&menu, "Reply…", &["Aye"]).unwrap();
        let refused = json!({"status": "refused", "reason": "too late"});
        if answered_first {
            list.answer(refused);
            list.leave("a");
        } else {
            list.leave("a");
            list.answer(refused);
        }
        let subject = Subject { kind: "letter".into(), address: "letter:a".into() };
        assert_eq!(list.table.ended(&mut list.grid, WINDOW), Some(Ended::Refused { subject, why: "too late".into() }), "{answered_first}");
        assert_eq!(list.refusals(), []);

        assert!(menu.read(&list.sidebar, Owner::Table(Some(&list.table))));
        assert_eq!(labels(&menu), ["Open"]);
        let reply = menu.acts().iter().position(|act| act.verb == "letter.reply").expect("its form can stay open");
        let refused = menu.run_in_table(&mut list.table, &mut list.grid, WINDOW, reply, &["Aye"], vec![]);
        assert_eq!(refused.unwrap_err(), "It can't be done any more");
    }
}
