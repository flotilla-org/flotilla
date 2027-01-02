//! What becomes of a saved workspace whose subject failed, or was still
//! running, when Wheelhouse was last open. Its fleet may still list the
//! subject, may have dropped it since, or may not have been read yet.
//! Everything here follows a restart: the workspace comes from its records.

mod support;

use std::collections::{BTreeMap, BTreeSet};

use binnacle_described::{Event, HostRequest, Message};
use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::lifecycle::CloseKind;
use wheelhouse_core::listed::Listed;
use wheelhouse_core::presentation::PlacementNode;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::wait::SlotWait;
use wheelhouse_core::{tab_workspace_id, EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, WorkspaceId};
use wheelhouse_tables::{Ask, Came, Provider, Reads, Slot};

const WHY: &str = "GitHub refused an access token";

fn governor(name: &str, phase: &str) -> Json {
    let mut row = convoy(name, "wheelhouse", "governor", phase);
    if phase == "Failed" {
        row["status.message"] = json!(WHY);
    }
    row
}

fn subject(fleet: &Fleet, name: &str) -> EntityRef {
    fleet.entity("convoy", &format!("project:wheelhouse/convoy:{name}"))
}

fn show(fleet: &mut Fleet, open: &[WorkspaceId]) {
    let workspaces = (open.iter().enumerate())
        .map(|(position, &id)| Workspace { id, position, name: "governor".into(), selected: position == 0 })
        .collect();
    fleet.sidebar.observe(workspaces, vec![]);
}

fn open(fleet: &mut Fleet, subject: &EntityRef) -> WorkspaceId {
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: subject.clone() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    let workspace = tab_workspace_id(1);
    fleet.sidebar.complete(request_id, Ok(Some(workspace)));
    show(fleet, &[workspace]);
    assert_eq!(row(fleet, subject).expect("it has a row").close, Some(CloseKind::Detach));
    workspace
}

/// Wheelhouse started again from what `before` saved, with `workspace` open
/// and its fleet not read yet.
fn restart(before: &Fleet, workspace: WorkspaceId) -> Fleet {
    let mut fleet = Fleet::new();
    for name in before.sidebar.record_names() {
        fleet.sidebar.import_record(&name, &before.sidebar.export_record(&name).unwrap()).unwrap();
    }
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    show(&mut fleet, &[workspace]);
    fleet
}

/// Wheelhouse started again with a workspace open for convoy `c1`, whose
/// `phase` was the last it saw.
fn restarted(phase: &str) -> (Fleet, WorkspaceId) {
    let mut before = Fleet::new();
    before.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    before.rows("convoys", vec![governor("c1", phase)]);
    let subject = subject(&before, "c1");
    let workspace = open(&mut before, &subject);
    (restart(&before, workspace), workspace)
}

/// The fleet's rows come, and then it has been read.
fn read(fleet: &mut Fleet, convoys: Vec<Json>) {
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", convoys);
    fleet.read();
}

fn row(fleet: &Fleet, entity: &EntityRef) -> Option<PlacementNode> {
    fn walk(nodes: &[std::rc::Rc<PlacementNode>], entity: &EntityRef) -> Option<PlacementNode> {
        nodes.iter().find_map(|node| if node.entity == *entity { Some((**node).clone()) } else { walk(&node.children, entity) })
    }
    fleet.sidebar.snapshot().surface.sections.iter().find_map(|section| walk(&section.nodes, entity))
}

fn close_of(fleet: &Fleet, name: &str) -> Option<CloseKind> {
    row(fleet, &subject(fleet, name)).expect("the convoy has a row").close
}

/// Closes the workspace as its row does. Whether the host is to keep it.
fn close(fleet: &mut Fleet, workspace: WorkspaceId) -> bool {
    let effects = fleet.sidebar.dispatch(Action::CloseWorkspace { workspace, keep: true }).unwrap();
    let Some(&HostEffect::CloseWorkspace { kept, .. }) = effects.first() else { panic!("expected a close: {effects:?}") };
    show(fleet, &[]);
    kept
}

fn says(wait: SlotWait) -> (String, String) {
    (wait.title().unwrap_or_default().to_owned(), wait.detail().unwrap_or_default())
}

/// The dead katzensteg governor (wheelhouse#997): closing one the fleet
/// dropped discards it, and only the live one of the same name is left.
#[test]
fn a_failed_convoy_no_longer_listed_goes_when_closed() {
    for phase in ["Failed", "Active"] {
        let (mut fleet, workspace) = restarted(phase);
        read(&mut fleet, vec![governor("c2", "Active")]);
        assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Destroy), "{phase}");
        assert!(!close(&mut fleet, workspace), "{phase}: nothing of it is kept");
        assert!(row(&fleet, &subject(&fleet, "c1")).is_none(), "{phase}: {:?}", fleet.tree());
        assert!(row(&fleet, &subject(&fleet, "c2")).is_some(), "{phase}");
        assert!(!fleet.sidebar.registered_workspaces().contains(&workspace), "{phase}");
    }
}

#[test]
fn a_failed_convoy_still_listed_stays_when_closed() {
    let (mut fleet, workspace) = restarted("Failed");
    read(&mut fleet, vec![governor("c1", "Failed")]);
    assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach));
    assert!(close(&mut fleet, workspace), "it can be relaunched, so its layout is kept");
    assert!(row(&fleet, &subject(&fleet, "c1")).is_some());
}

/// One dropped from the list and listed again as failed can be relaunched.
#[test]
fn a_failed_convoy_listed_again_has_not_ended() {
    let (mut fleet, _) = restarted("Failed");
    read(&mut fleet, vec![]);
    assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Destroy));
    fleet.rows("convoys", vec![governor("c1", "Failed")]);
    assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach));
}

#[test]
fn a_fleet_not_read_ends_nothing() {
    for phase in ["Failed", "Active"] {
        // Nothing has come.
        let (mut fleet, _) = restarted(phase);
        assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach), "{phase}: not connected");
        // Some tables have, but not all.
        fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
        fleet.rows("convoys", vec![governor("c2", "Active")]);
        assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach), "{phase}: still being read");
        // Its subscription is removed after it was read.
        let (mut fleet, _) = restarted(phase);
        read(&mut fleet, vec![governor("c1", phase)]);
        fleet.sidebar.retract_provider(PROVIDER);
        assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach), "{phase}: unsubscribed");
        let (mut fleet, _) = restarted(phase);
        fleet.sidebar.apply(fleet.now, "another", [Listed::AllBut(BTreeSet::new()).patch("another")]).unwrap();
        assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach), "{phase}: another fleet was read");
    }
}

/// Scripts and the git watcher never say what they list whole.
#[test]
fn a_provider_that_never_says_what_it_lists_ends_nothing() {
    let (before, workspace) = restarted("Failed");
    let mut fleet = Fleet::new();
    for name in before.sidebar.record_names() {
        fleet.sidebar.import_record(&name, &before.sidebar.export_record(&name).unwrap()).unwrap();
    }
    show(&mut fleet, &[workspace]);
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.sidebar.set_provider_stale(PROVIDER, false);
    assert_eq!(close_of(&fleet, "c1"), Some(CloseKind::Detach));
}

/// Its open workspace says it failed rather than waiting for a terminal,
/// with the reason while that is known.
#[test]
fn an_unlisted_failed_convoys_workspace_says_it_failed() {
    let primary = |fleet: &Fleet, workspace| {
        let slots = fleet.sidebar.slots(workspace).unwrap();
        says(fleet.sidebar.slot_wait(workspace, &slots[0].key).unwrap())
    };
    let (mut fleet, workspace) = restarted("Failed");
    read(&mut fleet, vec![]);
    assert_eq!(primary(&fleet, workspace).0, "This crew failed");

    let (mut fleet, workspace) = restarted("Failed");
    read(&mut fleet, vec![governor("c1", "Failed")]);
    assert_eq!(primary(&fleet, workspace), ("This crew failed".into(), WHY.into()));
    fleet.send("convoys", json!({"type": "delete", "key": ["c1"]}));
    assert_eq!(primary(&fleet, workspace), ("This crew failed".into(), WHY.into()), "removed while watched");
}

/// A profile with a workspace open for each of three attempts at the
/// governor that failed and were dropped, and the live one's
/// (wheelhouse#997): only the live governor has a row.
#[test]
fn only_the_live_governor_has_a_row() {
    let mut before = Fleet::new();
    before.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    let attempts = ["g%235838", "g%235928", "g%235973", "g%236619"];
    before.rows("convoys", attempts.iter().map(|name| governor(name, "Failed")).collect());
    let mut open = vec![];
    for (at, name) in attempts.iter().enumerate() {
        let entity = subject(&before, name);
        let effects = before.sidebar.dispatch(Action::Activate { entity }).unwrap();
        let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
        let workspace = tab_workspace_id(at as u64 + 1);
        before.sidebar.complete(request_id, Ok(Some(workspace)));
        open.push(workspace);
        show(&mut before, &open);
    }
    let labels =
        |fleet: &Fleet| fleet.tree().into_iter().filter(|(_, kind, _)| kind == "convoy").map(|(_, _, label)| label).collect::<Vec<_>>();
    assert_eq!(labels(&before), ["governor #5838", "governor #5928", "governor #5973", "governor #6619"], "each is told apart");

    // Started again, showing the live one.
    open.rotate_right(1);
    let mut fleet = restart(&before, open[0]);
    show(&mut fleet, &open);
    assert_eq!(fleet.sidebar.follow_finished(1), [], "nothing goes before its fleet is read");
    read(&mut fleet, vec![governor("g%236619", "Active")]);
    for effect in fleet.sidebar.follow_finished(2) {
        let HostEffect::ReadOutcome { request_id, .. } = effect else { panic!("unexpected {effect:?}") };
        fleet.sidebar.complete_outcome(request_id, None, None);
    }
    let mut closed = vec![];
    for effect in fleet.sidebar.follow_finished(2) {
        match effect {
            HostEffect::CloseWorkspace { workspace, kept: false } => closed.push(workspace),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(closed, open[1..]);
    show(&mut fleet, &open[..1]);
    assert_eq!(labels(&fleet), ["governor"], "alone, it needs no number");
}

/// Any kind of subject goes by the same rule, one Wheelhouse has no rule for
/// included: its state as described, and whether its provider lists it.
#[test]
fn a_subject_of_any_kind_goes_by_whether_it_is_listed() {
    fn publish(fleet: &mut Fleet, subject: &EntityRef, state: &str) {
        fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
        let text = |value: &str| MetadataValue::Text(value.into());
        let facts = [
            ("entity.kind", text(&subject.kind)),
            ("entity.id", text(&subject.id)),
            ("display.label", text("Outage")),
            ("subject.state", text(state)),
            ("subject.parent", MetadataValue::EntityRefs(vec![fleet.entity("project", "project:wheelhouse")])),
            ("action.primary.recipe", text("true")),
        ];
        let set = facts.map(|(key, value)| (key.to_owned(), MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None }));
        let patch = MetadataPatch {
            target: MetadataTarget::Entity(subject.clone()),
            source_id: "test".into(),
            set: set.into_iter().collect(),
            unset: vec![],
        };
        fleet.now += 10;
        fleet.sidebar.apply(fleet.now, PROVIDER, vec![patch]).unwrap();
    }
    for kind in ["session", "incident"] {
        for (listed, kept) in [(Some("Failed"), true), (Some("Investigating"), true), (Some("Retired"), false), (None, false)] {
            let mut before = Fleet::new();
            let subject = before.entity(kind, "incident:7");
            publish(&mut before, &subject, "Live");
            let workspace = open(&mut before, &subject);
            let mut fleet = restart(&before, workspace);
            match listed {
                Some(state) => publish(&mut fleet, &subject, state),
                None => drop(fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")])),
            }
            assert_eq!(row(&fleet, &subject).unwrap().close, Some(CloseKind::Detach), "{kind} {listed:?}: still being read");
            fleet.read();
            assert_eq!(close(&mut fleet, workspace), kept, "{kind} {listed:?}");
            assert_eq!(row(&fleet, &subject).is_some(), listed.is_some(), "{kind} {listed:?}");
        }
    }
}

/// `fleet`'s core fed by a provider, as a host feeds it: each table's rows
/// are what flotillad sends, cut at the row limit or whole.
struct Watched {
    fleet: Fleet,
    provider: Provider,
    slots: BTreeMap<String, Slot>,
}

impl Watched {
    fn new(fleet: Fleet) -> Watched {
        let mut provider = Provider::new(|| [7; 16]);
        let listing = json!({"kinds": [
            {"kind": "Project", "root": "projects", "tables": ["projects"], "subjects": ["projects"]},
            {"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"]},
            {"kind": "AgentSession", "tables": ["agent_session"], "subjects": ["agent_session"]},
            {"kind": "ChangeRequest", "tables": ["change_request"], "subjects": ["change_request"]},
        ]});
        while let Some((slot, ask)) = provider.poll_ask() {
            if matches!(&ask, Ask::Read(path, _) if path == "/tables") {
                provider.receive(slot, Came::Read(listing.to_string().into_bytes()));
            }
        }
        provider.poll();
        let mut slots = BTreeMap::new();
        while let Some((slot, ask)) = provider.poll_ask() {
            if let Ask::Watch(HostRequest::OpenWatch(watch)) = ask {
                slots.insert(watch.table, slot);
            }
        }
        Watched { fleet, provider, slots }
    }

    fn send(&mut self, table: &str, messages: Vec<Json>) {
        for message in messages {
            let message = Message::from_json(&message).unwrap();
            self.provider.receive(self.slots[table], Came::Event(Event::Message(message)));
        }
        self.fleet.now += 10;
        self.fleet.sidebar.apply(self.fleet.now, PROVIDER, self.provider.poll()).unwrap();
        self.fleet.sidebar.set_provider_stale(PROVIDER, !self.provider.connected());
    }

    /// The table as it opens, and as it is sent again after a gap.
    fn table(&mut self, table: &str, rows: Vec<Json>, cut: bool) {
        let mut page = json!({"type": "rows", "rows": rows});
        if cut {
            page["cursor"] = json!("next");
            page["partial"] = json!(true);
        }
        let opened = json!({"type": "table", "schema": description(table)});
        self.send(table, vec![json!({"type": "resync"}), opened, page, json!({"type": "synced"})]);
    }

    /// Every table whole, but the `cut` one, and the convoys as given.
    fn read(&mut self, convoys: Vec<Json>, cut: &str) {
        self.table("projects", vec![project("wheelhouse", "Wheelhouse")], false);
        self.table("agent_session", vec![], cut == "agent_session");
        self.table("change_request", vec![], cut == "change_request");
        assert!(!self.provider.connected());
        self.table("convoys", convoys, cut == "convoys");
        assert!(self.provider.connected(), "a cut table is read as far as it goes");
        assert!(!serde_json::to_string(&self.fleet.sidebar.snapshot()).unwrap().contains("\"stale\":true"));
    }
}

#[test]
fn a_cut_table_ends_nothing_until_it_is_whole() {
    let (fleet, workspace) = restarted("Failed");
    let mut watched = Watched::new(fleet);
    watched.read(vec![governor("c2", "Active")], "convoys");
    assert_eq!(close_of(&watched.fleet, "c1"), Some(CloseKind::Detach), "it may be past the cut");
    // One the page held goes from it: others may have pushed it out.
    watched.table("convoys", vec![governor("c1", "Failed")], true);
    watched.table("convoys", vec![governor("c2", "Active")], true);
    assert_eq!(close_of(&watched.fleet, "c1"), Some(CloseKind::Detach), "pushed out of the page");
    watched.send("convoys", vec![json!({"type": "delete", "key": ["c2"]})]);
    assert_eq!(close_of(&watched.fleet, "c1"), Some(CloseKind::Detach));

    watched.table("convoys", vec![governor("c2", "Active")], false);
    assert_eq!(close_of(&watched.fleet, "c1"), Some(CloseKind::Destroy), "the whole list doesn't name it");
    assert!(!close(&mut watched.fleet, workspace));
    assert!(row(&watched.fleet, &subject(&watched.fleet, "c1")).is_none());
}

/// Rows a whole table drops as it is cut may only have been pushed out.
#[test]
fn a_table_cut_later_ends_nothing_it_drops() {
    let (fleet, _) = restarted("Failed");
    let mut watched = Watched::new(fleet);
    watched.read(vec![governor("c1", "Failed")], "");
    watched.table("convoys", vec![governor("c2", "Active")], true);
    assert_eq!(close_of(&watched.fleet, "c1"), Some(CloseKind::Detach));
}

/// Only the tables that could name a subject matter: one of another kind
/// can't, and one that names no kind might.
#[test]
fn a_cut_table_matters_to_what_it_could_name() {
    for (cut, close) in [("agent_session", CloseKind::Destroy), ("change_request", CloseKind::Detach)] {
        let mut watched = Watched::new(restarted("Failed").0);
        watched.read(vec![governor("c2", "Active")], cut);
        assert_eq!(close_of(&watched.fleet, "c1"), Some(close), "{cut}");
    }
}
