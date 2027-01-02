//! The Dashboard built from flotillad's described tables: rows shaped as
//! flotillad describes and sends them, given to [`Subjects`], their patches
//! applied to a core running the daily driver's template, and read back as
//! the sidebar and cards show them.

mod support;

use std::collections::BTreeSet;

use binnacle_described::Listing;
use serde_json::json;
use support::*;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::{MetadataPatch, MetadataTarget, Sidebar, WorkspaceId};
use wheelhouse_tables::conversation_of;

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

/// Opens `kind` `id` as the `n`th workspace, and the entities its strip lists.
fn goes_to(fleet: &mut Fleet, n: u8, kind: &str, id: &str) -> Vec<(String, String)> {
    let workspace = WorkspaceId::from_bytes([n; 16]);
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: fleet.entity(kind, id) }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    assert!(fleet.sidebar.complete(request_id, Ok(Some(workspace))));
    let open =
        (1..=n).map(|n| Workspace { id: WorkspaceId::from_bytes([n; 16]), position: n.into(), name: String::new(), selected: false });
    fleet.sidebar.observe(open.collect(), vec![]);
    listed(fleet, n)
}

fn listed(fleet: &Fleet, n: u8) -> Vec<(String, String)> {
    let sections = fleet.sidebar.strip(WorkspaceId::from_bytes([n; 16]), &[]).sections;
    sections
        .into_iter()
        .flat_map(|section| section.entries)
        .filter_map(|entry| entry.entity)
        .map(|entity| (entity.kind.clone(), entity.id.clone()))
        .collect()
}

#[test]
fn the_tree_is_projects_and_their_convoys_by_parent() {
    assert_eq!(crewed().tree(), crewed_tree());
}

/// A convoy's running sessions are rows under it; an ended one isn't.
#[test]
fn a_convoy_shows_only_its_running_sessions() {
    let mut fleet = crewed();
    fleet.upsert("agent_session", json!(["feta", "s2"]), session("s2", "c1", "ended", "Ended"));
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
    let mut linked = goes_to(&mut fleet, 1, "convoy", "project:wheelhouse/convoy:c1");
    linked.retain(|(kind, _)| kind != "project" && kind != "session");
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
    let issues = |mut listed: Vec<(String, String)>| {
        listed.retain(|(kind, _)| kind == "issue");
        listed
    };
    assert_eq!(issues(goes_to(&mut fleet, 1, "convoy", "project:wheelhouse/convoy:c1")), [named("issue", ISSUE)]);
    assert_eq!(issues(goes_to(&mut fleet, 2, "convoy", "project:wheelhouse/convoy:c2")), [named("issue", ISSUE)]);
    let badges = fleet.sidebar.detail_card(&fleet.entity("issue", ISSUE)).unwrap().fields.into_iter().find(|f| f.name == "badges");
    let badges: BTreeSet<String> = badges.and_then(|b| b.text).unwrap_or_default().split(", ").map(str::to_owned).collect();
    assert_eq!(badges, BTreeSet::from(["branch".to_owned(), "operator".to_owned()]), "both rows' badges");

    fleet.send("convoy_subjects", json!({"type": "delete", "key": ["feta", "c1", 0]}));
    assert!(issues(listed(&fleet, 1)).is_empty(), "its other row keeps it under c2 alone");
    assert_eq!(issues(listed(&fleet, 2)), [named("issue", ISSUE)]);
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

/// An issue's page goes when its Forge becomes one of a kind whose pages
/// aren't known, and when the daemon no longer lists its Forges.
#[test]
fn a_page_goes_with_the_forge_it_is_under() {
    let without = listing();
    let mut with = listing();
    with.kinds.extend(Listing::from_json(&json!({"kinds": [{"kind": "Forge", "tables": ["forge"]}]})).unwrap().kinds);
    let mut fleet = crewed();
    fleet.rows("convoy_subjects", vec![link("c1", 0, ISSUE, "branch")]);
    let page = |fleet: &Fleet| fleet.sidebar.subject_url(&fleet.entity("issue", ISSUE));
    assert_eq!(page(&fleet), None);

    let forge = |kind: &str| json!({"resource.name": "github", "forge_kind": kind, "https_url": "https://github.com/"});
    fleet.subjects.relist(&with);
    fleet.send("forge", json!({"type": "table", "schema": description("forge")}));
    fleet.rows("forge", vec![forge("Github")]);
    assert_eq!(page(&fleet).as_deref(), Some("https://github.com/org/repo/issues/7"));
    fleet.upsert("forge", json!(["github"]), forge("Sourcehut"));
    assert_eq!(page(&fleet), None);

    fleet.upsert("forge", json!(["github"]), forge("Github"));
    assert!(page(&fleet).is_some());
    fleet.subjects.relist(&without);
    fleet.sidebar.apply(fleet.now + 10, PROVIDER, fleet.subjects.changes()).unwrap();
    assert_eq!(page(&fleet), None);
}

#[test]
fn a_subjects_workspace_lists_its_children_and_its_parent() {
    let mut fleet = crewed();
    let (project, convoy, session) =
        ("project:wheelhouse".to_owned(), "project:wheelhouse/convoy:c1".to_owned(), session_address("s1", "c1", "coder"));
    assert_eq!(goes_to(&mut fleet, 1, "project", &project), [named("convoy", &convoy)]);
    assert_eq!(goes_to(&mut fleet, 2, "convoy", &convoy), [named("session", &session), named("project", &project)]);
    assert_eq!(goes_to(&mut fleet, 3, "session", &session), [named("session", &session), named("convoy", &convoy)]);
}

#[test]
fn a_core_without_the_facts_gets_them_all_from_the_snapshot() {
    let fleet = crewed();
    let mut other = Sidebar::new(TEMPLATE).unwrap();
    other.apply(fleet.now, PROVIDER, fleet.subjects.snapshot()).unwrap();
    assert_eq!(shown(&other), shown(&fleet.sidebar));
}

/// A convoy's crew is the current launch of each role, wherever its rows are
/// in the sidebar, and its newest is a running one. A session names its own
/// crew, and itself though a later launch has its place.
#[test]
fn a_crew_is_each_roles_current_session() {
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    let convoy = "project:wheelhouse/convoy:c1";
    let sessions = [("coder%231", "coder", "Ended"), ("coder%239", "coder", "Ended"), ("review%234", "reviewer", "Live")];
    fleet.rows("agent_session", sessions.map(|(name, role, state)| session(name, "c1", role, state)).to_vec());
    // A vessel is a convoy's too, and none of its crew.
    let vessel = json!({"metadata.name": "c1-coder", "spec.vessel_name": "coder", "status.phase": "Ready",
        "address": format!("{convoy}/vessel:coder"), "spec.convoy_ref": "c1"});
    fleet.rows("vessels", vec![vessel]);
    let address = |name: &str, role: &str| session_address(name, "c1", role);
    let crew = fleet.subjects.crew(convoy).unwrap();
    let addresses: Vec<&str> = crew.sessions.iter().map(|member| member.address.as_str()).collect();
    assert_eq!(addresses, [address("coder%239", "coder"), address("review%234", "reviewer")]);
    assert_eq!(
        crew.sessions.iter().map(|member| (member.label.as_str(), member.running)).collect::<Vec<_>>(),
        [("coder", false), ("reviewer", true)]
    );
    assert_eq!((crew.session, crew.newest.unwrap().address), (None, address("review%234", "reviewer")));

    fleet.upsert("agent_session", json!(["feta", "review%234"]), session("review%234", "c1", "reviewer", "Ended"));
    assert_eq!(fleet.subjects.crew(convoy).unwrap().newest.unwrap().address, address("coder%239", "coder"));

    let old = fleet.subjects.crew(&address("coder%231", "coder")).unwrap();
    assert_eq!((old.session.unwrap().address, old.sessions.len()), (address("coder%231", "coder"), 2));
    assert_eq!(fleet.subjects.crew("project:wheelhouse/convoy:none"), None);
    assert_eq!(fleet.subjects.crew("project:wheelhouse"), None);
}

/// A session's log is listed under the session's address, before it and
/// after it has gone, and says nothing of the crew.
#[test]
fn a_sessions_log_does_not_list_it_in_a_crew() {
    let mut fleet = Fleet::new();
    let address = session_address("coder%231", "c1", "coder");
    fleet.rows("session_logs", vec![json!({"address": address, "store": "s3", "closed": true})]);
    assert_eq!(fleet.subjects.crew(&address), None);

    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    fleet.rows("agent_session", vec![session("coder%231", "c1", "coder", "Live")]);
    let member = fleet.subjects.crew(&address).unwrap().session.unwrap();
    assert_eq!((member.label.as_str(), member.running), ("coder", true));

    fleet.send("agent_session", json!({"type": "delete", "key": ["feta", "coder%231"]}));
    assert_eq!(fleet.subjects.crew(&address), None);
}

#[test]
fn an_inbox_leads_to_its_convoys_conversation_or_its_sessions() {
    let convoy = "project:p/convoy:c".to_owned();
    assert_eq!(conversation_of("project:p/convoy:c/role:coder"), Some((convoy.clone(), Some("role:coder".to_owned()))));
    assert_eq!(conversation_of("project:p/convoy:c"), Some((convoy.clone(), None)));
    assert_eq!(conversation_of("project:p/convoy:c/vessel:hull"), Some((convoy, None)));
    let session = "host:h/session:s";
    assert_eq!(conversation_of(session), Some((session.to_owned(), None)));
    assert_eq!(conversation_of("fleet:lab/role:stall-judge"), None);
    assert_eq!(conversation_of("project:p/role:owner"), None);
}
