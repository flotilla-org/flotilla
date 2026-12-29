//! The projection, natively: a model built from web deltas, as the page
//! builds it, equals the web view of a fresh snapshot.
use hegel::generators as gs;
use hegel::TestCase;
use std::collections::BTreeMap;
use wheelhouse_core::{sidebar::IntentReceipt, stream::SubscriptionId, Sidebar};

use crate::types::{Delta, Intent, ListOp, Op, Receipt, SectionView, View};
use crate::{patches, Settings};

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const FACTS: &str = include_str!("../../../data/sidebar/fixture.jsonl");
const PROVIDER: &str = "fixture";

fn apply_list(list: &mut Vec<String>, ops: &[ListOp]) {
    for op in ops {
        match op {
            ListOp::Insert { at, key } => list.insert(*at, key.clone()),
            ListOp::Remove { at } => {
                list.remove(*at);
            }
            ListOp::Move { from, to } => {
                let key = list.remove(*from);
                list.insert(*to, key);
            }
        }
    }
}

/// A page's model: the view, built only from deltas.
#[derive(Default)]
struct Model {
    order: Vec<String>,
    sections: BTreeMap<String, SectionView>,
    view: Option<View>,
}

impl Model {
    fn apply(&mut self, delta: &Delta) {
        let view = self.view.get_or_insert_with(|| View {
            generation: 0,
            sections: vec![],
            variables: vec![],
            diagnostics: vec![],
            errors: vec![],
        });
        for op in &delta.ops {
            match op {
                Op::Section { section } => {
                    let entry = self.sections.entry(section.name.clone()).or_insert_with(|| SectionView {
                        section: section.clone(),
                        nodes: BTreeMap::new(),
                        children: BTreeMap::new(),
                    });
                    entry.section = section.clone();
                }
                Op::RemoveSection { name } => {
                    // Its nodes went by their own ops; what is left is its list.
                    let removed = self.sections.remove(name).expect("a removed section was there");
                    assert!(removed.nodes.is_empty(), "a section's nodes are removed with it");
                }
                Op::Sections { ops } => apply_list(&mut self.order, ops),
                Op::Upsert { section, node } => {
                    self.sections.get_mut(section).expect("a node's section is there").nodes.insert(node.key.clone(), node.clone());
                }
                Op::Remove { section, key } => {
                    let section = self.sections.get_mut(section).expect("a removed node's section is there");
                    assert!(section.nodes.remove(key).is_some(), "a removed node was there");
                    section.children.remove(key);
                }
                Op::Children { section, parent, ops } => {
                    let section = self.sections.get_mut(section).expect("a list's section is there");
                    let parent = parent.clone().unwrap_or_default();
                    let list = section.children.entry(parent.clone()).or_default();
                    apply_list(list, ops);
                    if list.is_empty() {
                        section.children.remove(&parent);
                    }
                }
                Op::DisplayVariables { variables } => view.variables = variables.clone(),
                Op::Diagnostics { diagnostics } => view.diagnostics = diagnostics.clone(),
                Op::Errors { errors } => view.errors = errors.clone(),
            }
        }
        view.generation = delta.generation;
        view.sections = self.order.iter().map(|name| self.sections[name].clone()).collect();
    }
}

fn follow(sidebar: &mut Sidebar, id: SubscriptionId, model: &mut Model) -> Vec<u64> {
    let Some(delta) = sidebar.poll(id).unwrap() else {
        return vec![];
    };
    let delta = Delta::from(&delta);
    // What crosses to the page is what serde gives; it must come back whole.
    let json = serde_json::to_string(&delta).unwrap();
    assert_eq!(serde_json::from_str::<Delta>(&json).unwrap(), delta);
    model.apply(&delta);
    let mut fresh = View::from(&wheelhouse_core::stream::StreamView::of(sidebar.snapshot_shared()));
    fresh.generation = model.view.as_ref().unwrap().generation;
    assert!(model.view.as_ref() == Some(&fresh), "the page's model differs from a fresh view");
    delta.intents
}

fn keys(model: &Model) -> Vec<String> {
    model.sections.values().flat_map(|section| section.nodes.keys().cloned()).collect()
}

/// For any session of facts, renames, staleness, collapse, display
/// variables and activations (some failing), a model built from web deltas
/// is the web view of a fresh snapshot, and lists every accepted intent.
#[hegel::test(test_cases = 100)]
fn a_model_built_from_web_deltas_is_the_fresh_view(tc: TestCase) {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let id = sidebar.subscribe();
    let mut model = Model::default();
    sidebar.apply(0, PROVIDER, patches(FACTS).unwrap()).unwrap();
    follow(&mut sidebar, id, &mut model);
    // Live sessions, which sort in Sessions, and convoys, under their project.
    let ids = [
        ("session", "host:h/convoy:multi/role:coder/session:s1"),
        ("session", "host:h/convoy:build/role:reviewer/session:s2"),
        ("convoy", "project:p/convoy:multi"),
        ("convoy", "project:p/convoy:build"),
    ];
    for now in 1..tc.draw(gs::integers::<u64>().max_value(16)) {
        let mut accepted = vec![];
        let mut intend = |sidebar: &mut Sidebar, intent: Intent| match Receipt::from(sidebar.apply_intent(intent.read().unwrap())) {
            Receipt::Accepted { request, effects } => {
                accepted.push(request);
                effects
            }
            Receipt::Refused { .. } => vec![],
        };
        let keys = keys(&model);
        let key = keys[tc.draw(gs::integers::<usize>().max_value(keys.len() - 1))].clone();
        match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => {
                let (kind, id) = ids[tc.draw(gs::integers::<usize>().max_value(ids.len() - 1))];
                let label = ["~last", "!first", "Middle"][tc.draw(gs::integers::<usize>().max_value(2))];
                let rename = format!(
                    r#"{{"target":{{"kind":"entity","value":{{"kind":"{kind}","id":"{id}"}}}},"source_id":"fixture","set":{{"display.label":{{"value":{{"type":"text","value":"{label}"}}}}}},"unset":[]}}"#
                );
                sidebar.apply(now, PROVIDER, patches(&rename).unwrap()).unwrap();
            }
            1 => {
                sidebar.set_provider_stale(PROVIDER, tc.draw(gs::booleans()));
            }
            2 => {
                intend(&mut sidebar, Intent::TogglePlacement { key });
            }
            3 => {
                let names: Vec<String> = model.view.as_ref().unwrap().variables.iter().map(|v| v.name.clone()).collect();
                let name = names[tc.draw(gs::integers::<usize>().max_value(names.len() - 1))].clone();
                intend(&mut sidebar, Intent::ToggleDisplayVariable { name });
            }
            4 => {
                for effect in intend(&mut sidebar, Intent::ActivatePlacement { key }) {
                    let request = match effect {
                        crate::types::Effect::Focus { request, .. } | crate::types::Effect::Materialize { request, .. } => request,
                        _ => continue,
                    };
                    let result = if tc.draw(gs::booleans()) { Err("it failed".into()) } else { Ok(None) };
                    sidebar.complete(request, result);
                }
            }
            _ => sidebar.tick(now * 60_000),
        }
        assert_eq!(follow(&mut sidebar, id, &mut model), accepted, "a delta lists the intents accepted since the last");
    }
}

/// An intent naming a key no delta gave is refused or rejected, never
/// misapplied.
#[test]
fn intents_with_bad_keys_are_rejected() {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.apply(0, PROVIDER, patches(FACTS).unwrap()).unwrap();
    assert!(Intent::TogglePlacement { key: "9:short".into() }.read().is_err());
    let unknown = Intent::TogglePlacement { key: "1:s1:b1:c1:d".into() }.read().unwrap();
    assert!(matches!(sidebar.apply_intent(unknown), IntentReceipt::Refused { .. }));
}

/// An arrangement edit through the page's binding (#516): the document and
/// edit cross as JSON, as a page's objects do, and the result is the
/// core's own `apply`.
#[hegel::test(test_cases = 200)]
fn an_arrangement_edit_through_the_binding_is_the_cores(tc: TestCase) {
    use crate::arrangement::{apply_edit, ArrangementEdit, EditDoc, EditOutcome};
    use wheelhouse_core::arrangement::{apply, Arrangement, Edit, Panel};
    use wheelhouse_testkit::arrangement::{build, edit_step, Step};

    fn named(p: &Panel<u64>) -> Panel<String> {
        Panel {
            id: p.id,
            weight: p.weight,
            children: p.children.iter().map(named).collect(),
            tabs: p.tabs.iter().map(|t| format!("view-{t}")).collect(),
            selected: p.selected.map(|t| format!("view-{t}")),
            named: p.named.clone(),
            options_from: p.options_from,
            restore_emptied: p.restore_emptied,
        }
    }
    let s = |t: &u64| format!("view-{t}");
    let (a, _, next_tab) = build(&tc, 20);
    let Step::Edit { edit, hidden } = edit_step(&tc, &a, next_tab + 1) else { unreachable!("edit steps are edits") };
    let mut a = Arrangement {
        root: a.root.as_ref().map(named),
        root_axis: a.root_axis,
        next_id: a.next_id,
        removed: a.removed.iter().map(s).collect(),
    };
    let edit: Edit<String> = match edit {
        Edit::InsertTab { tab, to, after, select } => Edit::InsertTab { tab: s(&tab), to, after: after.as_ref().map(s), select },
        Edit::DetachTab { tab } => Edit::DetachTab { tab: s(&tab) },
        Edit::RemoveTab { tab } => Edit::RemoveTab { tab: s(&tab) },
        Edit::CloseTab { tab, keep_view } => Edit::CloseTab { tab: s(&tab), keep_view },
        Edit::Drop { tab, to, dir, after } => Edit::Drop { tab: tab.as_ref().map(s), to, dir, after: after.as_ref().map(s) },
        Edit::Select { panel, tab } => Edit::Select { panel, tab: tab.as_ref().map(s) },
        Edit::Readdress { from, to } => Edit::Readdress { from: s(&from), to: s(&to) },
        Edit::Clear => Edit::Clear,
        Edit::Discard => Edit::Discard,
        Edit::Split { panel, dir } => Edit::Split { panel, dir },
        Edit::Add { parent, weight } => Edit::Add { parent, weight },
        Edit::Remove { panel } => Edit::Remove { panel },
        Edit::Close { panel } => Edit::Close { panel },
        Edit::Settle { panel, dir, may_close } => Edit::Settle { panel, dir, may_close },
        Edit::Reorder { panel, after } => Edit::Reorder { panel, after },
        Edit::Resize { panel, delta, floor } => Edit::Resize { panel, delta, floor },
        Edit::Equalize { panel } => Edit::Equalize { panel },
    };
    let hidden: Vec<String> = hidden.iter().map(s).collect();
    // The page's edit, written as the page writes it: the generated type's
    // JSON. Its every field must come back as the core's edit.
    let page_edit: ArrangementEdit = serde_json::from_value(edit_json(&edit)).expect("a page's edit");
    assert_eq!(Edit::from(&page_edit), edit);
    let doc: EditDoc = serde_json::from_str(&serde_json::to_string(&EditDoc::from(&a)).unwrap()).unwrap();
    assert_eq!(Arrangement::from(&doc), a, "a document crosses and comes back");
    let result = apply_edit(&doc, &page_edit, &hidden);
    let out = apply(&mut a, &edit, &|t| hidden.contains(t));
    assert_eq!(Arrangement::from(&result.doc), a);
    assert_eq!(
        result.outcome,
        EditOutcome {
            applied: out.applied,
            panel: out.panel.map(|p| p.0),
            source: out.source.map(|p| p.0),
            heir: out.heir.map(|p| p.0),
            removed: out.removed
        }
    );
}

/// An edit as a page writes it.
fn edit_json(edit: &wheelhouse_core::arrangement::Edit<String>) -> serde_json::Value {
    use serde_json::json;
    use wheelhouse_core::arrangement::{Dir, Edit};
    let dir = |d: &Option<Dir>| d.map(|d| format!("{d:?}").to_lowercase());
    match edit {
        Edit::Clear => json!({"edit": "clear"}),
        Edit::Discard => json!({"edit": "discard"}),
        Edit::Split { panel, dir: d } => json!({"edit": "split", "panel": panel.0, "dir": format!("{d:?}").to_lowercase()}),
        Edit::Add { parent, weight } => json!({"edit": "add", "parent": parent.map(|p| p.0), "weight": weight}),
        Edit::Remove { panel } => json!({"edit": "remove", "panel": panel.0}),
        Edit::Close { panel } => json!({"edit": "close", "panel": panel.0}),
        Edit::InsertTab { tab, to, after, select } => {
            json!({"edit": "insert-tab", "tab": tab, "to": to.0, "after": after, "select": select})
        }
        Edit::DetachTab { tab } => json!({"edit": "detach-tab", "tab": tab}),
        Edit::RemoveTab { tab } => json!({"edit": "remove-tab", "tab": tab}),
        Edit::CloseTab { tab, keep_view } => json!({"edit": "close-tab", "tab": tab, "keepView": keep_view}),
        Edit::Drop { tab, to, dir: d, after } => json!({"edit": "drop", "tab": tab, "to": to.0, "dir": dir(d), "after": after}),
        Edit::Settle { panel, dir: d, may_close } => json!({"edit": "settle", "panel": panel.0, "dir": dir(d), "mayClose": may_close}),
        Edit::Select { panel, tab } => json!({"edit": "select", "panel": panel.0, "tab": tab}),
        Edit::Reorder { panel, after } => json!({"edit": "reorder", "panel": panel.0, "after": after.map(|p| p.0)}),
        Edit::Resize { panel, delta, floor } => json!({"edit": "resize", "panel": panel.0, "delta": delta, "floor": floor}),
        Edit::Equalize { panel } => json!({"edit": "equalize", "panel": panel.0}),
        Edit::Readdress { from, to } => json!({"edit": "readdress", "from": from, "to": to}),
    }
}

/// Lifecycle intents as a page sends them (JSON through the tsify types)
/// give the core's receipts and effects: new-workspace opens a workspace,
/// and close-workspace closes it, showing the one shown before.
#[test]
fn lifecycle_intents_through_the_binding_are_the_cores() {
    use wheelhouse_core::{
        lifecycle::Home,
        sidebar::{Intent as CoreIntent, Workspace},
    };
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let mut twin = Sidebar::new(CONFIG).unwrap();
    let (first, second) = (wheelhouse_core::tab_workspace_id(1), wheelhouse_core::tab_workspace_id(2));
    for core in [&mut sidebar, &mut twin] {
        core.register_workspace(first);
        core.observe(vec![Workspace { id: first, position: 0, name: "First".into(), selected: true }], vec![]);
    }
    let page = |json: serde_json::Value| -> Intent { serde_json::from_value(json).unwrap() };
    let intent = page(serde_json::json!({
        "intent": "new-workspace", "workspaceId": second.to_string(), "name": null, "home": {"group": "g", "project": null}
    }));
    let core = CoreIntent::NewWorkspace { workspace: second, name: None, home: Home { group: Some("g".into()), project: None } };
    assert_eq!(intent.read().unwrap(), core);
    let receipt = Receipt::from(sidebar.apply_intent(intent.read().unwrap()));
    assert_eq!(receipt, Receipt::from(twin.apply_intent(core)));
    let Receipt::Accepted { effects, .. } = &receipt else { panic!("{receipt:?}") };
    let opened = serde_json::to_value(effects).unwrap();
    assert_eq!(opened, serde_json::json!([{"effect": "open-workspace", "workspaceId": second.to_string(), "name": "Workspace 1"}]));
    let window = vec![
        Workspace { id: first, position: 0, name: "First".into(), selected: false },
        Workspace { id: second, position: 1, name: "Workspace 1".into(), selected: true },
    ];
    for core in [&mut sidebar, &mut twin] {
        core.observe(window.clone(), vec![]);
    }
    let intent = page(serde_json::json!({"intent": "close-workspace", "workspaceId": second.to_string(), "keep": true}));
    let receipt = Receipt::from(sidebar.apply_intent(intent.read().unwrap()));
    assert_eq!(receipt, Receipt::from(twin.apply_intent(CoreIntent::CloseWorkspace { workspace: second, keep: true })));
    let Receipt::Accepted { effects, .. } = &receipt else { panic!("{receipt:?}") };
    assert_eq!(
        serde_json::to_value(effects).unwrap(),
        serde_json::json!([
            {"effect": "close-workspace", "workspaceId": second.to_string(), "kept": false},
            {"effect": "show-workspace", "workspaceId": first.to_string()},
        ]),
        "a subjectless workspace is destroyed even when kept is asked for"
    );
    assert!(!sidebar.registered_workspaces().contains(&second));
    let bad = page(serde_json::json!({"intent": "close-workspace", "workspaceId": "not-an-id", "keep": false}));
    assert!(bad.read().is_err());
}

/// rename-workspace and set-workspace-mood as a page sends them are the
/// core's, and change the workspace's overlay as the core's do; a cleared
/// name on a workspace without a subject is refused.
#[test]
fn name_and_mood_intents_through_the_binding_are_the_cores() {
    use wheelhouse_core::sidebar::Intent as CoreIntent;
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let mut twin = Sidebar::new(CONFIG).unwrap();
    let id = wheelhouse_core::tab_workspace_id(1);
    for core in [&mut sidebar, &mut twin] {
        core.register_workspace(id);
    }
    let page = |json: serde_json::Value| -> Intent { serde_json::from_value(json).unwrap() };
    let steps = [
        (
            serde_json::json!({"intent": "rename-workspace", "workspaceId": id.to_string(), "name": "Build"}),
            CoreIntent::RenameWorkspace { workspace: id, name: Some("Build".into()) },
        ),
        (
            serde_json::json!({"intent": "set-workspace-mood", "workspaceId": id.to_string(), "mood": "grove"}),
            CoreIntent::SetWorkspaceMood { workspace: id, mood: Some("grove".into()) },
        ),
        (
            serde_json::json!({"intent": "set-workspace-mood", "workspaceId": id.to_string(), "mood": null}),
            CoreIntent::SetWorkspaceMood { workspace: id, mood: None },
        ),
        (
            serde_json::json!({"intent": "rename-workspace", "workspaceId": id.to_string()}),
            CoreIntent::RenameWorkspace { workspace: id, name: None },
        ),
    ];
    let mut overlays = vec![];
    for (json, core) in steps {
        let intent = page(json);
        assert_eq!(intent.read().unwrap(), core);
        let receipt = Receipt::from(sidebar.apply_intent(intent.read().unwrap()));
        assert_eq!(receipt, Receipt::from(twin.apply_intent(core)));
        let overlay = sidebar.overlay(id).unwrap();
        assert_eq!(overlay, twin.overlay(id).unwrap());
        overlays.push((overlay.name, overlay.mood, matches!(receipt, Receipt::Accepted { .. })));
    }
    assert_eq!(
        overlays,
        [
            (Some("Build".into()), None, true),
            (Some("Build".into()), Some("grove".into()), true),
            (Some("Build".into()), None, true),
            (Some("Build".into()), None, false),
        ]
    );
}

/// The file wheelhouse-ffi's tests/you.rs reads through the C interface, and
/// what both must read from it.
#[test]
fn a_persons_settings_read_as_they_do_in_the_app() {
    let file = include_str!("../../../data/settings/you.kdl");
    let mut settings = Settings::new(false, Some(file.to_owned()));
    let shortcuts = settings.shortcut_list();
    for line in include_str!("../../../data/settings/you.reads").lines() {
        let (what, rest) = line.split_once(' ').unwrap();
        match what {
            "report" => assert_eq!(settings.report("you.kdl").map(|report| report.replace('\n', " ")).as_deref(), Some(rest)),
            // A page has no theme colors yet.
            "color" => {}
            "shortcut" => {
                let (command, keys) = rest.split_once(' ').unwrap();
                let keys = keys.replace("main", "ctrl");
                assert!(shortcuts.iter().any(|shortcut| shortcut.command == command && shortcut.keys == keys), "{rest}");
            }
            _ => {
                let (name, value) = rest.split_once(' ').unwrap();
                assert_eq!(settings.read(name).as_deref(), Some(value), "{name}");
            }
        }
    }
    assert!(settings.write("tab_style", "body"));
    assert_eq!(settings.save(Some(file.to_owned())), None);
    let mended = file.replace("tab_width = 4", "tab_width 4");
    let saved = settings.save(Some(mended.clone())).unwrap();
    assert_eq!(saved, mended.replace("\n\nshortcuts", "\ntab_style \"body\"\n\nshortcuts"));
}
