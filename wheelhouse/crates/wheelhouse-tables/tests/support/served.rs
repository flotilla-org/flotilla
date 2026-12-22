//! A fake flotillad serving terminals with a Facet, convoys and the verbs
//! of convoys, and a described table open on it as the native host drives
//! it, keeping every Effect its pump hands on.
#![allow(dead_code)]
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use binnacle_core::{Action, Axis, Edge, Effect, Grid, Key, Viewport};
use binnacle_described::{Row, Schema, Wire};
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Request, Running};
use serde_json::json;
use wheelhouse_tables::{Link, Metrics, Table};

const METRICS: Metrics = Metrics { line: 20.0, digit: 8.0 };
const WAIT: Duration = Duration::from_secs(10);

pub fn text(s: &str) -> Wire {
    Wire::Text(s.into())
}

/// Terminals, each a Facet route to its cleat session while Running.
pub fn terminals() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string", "title": "Name"},
            {"name": "address", "type": "string"},
            {"name": "session_id", "type": "string"},
            {"name": "phase", "type": "string", "roles": ["state"]},
        ],
        "primaryKey": ["name"],
        "subject": {"kind": "terminal", "field": "address"},
        "facets": [
            {"recipe": "cleat-session", "label": "Terminal", "presentation": "terminal",
             "endpoint": {"session": "session_id"}, "reachable": ["Running"]},
        ],
    }))
    .unwrap();
    let row: Row = [
        ("name".to_owned(), text("shell")),
        ("address".to_owned(), text("host:feta/terminal:shell%232")),
        ("session_id".to_owned(), text("c1")),
        ("phase".to_owned(), text("Running")),
    ]
    .into();
    FakeTable::new("terminals", schema).with_rows(vec![row])
}

/// Convoys, whose subject kind has verbs.
pub fn convoys() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string", "title": "Name"},
            {"name": "address", "type": "string"},
            {"name": "status.phase", "type": "string", "roles": ["state"]},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    let row: Row =
        [("name".to_owned(), text("a")), ("address".to_owned(), text("project:p/convoy:a")), ("status.phase".to_owned(), text("Running"))]
            .into();
    FakeTable::new("convoys", schema).with_rows(vec![row]).with_subject("convoy", "address")
}

/// flotillad's `verbs` table, with a read verb and a write verb on convoys.
pub fn verbs() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string"},
            {"name": "subject", "type": "string"},
            {"name": "label", "type": "string"},
            {"name": "help", "type": "string"},
            {"name": "key", "type": "string"},
            {"name": "default", "type": "boolean"},
            {"name": "effect", "type": "string", "categories": ["read", "write", "destructive"]},
            {"name": "idempotent", "type": "boolean"},
            {"name": "picks", "type": "string", "categories": ["one", "each", "set"]},
            {"name": "when", "type": "array", "items": {"type": "string"}},
            {"name": "confirm", "type": "string"},
            {"name": "reads", "type": "array", "items": {"type": "string"}},
            {"name": "result_subject", "type": "string"},
            {"name": "source", "type": "string"},
            {"name": "broken", "type": "string"},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    let verb = |name: &str, label: &str, effect: &str, default: bool| -> Row {
        [
            ("name".to_owned(), text(name)),
            ("subject".to_owned(), text("convoy")),
            ("label".to_owned(), text(label)),
            ("default".to_owned(), Wire::Bool(default)),
            ("effect".to_owned(), text(effect)),
            ("idempotent".to_owned(), Wire::Bool(true)),
            ("picks".to_owned(), text("one")),
            ("when".to_owned(), Wire::Array(Vec::new())),
            ("reads".to_owned(), Wire::Array(Vec::new())),
            ("source".to_owned(), text("builtin")),
        ]
        .into()
    };
    FakeTable::new("verbs", schema).with_rows(vec![verb("convoy.look", "Look", "read", false), verb("convoy.land", "Land", "write", true)])
}

pub fn verbs_params() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "verb", "type": "string"},
            {"name": "name", "type": "string"},
            {"name": "label", "type": "string"},
            {"name": "type", "type": "string"},
            {"name": "required", "type": "boolean"},
        ],
        "primaryKey": ["verb", "name"],
    }))
    .unwrap();
    FakeTable::new("verbs_params", schema)
}

/// A server holding `table` and the verbs; a run of `convoy.look` is done.
pub fn server(table: FakeTable) -> Running {
    FakeTables::new()
        .table(table)
        .table(verbs())
        .table(verbs_params())
        .route("POST", "/verbs/convoy.look", |request: &Request| {
            let invocation: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let outcomes: Vec<_> = (invocation["subjects"].as_array().unwrap().iter())
                .map(|subject| json!({"subject": subject, "status": "done", "result": {"vessels": 2}}))
                .collect();
            (200, serde_json::to_vec(&json!({"invocation": invocation["invocation"], "outcomes": outcomes})).unwrap())
        })
        .start()
        .expect("the fake starts")
}

/// A table open on one of `fake`'s tables, and every Effect its pump handed
/// on.
pub struct Host {
    pub table: Table,
    pub grid: Grid,
    woken: mpsc::Receiver<()>,
    pub passed: Vec<Effect>,
}

impl Host {
    pub fn open(fake: &Running, name: &str) -> Host {
        let url = format!("{}/tables/{name}?namespace=flotilla", fake.url().expect("a TCP fake"));
        let link = Link::parse(&url).expect("the link parses");
        let (wake, woken) = mpsc::channel();
        let wake = Mutex::new(wake);
        let (table, grid) = Table::open_described(
            &link,
            METRICS,
            0,
            Box::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        )
        .expect("the table opens");
        Host { table, grid, woken, passed: Vec::new() }
    }

    pub fn frame(&mut self) {
        let passed = &mut self.passed;
        self.table.pump(&mut self.grid, |stamped| passed.push(stamped.effect));
        self.table.tick(&mut self.grid, Duration::ZERO);
        self.table.pump(&mut self.grid, |stamped| passed.push(stamped.effect));
        self.table.fill(&mut self.grid, Viewport::new(2000.0, 2000.0));
    }

    pub fn until(&mut self, what: &str, done: impl Fn(&mut Host) -> bool) {
        let deadline = Instant::now() + WAIT;
        self.frame();
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if self.woken.recv_timeout(left).is_err() {
                panic!("no wake in time for {what}; status {:?}", self.table.status());
            }
            self.frame();
        }
    }

    /// Waits for the table to wake its host.
    /// Drops the wakes already sent, so the next wait is for what comes
    /// after: a wake can be left from an earlier change.
    pub fn forget_wakes(&mut self) {
        while self.woken.try_recv().is_ok() {}
    }

    pub fn wait(&mut self) {
        self.woken.recv_timeout(WAIT).expect("a wake in time");
    }

    pub fn first_row(&mut self) -> Option<Key> {
        self.grid.snapshot().strip(Axis::Rows).iter().find_map(|r| r.key)
    }

    /// Focuses the first row once it has come.
    pub fn focus_first(&mut self) -> Key {
        self.until("the first row", |h| h.first_row().is_some());
        let row = self.first_row().unwrap();
        let snapshot = self.grid.snapshot();
        let mut cols = snapshot.pinned(Axis::Cols, Edge::Leading).iter().chain(snapshot.strip(Axis::Cols));
        let col = cols.find_map(|c| c.key).expect("a column");
        self.grid.set_focus(row, col);
        self.frame();
        row
    }

    /// The row menu's entries, as they read, once it holds `entry`.
    pub fn menu_with(&mut self, entry: &str) -> Vec<String> {
        let read = |h: &mut Host| {
            let snapshot = h.grid.snapshot();
            snapshot.row_menu().map(|m| m.entries.iter().map(|e| e.text()).collect::<Vec<_>>()).unwrap_or_default()
        };
        self.until(&format!("{entry} in the row menu"), |h| {
            h.grid.action(Action::OpenRowMenu);
            h.frame();
            let shown = read(h);
            if !shown.iter().any(|e| e == entry) {
                h.grid.action(Action::Cancel);
            }
            shown.iter().any(|e| e == entry)
        });
        read(self)
    }
}
