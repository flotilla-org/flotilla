//! Workspaces opened from a template by its name
//! (docs/core/sidebar-design/workspace-layouts.md).
mod common;
use common::{worker, CONFIG};
use serde_json::{json, Value};
use wheelhouse_core::following::{FollowState, Selection};
use wheelhouse_core::lifecycle::CloseKind;
use wheelhouse_core::presentation::PlacementNode;
use wheelhouse_core::records::RecordName;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::slots::{ArrangementDoc, PanelNode};
use wheelhouse_core::suggested_layout::LocalRecipe;
use wheelhouse_core::{tab_workspace_id, Sidebar, WorkspaceId};

const HARBOURS: &str = r#"
workspace kind="harbours" name="Harbours" {
  slot "harbours" kind="table" link="t:/tables/harbours?sort=name" { sets "harbour" from="row"; }
  slot "boats" kind="table" link="t:/tables/boats" scope="home == bind.harbour && fleet == {id}" { sets "boat" from="row"; }
  slot "boat" show="boat" prefer="log"
  slot "harbour" show="harbour"
  layout "beside" {
    split axis="row" {
      tabs id="list" weight=42 { slots key="t:harbours"; };
      tabs id="rest" weight=58 { slots rest=true; };
    };
  }
}
"#;

fn session(template: &str) -> Sidebar {
    Sidebar::new(&format!("{CONFIG}\n{template}")).unwrap()
}

fn observe(sidebar: &mut Sidebar, open: &[WorkspaceId]) {
    let open = open.iter().enumerate().map(|(position, id)| Workspace { id: *id, position, name: "Harbours".into(), selected: true });
    sidebar.observe(open.collect(), vec![]);
}

fn open(sidebar: &mut Sidebar, workspace: WorkspaceId) -> Vec<HostEffect> {
    sidebar.dispatch(Action::OpenTemplate { workspace, template: "harbours".into(), id: Some("north".into()), name: None }).unwrap()
}

fn opened(template: &str) -> Sidebar {
    let mut sidebar = session(template);
    open(&mut sidebar, worker());
    observe(&mut sidebar, &[worker()]);
    sidebar
}

fn url(sidebar: &mut Sidebar, key: &str) -> String {
    match sidebar.plan_slot(worker(), key, "").unwrap().update.unwrap().resolution.recipe {
        LocalRecipe::Url { url } => url,
        other => panic!("{other:?}"),
    }
}

fn choose(sidebar: &mut Sidebar, slot: &str, item: &str) {
    sidebar.select(worker(), slot, "row", Some(&Selection { item, title: item, about: &[], text: item }));
}

fn shown(sidebar: &mut Sidebar, key: &str) -> Option<String> {
    match sidebar.plan_slot(worker(), key, "").unwrap().update?.resolution.recipe {
        LocalRecipe::Text { markdown } => Some(markdown),
        other => panic!("{other:?}"),
    }
}

fn tabs(sidebar: &Sidebar) -> Vec<(f64, Vec<String>)> {
    fn doc(doc: &ArrangementDoc) -> Vec<(f64, Vec<String>)> {
        let panels = doc.panels().into_iter();
        panels
            .filter_map(|panel| if let PanelNode::Tabs { tabs, .. } = &panel.node { Some((panel.weight, tabs.clone())) } else { None })
            .collect()
    }
    doc(&sidebar.arrangement(worker()).unwrap().doc)
}

fn record(sidebar: &Sidebar) -> String {
    sidebar.export_record(&RecordName::Workspace(worker()).to_string()).unwrap()
}

// Behaviour: a template is opened by its name, as its layout arranges it,
// before the host has said that it is open; asked for again, that one shows.
#[test]
fn a_template_opens_one_workspace_by_its_name() {
    let mut sidebar = session(HARBOURS);
    assert_eq!(open(&mut sidebar, worker()), [HostEffect::OpenWorkspace { workspace: worker(), name: "Harbours".into(), arranged: true }]);
    let laid_out = [(42.0, vec!["t:harbours".to_owned()]), (58.0, ["t:boats", "t:boat", "t:harbour"].map(str::to_owned).to_vec())];
    assert_eq!(tabs(&sidebar), laid_out);
    observe(&mut sidebar, &[worker()]);
    assert_eq!(tabs(&sidebar), laid_out);
    assert_eq!(url(&mut sidebar, "t:harbours"), "wheelhouse:table?expression=t%3A%2Ftables%2Fharbours%3Fsort%3Dname");
    let scoped = r#"t:/tables/boats?scope=home%20%3D%3D%20bind.harbour%20%26%26%20fleet%20%3D%3D%20%22north%22"#;
    assert_eq!(url(&mut sidebar, "t:boats"), format!("wheelhouse:table?expression={}", rigging_address::encode(scoped)));
    assert_eq!(open(&mut sidebar, tab_workspace_id(9)), [HostEffect::ShowWorkspace { workspace: worker() }]);
    let unknown = Action::OpenTemplate { workspace: tab_workspace_id(9), template: "vessel".into(), id: None, name: None };
    assert!(sidebar.dispatch(unknown).is_err(), "a kind without a template");
}

// Behaviour: the template's Views set and show its variables, the first two of
// them a chain.
#[test]
fn a_templates_views_set_and_show_its_variables() {
    let mut sidebar = opened(HARBOURS);
    assert_eq!(sidebar.choosing_slot(worker()).as_deref(), Some("t:harbours"));
    choose(&mut sidebar, "t:harbours", "leith");
    assert_eq!(sidebar.variable(worker(), "harbour").map(|item| item.item.as_str()), Some("leith"));
    assert_eq!(shown(&mut sidebar, "t:harbour").as_deref(), Some("leith"));
    assert!(matches!(sidebar.followed(worker(), "t:boat"), Some((FollowState::Nothing, "t:boats", None))));
    choose(&mut sidebar, "t:boats", "gull");
    assert_eq!(shown(&mut sidebar, "t:boat").as_deref(), Some("gull"));
    // A panel the person adds beside one of them shows the same variable.
    let own = sidebar.add_following_slot(worker(), "t:harbours", "table", 0).unwrap();
    assert_eq!(shown(&mut sidebar, &own).as_deref(), Some("leith"));
    assert_eq!(serde_json::from_str::<Value>(&record(&sidebar)).unwrap()["slots"].get("variables"), None, "the template's");
}

// Behaviour: a changed template reaches an open workspace, with what the
// person changed kept over it: a panel they closed, and one they added.
#[test]
fn a_changed_template_reaches_an_open_workspace_under_its_edits() {
    let mut sidebar = opened(HARBOURS);
    choose(&mut sidebar, "t:harbours", "leith");
    sidebar.remove_slot(worker(), "t:boat").unwrap();
    let own = sidebar.add_following_slot(worker(), "t:harbours", "table", 0).unwrap();
    let changed = HARBOURS
        .replace("sort=name", "sort=-name")
        .replace(r#"slot "harbour" show"#, r#"slot "map" kind="table" link="t:/tables/map"; slot "harbour" show"#);
    sidebar.configure(&format!("{CONFIG}\n{changed}")).unwrap();
    assert_eq!(url(&mut sidebar, "t:harbours"), "wheelhouse:table?expression=t%3A%2Ftables%2Fharbours%3Fsort%3D-name");
    let keys: Vec<_> = sidebar.slots(worker()).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(keys, ["t:harbours", "t:boats", "t:map", "t:harbour", &own]);
    assert!(tabs(&sidebar)[1].1.contains(&"t:map".to_owned()), "{:?}", tabs(&sidebar));
    assert_eq!(shown(&mut sidebar, &own).as_deref(), Some("leith"));
}

// Behaviour: closed, it is kept as a subject's workspace is, and opens again
// as it was left, after a restart too.
#[test]
fn a_closed_template_workspace_opens_again_as_it_was_left() {
    let mut sidebar = opened(HARBOURS);
    let row = |node: &PlacementNode| node.close;
    let closes: Vec<_> =
        common::nodes(&sidebar.snapshot().surface).into_iter().filter(|node| node.entity.kind == ".workspace").map(row).collect();
    assert_eq!(closes, [Some(CloseKind::Detach)], "one row, whose close keeps it");
    sidebar.remove_slot(worker(), "t:boats").unwrap();
    let left = tabs(&sidebar);
    let effects = sidebar.dispatch(Action::CloseWorkspace { workspace: worker(), keep: true }).unwrap();
    assert!(matches!(effects[0], HostEffect::CloseWorkspace { kept: true, .. }));
    observe(&mut sidebar, &[]);
    let mut restarted = session(HARBOURS);
    restarted.import_record(&RecordName::Workspace(worker()).to_string(), &record(&sidebar)).unwrap();
    for mut sidebar in [sidebar, restarted] {
        assert_eq!(open(&mut sidebar, tab_workspace_id(9)), [HostEffect::ReopenWorkspace { workspace: worker() }]);
        observe(&mut sidebar, &[worker()]);
        assert_eq!(tabs(&sidebar), left);
        assert_eq!(open(&mut sidebar, tab_workspace_id(9)), [HostEffect::ShowWorkspace { workspace: worker() }]);
    }
}

// Behaviour: it saves what a subject's workspace does, and nothing more: what
// it was opened on, and its template's Slots as its baseline.
#[test]
fn a_template_workspace_saves_what_a_subjects_does() {
    let saved: Value = serde_json::from_str(&record(&opened(HARBOURS))).unwrap();
    assert_eq!(saved["subject"], json!({"entity": {"provider": "local", "kind": "harbours", "id": "north"}, "retained": []}));
    let baseline = saved["slots"]["baseline"]["slots"].as_array().unwrap();
    assert_eq!(baseline[2]["spec"]["content"], json!({"Variable": {"name": "boat", "prefer": "log"}}));
    assert_eq!(baseline[0]["spec"]["content"]["ProviderFacet"]["facet"], "t:harbours");
    let keys = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&saved["slots"]), ["baseline", "departed", "edits", "mood", "name", "user"]);
}

// Behaviour: a template that reads what nothing sets, or as another type
// than it is, is refused, saying where.
#[test]
fn a_misspelt_variable_is_refused() {
    for (from, to, says) in [
        (r#"show="harbour""#, r#"show="harbor""#, "harbour reads harbor, which no slot sets"),
        ("bind.harbour", "bind.harbor", "boats reads harbor, which no slot sets"),
        ("bind.harbour", "bind.boat", "boats reads boat, which it sets"),
        (r#"from="row""#, r#"from="rows""#, "harbours has no rows to set harbour from"),
        (r#"show="harbour""#, r#"show="harbour" kind="table""#, "takes no property kind"),
        (r#"link="t:/tables/harbours?sort=name""#, r#"link="t:/tables/harbours" prefer="log""#, "prefer only with show"),
    ] {
        let template = HARBOURS.replacen(from, to, 1);
        let refused = Sidebar::new(&format!("{CONFIG}\n{template}")).err().unwrap_or_else(|| panic!("{to} was taken"));
        assert!(refused.contains(says), "{to}: {refused}");
    }
}
