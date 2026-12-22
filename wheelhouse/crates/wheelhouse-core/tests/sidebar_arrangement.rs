//! The Dashboard's sidebar arrangement (#148) through the sidebar: it follows
//! configuration and local sections, commits at an expected generation
//! without invalidating the snapshot, and survives a restart as part of the
//! dashboard record.
mod common;
use common::set;
use std::collections::BTreeMap;
use wheelhouse_core::sidebar_arrangement::SidebarDoc;
use wheelhouse_core::slots::{ArrangementDoc, Panel, PanelNode};
use wheelhouse_core::suggested_layout::Axis;
use wheelhouse_core::versioned::CommitError;
use wheelhouse_core::{EntityRef, MetadataValue, Sidebar};

const TEMPLATE: &str = r#"
template "t" slot="compact" node-kind="entity" {
  field "label" source="literal" value="T"
}
"#;

const LOCAL: &str = r#"
region "local" root-template="t" form="compact" placement="local" default-host="sidebar" order=50
placement "local" {
  for "section" kind=".section" layout="section" {
    order ".position" natural=true
    apply-template "t"
  }
}
"#;

fn region(name: &str, attributes: &str) -> String {
    format!("region \"{name}\" root-template=\"t\" form=\"compact\" {attributes}\n")
}

fn config(regions: &[(&str, &str)]) -> String {
    let mut text = TEMPLATE.to_owned();
    for (name, attributes) in regions {
        text.push_str(&region(name, attributes));
    }
    text
}

fn ab() -> String {
    config(&[("b", "default-host=\"sidebar\" order=20"), ("a", "default-host=\"sidebar\" order=10")])
}

fn tabs(id: &str, keys: &[&str]) -> Panel {
    Panel {
        id: id.into(),
        weight: 1.0,
        node: PanelNode::Tabs { tabs: keys.iter().map(|k| k.to_string()).collect(), selected: keys.first().map(|k| k.to_string()) },
    }
}

fn dock(children: Vec<Panel>) -> SidebarDoc {
    SidebarDoc {
        dock: ArrangementDoc {
            root: Some(Panel { id: "root".into(), weight: 1.0, node: PanelNode::Split { axis: Axis::Column, children } }),
            docks: Vec::new(),
        },
    }
}

/// Each dock root child's tabs.
fn docked(sidebar: &Sidebar) -> Vec<Vec<String>> {
    let (view, _) = sidebar.sidebar_arrangement();
    match view.doc.dock.root.map(|root| root.node) {
        Some(PanelNode::Split { children, .. }) => {
            children.iter().map(|child| child.tabs().into_iter().map(str::to_owned).collect()).collect()
        }
        other => panic!("expected a split dock: {other:?}"),
    }
}

fn keys(keys: &[&[&str]]) -> Vec<Vec<String>> {
    keys.iter().map(|panel| panel.iter().map(|k| k.to_string()).collect()).collect()
}

fn section(id: &str, position: &str) -> (EntityRef, BTreeMap<String, MetadataValue>) {
    (
        EntityRef::local(".section", id),
        BTreeMap::from([
            ("display.label".into(), MetadataValue::Text(id.into())),
            (".position".into(), MetadataValue::Text(position.into())),
        ]),
    )
}

#[test]
fn configuration_places_sections_and_commits_leave_the_snapshot_current() {
    let mut sidebar = Sidebar::new(&ab()).unwrap();
    assert_eq!(docked(&sidebar), keys(&[&["a"], &["b"], &[".unplaced"]]));
    let generation = sidebar.sidebar_arrangement_generation();
    assert_ne!(generation, 0);
    let revision = sidebar.revision();
    let snapshot = sidebar.snapshot();

    // The user reorders and closes the workspace fallback.
    let report = sidebar.set_sidebar_arrangement(dock(vec![tabs("1", &["b"]), tabs("2", &["a"])]), generation).unwrap();
    let committed = sidebar.sidebar_arrangement_generation();
    assert!(report.duplicates.is_empty());
    let (view, _) = sidebar.sidebar_arrangement();
    assert_eq!(view.closed, set(&[".unplaced"]));
    assert!(view.owned);
    // A stale commit changes nothing.
    assert_eq!(
        sidebar.set_sidebar_arrangement(dock(vec![tabs("1", &["a", "b"])]), generation),
        Err(CommitError::Stale { current: committed })
    );
    sidebar.restore_sidebar_section(".unplaced", committed).unwrap();
    assert_eq!(docked(&sidebar), keys(&[&["b"], &["a"], &[".unplaced"]]));
    // None of it touched the sidebar's evaluation.
    assert_eq!(sidebar.revision(), revision);
    assert_eq!(sidebar.snapshot(), snapshot);

    // Adding a hinted region places it before its next placed neighbour.
    sidebar.configure(&format!("{}{}", ab(), region("c", "order=15"))).unwrap();
    assert_eq!(docked(&sidebar), keys(&[&["c"], &["b"], &["a"], &[".unplaced"]]));
    let (_, report) = sidebar.sidebar_arrangement();
    assert_eq!(report.placed, ["c"]);

    // A template that drops b flags it and keeps its place.
    sidebar.configure(&config(&[("a", "order=10"), ("c", "order=15")])).unwrap();
    let (view, report) = sidebar.sidebar_arrangement();
    assert_eq!(view.unresolved, set(&["b"]));
    assert_eq!(report.unresolved, ["b"]);
    assert_eq!(docked(&sidebar), keys(&[&["c"], &["b"], &["a"], &[".unplaced"]]));

    // Reset forgets it and places every section by its hints.
    let generation = sidebar.sidebar_arrangement_generation();
    sidebar.reset_sidebar_arrangement(generation).unwrap();
    assert_eq!(docked(&sidebar), keys(&[&["a"], &["c"], &[".unplaced"]]));
}

#[test]
fn the_arrangement_survives_a_restart_in_the_dashboard_record() {
    let mut before = Sidebar::new(&ab()).unwrap();
    let generation = before.sidebar_arrangement_generation();
    before.set_sidebar_arrangement(dock(vec![tabs("1", &["b", "u:notes"]), tabs("2", &[".unplaced"])]), generation).unwrap();
    let record = before.export_record("dashboard").unwrap();

    let mut after = Sidebar::new(&ab()).unwrap();
    let fresh = after.sidebar_arrangement_generation();
    after.import_record("dashboard", &record).unwrap();
    assert_eq!(after.export_record("dashboard").unwrap(), record);
    let (view, _) = after.sidebar_arrangement();
    assert!(view.generation > fresh);
    assert_eq!(view.closed, set(&["a"]));
    assert_eq!(docked(&after), keys(&[&["b", "u:notes"], &[".unplaced"]]));
    // Closed stays closed after the restart.
    after.configure(&ab()).unwrap();
    assert_eq!(after.sidebar_arrangement().0.closed, set(&["a"]));

    // A commit at a generation from before the import is stale, and leaves
    // the record byte-identical.
    assert!(after.set_sidebar_arrangement(dock(vec![tabs("1", &["a"])]), fresh).is_err());
    assert_eq!(after.export_record("dashboard").unwrap(), record);
}

#[test]
fn an_imported_record_with_duplicates_is_repaired() {
    use wheelhouse_core::records::DashboardRecord;
    use wheelhouse_core::sidebar_arrangement::SidebarArrangement;
    let mut sidebar = Sidebar::new(&ab()).unwrap();
    let doc = dock(vec![tabs("2", &["a"]), tabs("3", &["a"])]);
    let record = DashboardRecord {
        sidebar: Some(SidebarArrangement { owned: true, doc, closed: set(&[".unplaced"]), ..SidebarArrangement::default() }),
        ..DashboardRecord::default()
    };
    sidebar.import_record("dashboard", &record.encode()).unwrap();
    let (view, report) = sidebar.sidebar_arrangement();
    assert_eq!(report.duplicates, ["a"]);
    assert_eq!(view.doc.tabs(), ["a", "b"]);

    // A dashboard with no arrangement: the hints place one.
    let mut placed = Sidebar::new(&ab()).unwrap();
    placed.import_record("dashboard", &DashboardRecord::default().encode()).unwrap();
    assert_eq!(docked(&placed), keys(&[&["a"], &["b"], &[".unplaced"]]));
}

/// A record from before floating panels went: their panels are dropped on
/// import, and a section only they held is docked by its hints, not closed.
#[test]
fn an_imported_record_with_floating_panels_docks_their_sections() {
    use wheelhouse_core::records::DashboardRecord;
    use wheelhouse_core::sidebar_arrangement::SidebarArrangement;
    let mut sidebar = Sidebar::new(&ab()).unwrap();
    let doc = dock(vec![tabs("2", &["a"]), tabs("3", &[".unplaced"])]);
    let record = DashboardRecord {
        sidebar: Some(SidebarArrangement { owned: true, doc, ..SidebarArrangement::default() }),
        ..DashboardRecord::default()
    };
    let mut json: serde_json::Value = serde_json::from_str(&record.encode()).unwrap();
    json["sidebar"]["doc"]["floating"] =
        serde_json::json!([{"id": "4", "weight": 1.0, "node": {"Tabs": {"tabs": ["b", "u:notes"], "selected": "b"}}}]);
    sidebar.import_record("dashboard", &json.to_string()).unwrap();
    let (view, report) = sidebar.sidebar_arrangement();
    assert_eq!(report.placed, ["b"]);
    assert!(view.closed.is_empty());
    assert_eq!(docked(&sidebar), keys(&[&["a"], &["b"], &[".unplaced"]]));
}

#[test]
fn local_sections_follow_their_container_and_are_flagged_when_removed() {
    let text = format!("{}{LOCAL}", config(&[("tree", "default-host=\"sidebar\" order=10")]));
    let mut sidebar = Sidebar::new(&text).unwrap();
    // No local sections yet: the container is a section itself.
    assert_eq!(docked(&sidebar), keys(&[&["tree"], &["local"], &[".unplaced"]]));
    let (entity, facts) = section("pins", "1");
    sidebar.set_local(entity, facts).unwrap();
    let (entity, facts) = section("workspaces", "0");
    sidebar.set_local(entity, facts).unwrap();
    // Each goes in its place among its siblings, by position; the default
    // group's section stays among them, as the container is hinted.
    sidebar
        .set_local(
            EntityRef::local(".group", "g"),
            BTreeMap::from([
                (".section".into(), MetadataValue::EntityRefs(vec![EntityRef::local(".section", "workspaces")])),
                (".default".into(), MetadataValue::Bool(true)),
            ]),
        )
        .unwrap();
    // The stand-in goes with its panel.
    assert_eq!(docked(&sidebar), keys(&[&["tree"], &[".section:workspaces"], &[".section:pins"], &[".unplaced"]]));
    let (view, _) = sidebar.sidebar_arrangement();
    assert!(view.unresolved.is_empty());
    // The host puts workspaces first.
    let generation = view.generation;
    sidebar
        .set_sidebar_arrangement(
            dock(vec![tabs("1", &["tree"]), tabs("2", &[".section:workspaces"]), tabs("3", &[".section:pins"]), tabs("4", &[".unplaced"])]),
            generation,
        )
        .unwrap();
    // Removing a local section flags its tab; adding a ref changes nothing.
    sidebar.remove_local(&EntityRef::local(".section", "pins"));
    let (view, _) = sidebar.sidebar_arrangement();
    assert_eq!(view.unresolved, set(&[".section:pins"]));
    let generation = view.generation;
    sidebar
        .set_local(
            EntityRef::local(".ref", "r"),
            BTreeMap::from([(".group".into(), MetadataValue::EntityRefs(vec![EntityRef::local(".group", "g")]))]),
        )
        .unwrap();
    assert_eq!(sidebar.sidebar_arrangement_generation(), generation);
}

#[test]
fn what_was_placed_since_the_hosts_last_commit_outlives_later_reconciles() {
    // flotilla-org/wheelhouse#372: a section is placed while the host's
    // gesture is in flight, then another local edit reconciles with nothing
    // to place. The host's commit at its old generation is stale; it must
    // still learn the section was placed, or its retry would close it.
    let text = format!("{}{LOCAL}", config(&[("tree", "default-host=\"sidebar\" order=10")]));
    let mut sidebar = Sidebar::new(&text).unwrap();
    let (entity, facts) = section("workspaces", "0");
    sidebar.set_local(entity, facts).unwrap();
    let (view, _) = sidebar.sidebar_arrangement();
    sidebar.set_sidebar_arrangement(view.doc.clone(), view.generation).unwrap();
    let (view, _) = sidebar.sidebar_arrangement();
    let (host, base) = (view.doc.clone(), view.generation);
    assert!(view.placed.is_empty());

    let (entity, facts) = section("pins", "1");
    sidebar.set_local(entity, facts).unwrap();
    let group = BTreeMap::from([(".section".into(), MetadataValue::EntityRefs(vec![EntityRef::local(".section", "workspaces")]))]);
    sidebar.set_local(EntityRef::local(".group", "g"), group).unwrap();
    let (view, report) = sidebar.sidebar_arrangement();
    assert!(report.placed.is_empty(), "the last reconcile placed nothing");
    assert_eq!(view.placed, set(&[".section:pins"]));

    assert!(matches!(sidebar.set_sidebar_arrangement(host.clone(), base), Err(CommitError::Stale { .. })));
    assert_eq!(sidebar.sidebar_arrangement().0.placed, set(&[".section:pins"]));

    // Committed over stale, it is made again at the current generation, and
    // names what it closed for the host to restore.
    let (_, placed) = sidebar.set_sidebar_arrangement_over_stale(host.clone(), base).unwrap();
    assert_eq!(placed, set(&[".section:pins"]));
    let (view, _) = sidebar.sidebar_arrangement();
    assert_eq!(view.doc, host);
    assert!(view.closed.contains(".section:pins"));
    let (_, placed) = sidebar.set_sidebar_arrangement_over_stale(host, view.generation).unwrap();
    assert!(placed.is_empty(), "a current commit is made once");
}
