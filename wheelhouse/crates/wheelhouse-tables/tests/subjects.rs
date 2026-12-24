//! The Dashboard built from flotillad's described tables: rows shaped as
//! flotillad describes and sends them, given to [`Subjects`], their patches
//! applied to a core running the daily driver's template, and read back as
//! the sidebar and cards show them.

mod support;

use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use binnacle_described::{Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Running, Step};
use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::sidebar::Action;
use wheelhouse_core::{MetadataPatch, MetadataTarget, PlacementKey, Sidebar};
use wheelhouse_tables::Provider;

const CR: &str = "forge:github/repo:org%2Frepo/cr:5";
const ISSUE: &str = "forge:github/repo:org%2Frepo/issue:7";

/// The project and its convoy.
fn convoy_tree() -> Vec<(usize, String, String)> {
    tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder")])
}

/// The project, its convoy and the convoy's running session.
fn crewed_tree() -> Vec<(usize, String, String)> {
    tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder"), (2, "session", "coder")])
}

/// The entities `patches` touch, by kind and address.
fn touched(patches: &[MetadataPatch]) -> BTreeSet<(String, String)> {
    (patches.iter())
        .filter_map(|patch| match &patch.target {
            MetadataTarget::Entity(entity) => Some((entity.kind.clone(), entity.id.clone())),
            _ => None,
        })
        .collect()
}

fn named(kind: &str, address: &str) -> (String, String) {
    (kind.to_owned(), address.to_owned())
}

#[test]
fn the_tree_is_projects_and_their_convoys_by_parent() {
    assert_eq!(crewed().tree(), crewed_tree());
}

/// A convoy's running sessions are rows under it; an ended one isn't,
/// whatever its view's Show finished says.
#[test]
fn a_convoy_shows_only_its_running_sessions() {
    let mut fleet = crewed();
    fleet.upsert("agent_session", json!(["feta", "s2"]), session("s2", "c1", "ended", "Ended"));
    let key = PlacementKey::Subject(fleet.entity("convoy", "project:wheelhouse/convoy:c1"));
    fleet.sidebar.dispatch(Action::SetLevelShow { key, name: "finished".into(), show: true }).unwrap();
    assert_eq!(fleet.tree(), crewed_tree());
    fleet.upsert("agent_session", json!(["feta", "s1"]), session("s1", "c1", "coder", "Ended"));
    assert_eq!(fleet.tree(), convoy_tree());
}

/// A convoy's row is captioned by its title once it has one, and a rename
/// (`convoy.rename`, flotilla#4959) changes the row in place; with no title
/// it is its role's.
#[test]
fn a_rename_recaptions_the_convoys_row() {
    let mut fleet = crewed();
    let titled = |title: Option<&str>| {
        let mut row = convoy("c1", "wheelhouse", "coder", "Active");
        row["spec.title"] = json!(title);
        row
    };
    fleet.upsert("convoys", json!(["c1"]), titled(Some("Picker redesign chat")));
    assert_eq!(fleet.tree(), tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "Picker redesign chat"), (2, "session", "coder")]));
    fleet.upsert("convoys", json!(["c1"]), titled(Some("Wheelhouse picker")));
    assert_eq!(fleet.tree(), tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "Wheelhouse picker"), (2, "session", "coder")]));
    fleet.upsert("convoys", json!(["c1"]), titled(None));
    assert_eq!(fleet.tree(), crewed_tree());
}

#[test]
fn a_card_is_captioned_and_badged_from_its_row() {
    let fleet = crewed();
    let card = fleet.sidebar.detail_card(&fleet.entity("session", &session_address("s1", "c1", "coder"))).expect("its card");
    assert_eq!(card.label, "coder");
    let badges = card.fields.iter().find(|f| f.name == "badges").expect("its badges");
    assert_eq!(badges.text.as_deref(), Some("Working"));
}

#[test]
fn a_row_joins_its_parent_when_the_parent_comes() {
    let mut fleet = Fleet::new();
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    assert_eq!(fleet.tree(), vec![]);
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    assert_eq!(fleet.tree(), convoy_tree());
}

#[test]
fn a_deleted_row_takes_its_entity_away() {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active"), convoy("c2", "wheelhouse", "reviewer", "Active")]);
    fleet.send("convoys", json!({"type": "delete", "key": ["c1"]}));
    assert_eq!(fleet.tree(), tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "reviewer")]));
    assert!(fleet.sidebar.detail_card(&fleet.entity("convoy", "project:wheelhouse/convoy:c1")).is_none());
}

#[test]
fn finished_convoys_show_only_with_show_finished() {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active"), convoy("c2", "wheelhouse", "landed", "Landed")]);
    // The level ends with a summary of what it hides (sidebar-rules.md, decision 12).
    assert_eq!(fleet.tree(), tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder"), (1, ".summary", "1 finished")]));
    let key = PlacementKey::Subject(fleet.entity("project", "project:wheelhouse"));
    fleet.sidebar.dispatch(Action::SetLevelShow { key, name: "finished".into(), show: true }).unwrap();
    assert_eq!(
        fleet.tree(),
        tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder"), (1, "convoy", "landed"), (1, ".summary", "Hide 1 finished")])
    );
}

/// A convoy's chip is coloured by the state its row has.
#[test]
fn a_subjects_chip_presents_its_rows_state() {
    let fleet = crewed();
    let status = |kind: &str, label: &str| {
        let node = find(&fleet.sidebar, kind, label).unwrap_or_else(|| panic!("{kind} {label}"));
        node.content.presented.status.clone()
    };
    assert_eq!(status("convoy", "coder").as_deref(), Some("Active"));
    assert_eq!(status("session", "coder").as_deref(), Some("Live"));
}

/// A table whose description names no kind holds subjects of several:
/// each row's is its address's, and the change requests and issues a
/// convoy links hang under it by their parent.
#[test]
fn a_table_of_several_kinds_gives_each_row_its_addresses_kind() {
    let mut fleet = crewed();
    fleet.rows("convoy_subjects", vec![link("c1", 0, CR, "operator"), link("c1", 1, ISSUE, "branch")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let linked: Vec<(String, String)> = (fleet.sidebar.strip(&convoy).into_iter())
        .filter(|entry| entry.entity.kind != "project" && entry.entity.kind != "session")
        .map(|entry| (entry.entity.kind.clone(), entry.entity.id.clone()))
        .collect();
    assert_eq!(linked, [named("cr", CR), named("issue", ISSUE)]);
    let card = fleet.sidebar.detail_card(&fleet.entity("cr", CR)).expect("its card");
    assert_eq!(card.label, "org/repo!5", "captioned as its forge writes it");
}

/// A linked change request's chip is coloured by the readiness its
/// change_request row gives: unknown, never closed, while no row observes
/// it, and again once its row has gone.
#[test]
fn a_change_requests_chip_presents_its_readiness() {
    let mut fleet = crewed();
    fleet.rows("convoy_subjects", vec![link("c1", 0, CR, "operator")]);
    let readiness = |fleet: &Fleet| {
        let node = find(&fleet.sidebar, "cr", &reference(CR)).expect("the convoy's change request chip");
        let card = fleet.sidebar.detail_card(&fleet.entity("cr", CR)).expect("its card");
        let fact = card.fields.iter().find(|f| f.name == "readiness").and_then(|f| f.text.clone());
        assert_eq!(fact.as_deref(), node.content.presented.status.as_deref(), "its card says what its chip presents");
        node.content.presented.status.clone()
    };
    assert_eq!(readiness(&fleet).as_deref(), Some("unknown"));
    let ready = [Some("Open"), Some("Pass"), Some("Mergeable"), Some("Approved")];
    fleet.rows("change_request", vec![change_request(CR, ready, Some(false))]);
    assert_eq!(readiness(&fleet).as_deref(), Some("ready_to_merge"));
    let failing = [Some("Open"), Some("Fail"), Some("Mergeable"), Some("Approved")];
    fleet.upsert("change_request", json!([CR]), change_request(CR, failing, Some(false)));
    assert_eq!(readiness(&fleet).as_deref(), Some("ci_failing"));
    fleet.send("change_request", json!({"type": "delete", "key": [CR]}));
    assert_eq!(readiness(&fleet).as_deref(), Some("unknown"));
}

/// A change request's or issue's chip shows its compact reference, from the
/// repository and number its address names: the mark and number while one
/// repository shows, and the shortest prefix of the repository's name no
/// other in the tree shares once several do (flotilla ADR 0049). Its card
/// keeps the caption its forge writes.
#[test]
fn subject_chips_show_compact_references_from_their_addresses() {
    let mut fleet = crewed();
    let chip = |fleet: &Fleet, address: &str| {
        let node = find(&fleet.sidebar, address_kind(address), &reference(address)).unwrap_or_else(|| panic!("{address}'s chip"));
        node.content.fields[0].value.clone()
    };
    fleet.rows("convoy_subjects", vec![link("c1", 0, CR, "operator"), link("c1", 1, ISSUE, "branch")]);
    assert_eq!((chip(&fleet, CR), chip(&fleet, ISSUE)), ("!5".to_owned(), "#7".to_owned()));
    let cleat = "forge:github/repo:flotilla-org%2Fcleat/cr:1000";
    fleet.rows("convoy_subjects", vec![link("c1", 2, cleat, "operator")]);
    assert_eq!([chip(&fleet, CR), chip(&fleet, ISSUE), chip(&fleet, cleat)], ["r!5", "r#7", "c!1000"]);
    let card = fleet.sidebar.detail_card(&fleet.entity("cr", cleat)).expect("its card");
    assert_eq!(card.label, "flotilla-org/cleat!1000");
}

fn address_kind(address: &str) -> &str {
    address.rsplit('/').next().and_then(|last| last.split_once(':')).map_or("", |(kind, _)| kind)
}

/// One issue two convoys link is two rows with one subject: one entity,
/// under both.
#[test]
fn rows_with_the_same_subject_are_one_entity_under_all_their_parents() {
    let mut fleet = crewed();
    fleet.rows("convoys", vec![convoy("c2", "wheelhouse", "reviewer", "Active")]);
    fleet.rows("convoy_subjects", vec![link("c1", 0, ISSUE, "branch"), link("c2", 0, ISSUE, "operator")]);
    let under = |fleet: &Fleet, convoy: &str| -> Vec<(String, String)> {
        let strip = fleet.sidebar.strip(&fleet.entity("convoy", &format!("project:wheelhouse/convoy:{convoy}")));
        strip.into_iter().filter(|e| e.entity.kind == "issue").map(|e| (e.entity.kind.clone(), e.entity.id.clone())).collect()
    };
    assert_eq!(under(&fleet, "c1"), [named("issue", ISSUE)]);
    assert_eq!(under(&fleet, "c2"), [named("issue", ISSUE)]);
    let badges = fleet.sidebar.detail_card(&fleet.entity("issue", ISSUE)).unwrap().fields.into_iter().find(|f| f.name == "badges");
    let badges: BTreeSet<String> = badges.and_then(|b| b.text).unwrap_or_default().split(", ").map(str::to_owned).collect();
    assert_eq!(badges, BTreeSet::from(["branch".to_owned(), "operator".to_owned()]), "both rows' badges");

    fleet.send("convoy_subjects", json!({"type": "delete", "key": ["feta", "c1", 0]}));
    assert!(under(&fleet, "c1").is_empty(), "its other row keeps it under c2 alone");
    assert_eq!(under(&fleet, "c2"), [named("issue", ISSUE)]);
}

/// A change to one row gives patches for the entities it touches alone:
/// a session's, or a convoy's and those of the rows it is the parent of.
#[test]
fn a_change_gives_patches_only_for_the_entities_it_touches() {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("agent_session", vec![session("s1", "c1", "coder", "Live"), session("s2", "c2", "reviewer", "Live")]);
    let entity = |name: &str, convoy: &str, role: &str| named("session", &session_address(name, convoy, role));
    let came = fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    assert_eq!(touched(&came), BTreeSet::from([named("convoy", "project:wheelhouse/convoy:c1"), entity("s1", "c1", "coder")]));
    let changed = fleet.upsert("agent_session", json!(["feta", "s2"]), session("s2", "c2", "reviewer", "Ended"));
    assert_eq!(touched(&changed), BTreeSet::from([entity("s2", "c2", "reviewer")]));
}

/// A listing that no longer marks a table takes that table's entities
/// away, and leaves the rest.
#[test]
fn a_table_no_longer_listed_takes_its_entities_away() {
    let mut fleet = crewed();
    let mut listing = listing();
    listing.kinds.retain(|kind| kind.kind != "AgentSession");
    fleet.subjects.relist(&listing);
    fleet.sidebar.apply(fleet.now + 10, PROVIDER, fleet.subjects.changes()).unwrap();
    assert_eq!(fleet.tree(), convoy_tree());
}

#[test]
fn a_subjects_workspace_relates_its_parent_and_its_children() {
    let fleet = crewed();
    let related = |kind: &str, id: &str| -> Vec<(String, String)> {
        let strip = fleet.sidebar.strip(&fleet.entity(kind, id));
        strip.into_iter().map(|entry| (entry.entity.kind.clone(), entry.entity.id.clone())).collect()
    };
    let (project, convoy, session) =
        ("project:wheelhouse".to_owned(), "project:wheelhouse/convoy:c1".to_owned(), session_address("s1", "c1", "coder"));
    assert_eq!(related("project", &project), [named("convoy", &convoy)]);
    assert_eq!(related("convoy", &convoy), [named("project", &project), named("session", &session)]);
    assert_eq!(related("session", &session), [named("convoy", &convoy)]);
}

#[test]
fn a_core_without_the_facts_gets_them_all_from_the_snapshot() {
    let fleet = crewed();
    let mut other = Sidebar::new(TEMPLATE).unwrap();
    other.apply(fleet.now, PROVIDER, fleet.subjects.snapshot()).unwrap();
    assert_eq!(shown(&other), shown(&fleet.sidebar));
}

/// flotillad at the edge, on a Unix socket: binnacle's fake tables with
/// a project, its convoy and their session, the provider reading them, and
/// the core it feeds.
#[cfg(unix)]
struct Edge {
    fake: Running,
    provider: Provider,
    sidebar: Sidebar,
    woken: Receiver<()>,
    dir: std::path::PathBuf,
}

#[cfg(unix)]
impl Edge {
    fn serve(name: &str, fake: impl FnOnce(FakeTables) -> FakeTables) -> Edge {
        let row = |json: Json| json.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Wire::from_json(v))).collect();
        let table = |name: &str, rows: Vec<Json>| {
            FakeTable::new(name, Schema::from_json(&description(name)).unwrap()).with_rows(rows.into_iter().map(row).collect())
        };
        let dir = std::env::temp_dir().join(format!("wheelhouse-provider-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("flotilla.sock");
        let tables = FakeTables::new()
            .table(table("projects", vec![project("wheelhouse", "Wheelhouse")]))
            .table(table("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]))
            .table(table("agent_session", vec![session("s1", "c1", "coder", "Live")]))
            .table(table("terminal_session", vec![]))
            .unix(&socket);
        let fake = fake(tables).start().expect("the fake starts");
        let (wake, woken) = channel();
        let wake = Mutex::new(wake);
        let provider = Provider::start(
            Endpoint::Unix(socket),
            Box::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        )
        .unwrap();
        Edge { fake, provider, sidebar: Sidebar::new(TEMPLATE).unwrap(), woken, dir }
    }

    /// Polls the provider into the core, as the host does when woken,
    /// until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&Edge) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.sidebar.apply(1, PROVIDER, self.provider.poll()).unwrap();
            if done(self) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.woken.recv_timeout(left).unwrap_or_else(|_| panic!("no wake in time for {what}; shown {:?}", shown(&self.sidebar)));
        }
    }

    fn listings(&self) -> usize {
        self.fake.requests().iter().filter(|r| r.path() == "/tables").count()
    }
}

#[cfg(unix)]
impl Drop for Edge {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// The provider at the edge: it finds the subject and facet tables in
/// flotillad's listing, watches them over its socket, and wakes its host
/// with their entities.
#[cfg(unix)]
#[test]
fn the_provider_reads_the_listed_tables_over_the_daemons_socket() {
    let mut edge = Edge::serve("reads", |fake| fake);
    edge.until("the fleet", |e| shown(&e.sidebar) == crewed_tree() && e.provider.connected());
    assert_eq!(edge.listings(), 1);
}

/// A table's description and rows come before it is whole, which `synced`
/// says: until then the provider isn't connected, or a host would take rows
/// kept from before for what the daemon says now (#5392).
#[cfg(unix)]
#[test]
fn the_provider_is_connected_once_every_table_has_synced() {
    let mut edge = Edge::serve("syncs", FakeTables::withhold_synced);
    edge.until("the rows", |e| shown(&e.sidebar) == crewed_tree() && e.fake.watches() == 4);
    assert!(!edge.provider.connected());
    edge.fake.sync();
    edge.until("the tables to sync", |e| e.provider.connected());
}

/// Streams that end are opened again: the provider isn't connected until
/// they are, and reads the listing again once they come back. The fleet
/// stays as it was.
#[cfg(unix)]
#[test]
fn the_provider_reconnects_and_reads_the_listing_again_when_the_daemons_streams_end() {
    let mut edge = Edge::serve("reconnects", |fake| fake);
    edge.until("the fleet", |e| shown(&e.sidebar) == crewed_tree() && e.provider.connected());
    let watches = edge.fake.watches();
    edge.fake.push(Step::End);
    edge.until("the streams to end", |e| !e.provider.connected());
    edge.until("them to open again, and the listing", |e| e.provider.connected() && e.fake.watches() >= watches && e.listings() >= 2);
    assert_eq!(shown(&edge.sidebar), crewed_tree());
}

/// A table flotillad refuses leaves the fleet incomplete: the provider
/// gives the rest, and isn't connected.
#[cfg(unix)]
#[test]
fn a_table_the_daemon_refuses_leaves_the_provider_unconnected() {
    let mut edge =
        Edge::serve("refused", |fake| fake.route("GET", "/tables/terminal_session/rows", |_| (403, br#"{"code":"forbidden"}"#.to_vec())));
    edge.until("the rest", |e| shown(&e.sidebar) == crewed_tree());
    edge.until("the refusal", |e| e.fake.requests().iter().any(|r| r.path() == "/tables/terminal_session/rows"));
    assert!(!edge.provider.connected());
}

/// A daemon that doesn't serve its listing leaves the provider
/// unconnected, with nothing.
#[cfg(unix)]
#[test]
fn a_listing_not_served_leaves_the_provider_unconnected() {
    let mut edge = Edge::serve("unlisted", |fake| fake.route("GET", "/tables", |_| (503, br#"{"code":"unavailable"}"#.to_vec())));
    let deadline = Instant::now() + Duration::from_secs(30);
    while edge.listings() == 0 && Instant::now() < deadline {
        edge.fake.settle(Duration::from_millis(50));
    }
    assert_eq!(edge.listings(), 1, "it was asked for");
    assert!(edge.provider.poll().is_empty());
    assert!(!edge.provider.connected());
}
