//! A page's reading of a flotillad the tests hold: its bytes and its clock,
//! with no socket, sleep or browser. What each table's messages mean is
//! wheelhouse-tables' to test, and how a watch resumes binnacle-surface's.
use std::collections::BTreeMap;
use std::time::Duration;

use binnacle_core::{AxisConfig, Grid};
use binnacle_described::{deterministic_cbor, DescribedSource, Scope, Wire};
use binnacle_format::Timestamp;
use binnacle_surface::{Call, Socket};
use rigging_alloc::allocations;
use serde_json::{json, Value as Json};
use wheelhouse_core::{stream::StreamView, Sidebar};
use wheelhouse_tables::Subject;
use wheelhouse_wasm::conversation::{ConversationView, Follow, Follows, Sent};
use wheelhouse_wasm::fleet::{Fleet, Reading, Standing, NAMESPACE};
use wheelhouse_wasm::inbox::InboxView;
use wheelhouse_wasm::message::Stands;
use wheelhouse_wasm::types::{State, View};

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const MINUTE: Duration = Duration::from_secs(60);

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn wire(json: &Json) -> Wire {
    let mut bytes = Vec::new();
    ciborium::into_writer(json, &mut bytes).unwrap();
    ciborium::from_reader(bytes.as_slice()).unwrap()
}

/// flotillad's end: what it answers, and each table's messages to a new
/// subscription.
#[derive(Default)]
struct Server {
    admits: bool,
    /// It lists a convoy with a crew too.
    crewed: bool,
    /// Its projects' titles have Distinct Values to ask for.
    valued: bool,
    /// The browser signs in just as its next socket opens.
    signing_in: bool,
    /// How the convoy it no longer lists ended, where it still says.
    retired: Option<&'static str>,
    sockets: Vec<u64>,
    /// The subscribe message of each table's last watch.
    subscribed: BTreeMap<String, Json>,
    called: Vec<Call>,
}

struct Page {
    fleet: Fleet,
    sidebar: Sidebar,
    server: Server,
    now: Duration,
    inbox: InboxView,
    conversation: Option<ConversationView>,
    follow: Option<Follow>,
}

const CONVOY: &str = "project:p/convoy:c";
const CODER: &str = "project:p/convoy:c/role:coder";
const MESSAGE: &str = "project:p/role:owner/message:m1";
const SESSION: &str = "host:h/convoy:c/role:coder/session:c%231";

fn session(state: &str) -> Json {
    json!({"name": "c#1", "convoy": "Berths", "role": "coder", "state": state, "inbox": CODER, "address": SESSION})
}

fn described(table: &str) -> (Json, Vec<Json>) {
    let field = |name: &str, roles: &[&str]| json!({"name": name, "type": "string", "roles": roles});
    match table {
        "projects" => (
            json!({"fields": [field("name", &[]), field("title", &["caption"]), field("address", &[])], "primaryKey": ["name"],
                "subject": {"kind": "project", "field": "address"}}),
            vec![json!({"name": "p", "title": "Harbour", "address": "project:p"})],
        ),
        "inbox" => (
            json!({"fields": [field("id", &[]), field("subject", &["caption"]), field("state", &["state"]), field("to", &[]),
                field("sender", &[]), field("address", &[]),
                {"name": "at", "type": "datetime", "roles": ["time"]}], "primaryKey": ["id"],
                "subject": {"kind": "message", "field": "address"}}),
            vec![json!({"id": "m1", "subject": "Which berth?", "state": "waiting", "to": "person:me",
                "sender": CODER, "address": MESSAGE, "at": "1970-01-01T00:00:00Z"})],
        ),
        "convoys" => (
            json!({"fields": [field("name", &["caption"]), field("project", &[]), field("state", &["state"]), field("address", &[])], "primaryKey": ["name"],
                "subject": {"kind": "convoy", "field": "address"},
                "foreignKeys": [{"fields": ["project"], "reference": {"resource": "projects", "fields": ["name"]}, "relation": "parent"}]}),
            vec![json!({"name": "Berths", "project": "p", "address": CONVOY})],
        ),
        "agent_session" => (
            json!({"fields": [field("name", &[]), field("convoy", &[]), field("role", &["caption"]), field("state", &["state"]),
                field("inbox", &["inbox"]), field("address", &[])], "primaryKey": ["name"],
                "subject": {"kind": "session", "field": "address"},
                "foreignKeys": [{"fields": ["convoy"], "reference": {"resource": "convoys", "fields": ["name"]}, "relation": "parent"}]}),
            vec![session("Live")],
        ),
        "crew" => (
            json!({"fields": [field("address", &[]), field("role", &["caption"]), field("verb", &["message"])], "primaryKey": ["address"],
                "subject": {"kind": "role", "field": "address"}}),
            vec![json!({"address": CODER, "role": "coder", "verb": "message.send"})],
        ),
        "verbs" => {
            let flag = |name: &str| json!({"name": name, "type": "boolean"});
            let names = |name: &str| json!({"name": name, "type": "array", "items": {"type": "string"}});
            (
                json!({"fields": [field("name", &[]), field("subject", &[]), field("label", &[]), flag("default"), field("effect", &[]),
                    flag("idempotent"), field("picks", &[]), names("when"), names("reads"), field("source", &[])], "primaryKey": ["name"]}),
                vec![
                    json!({"name": "message.send", "subject": "role", "label": "Send", "default": true, "effect": "write", "idempotent": true,
                    "picks": "one", "when": [], "reads": [], "source": "builtin"}),
                    json!({"name": "message.answer", "subject": "message", "label": "Answer", "default": true, "effect": "write",
                    "idempotent": true, "picks": "one", "when": [], "reads": [], "source": "builtin"}),
                ],
            )
        }
        "verbs_params" => (
            json!({"fields": [field("verb", &[]), field("name", &[]), field("label", &[]), field("type", &[]),
                {"name": "required", "type": "boolean"}], "primaryKey": ["verb", "name"]}),
            ["message.send", "message.answer"]
                .map(|verb| json!({"verb": verb, "name": "text", "label": "Text", "type": "text", "required": true}))
                .to_vec(),
        ),
        _ => (json!({"fields": [field("name", &[])], "primaryKey": ["name"]}), vec![]),
    }
}

impl Page {
    fn open(admits: bool) -> Page {
        Page::served(Server { admits, ..Server::default() })
    }

    /// A page that shows its convoy's conversation.
    fn conversing() -> Page {
        let mut page = Page::served(Server { admits: true, crewed: true, ..Server::default() });
        page.fleet.show(Some(CONVOY));
        page.fleet.converse(Some(CONVOY), page.now);
        page.settle();
        page
    }

    fn served(server: Server) -> Page {
        let mut page = Page {
            fleet: Fleet::new(0, || [7; 16], 1),
            sidebar: Sidebar::new(CONFIG).unwrap(),
            server,
            now: Duration::from_secs(1),
            inbox: InboxView::default(),
            conversation: None,
            follow: None,
        };
        page.settle();
        page
    }

    fn message(&mut self, table: &str, mut message: Json) {
        message["id"] = self.server.subscribed[table]["id"].clone();
        let socket = *self.server.sockets.last().unwrap();
        self.fleet.hub.surface.received(socket, &deterministic_cbor(&wire(&message)), self.now);
    }

    fn subscribed(&mut self, sent: Json) {
        let Some(table) = sent["table"].as_str().map(str::to_owned) else { return };
        let resumed = sent.get("cursor").is_some();
        self.server.subscribed.insert(table.clone(), sent);
        if !resumed {
            let (mut schema, rows) = described(&table);
            if self.server.valued && table == "projects" {
                schema["fields"][1]["whereOperators"] = json!(["in"]);
            }
            self.message(&table, json!({"type": "table", "schema": schema, "incarnation": "a", "sequence": 1}));
            self.message(&table, json!({"type": "rows", "rows": rows, "sequence": 1}));
        }
        self.message(&table, json!({"type": "synced", "sequence": 1}));
    }

    fn call(&mut self, call: Call) {
        let (status, body) = match (self.server.admits, call.path.as_str()) {
            (false, _) => (401, json!({"error": {"message": "no session"}})),
            (_, "/") => (200, json!({"person": "person:me"})),
            (_, "/tables") => {
                let kinds = [
                    ("Project", "projects"),
                    ("Convoy", "convoys"),
                    ("AgentSession", "agent_session"),
                    ("TerminalSession", "terminal_session"),
                ];
                let kinds = kinds.iter().take(if self.server.crewed { 4 } else { 1 });
                let kinds = kinds.map(|(kind, table)| json!({"kind": kind, "root": table, "tables": [table], "subjects": [table]}));
                (200, json!({"kinds": kinds.collect::<Vec<_>>()}))
            }
            (_, path) if path.starts_with("/tables/convoys/rows?") => {
                assert!(path.ends_with("&where=address%20%3D%3D%20%22project%3Ap%2Fconvoy%3Ac%22"), "{path}");
                let row = |state: &&str| json!({"name": "Berths", "state": state, "home": "h", "metadata.name": "c"});
                return self.found(call.number, "convoys", self.server.retired.iter().map(row).collect());
            }
            (_, path) if path.starts_with("/tables/terminal_session/rows?") => {
                assert!(path.ends_with("&where=convoy%20%3D%3D%20%22c%22"), "{path}");
                return self.found(call.number, "terminal_session", vec![json!({"role": "coder", "agent_session": "c#1"})]);
            }
            _ => return self.server.called.push(call),
        };
        self.fleet.hub.calls.answered(call.number, status, body.to_string().into_bytes(), self.now);
    }

    fn found(&mut self, call: u64, table: &str, rows: Vec<Json>) {
        let lines = [json!({"type": "table", "schema": described(table).0}), json!({"type": "rows", "rows": rows})];
        self.fleet.hub.calls.answered(call, 200, lines.map(|line| format!("{line}\n")).concat().into_bytes(), self.now);
    }

    /// Serves the page until it asks for nothing more at this time.
    fn settle(&mut self) {
        loop {
            self.fleet.pump(&mut self.sidebar, self.now).unwrap();
            let date = Timestamp::from_unix_nanos(self.now.as_nanos() as i128);
            self.inbox = self.fleet.inbox(self.now, date).unwrap_or(std::mem::take(&mut self.inbox));
            if let Some(view) = self.fleet.conversation(self.now) {
                self.conversation = Some(view);
            }
            if let Some(follow) = self.fleet.poll_stream(self.now) {
                self.follow = Some(follow);
            }
            // As the page's sidebar follows it.
            self.sidebar.snapshot_shared();
            let mut asked = false;
            while let Some(socket) = self.fleet.hub.surface.poll_socket() {
                asked = true;
                self.server.admits |= self.server.signing_in && matches!(socket, Socket::Open(_));
                match socket {
                    Socket::Open(socket) if self.server.admits => {
                        self.server.sockets.push(socket);
                        self.fleet.hub.surface.opened(socket, self.now);
                    }
                    Socket::Open(socket) => self.fleet.hub.surface.closed(socket, "refused", self.now),
                    Socket::Send(_, frame) => self.subscribed(ciborium::from_reader(frame.as_slice()).unwrap()),
                    Socket::Close(_) => {}
                }
            }
            while let Some(call) = self.fleet.hub.calls.poll_call() {
                asked = true;
                self.call(call);
            }
            if !asked {
                return;
            }
        }
    }

    /// Serves the page as time passes, until its next socket opens.
    fn reconnect(&mut self) {
        let before = self.server.sockets.len();
        while self.server.sockets.len() == before {
            self.now = self.fleet.hub.due().expect("it tries again");
            self.settle();
        }
    }

    fn wait(&mut self, time: Duration) {
        let end = self.now + time;
        while let Some(due) = self.fleet.hub.due().filter(|&due| due < end) {
            self.now = due;
            self.settle();
        }
    }

    /// The sidebar's rows, each with whether it is drawn as old.
    fn rows(&self) -> Vec<(String, bool)> {
        let view = View::from(&StreamView::of(self.sidebar.snapshot_shared()));
        view.sections.iter().flat_map(|section| section.nodes.values()).map(|node| (node.label.clone(), node.stale)).collect()
    }
}

// All the page's tables share one WebSocket; on a drop the page shows
// its last data as old, and on return it recovers by cursor, without reading
// a table again.
#[test]
fn a_dropped_page_shows_what_it_had_as_old_and_catches_up_on_one_socket() {
    let mut page = Page::open(true);
    assert_eq!(page.rows(), [("Harbour".to_owned(), false)]);
    assert_eq!(page.inbox.rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["Which berth?"]);
    assert_eq!(page.fleet.standing().reading, Reading::Live);
    assert_eq!(page.server.sockets.len(), 1);
    assert!(page.server.subscribed.contains_key("inbox") && page.server.subscribed.contains_key("projects"));

    let socket = page.server.sockets[0];
    page.fleet.hub.surface.closed(socket, "it went away", page.now);
    page.fleet.pump(&mut page.sidebar, page.now).unwrap();
    assert_eq!(page.rows(), [("Harbour".to_owned(), true)]);
    assert_eq!(page.fleet.standing().reading, Reading::Old);

    page.now = page.fleet.hub.due().expect("it tries again");
    page.settle();
    assert_eq!(page.server.sockets.len(), 2);
    for (table, sent) in &page.server.subscribed {
        assert!(sent.get("cursor").is_some(), "{table} was read again whole");
    }
    assert_eq!(page.rows(), [("Harbour".to_owned(), false)]);
    assert_eq!(page.fleet.standing().reading, Reading::Live);

    page.message(
        "projects",
        json!({"type": "upsert", "sequence": 2, "key": ["p"], "row": {"name": "p", "title": "Quay", "address": "project:p"}}),
    );
    page.settle();
    assert_eq!(page.rows(), [("Quay".to_owned(), false)]);
}

// Time moves, so what is drawn of a date does with no message.
#[test]
fn an_inbox_row_grows_old_by_the_time_given_alone() {
    let mut page = Page::open(true);
    let young = page.inbox.rows[0].time.clone();
    page.now += 5 * MINUTE;
    page.settle();
    assert_ne!(page.inbox.rows[0].time, young);
}

// The page can tell a browser with no session from a flotillad that is away,
// which a refused WebSocket does not say.
#[test]
fn a_browser_flotillad_does_not_know_is_told_to_sign_in() {
    let page = Page::open(false);
    assert_eq!(page.fleet.standing().reading, Reading::SignedOut);

    // One whose session ends, as at a restart, too, until it signs in again.
    let mut page = Page::open(true);
    page.server.admits = false;
    page.fleet.hub.surface.closed(page.server.sockets[0], "it went away", page.now);
    page.settle();
    page.now = page.fleet.hub.due().expect("it tries again");
    page.settle();
    assert_eq!(page.fleet.standing().reading, Reading::SignedOut);
    page.server.admits = true;
    page.reconnect();
    assert_eq!(page.fleet.standing().reading, Reading::Live);

    // One that has long been refused is live as soon as its socket opens.
    let mut page = Page::open(false);
    let mut shown = Shown::open(&mut page, "boats");
    page.wait(5 * MINUTE);
    page.server.signing_in = true;
    page.reconnect();
    shown.turn(&mut page);
    assert_eq!(page.fleet.standing().reading, Reading::Live);
}

/// The rows of a table as the page shows them.
struct Shown {
    source: DescribedSource,
    grid: Grid,
}

impl Shown {
    fn open(page: &mut Page, table: &str) -> Shown {
        let wheres = page.fleet.open_rows(None, page.now);
        assert_eq!(wheres, Vec::<String>::new());
        let axis = || AxisConfig::new(0, 1.0);
        let mut shown = Shown { source: DescribedSource::new(table, Scope::new(NAMESPACE)), grid: Grid::new(axis(), axis()) };
        shown.turn(page);
        page.settle();
        shown.turn(page);
        shown
    }

    fn turn(&mut self, page: &mut Page) {
        for message in page.fleet.bring(&mut self.source, &mut self.grid, page.now).into_iter().flatten() {
            self.source.receive(message);
        }
        page.fleet.brought(&mut self.source, &mut self.grid, page.now);
    }
}

// What stands in the way of the table shown is said while the rest is live: a
// watch the server refused or ended, rows it left out, and a message
// that can't be read.
#[test]
fn the_page_says_what_its_table_is_without() {
    let mut page = Page::open(true);
    let mut shown = Shown::open(&mut page, "boats");
    assert_eq!(page.fleet.standing(), Standing { reading: Reading::Live, says: String::new(), retry: false });
    let mut after = |message: Json| {
        page.message("boats", message);
        shown.turn(&mut page);
        page.fleet.standing()
    };
    after(json!({"type": "table", "schema": described("boats").0, "incarnation": "a", "sequence": 2}));
    let row = json!([{"name": "a"}]);
    let partial = after(json!({"type": "rows", "rows": row, "cursor": "more", "sequence": 2}));
    assert_eq!((partial.reading, partial.says.is_empty()), (Reading::Live, false));
    let unread = after(json!({"type": "upsert", "sequence": 3}));
    assert_eq!((unread.reading, unread.says.is_empty()), (Reading::Behind, false));
    let ended = after(json!({"type": "ended"}));
    assert_eq!((ended.reading, ended.says.is_empty()), (Reading::Behind, false));

    let mut shown = Shown::open(&mut page, "boats");
    assert_eq!(page.fleet.standing().reading, Reading::Live, "another table starts over");
    page.message("boats", json!({"type": "error", "code": "bad_request", "message": "no such field"}));
    shown.turn(&mut page);
    let refused = page.fleet.standing();
    assert!(refused.reading == Reading::Behind && refused.says.contains("no such field"), "{refused:?}");
}

// A table the sidebar reads is refused: the page isn't live, says why whatever
// the table shown has to say, and offers a retry until the rows follow. A
// watch with a column that has gone is first opened without it.
#[test]
fn a_fleet_not_followed_is_said_over_the_table_shown() {
    let mut page = Page::served(Server { admits: true, valued: true, ..Server::default() });
    let mut shown = Shown::open(&mut page, "boats");
    page.message("boats", json!({"type": "rows", "rows": [{"name": "a"}], "cursor": "more", "sequence": 2}));
    shown.turn(&mut page);
    assert!(page.fleet.standing().says.contains("first"), "{:?}", page.fleet.standing());

    assert_eq!(page.server.subscribed["projects"]["values"], json!(["title"]));
    page.server.valued = false;
    let refuse = |page: &mut Page| {
        page.message("projects", json!({"type": "error", "code": "unknown_column", "message": "title"}));
        page.settle();
    };
    refuse(&mut page);
    assert_eq!(page.server.subscribed["projects"].get("values"), None);
    assert_eq!((page.fleet.standing().reading, page.rows()), (Reading::Live, vec![("Harbour".to_owned(), false)]));

    refuse(&mut page);
    let refused = page.fleet.standing();
    assert!(refused.reading == Reading::Old && refused.retry && refused.says.contains("refused its projects table (title)"), "{refused:?}");
    assert_eq!(page.rows(), [("Harbour".to_owned(), true)]);
    page.fleet.retry();
    page.settle();
    assert!(page.fleet.standing().reading == Reading::Live && !page.fleet.standing().retry);
    assert_eq!(page.rows(), [("Harbour".to_owned(), false)]);
}

// What the page shows is the sidebar's one open row: under its parents from
// the first, however late its tables come, and gone when it is left.
#[test]
fn the_sidebar_has_what_the_page_shows_as_open() {
    let mut page = Page::served(Server { admits: true, crewed: true, ..Server::default() });
    let open = |page: &Page| {
        let view = View::from(&StreamView::of(page.sidebar.snapshot_shared()));
        let nodes = view.sections.iter().flat_map(|section| section.nodes.values());
        let open = nodes.filter(|node| matches!(node.state, State::Live { selected: true, .. }));
        open.map(|node| (node.entity.id.clone(), node.depth)).collect::<Vec<_>>()
    };
    for (address, depth) in [(CONVOY, 1), (SESSION, 2)] {
        page.fleet.show(Some(address));
        page.settle();
        assert_eq!(open(&page), [(address.to_owned(), depth)]);
    }
    // One that finishes while it is open stays till another is opened.
    page.message("agent_session", json!({"type": "upsert", "sequence": 2, "key": ["c#1"], "row": session("Ended")}));
    page.settle();
    assert_eq!(open(&page), [(SESSION.to_owned(), 2)]);
    let rows = page.rows().len();
    page.fleet.show(Some("project:p/convoy:unlisted"));
    page.settle();
    assert_eq!(open(&page), []);
    assert_eq!(page.rows().len(), rows - 1);
    page.fleet.show(None);
    page.settle();
    assert_eq!(open(&page), []);
}

// A verb goes as its own request, and the sidebar's request ends with it.
#[test]
fn a_run_from_the_sidebar_is_posted_with_its_subject() {
    let mut page = Page::open(true);
    let subject = Subject { kind: "project".into(), address: "project:p".into() };
    page.fleet.run(9, "project.close", subject, "done");
    page.settle();
    let call = page.server.called.last().expect("a call");
    assert_eq!((call.method, call.path.as_str()), ("POST", "/verbs/project.close"));
    let body: Json = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
    assert_eq!(body["subjects"], json!(["project:p"]));
}

// The page takes a turn each second though nothing comes, and an idle one
// allocates nothing (AGENTS.md, "Allocation"); a changed row's is counted and
// printed.
#[test]
fn a_turn_in_which_nothing_came_allocates_nothing() {
    let mut page = Page::conversing();
    page.settle();
    let turn = |page: &mut Page| {
        allocations(|| {
            page.now += Duration::from_millis(1);
            page.fleet.pump(&mut page.sidebar, page.now).unwrap();
            let date = Timestamp::from_unix_nanos(page.now.as_nanos() as i128);
            assert!(page.fleet.inbox(page.now, date).is_none(), "the inbox reads as it did");
            assert!(page.fleet.conversation(page.now).is_none(), "the conversation reads as it did");
            page.fleet.restanding();
            page.fleet.tables();
            assert!(page.fleet.hub.surface.poll_socket().is_none() && page.fleet.hub.calls.poll_call().is_none());
        })
    };
    turn(&mut page);
    let idle = turn(&mut page);
    page.message(
        "projects",
        json!({"type": "upsert", "sequence": 2, "key": ["p"], "row": {"name": "p", "title": "Quay", "address": "project:p"}}),
    );
    println!("allocations: idle {idle}, one changed project {}", turn(&mut page));
    assert_eq!(idle, 0);
}

// The convoy's conversation is its coder's. A message goes once however often
// it is sent, counts as sent once flotillad answers, and is offered while
// their own row takes one, whatever the conversation's stream says.
#[test]
fn a_convoy_opens_its_crews_conversation_and_messages_them_once() {
    let mut page = Page::conversing();
    let Follow { stream, session: followed } = page.follow.take().expect("it is followed");
    assert_eq!(followed, SESSION);
    let now = page.now;
    page.fleet.conversation_mut().unwrap().refused(stream, 501, r#"{"error":"not served yet"}"#, now);
    page.settle();
    let view = page.conversation.clone().unwrap();
    assert_eq!((view.title.as_str(), view.role.as_str(), view.follows), ("Berths", "coder", Follows::Refused));
    let reply = view.reply.unwrap();
    assert_eq!((reply.inbox.as_str(), reply.prompt.as_str(), reply.button.as_str(), reply.offered), (CODER, "Message coder", "Send", true));

    page.fleet.reply("The north").unwrap();
    assert!(page.fleet.reply("The north").is_err());
    page.settle();
    let sent = |page: &Page| page.conversation.as_ref().unwrap().reply.as_ref().unwrap().sent.clone();
    assert_eq!(sent(&page), Sent::Pending);
    assert_eq!(page.server.called.len(), 1);
    let call = page.server.called.pop().unwrap();
    let body: Json = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
    assert_eq!(
        (call.path.as_str(), &body["subjects"], &body["params"]["text"]),
        ("/verbs/message.send", &json!([CODER]), &json!("The north"))
    );
    let answer = json!({"invocation": body["invocation"], "outcomes": [{"subject": CODER, "status": "done"}]});
    page.fleet.hub.calls.answered(call.number, 200, answer.to_string().into_bytes(), page.now);
    page.settle();
    assert_eq!(sent(&page), Sent::Idle);

    // They finish: their row goes, and with it the box.
    page.message("agent_session", json!({"type": "upsert", "sequence": 2, "key": ["c#1"], "row": session("Ended")}));
    page.message("crew", json!({"type": "delete", "sequence": 2, "key": [CODER]}));
    page.settle();
    let view = page.conversation.unwrap();
    assert!(!view.crew[0].running && view.reply.is_none(), "{view:?}");
}

// A finished crew has left every table: its convoy's own row still says what
// it was and how it ended, and its launches who was in it. Without the row
// nothing is known of it but its name.
#[test]
fn a_finished_crews_link_opens_its_conversation() {
    for retired in [Some("Landed"), None] {
        let mut page = Page::served(Server { admits: true, crewed: true, retired, ..Server::default() });
        page.message("agent_session", json!({"type": "delete", "sequence": 2, "key": ["c#1"]}));
        page.message("convoys", json!({"type": "delete", "sequence": 2, "key": ["Berths"]}));
        page.settle();
        page.fleet.converse(Some(CONVOY), page.now);
        page.settle();
        let view = page.conversation.clone().unwrap();
        assert!(view.reply.is_none());
        let Some(Follow { stream, session }) = page.follow.take() else {
            assert_eq!((retired, view.title.as_str(), view.follows), (None, "c", Follows::Nobody));
            assert!(view.says.starts_with("This crew isn't listed any more."), "{}", view.says);
            continue;
        };
        assert_eq!((retired, session.as_str(), view.title.as_str()), (Some("Landed"), SESSION, "Berths"));
        assert_eq!((view.role.as_str(), view.crew.len()), ("coder", 1));
        page.fleet.conversation_mut().unwrap().opened(stream, page.now);
        page.settle();
        let view = page.conversation.clone().unwrap();
        assert_eq!((view.follows, view.says.as_str()), (Follows::Finished, "This session has finished. The crew's work landed."));

        // One of its sessions keeps what was read of the crew.
        page.fleet.converse(Some(SESSION), page.now);
        page.settle();
        let view = page.conversation.unwrap();
        assert_eq!((view.title.as_str(), view.session.as_deref(), view.crew.len()), ("Berths", Some(SESSION), 1));
    }
}

// A message the page leaves while its act is on its way is kept until the page
// has said how that went, and then let go.
#[test]
fn a_message_left_with_an_act_on_its_way_is_kept() {
    let mut page = Page::served(Server { admits: true, crewed: true, ..Server::default() });
    let frame = |page: &mut Page| {
        page.settle();
        page.fleet.message(page.now, Timestamp::from_unix_nanos(page.now.as_nanos() as i128))
    };
    page.fleet.read(MESSAGE, page.now);
    frame(&mut page);
    let view = (0..4).find_map(|_| frame(&mut page).filter(|view| view.stands == Stands::Waiting)).expect("the message");
    assert_eq!((view.title.as_str(), view.conversation.as_deref()), ("Which berth?", Some(CONVOY)));
    assert_eq!(view.acts.iter().map(|act| act.verb.as_str()).collect::<Vec<_>>(), ["message.answer"]);
    page.settle();
    assert!(page.conversation.as_ref().is_some_and(|shown| shown.reply.is_none()), "only the message's own box is shown");

    page.fleet.act(view.acts[0].index, &["The north one.".to_owned()]).expect("it is sent");
    frame(&mut page);
    page.fleet.converse(None, page.now);
    frame(&mut page);
    let call = page.server.called.pop().expect("the answer was posted");
    let body: Json = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
    let outcome =
        json!({"invocation": body["invocation"], "outcomes": [{"subject": MESSAGE, "status": "refused", "reason": "already answered"}]});
    page.fleet.hub.calls.answered(call.number, 200, outcome.to_string().into_bytes(), page.now);
    frame(&mut page);
    page.fleet.read(MESSAGE, page.now);
    let view = frame(&mut page).expect("the page shows it afresh");
    assert_eq!((view.failed.as_str(), view.pending), ("already answered", false), "refused while the page was elsewhere");

    page.fleet.converse(None, page.now);
    page.fleet.read(MESSAGE, page.now);
    let view = (0..4).find_map(|_| frame(&mut page).filter(|view| view.stands == Stands::Waiting)).expect("the message");
    assert_eq!(view.failed, "", "told once, it was let go and is read anew");
}
