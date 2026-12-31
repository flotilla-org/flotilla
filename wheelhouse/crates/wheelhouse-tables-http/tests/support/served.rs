//! A fake flotillad serving terminals with a Facet, convoys and the verbs
//! of convoys, and a described table open on it as the native host drives
//! it, keeping every Effect its pump hands on.
#![allow(dead_code)]
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use binnacle_core::{Action, Axis, Edge, Effect, Grid, Key, Viewport};
use binnacle_described::{encoded, Row, Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Request, Running, Step};
use serde_json::json;
use wheelhouse_tables::{Link, Metrics};
use wheelhouse_tables_http::{ServedLink, ServedTable};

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

/// A convoy's row, its message in a column that shows.
pub fn convoy(name: &str, phase: &str, message: &str) -> Row {
    [
        ("name".to_owned(), text(name)),
        ("address".to_owned(), text(&format!("project:p/convoy:{name}"))),
        ("status.phase".to_owned(), text(phase)),
        ("status.message".to_owned(), text(message)),
    ]
    .into()
}

/// Convoys, whose subject kind has verbs.
pub fn convoys() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string", "title": "Name"},
            {"name": "address", "type": "string"},
            {"name": "status.phase", "type": "string", "roles": ["state"]},
            {"name": "status.message", "type": "string", "title": "Message"},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    FakeTable::new("convoys", schema).with_rows(vec![convoy("a", "Running", "")]).with_subject("convoy", "address")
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
            {"name": "crew_only", "type": "boolean"},
            {"name": "person_when", "type": "array", "items": {"type": "string"}},
            {"name": "broken", "type": "string"},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    let mut land = verb("convoy.land", "convoy", "Land", "write");
    land.insert("default".to_owned(), Wire::Bool(true));
    FakeTable::new("verbs", schema).with_rows(vec![verb("convoy.look", "convoy", "Look", "read"), land])
}

/// A row of `verbs`.
pub fn verb(name: &str, subject: &str, label: &str, effect: &str) -> Row {
    [
        ("name".to_owned(), text(name)),
        ("subject".to_owned(), text(subject)),
        ("label".to_owned(), text(label)),
        ("default".to_owned(), Wire::Bool(false)),
        ("effect".to_owned(), text(effect)),
        ("idempotent".to_owned(), Wire::Bool(true)),
        ("picks".to_owned(), text("one")),
        ("when".to_owned(), Wire::Array(Vec::new())),
        ("reads".to_owned(), Wire::Array(Vec::new())),
        ("source".to_owned(), text("builtin")),
    ]
    .into()
}

pub fn verbs_params() -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "verb", "type": "string"},
            {"name": "name", "type": "string"},
            {"name": "label", "type": "string"},
            {"name": "type", "type": "string"},
            {"name": "required", "type": "boolean"},
            {"name": "options", "type": "array", "items": {"type": "string"}},
        ],
        "primaryKey": ["verb", "name"],
    }))
    .unwrap();
    FakeTable::new("verbs_params", schema)
}

/// A row of `verbs_params`.
pub fn param(verb: &str, name: &str, label: &str, ty: &str, required: bool, options: Option<&[&str]>) -> Row {
    [
        ("verb", text(verb)),
        ("name", text(name)),
        ("label", text(label)),
        ("type", text(ty)),
        ("required", Wire::Bool(required)),
        ("options", options.map_or(Wire::Null, |options| Wire::Array(options.iter().map(|option| text(option)).collect()))),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

/// A server holding `table` and the verbs; a run of `convoy.look` is done.
pub fn server(table: FakeTable) -> Running {
    FakeTables::new()
        .table(table)
        .table(verbs())
        .table(verbs_params())
        // Only what a test does comes: no heartbeat lands in a frame it counts.
        .heartbeat(Duration::from_secs(3600))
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

pub fn hand(name: &str, message: Option<&str>) -> Row {
    [
        ("address", text(&format!("fleet:f/ship:s/hand:{name}"))),
        ("name", text(name)),
        ("ship", text("fleet:f/ship:s")),
        ("hails", message.map_or(Wire::Null, text)),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

/// The hands of a ship, by the inbox of each, beside `inbox`.
pub fn crewed(inbox: FakeTable, hands: Vec<Row>) -> Running {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "address", "type": "string", "whereOperators": ["=="]},
            {"name": "name", "type": "string", "roles": ["caption"]},
            {"name": "ship", "type": "string"},
            {"name": "hails", "type": "string", "roles": ["message"]},
        ],
        "primaryKey": ["address"],
        "about": [{"kind": "ship", "field": "ship", "fills": {"hand": {"field": "address", "segment": "hand"}}}],
    }))
    .unwrap();
    let mut secret = verb("ship.secret", "ship", "Whisper", "write");
    secret.insert("crew_only".into(), Wire::Bool(true));
    let verbs = verbs().with_rows(vec![verb("ship.hail", "ship", "Hail", "write"), verb("letter.bin", "letter", "Bin", "write"), secret]);
    let params = verbs_params().with_rows(vec![
        param("ship.hail", "hand", "Hand", "string", false, None),
        param("ship.hail", "words", "Words", "text", true, None),
        param("ship.secret", "words", "Words", "text", true, None),
    ]);
    let hail = |request: &Request| {
        let run: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let outcome = match run["params"]["words"].as_str() {
            Some("Mutiny") => json!({"subject": run["subjects"][0], "status": "refused", "reason": "not on this ship"}),
            _ => json!({"subject": run["subjects"][0], "status": "done"}),
        };
        (200, serde_json::to_vec(&json!({"invocation": run["invocation"], "outcomes": [outcome]})).unwrap())
    };
    let fake = FakeTables::new().table(inbox).table(FakeTable::new("crew", schema).with_rows(hands)).table(verbs).table(params);
    fake.heartbeat(Duration::from_secs(3600)).route("POST", "/verbs/ship.hail", hail).start().expect("the fake starts")
}

/// The link of the inbox of the participant at `address`.
pub fn inbox_link(address: &str) -> String {
    let scope = format!("to == {}", json!(address));
    format!("flotilla:/tables/inbox?namespace=flotilla&rows=list&tab=state%3AWaiting%3Awaiting&scope={}", encoded(&scope))
}

pub fn inbox_of(fake: &Running, name: &str) -> Host {
    let endpoint = Endpoint::Tcp(fake.url().unwrap());
    let link = Link::subscribed(&inbox_link(&format!("fleet:f/ship:s/hand:{name}")), "person:me").unwrap();
    Host::open_link(&ServedLink { endpoint, link })
}

/// A table open on one of `fake`'s tables, and every Effect its pump handed
/// on.
pub struct Host {
    pub table: ServedTable,
    pub grid: Grid,
    woken: mpsc::Receiver<()>,
    pub passed: Vec<Effect>,
}

impl Host {
    pub fn open(fake: &Running, name: &str) -> Host {
        let url = format!("{}/tables/{name}?namespace=flotilla", fake.url().expect("a TCP fake"));
        Host::open_link(&ServedLink::parse(&url).expect("the link parses"))
    }

    pub fn open_link(link: &ServedLink) -> Host {
        let (wake, woken) = mpsc::channel();
        let wake = Mutex::new(wake);
        let (table, grid) = ServedTable::open(
            link,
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
        // As a list's page does each frame.
        if self.table.settling() {
            self.table.pump(&mut self.grid, |stamped| passed.push(stamped.effect));
        }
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

    /// Waits until the convoys table has taken in all that its server had to
    /// send for opening it. The first row doesn't say so: `synced` follows it,
    /// and can come any number of frames later. A stream's messages come in
    /// order, so a change to that row pushed now comes last (a new row would
    /// bring a `count` after it). The verbs' streams need no such wait once a
    /// menu offers a verb: they are read only when both have synced.
    pub fn settled(&mut self, fake: &Running) {
        fake.push(Step::Upsert { table: "convoys".into(), row: convoy("a", "Running", "Settled") });
        self.until("the settling change", |h| {
            let snapshot = h.grid.snapshot();
            let row = snapshot.strip(Axis::Rows).iter().find_map(|r| r.key);
            let mut cols = snapshot.pinned(Axis::Cols, Edge::Leading).iter().chain(snapshot.strip(Axis::Cols)).filter_map(|c| c.key);
            row.is_some_and(|row| cols.any(|col| h.table.cell(row, col).text == "Settled"))
        });
    }

    /// Waits for the table to wake its host. The wake can be left from an
    /// earlier change, taken in before its wake came: a frame then finds
    /// nothing, and the next wait is for what comes after.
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
