//! flotillad's described tables as it describes and sends them, and a
//! core running the daily driver's template that their patches feed.
#![allow(dead_code)]

use binnacle_described::{decode_json_line, Event, HostRequest, Listing, Message, VerbRequest};
use serde_json::{json, Value as Json};
use wheelhouse_core::presentation::PlacementNode;
use wheelhouse_core::{EntityRef, MetadataPatch, Sidebar};
use wheelhouse_tables::{Ask, Came, Reads, Slot, Subjects, TableId, SOURCE};

pub const TEMPLATE: &str = include_str!("../../../../data/sidebar/daily-driver.kdl");
pub const PROVIDER: &str = "fleet";

/// The listing's marks, as flotillad lists them, with a convoy's linked
/// change requests and issues among its subject tables.
pub fn listing() -> Listing {
    Listing::from_json(&json!({"kinds": [
        {"kind": "Project", "root": "projects", "tables": ["projects"], "subjects": ["projects"], "facets": ["projects"]},
        {"kind": "Convoy", "root": "convoys", "tables": ["convoys", "convoy", "convoy_subjects"], "subjects": ["convoys", "convoy_subjects"], "facets": ["convoys"]},
        {"kind": "Vessel", "tables": ["vessels"], "subjects": ["vessels"]},
        {"kind": "ChangeRequest", "tables": ["change_request"], "subjects": ["change_request"]},
        {"kind": "AgentSession", "tables": ["agent_session"], "subjects": ["agent_session"], "facets": ["agent_session"]},
        {"kind": "TerminalSession", "tables": ["terminal_session"], "facets": ["terminal_session"]},
        {"kind": "Process", "tables": ["process"], "facets": ["process"]},
        {"kind": "SessionLog", "tables": ["session_logs"], "subjects": ["session_logs"]},
    ]}))
    .unwrap()
}

/// `flotilla attach`, a route to `presentation`: a session's terminal. A
/// convoy or project has no route of its own; its agents are its sessions
/// (flotilla#4668).
pub fn attach(presentation: &str) -> Json {
    json!({"recipe": "command", "label": "Attach", "presentation": presentation, "argv": ["flotilla", "attach", "{address}"]})
}

pub fn description(table: &str) -> Json {
    let field = |name: &str, roles: &[&str]| json!({"name": name, "type": "string", "roles": roles});
    match table {
        "projects" => json!({
            "fields": [field("metadata.name", &[]), field("spec.display_name", &["caption"]), field("status.phase", &["state"]), field("address", &[])],
            "primaryKey": ["metadata.name"],
            "subject": {"kind": "project", "field": "address"},
            "facets": [{"recipe": "command", "label": "Open", "argv": ["flotilla", "view", "{address}"], "presentation": "tui"}],
        }),
        "convoys" => json!({
            "fields": [field("resource.home", &[]), field("metadata.name", &[]), field("spec.project_ref", &[]), field("spec.title", &["caption"]), field("spec.role", &["caption"]),
                field("status.phase", &["state"]),
                field("status.message", &["badge"]), field("readiness", &[]), field("host", &[]), field("address", &[])],
            "primaryKey": ["metadata.name"],
            "subject": {"kind": "convoy", "field": "address"},
            "foreignKeys": [{"fields": ["spec.project_ref"], "reference": {"resource": "projects", "fields": ["metadata.name"]}, "relation": "parent"}],
        }),
        "vessels" => json!({
            "fields": [field("metadata.name", &[]), field("spec.vessel_name", &["caption"]), field("status.phase", &["state"]), field("address", &[]), field("spec.convoy_ref", &[])],
            "primaryKey": ["metadata.name"],
            "subject": {"kind": "vessel", "field": "address"},
            "foreignKeys": [{"fields": ["spec.convoy_ref"], "reference": {"resource": "convoys", "fields": ["metadata.name"]}, "relation": "parent"}],
        }),
        "agent_session" => json!({
            "fields": [field("resource.home", &["key"]), field("resource.name", &["key"]), field("convoy", &[]), field("role", &["caption"]),
                field("state", &["state"]), field("activity", &["badge"]), field("address", &[]), field("thread_id", &[])],
            "primaryKey": ["resource.home", "resource.name"],
            "subject": {"kind": "session", "field": "address"},
            "foreignKeys": [{"fields": ["convoy"], "reference": {"resource": "convoys", "fields": ["metadata.name"]}, "relation": "parent"}],
            "facets": [attach("terminal")],
        }),
        // A subject table of more than one kind: its description names none.
        "convoy_subjects" => json!({
            "fields": [field("resource.home", &["key"]), field("convoy", &["key"]), field("position", &["key"]), field("subject", &[]),
                field("reference", &["caption"]),
                field("source", &["badge"])],
            "primaryKey": ["resource.home", "convoy", "position"],
            "subject": {"field": "subject"},
            "foreignKeys": [{"fields": ["convoy"], "reference": {"resource": "convoys", "fields": ["metadata.name"]}, "relation": "parent"}],
        }),
        "forge" => json!({
            "fields": [field("resource.name", &["key"]), field("forge_kind", &[]), field("https_url", &[])],
            "primaryKey": ["resource.name"],
        }),
        // Named by its address, which the store declares its subject; its
        // observations are null until the forge reports them.
        "change_request" => {
            let observed = |name: &str, values: &[&str]| json!({"name": name, "type": "string", "constraints": {"enum": values}});
            json!({
                "fields": [json!({"name": "address", "type": "address", "constraints": {"required": true}}), field("number", &[]),
                    observed("state", &["Open", "Draft", "Merged", "Closed"]), observed("checks", &["Pass", "Fail", "Pending"]),
                    observed("mergeable", &["Mergeable", "Conflicting"]),
                    observed("review_decision", &["Approved", "ChangesRequested", "Required", "None"]),
                    json!({"name": "actionable_at_head", "type": "boolean"})],
                "primaryKey": ["address"],
                "subject": {"field": "address"},
            })
        }
        "terminal_session" => json!({
            "fields": [field("resource.home", &["key"]), field("resource.name", &["key"]), field("agent_session.home", &[]), field("agent_session", &[]),
                field("identity", &[]), field("scope", &[]), field("name", &[]), field("label", &[]), field("runtime_root", &[]), field("daemon", &[]),
                field("state", &["state"]), field("ending", &[]), field("source_adapter", &["badge"])],
            "primaryKey": ["resource.home", "resource.name"],
            "foreignKeys": [{"fields": ["agent_session.home", "agent_session"],
                "reference": {"resource": "agent_session", "fields": ["resource.home", "resource.name"]}, "relation": "facet-of"}],
            "facets": [{"recipe": "cleat-session", "label": "Terminal", "presentation": "terminal", "endpoint": {"scope": "scope", "name": "name", "label": "label",
                "session": "identity", "host": "resource.home", "runtime_root": "runtime_root", "daemon": "daemon"},
                "state": "state", "reachable": ["Realised"], "reason": "ending"}],
        }),
        // A feeder: its conversation.
        "process" => json!({
            "fields": [field("resource.home", &["key"]), field("resource.name", &["key"]), field("agent_session.home", &[]), field("agent_session", &[]),
                field("state", &["state"]), field("thread", &[]), field("scope", &[]), field("name", &[]), field("label", &[]),
                field("openable", &[]), field("unreachable", &[])],
            "primaryKey": ["resource.home", "resource.name"],
            "foreignKeys": [{"fields": ["agent_session.home", "agent_session"],
                "reference": {"resource": "agent_session", "fields": ["resource.home", "resource.name"]}, "relation": "facet-of"}],
            "facets": [{"recipe": "agent-session", "label": "Conversation", "presentation": "conversation", "endpoint": {"scope": "scope", "name": "name", "label": "label", "thread": "thread"},
                "state": "openable", "reachable": ["Realised"], "reason": "unreachable"}],
        }),
        // What was saved of each session, by the session's own address.
        "session_logs" => json!({
            "fields": [field("address", &["key"]), field("store", &[]), json!({"name": "closed", "type": "boolean"})],
            "primaryKey": ["address"],
            "subject": {"kind": "session", "field": "address"},
        }),
        other => panic!("no table {other}"),
    }
}

pub fn project(name: &str, display: &str) -> Json {
    json!({"metadata.name": name, "spec.display_name": display, "status.phase": "Active", "address": format!("project:{name}")})
}

pub fn convoy(name: &str, project: &str, role: &str, phase: &str) -> Json {
    json!({"resource.home": "feta", "metadata.name": name, "spec.project_ref": project, "spec.title": null, "spec.role": role, "status.phase": phase,
        "address": format!("project:{project}/convoy:{name}")})
}

pub fn session(name: &str, convoy: &str, role: &str, state: &str) -> Json {
    json!({"resource.home": "feta", "resource.name": name, "convoy": convoy, "role": role, "state": state, "activity": "Working",
        "address": format!("host:feta/convoy:{convoy}/role:{role}/session:{name}")})
}

pub fn session_address(name: &str, convoy: &str, role: &str) -> String {
    format!("host:feta/convoy:{convoy}/role:{role}/session:{name}")
}

/// The `position`th subject `convoy` links, by its address.
pub fn link(convoy: &str, position: i64, subject: &str, source: &str) -> Json {
    json!({"resource.home": "feta", "convoy": convoy, "position": position, "subject": subject, "reference": reference(subject),
        "source": source})
}

/// A linked subject as its forge writes it, which flotillad captions a link
/// by: `org/repo!5` for `forge:github/repo:org%2Frepo/cr:5`, `org/repo#7`
/// for an issue.
pub fn reference(address: &str) -> String {
    let mut parts = address.split('/');
    let repo = parts.find_map(|part| part.strip_prefix("repo:")).unwrap_or_default().replace("%2F", "/");
    let (kind, number) = address.rsplit('/').next().and_then(|last| last.split_once(':')).unwrap_or_default();
    format!("{repo}{}{number}", if kind == "cr" { "!" } else { "#" })
}

/// What a forge observed of the change request at `address`: its state,
/// checks, mergeability, review decision and whether a review asks
/// something of its head, each null until reported.
pub fn change_request(address: &str, observed: [Option<&str>; 4], actionable_at_head: Option<bool>) -> Json {
    let [state, checks, mergeable, review_decision] = observed;
    json!({"address": address, "number": "5", "state": state, "checks": checks, "mergeable": mergeable,
        "review_decision": review_decision, "actionable_at_head": actionable_at_head})
}

/// The provider's subjects, the core they feed, and the time.
pub struct Fleet {
    pub subjects: Subjects,
    pub sidebar: Sidebar,
    pub now: u64,
}

impl Fleet {
    /// Every listed table described, none with rows yet.
    pub fn new() -> Fleet {
        let mut fleet = Fleet { subjects: Subjects::new(&listing()), sidebar: Sidebar::new(TEMPLATE).unwrap(), now: 1_000 };
        let tables: Vec<String> = fleet.subjects.tables().map(|(_, name)| name.to_owned()).collect();
        for table in tables {
            fleet.send(&table, json!({"type": "table", "schema": description(&table)}));
        }
        fleet
    }

    pub fn id(&self, table: &str) -> TableId {
        self.subjects.tables().find(|(_, name)| *name == table).unwrap().0
    }

    /// One message on `table`'s watch, served as the provider serves it,
    /// and the patches it gave the core.
    pub fn send(&mut self, table: &str, message: Json) -> Vec<MetadataPatch> {
        self.subjects.requests();
        let id = self.id(table);
        self.subjects.receive(id, Message::from_json(&message).unwrap());
        self.subjects.requests();
        self.now += 10;
        let patches = self.subjects.changes();
        self.sidebar.apply(self.now, PROVIDER, patches.clone()).unwrap();
        patches
    }

    pub fn rows(&mut self, table: &str, rows: Vec<Json>) -> Vec<MetadataPatch> {
        self.send(table, json!({"type": "rows", "rows": rows}))
    }

    pub fn upsert(&mut self, table: &str, key: Json, row: Json) -> Vec<MetadataPatch> {
        self.send(table, json!({"type": "upsert", "key": key, "row": row}))
    }

    /// Every table has been read: the core hears what they list whole, and
    /// that the fleet is fresh.
    pub fn read(&mut self) {
        self.sidebar.apply(self.now, PROVIDER, [self.subjects.listed().patch(SOURCE)]).unwrap();
        self.sidebar.set_provider_stale(PROVIDER, false);
    }

    pub fn tree(&self) -> Vec<(usize, String, String)> {
        shown(&self.sidebar)
    }

    pub fn entity(&self, kind: &str, id: &str) -> EntityRef {
        EntityRef::new(PROVIDER, kind, id)
    }
}

/// The tree's nodes as `(depth, kind, label)`, in order.
pub fn shown(sidebar: &Sidebar) -> Vec<(usize, String, String)> {
    region(sidebar, "tree")
}

/// Region `name`'s nodes as `(depth, kind, label)`, in order.
pub fn region(sidebar: &Sidebar, name: &str) -> Vec<(usize, String, String)> {
    pub fn walk(nodes: &[std::rc::Rc<PlacementNode>], depth: usize, out: &mut Vec<(usize, String, String)>) {
        for node in nodes {
            out.push((depth, node.entity.kind.clone(), node.label.clone()));
            walk(&node.children, depth + 1, out);
        }
    }
    let snapshot = sidebar.snapshot();
    let section = snapshot.surface.sections.iter().find(|s| s.name == name).expect("the region");
    let mut out = Vec::new();
    walk(&section.nodes, 0, &mut out);
    out
}

/// The first node of `kind` labelled `label`, in any region.
pub fn find(sidebar: &Sidebar, kind: &str, label: &str) -> Option<std::rc::Rc<PlacementNode>> {
    fn walk(nodes: &[std::rc::Rc<PlacementNode>], kind: &str, label: &str) -> Option<std::rc::Rc<PlacementNode>> {
        (nodes.iter())
            .find_map(|n| (n.entity.kind == kind && n.label == label).then(|| n.clone()).or_else(|| walk(&n.children, kind, label)))
    }
    let snapshot = sidebar.snapshot();
    snapshot.surface.sections.iter().find_map(|section| walk(&section.nodes, kind, label))
}

pub fn tree(nodes: &[(usize, &str, &str)]) -> Vec<(usize, String, String)> {
    nodes.iter().map(|(d, k, l)| (*d, k.to_string(), l.to_string())).collect()
}

/// The terminal an agent session runs in, as its launch describes it: in
/// a vessel, whose Cleat daemon its Tender publication names.
pub fn terminal(name: &str, session: &str, state: &str) -> Json {
    json!({"resource.home": "feta", "resource.name": name, "agent_session.home": "feta", "agent_session": session,
        "identity": format!("cleat-{name}"), "scope": "vessel/v1", "name": "vessel/v1/cleat/default", "label": "cleat",
        "runtime_root": "/run/cleat", "daemon": "default@3", "state": state, "ending": null, "source_adapter": "claude"})
}

/// A terminal in no vessel: it has only its host's paths.
pub fn host_terminal(name: &str, session: &str, state: &str) -> Json {
    json!({"resource.home": "feta", "resource.name": name, "agent_session.home": "feta", "agent_session": session,
        "identity": format!("cleat-{name}"), "scope": null, "name": null, "label": null,
        "runtime_root": "/run/cleat", "daemon": "default@3", "state": state, "ending": null, "source_adapter": "claude"})
}

/// The feeder an agent session's conversation runs in, in vessel v1: while
/// it is `Realised` it is reachable on its thread; once it has gone, it says
/// why not.
pub fn feeder(name: &str, session: &str, state: &str) -> Json {
    let unreachable = (state != "Realised").then_some("the feeder has stopped");
    json!({"resource.home": "feta", "resource.name": name, "agent_session.home": "feta", "agent_session": session, "state": state,
        "thread": "thread-1", "scope": "vessel/v1", "name": "vessel/v1/fearnought", "label": "agent-view", "openable": state,
        "unreachable": unreachable})
}

/// A project with a convoy and its agent session `s1`.
pub fn crewed() -> Fleet {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    fleet.rows("agent_session", vec![session("s1", "c1", "coder", "Live")]);
    fleet
}

pub fn random() -> [u8; 16] {
    [7; 16]
}

pub fn message(json: Json) -> Came {
    Came::Event(Event::Message(decode_json_line(json.to_string().as_bytes()).expect("a message")))
}

/// A whole table, as a watch opens it.
pub fn opened(schema: Json, rows: Vec<Json>) -> Vec<Came> {
    let mut all = vec![message(json!({"type": "table", "schema": schema})), message(json!({"type": "rows", "rows": rows}))];
    all.push(Came::Event(Event::Message(Message::Synced { sequence: Some(1) })));
    all
}

pub fn asks(reads: &mut impl Reads) -> Vec<(Slot, Ask)> {
    std::iter::from_fn(|| reads.poll_ask()).collect()
}

/// The slot each table is watched in.
pub fn watch_of(asks: &[(Slot, Ask)], table: &str) -> Slot {
    let found = asks.iter().rev().find(|(_, ask)| matches!(ask, Ask::Watch(HostRequest::OpenWatch(watch)) if watch.table == table));
    found.unwrap_or_else(|| panic!("no watch of {table} in {asks:?}")).0
}

pub fn give(reads: &mut impl Reads, slot: Slot, all: Vec<Came>) {
    all.into_iter().for_each(|came| reads.receive(slot, came));
}

pub fn verb_run(asks: Vec<(Slot, Ask)>) -> (Slot, VerbRequest) {
    let runs = asks.into_iter().filter_map(|(slot, ask)| match ask {
        Ask::Invoke(HostRequest::InvokeVerb(run)) => Some((slot, run)),
        _ => None,
    });
    let [run] = <[_; 1]>::try_from(runs.collect::<Vec<_>>()).expect("one run");
    run
}

/// A row of the server's `verbs`, on the subject kind its name starts with,
/// with what `more` says.
pub fn verb(name: &str, label: &str, effect: &str, more: Json) -> Json {
    let kind = name.split('.').next();
    let mut row = json!({"name": name, "subject": kind, "label": label, "default": false, "effect": effect, "idempotent": true,
        "picks": "one", "when": [], "reads": [], "source": "builtin"});
    row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    row
}

/// Something `verb` asks for.
pub fn param(verb: &str, name: &str, label: &str, ty: &str) -> Json {
    json!({"verb": verb, "name": name, "label": label, "type": ty, "required": true})
}

/// Answers the watches of the server's verbs.
pub fn give_verbs(reads: &mut impl Reads, asks: &[(Slot, Ask)], verbs: Vec<Json>, params: Vec<Json>) {
    let text = |name: &str| json!({"name": name, "type": "string"});
    let texts = |name: &str| json!({"name": name, "type": "array", "items": {"type": "string"}});
    let flag = |name: &str| json!({"name": name, "type": "boolean"});
    let fields = json!([
        text("name"),
        text("subject"),
        text("label"),
        text("help"),
        flag("default"),
        text("effect"),
        flag("idempotent"),
        text("picks"),
        texts("when"),
        texts("person_when"),
        text("confirm"),
        flag("crew_only"),
        flag("unlisted"),
        json!({"name": "order", "type": "integer"}),
        texts("reads"),
        text("source")
    ]);
    give(reads, watch_of(asks, "verbs"), opened(json!({"fields": fields, "primaryKey": ["name"]}), verbs));
    let fields = json!([text("verb"), text("name"), text("label"), text("type"), flag("required")]);
    give(reads, watch_of(asks, "verbs_params"), opened(json!({"fields": fields, "primaryKey": ["verb", "name"]}), params));
}
