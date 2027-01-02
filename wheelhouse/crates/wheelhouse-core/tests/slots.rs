//! Slots and arrangement documents (#144): a workspace's slots follow its
//! subject's Suggested Layout, the host commits whole arrangements at an
//! expected generation, and neither invalidates the sidebar's snapshot.
//! Portable Target Resolutions (#158) are saved per slot in the record.
mod common;
use common::{entity, list, set, text, update, worker, Feed, CONFIG, WORKER};
use std::collections::BTreeMap;
use wheelhouse_core::managed::{ContentState, Resolved, SlotPlan, TerminalContent};
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::slots::{flag, ArrangementDoc, Panel, PanelNode};
use wheelhouse_core::suggested_layout::{AgentOpensAs, Axis, CommandLine, Content, LocalRecipe, RebindPolicy, ViewSpec};
use wheelhouse_core::target_resolution::PortableResolution;
use wheelhouse_core::versioned::CommitError;
use wheelhouse_core::workspace::WorkspaceRecord;
use wheelhouse_core::workspace_sync::{Follows, SyncTab, WorkspaceSync};
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataValue, MetadataValueUpdate, Sidebar};

/// A patch setting `facts` on `subject` and unsetting `unset`.
fn patch(subject: EntityRef, facts: &[(&str, MetadataValue)], unset: &[&str]) -> MetadataPatch {
    let mut patch = common::patch(subject, facts);
    patch.unset = unset.iter().map(|key| key.to_string()).collect();
    patch
}

fn subject() -> EntityRef {
    entity("vessel", "v")
}

/// A local-recipe slot: a shell command.
fn command_slot(key: &str, command: &str) -> Vec<(String, MetadataValue)> {
    vec![(format!("layout.slot.{key}.kind"), text("command")), (format!("layout.slot.{key}.command"), text(command))]
}

/// A provider-facet slot resolved to `target`.
fn facet_slot(key: &str, rebind: &str, target: &str) -> Vec<(String, MetadataValue)> {
    vec![
        (format!("layout.slot.{key}.entity"), MetadataValue::EntityRefs(vec![entity("vessel", key)])),
        (format!("layout.slot.{key}.facet"), text("terminal")),
        (format!("layout.slot.{key}.rebind"), text(rebind)),
        (format!("layout.slot.{key}.state"), text("ready")),
        (format!("layout.slot.{key}.target"), text(target)),
        (format!("layout.slot.{key}.kind"), text("command")),
        (format!("layout.slot.{key}.command"), text(&format!("attach {target}"))),
    ]
}

fn layout(version: &str, slots: Vec<Vec<(String, MetadataValue)>>, keys: &[&str]) -> MetadataPatch {
    let mut facts: Vec<(String, MetadataValue)> = vec![("layout.version".into(), text(version)), ("layout.slots".into(), list(keys))];
    facts.extend(slots.into_iter().flatten());
    let facts: Vec<(&str, MetadataValue)> = facts.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    patch(subject(), &facts, &[])
}

/// A sidebar with a workspace open for vessel v.
fn session(layout_patch: MetadataPatch) -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.feed(
        100,
        [
            patch(entity("project", "p"), &[("flotilla.project", text("p")), ("display.label", text("P"))], &[]),
            patch(
                subject(),
                &[("flotilla.project", text("p")), ("display.label", text("Vee")), ("action.primary.recipe", text("printf hello"))],
                &[],
            ),
            layout_patch,
        ],
    );
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    sidebar
}

fn keys(sidebar: &Sidebar) -> Vec<String> {
    sidebar.slots(worker()).unwrap().into_iter().map(|slot| slot.key).collect()
}
fn tabs(id: &str, keys: &[&str]) -> Panel {
    Panel {
        id: id.into(),
        weight: 1.0,
        node: PanelNode::Tabs { tabs: keys.iter().map(|k| k.to_string()).collect(), selected: keys.first().map(|k| k.to_string()) },
    }
}
fn row(children: Vec<Panel>) -> ArrangementDoc {
    ArrangementDoc {
        root: Some(Panel { id: "root".into(), weight: 1.0, node: PanelNode::Split { axis: Axis::Row, children } }),
        docks: Vec::new(),
    }
}

#[test]
fn slots_follow_the_layout_and_arrangements_reconcile() {
    let mut first = layout("1", vec![command_slot("a", "top"), command_slot("b", "make")], &["a", "b"]);
    for (key, value) in [("layout.root", text("main")), ("layout.panel.main.slots", list(&["a"]))] {
        first.set.insert(key.into(), MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None });
    }
    let mut sidebar = session(first);
    assert_eq!(keys(&sidebar), ["a", "b"]);
    // Uncommitted, the arrangement is the provider's hint, with b placed.
    let view = sidebar.arrangement(worker()).unwrap();
    assert!(!view.owned);
    assert_eq!(view.doc.tabs(), ["a", "b"]);
    assert_eq!(view.placed, set(&["b"]));

    // The host commits its own arrangement.
    let committed = row(vec![tabs("1", &["a"]), tabs("2", &["b"])]);
    let commit = sidebar.set_arrangement(worker(), committed.clone(), view.generation).unwrap();
    assert!(commit.placed.is_empty() && commit.gone.is_empty());
    let view = sidebar.arrangement(worker()).unwrap();
    assert!(view.owned);
    assert_eq!(view.generation, commit.generation);
    assert_eq!(view.doc, committed);
    assert!(view.placed.is_empty());

    // A commit against the earlier generation is rejected without effect.
    let record = sidebar.export_record(&format!("workspace/{WORKER}")).unwrap();
    let content = sidebar.content_revision();
    let stale = sidebar.set_arrangement(worker(), row(vec![tabs("1", &["b", "a"])]), 1);
    assert_eq!(stale, Err(CommitError::Stale { current: commit.generation }));
    assert_eq!(sidebar.export_record(&format!("workspace/{WORKER}")).unwrap(), record);
    assert_eq!(sidebar.content_revision(), content);
    // So is one with a tab for a slot that doesn't exist.
    assert!(matches!(
        sidebar.set_arrangement(worker(), row(vec![tabs("1", &["a", "zz"]), tabs("2", &["b"])]), commit.generation,),
        Err(CommitError::Invalid(_))
    ));

    // Baseline 2 drops a and adds c: c is placed in the first tab panel,
    // and a's tab is kept and reported gone.
    let mut second = layout("2", vec![command_slot("b", "make"), command_slot("c", "watch")], &["b", "c"]);
    second.unset =
        vec!["layout.slot.a.kind".into(), "layout.slot.a.command".into(), "layout.root".into(), "layout.panel.main.slots".into()];
    sidebar.feed(200, [second]);
    assert_eq!(keys(&sidebar), ["b", "c"]);
    assert!(sidebar.content_revision() > content);
    let view = sidebar.arrangement(worker()).unwrap();
    assert!(view.generation > commit.generation);
    assert_eq!(view.doc, row(vec![tabs("1", &["a", "c"]), tabs("2", &["b"])]));
    assert_eq!(view.placed, set(&["c"]));
    assert_eq!(view.gone, set(&["a"]));
    // The host may commit with a's tab still there; it stays reported.
    let commit = sidebar.set_arrangement(worker(), view.doc.clone(), view.generation).unwrap();
    assert_eq!(commit.gone, ["a"]);

    // The user's own slot and an override of b survive in the record.
    let spec = |command: &str| ViewSpec {
        content: Content::Local(LocalRecipe::Command { line: CommandLine::Argv(vec![command.into()]), cwd: Some("/tmp".into()) }),
        presentation: Some("terminal".into()),
        role: None,
    };
    assert!(sidebar.set_slot(worker(), "u:1", spec("htop"), RebindPolicy::Ask).unwrap());
    assert!(sidebar.set_slot(worker(), "b", spec("btop"), RebindPolicy::Replace).unwrap());
    assert!(sidebar.set_slot(worker(), "nope", spec("x"), RebindPolicy::Replace).is_err());
    let slots = sidebar.slots(worker()).unwrap();
    assert!(slots[0].detached);
    assert_eq!(slots[2].key, "u:1");
    // Committing without the new slot's tab places it.
    let generation = sidebar.arrangement(worker()).unwrap().generation;
    let commit = sidebar.set_arrangement(worker(), row(vec![tabs("1", &["c"]), tabs("2", &["b"])]), generation).unwrap();
    assert_eq!(commit.placed, ["u:1"]);
    assert!(commit.gone.is_empty());

    let name = format!("workspace/{WORKER}");
    let record = sidebar.export_record(&name).unwrap();
    let mut fresh = Sidebar::new(CONFIG).unwrap();
    fresh.import_record(&name, &record).unwrap();
    assert_eq!(fresh.slots(worker()), sidebar.slots(worker()));
    let (mut imported, live) = (fresh.arrangement(worker()).unwrap(), sidebar.arrangement(worker()).unwrap());
    imported.generation = live.generation;
    assert_eq!(imported, live);
    assert_eq!(fresh.export_record(&name).unwrap(), record);
}

/// One sync of a changed workspace: Views' specs to their slots, closed tabs'
/// slots removed, the document committed (flotilla#5058). The core's
/// per-tab rule is checked against the native store's in
/// `workspace_sync::tests`.
#[test]
fn a_sync_sets_slots_removes_closed_ones_and_commits() {
    let mut sidebar = session(layout("1", vec![command_slot("a", "top"), command_slot("b", "make")], &["a", "b"]));
    let generation = sidebar.arrangement(worker()).unwrap().generation;
    sidebar.set_arrangement(worker(), row(vec![tabs("1", &["a"]), tabs("2", &["b"])]), generation).unwrap();
    let shell = |line: &str| ViewSpec {
        content: Content::Local(LocalRecipe::Command { line: CommandLine::Shell(line.into()), cwd: None }),
        presentation: None,
        role: None,
    };
    let tab = |key: &str, spec: Option<ViewSpec>| SyncTab { key: key.into(), spec: spec.map(Ok), docked: false, overridden: false };
    // The user closed b's tab, and a new View, u:1, opened beside a. Nothing
    // was placed and no space changed: the host has nothing to follow. The
    // provider's a follows it, and b's slot is a provider's, so it is
    // tombstoned.
    let doc = row(vec![tabs("1", &["a", "u:1"])]);
    let sync = WorkspaceSync {
        tabs: vec![tab("a", Some(shell("top"))), tab("u:1", Some(shell("htop")))],
        seen: ["a", "b"].map(String::from).into(),
        doc: doc.clone(),
        expected: None,
    };
    let synced = sidebar.sync_workspace(worker(), &sync).unwrap();
    assert_eq!(synced.follows, [Follows::Yes, Follows::No]);
    assert!(synced.errors.is_empty());
    assert!(synced.commit.unwrap().is_ok());
    let stored = sidebar.arrangement(worker()).unwrap();
    assert_eq!((stored.doc, stored.generation), (doc.clone(), synced.generation));
    assert!(!synced.follow);
    assert_eq!(keys(&sidebar), ["a", "u:1"]);

    // An override of a detaches it; a stale generation is committed over.
    // Slots this host never saw tabbed stay: u:2, added since, is placed,
    // and the host follows.
    sidebar.set_slot(worker(), "u:2", shell("btop"), RebindPolicy::Replace).unwrap();
    let mut overridden = tab("a", Some(shell("top -d 1")));
    overridden.overridden = true;
    let sync = WorkspaceSync {
        tabs: vec![overridden, tab("u:1", Some(shell("htop")))],
        seen: ["a", "u:1"].map(String::from).into(),
        doc,
        expected: Some(1),
    };
    let synced = sidebar.sync_workspace(worker(), &sync).unwrap();
    assert_eq!(synced.follows, [Follows::No, Follows::No]);
    assert!(synced.commit.unwrap().is_ok());
    assert!(synced.follow);
    assert_eq!(sidebar.arrangement(worker()).unwrap().doc.tabs(), ["a", "u:1", "u:2"]);
    assert!(sidebar.slots(worker()).unwrap()[0].detached);

    // A tab this host never saw is not its to close: committed without u:2,
    // whose tab arrived since the host last looked, u:2 stays and is placed
    // again.
    let sync = WorkspaceSync {
        tabs: vec![tab("a", None), tab("u:1", None)],
        seen: ["a", "u:1"].map(String::from).into(),
        doc: row(vec![tabs("1", &["a", "u:1"])]),
        expected: None,
    };
    let synced = sidebar.sync_workspace(worker(), &sync).unwrap();
    assert!(synced.commit.unwrap().is_ok() && synced.follow);
    assert_eq!(keys(&sidebar), ["a", "u:1", "u:2"]);

    // A spec the core can't take stops the sync before anything is removed
    // or committed.
    let generation = sidebar.arrangement(worker()).unwrap().generation;
    let sync = WorkspaceSync {
        tabs: vec![tab("u:3", None), SyncTab { spec: Some(Err("unusable".into())), ..tab("u:1", None) }],
        seen: ["u:2"].map(String::from).into(),
        doc: row(vec![tabs("1", &["a", "u:1"])]),
        expected: None,
    };
    let synced = sidebar.sync_workspace(worker(), &sync).unwrap();
    assert_eq!(synced.follows, [Follows::Unchanged, Follows::No]);
    assert_eq!(synced.errors, ["unusable"]);
    assert!(synced.commit.is_none());
    assert_eq!(sidebar.arrangement(worker()).unwrap().generation, generation);
    assert_eq!(keys(&sidebar), ["a", "u:1", "u:2"]);
    // A workspace the core doesn't know fails.
    assert!(sidebar.sync_workspace("01920a6b-0000-7000-8000-000000000000".parse().unwrap(), &sync).is_err());
}

#[test]
fn arrangement_commits_and_slot_edits_leave_the_snapshot_current() {
    let mut sidebar = session(layout("1", vec![command_slot("a", "top")], &["a"]));
    let snapshot = sidebar.snapshot();
    let revision = sidebar.revision();
    let content = sidebar.content_revision();
    let generation = sidebar.arrangement(worker()).unwrap().generation;
    let mut doc = row(vec![tabs("1", &["a"]), tabs("2", &[])]);
    for weight in [0.5, 0.25, 0.75] {
        if let Some(Panel { node: PanelNode::Split { children, .. }, .. }) = &mut doc.root {
            children[0].weight = weight;
        }
        let generation = sidebar.arrangement(worker()).unwrap().generation;
        sidebar.set_arrangement(worker(), doc.clone(), generation).unwrap();
    }
    sidebar
        .set_slot(
            worker(),
            "u:1",
            ViewSpec { content: Content::Local(LocalRecipe::Url { url: "https://example.com".into() }), presentation: None, role: None },
            RebindPolicy::Replace,
        )
        .unwrap();
    assert!(sidebar.content_revision() > content);
    assert!(sidebar.arrangement(worker()).unwrap().generation > generation);
    // The sidebar's revision, and so its snapshot and evaluation, stand.
    assert_eq!(sidebar.revision(), revision);
    assert_eq!(sidebar.snapshot_shared().revision, snapshot.revision);
    assert_eq!(sidebar.snapshot(), snapshot);
}

#[test]
fn rebind_policies_decide_what_happens_to_the_replaced_instance() {
    let slots = || vec![facet_slot("r", "replace", "r#1"), facet_slot("k", "keep-previous", "k#1"), facet_slot("q", "ask", "q#1")];
    let mut sidebar = session(layout("1", slots(), &["r", "k", "q"]));
    // Apply each slot's first resolution.
    let mut applied = BTreeMap::new();
    for key in ["r", "k", "q"] {
        let plan = sidebar.plan_slot(worker(), key, "").unwrap();
        assert_eq!(plan.state, ContentState::Updating);
        let update = plan.update.unwrap();
        assert!(sidebar.managed.complete_slot(worker(), key, update.token, true));
        let plan = sidebar.plan_slot(worker(), key, &update.id).unwrap();
        assert_eq!(plan.state, ContentState::Current);
        // A first instance replaces nothing.
        assert_eq!(plan.previous, None);
        applied.insert(key, update.id);
    }
    assert!(sidebar.plan_slot(worker(), "nope", "").is_err());

    // Every slot resolves to a new instance under the same baseline.
    sidebar.feed(
        200,
        [layout(
            "1",
            vec![facet_slot("r", "replace", "r#2"), facet_slot("k", "keep-previous", "k#2"), facet_slot("q", "ask", "q#2")],
            &["r", "k", "q"],
        )],
    );
    // replace: the old instance goes.
    let plan = sidebar.plan_slot(worker(), "r", &applied["r"]).unwrap();
    assert_eq!((plan.state, plan.rebind), (ContentState::Updating, RebindPolicy::Replace));
    let update = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), "r", update.token, true));
    assert_eq!(sidebar.plan_slot(worker(), "r", &update.id).unwrap().previous, None);
    // keep-previous: the old instance stays reachable until released.
    let plan = sidebar.plan_slot(worker(), "k", &applied["k"]).unwrap();
    assert_eq!(plan.rebind, RebindPolicy::KeepPrevious);
    let update = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), "k", update.token, true));
    let plan = sidebar.plan_slot(worker(), "k", &update.id).unwrap();
    assert_eq!(plan.state, ContentState::Current);
    assert_eq!(plan.previous.as_ref(), Some(&applied["k"]));
    assert!(sidebar.managed.release_previous(worker(), "k"));
    assert_eq!(sidebar.plan_slot(worker(), "k", &update.id).unwrap().previous, None);
    // ask: the host asks; declining fails the update, which isn't retried
    // until the resolution changes again.
    let plan = sidebar.plan_slot(worker(), "q", &applied["q"]).unwrap();
    assert_eq!(plan.rebind, RebindPolicy::Ask);
    let update = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), "q", update.token, false));
    assert_eq!(sidebar.plan_slot(worker(), "q", &applied["q"]).unwrap().state, ContentState::Failed);
    sidebar.feed(300, [layout("1", vec![facet_slot("q", "ask", "q#3")], &["r", "k", "q"])]);
    let plan = sidebar.plan_slot(worker(), "q", &applied["q"]).unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    assert_ne!(plan.update.unwrap().token, update.token);

    // A held resolution suspends the slot without touching its content.
    sidebar.feed(400, [patch(subject(), &[("layout.slot.q.state", text("held"))], &[])]);
    assert_eq!(sidebar.plan_slot(worker(), "q", &applied["q"]).unwrap().state, ContentState::Held);
}

#[test]
fn primary_content_is_the_primary_slot() {
    let mut sidebar =
        session(patch(subject(), &[("workspace.primary.state", text("ready")), ("workspace.primary.target", text("attempt-1"))], &[]));
    // The primary facts alone are a one-slot baseline.
    assert_eq!(keys(&sidebar), ["primary"]);
    assert_eq!(sidebar.arrangement(worker()).unwrap().doc.tabs(), ["primary"]);
    let applied = Resolved::from(TerminalContent { target: "attempt-0".into(), command: "old".into(), cwd: None });
    let slot = sidebar.plan_slot(worker(), "primary", &applied.id()).unwrap();
    let update = slot.update.unwrap();
    assert_eq!(update.resolution.as_terminal(), Some(("attempt-1", "printf hello", None)));
    assert!(sidebar.managed.slot_valid(worker(), "primary", update.token));
    assert!(sidebar.managed.complete_slot(worker(), "primary", update.token, true));
    assert_eq!(sidebar.plan_slot(worker(), "primary", &update.resolution.id()).unwrap().state, ContentState::Current);
}

fn cleat(session: &str) -> PortableResolution {
    PortableResolution {
        kind: "cleat-session".into(),
        fields: [("host", "feta"), ("session", session), ("daemon", "D")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
    }
}

#[test]
fn portable_resolutions_are_saved_planned_and_invalidated_by_a_new_target() {
    let slots = |r: &str, k: &str| vec![facet_slot("r", "keep-previous", r), facet_slot("k", "replace", k)];
    let mut sidebar = session(layout("1", slots("r#1", "k#1"), &["r", "k"]));
    let plan = sidebar.plan_slot(worker(), "r", "").unwrap();
    assert_eq!(plan.saved, None);
    let first = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), "r", first.token, true));

    // The host saves what it resolved r#1 to, for the resolution it applied.
    let revision = sidebar.content_revision();
    assert!(matches!(sidebar.set_slot_resolution(worker(), "r", cleat("S1"), "other", 0), Err(CommitError::Invalid(_))));
    assert_eq!(sidebar.set_slot_resolution(worker(), "r", cleat("S1"), &first.id, 1), Err(CommitError::Stale { current: 0 }));
    assert!(sidebar.set_slot_resolution(worker(), "nope", cleat("S1"), &first.id, 0).is_err());
    assert_eq!(sidebar.content_revision(), revision);
    let g1 = sidebar.set_slot_resolution(worker(), "r", cleat("S1"), &first.id, 0).unwrap();
    assert!(g1 > 0 && sidebar.content_revision() > revision);
    let saved = sidebar.slot_resolution(worker(), "r").unwrap().unwrap();
    assert_eq!((saved.resolution.clone(), saved.against.as_str(), saved.generation), (cleat("S1"), first.id.as_str(), g1));
    // Saving it again changes nothing.
    let revision = sidebar.content_revision();
    assert_eq!(sidebar.set_slot_resolution(worker(), "r", cleat("S1"), &first.id, g1), Ok(g1));
    assert_eq!(sidebar.content_revision(), revision);
    // The plan reports it whatever the state.
    let plan = sidebar.plan_slot(worker(), "r", &first.id).unwrap();
    assert_eq!(plan.state, ContentState::Current);
    assert_eq!(plan.saved.as_ref(), Some(&saved));

    // It round-trips through the record. Another device with no instance
    // plans Updating to the same resolution, with the saved one to try first.
    let name = format!("workspace/{WORKER}");
    let record = sidebar.export_record(&name).unwrap();
    let mut other = Sidebar::new(CONFIG).unwrap();
    other.import_record(&name, &record).unwrap();
    assert_eq!(other.export_record(&name).unwrap(), record);
    // No facts yet: Unavailable, and the saved resolution is kept, at a
    // generation of the other sidebar's own.
    let same = |plan: &SlotPlan| plan.saved.as_ref().is_some_and(|s| (&s.resolution, &s.against) == (&saved.resolution, &saved.against));
    let plan = other.plan_slot(worker(), "r", "").unwrap();
    assert_eq!(plan.state, ContentState::Unavailable);
    assert!(same(&plan));
    other.feed(100, [layout("1", slots("r#1", "k#1"), &["r", "k"])]);
    let plan = other.plan_slot(worker(), "r", "").unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    assert!(same(&plan));
    assert_eq!(plan.update.unwrap().id, saved.against);

    // The provider resolves r to a new target: the saved resolution is
    // cleared, and the slot rebinds by its policy as for any change.
    let revision = sidebar.content_revision();
    sidebar.feed(200, [layout("1", slots("r#2", "k#1"), &["r", "k"])]);
    assert!(sidebar.content_revision() > revision);
    assert_eq!(sidebar.slot_resolution(worker(), "r").unwrap(), None);
    let record = sidebar.export_record(&name).unwrap();
    let resolutions = WorkspaceRecord::decode(&record, &mut Default::default()).unwrap().resolutions;
    assert!(resolutions.get().get("r").is_none());
    let plan = sidebar.plan_slot(worker(), "r", &first.id).unwrap();
    assert_eq!((plan.state, plan.rebind, plan.saved), (ContentState::Updating, RebindPolicy::KeepPrevious, None));
    let second = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), "r", second.token, true));
    let plan = sidebar.plan_slot(worker(), "r", &second.id).unwrap();
    assert_eq!(plan.previous.as_ref(), Some(&first.id));
    // A generation is never given out twice.
    let g2 = sidebar.set_slot_resolution(worker(), "r", cleat("S2"), &second.id, 0).unwrap();
    assert!(g2 > g1);
    // The same happens to a device that imports the old record later.
    other.import_record(&name, &record).unwrap();
    other.feed(300, [layout("1", slots("r#2", "k#1"), &["r", "k"])]);
    assert_eq!(other.slot_resolution(worker(), "r").unwrap(), None);

    // Held (or expired) facts are silence, not a new target: kept.
    let k = sidebar.plan_slot(worker(), "k", "").unwrap().update.unwrap();
    assert!(sidebar.set_slot_resolution(worker(), "k", cleat("K1"), &k.id, 0).unwrap() > g2);
    sidebar.feed(400, [patch(subject(), &[("layout.slot.k.state", text("held"))], &[])]);
    assert_eq!(sidebar.plan_slot(worker(), "k", &k.id).unwrap().state, ContentState::Held);
    assert!(sidebar.slot_resolution(worker(), "k").unwrap().is_some());
    // The user overriding the slot's content clears it too.
    let spec = ViewSpec {
        content: Content::Local(LocalRecipe::Command { line: CommandLine::Shell("htop".into()), cwd: None }),
        presentation: None,
        role: None,
    };
    assert!(sidebar.set_slot(worker(), "k", spec, RebindPolicy::Replace).unwrap());
    assert_eq!(sidebar.slot_resolution(worker(), "k").unwrap(), None);

    // Clearing compares generations.
    assert_eq!(sidebar.clear_slot_resolution(worker(), "r", g1), Err(CommitError::Stale { current: g2 }));
    assert_eq!(sidebar.clear_slot_resolution(worker(), "r", g2), Ok(true));
    assert_eq!(sidebar.clear_slot_resolution(worker(), "r", 0), Ok(false));
    // Removing a slot drops what was saved for it.
    let r = sidebar.plan_slot(worker(), "r", "").unwrap();
    let id = r.update.map_or(second.id.clone(), |u| u.id);
    sidebar.set_slot_resolution(worker(), "r", cleat("S3"), &id, 0).unwrap();
    assert!(sidebar.remove_slot(worker(), "r").unwrap());
    assert!(sidebar.slot_resolution(worker(), "r").is_err());
    let record = WorkspaceRecord::decode(&sidebar.export_record(&name).unwrap(), &mut Default::default()).unwrap();
    assert!(record.resolutions.get().get("r").is_none());
}

/// Regression: an imported record's saved resolutions take generations no
/// earlier state had, so a save prepared against the resolution an import
/// replaced is stale (as for an arrangement), not applied over the import.
#[test]
fn an_imported_resolution_never_reuses_a_generation() {
    let url = |url: &str| ViewSpec { content: Content::Local(LocalRecipe::Url { url: url.into() }), presentation: None, role: None };
    let name = format!("workspace/{WORKER}");
    let saved_at = |sidebar: &mut Sidebar, session: &str| {
        sidebar.register_workspace(worker());
        sidebar.set_slot(worker(), "u:1", url("https://a"), RebindPolicy::Replace).unwrap();
        let applied = sidebar.plan_slot(worker(), "u:1", "").unwrap().update.unwrap().id;
        let generation = sidebar.set_slot_resolution(worker(), "u:1", cleat(session), &applied, 0).unwrap();
        (generation, applied)
    };
    let mut here = Sidebar::new(CONFIG).unwrap();
    let mut there = Sidebar::new(CONFIG).unwrap();
    let (read, applied) = saved_at(&mut here, "S1");
    saved_at(&mut there, "S2");
    here.import_record(&name, &there.export_record(&name).unwrap()).unwrap();
    let imported = here.slot_resolution(worker(), "u:1").unwrap().unwrap();
    assert_eq!(imported.resolution, cleat("S2"));
    assert!(imported.generation > read);
    assert_eq!(
        here.set_slot_resolution(worker(), "u:1", cleat("S3"), &applied, read),
        Err(CommitError::Stale { current: imported.generation })
    );
}

/// A sidebar whose config makes vessels workspace subjects, with vessel v
/// published without an opening recipe.
fn subject_session() -> Sidebar {
    let mut sidebar = Sidebar::new(&format!("{CONFIG}\nworkspace kind=\"vessel\"\n")).unwrap();
    sidebar.feed(
        100,
        [
            patch(entity("project", "p"), &[("flotilla.project", text("p")), ("display.label", text("P"))], &[]),
            patch(subject(), &[("flotilla.project", text("p")), ("display.label", text("Vee"))], &[]),
        ],
    );
    sidebar
}

#[test]
fn a_workspace_subject_opens_without_a_recipe_and_its_primary_fills_in() {
    let mut sidebar = subject_session();
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, ref recipe, ref primary_target, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    assert_eq!((recipe, primary_target), (&None, &None));
    sidebar.complete(request_id, Ok(Some(worker())));
    // A host that reads its slots before it says the workspace is open finds
    // the primary there, and doesn't take its terminal for one of the person's.
    assert_eq!(keys(&sidebar), ["primary"]);
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    assert_eq!(keys(&sidebar), ["primary"]);
    let plan = sidebar.plan_slot(worker(), "primary", "").unwrap();
    assert_eq!((plan.state, plan.update), (ContentState::Unavailable, None));

    // The recipe arrives: the primary resolves to it, at the subject's action target.
    sidebar.feed(200, [patch(subject(), &[("action.primary.recipe", text("attach v"))], &[])]);
    let plan = sidebar.plan_slot(worker(), "primary", "").unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    let update = plan.update.unwrap();
    let expected = Resolved::from(TerminalContent { target: subject().action_target(), command: "attach v".into(), cwd: None });
    assert_eq!(update.resolution, expected);
    assert!(sidebar.managed.complete_slot(worker(), "primary", update.token, true));
    assert_eq!(sidebar.plan_slot(worker(), "primary", &update.id).unwrap().state, ContentState::Current);

    // Withdrawn again, the slot is unavailable; the workspace stays.
    sidebar.feed(300, [patch(subject(), &[], &["action.primary.recipe"])]);
    assert_eq!(sidebar.plan_slot(worker(), "primary", &update.id).unwrap().state, ContentState::Unavailable);
    assert_eq!(keys(&sidebar), ["primary"]);
}

// A workspace opened before its kind was a subject keeps its terminal as
// the user's slot, so it gains no second, provider primary.
#[test]
fn a_workspace_with_its_own_primary_gains_no_provider_primary() {
    let mut sidebar = session(patch(subject(), &[], &[]));
    let terminal = ViewSpec {
        content: Content::Local(LocalRecipe::Command { line: CommandLine::Shell("printf hello".into()), cwd: None }),
        presentation: None,
        role: None,
    };
    sidebar.set_slot(worker(), "u:primary", terminal, RebindPolicy::Replace).unwrap();
    sidebar.configure(&format!("{CONFIG}\nworkspace kind=\"vessel\"\n")).unwrap();
    sidebar.feed(200, [patch(subject(), &[("display.label", text("Renamed"))], &[])]);
    assert_eq!(keys(&sidebar), ["u:primary"]);
}

// A subject's layout may place its primary without publishing
// `workspace.primary.*`: its other slots still resolve.
#[test]
fn a_subject_layout_may_list_its_primary_without_primary_facts() {
    let mut sidebar = subject_session();
    let mut listed = layout("1", vec![command_slot("shell", "make")], &["shell", "primary"]);
    listed.set.insert(
        "action.primary.recipe".into(),
        MetadataValueUpdate { value: text("attach v"), ttl_ms: None, precedence: None, ordinal: None },
    );
    sidebar.feed(150, [listed]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    assert_eq!(keys(&sidebar), ["shell", "primary"]);
    for key in ["shell", "primary"] {
        assert_eq!(sidebar.plan_slot(worker(), key, "").unwrap().state, ContentState::Updating, "{key}");
    }
}

// wheelhouse#104: a subject publishing a direct Cleat endpoint materializes
// with no recipe and no primary target, so the host's primary waits, and
// the first plan fills it with the Cleat session. When the endpoint goes,
// the primary falls back to the command recipe.
#[test]
fn a_direct_endpoint_opens_the_primary_as_a_cleat_session() {
    let mut sidebar = subject_session();
    let direct = [
        ("action.primary.recipe", text("flotilla attach v")),
        ("action.primary.direct.publication.scope", text("vessel/v1")),
        ("action.primary.direct.publication.name", text("cleat/d1")),
        ("action.primary.direct.publication.label", text("cleat")),
        ("action.primary.direct.session", text("s1")),
    ];
    sidebar.feed(150, [patch(subject(), &direct, &[])]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, ref recipe, ref primary_target, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    assert_eq!((recipe, primary_target), (&None, &None));
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    let plan = sidebar.plan_slot(worker(), "primary", "").unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    let update = plan.update.unwrap();
    assert_eq!(update.resolution.target, Some(subject().action_target().to_string()));
    assert_eq!(
        update.resolution.recipe,
        LocalRecipe::CleatBinding { scope: "vessel/v1".into(), name: "cleat/d1".into(), session: "s1".into() }
    );
    assert!(sidebar.managed.complete_slot(worker(), "primary", update.token, true));
    assert_eq!(sidebar.plan_slot(worker(), "primary", &update.id).unwrap().state, ContentState::Current);

    let gone: Vec<&str> = direct[1..].iter().map(|(key, _)| *key).collect();
    sidebar.feed(200, [patch(subject(), &[("action.primary.direct.reason", text("no daemon"))], &gone)]);
    let fallback = sidebar.plan_slot(worker(), "primary", &update.id).unwrap();
    assert_eq!(fallback.state, ContentState::Updating);
    assert!(matches!(
        fallback.update.unwrap().resolution.recipe,
        LocalRecipe::Command { line: CommandLine::Shell(command), .. } if command == "flotilla attach v"
    ));
}

// With direct attach off, a subject's direct Cleat endpoint is passed over:
// it materializes with its command recipe, as one publishing no endpoint
// does. Turning direct attach on rebinds the open primary to the Cleat
// session, and turning it off again back to the recipe.
#[test]
fn direct_attach_off_opens_the_primary_by_its_recipe() {
    let mut sidebar = subject_session();
    sidebar.set_direct_attach(false);
    let direct = [
        ("action.primary.recipe", text("flotilla attach v")),
        ("action.primary.direct.publication.scope", text("vessel/v1")),
        ("action.primary.direct.publication.name", text("cleat/d1")),
        ("action.primary.direct.publication.label", text("cleat")),
        ("action.primary.direct.session", text("s1")),
    ];
    sidebar.feed(150, [patch(subject(), &direct, &[])]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, ref recipe, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    assert_eq!(recipe.as_deref(), Some("flotilla attach v"));
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    let command = |recipe: &LocalRecipe| matches!(recipe, LocalRecipe::Command { line: CommandLine::Shell(command), .. } if command == "flotilla attach v");
    let opened = sidebar.plan_slot(worker(), "primary", "").unwrap().update.unwrap();
    assert!(command(&opened.resolution.recipe), "{opened:?}");
    assert!(sidebar.managed.complete_slot(worker(), "primary", opened.token, true));

    sidebar.set_direct_attach(true);
    let on = sidebar.plan_slot(worker(), "primary", &opened.id).unwrap().update.unwrap();
    assert!(matches!(on.resolution.recipe, LocalRecipe::CleatBinding { ref session, .. } if session == "s1"), "{on:?}");
    assert!(sidebar.managed.complete_slot(worker(), "primary", on.token, true));

    sidebar.set_direct_attach(false);
    let off = sidebar.plan_slot(worker(), "primary", &on.id).unwrap().update.unwrap();
    assert!(command(&off.resolution.recipe), "{off:?}");
}

// A subject with an endpoint and no recipe has no other way in: with direct
// attach turned off, its open primary keeps its Cleat session.
#[test]
fn direct_attach_off_keeps_a_primary_with_no_recipe() {
    let mut sidebar = subject_session();
    let direct = [
        ("action.primary.direct.publication.scope", text("vessel/v1")),
        ("action.primary.direct.publication.name", text("cleat/d1")),
        ("action.primary.direct.publication.label", text("cleat")),
        ("action.primary.direct.session", text("s1")),
    ];
    sidebar.feed(150, [patch(subject(), &direct, &[])]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    let update = sidebar.plan_slot(worker(), "primary", "").unwrap().update.unwrap();
    assert!(matches!(update.resolution.recipe, LocalRecipe::CleatBinding { .. }), "{update:?}");
    assert!(sidebar.managed.complete_slot(worker(), "primary", update.token, true));

    sidebar.set_direct_attach(false);
    let kept = sidebar.plan_slot(worker(), "primary", &update.id).unwrap();
    assert_eq!((kept.state, kept.update), (ContentState::Current, None));
}

// An empty opening recipe is none: it opens nothing on its own, and a
// subject with one opens as a subject without a recipe does.
#[test]
fn an_empty_recipe_is_no_recipe() {
    let empty = patch(subject(), &[("action.primary.recipe", text(""))], &[]);
    let mut plain = Sidebar::new(CONFIG).unwrap();
    plain.feed(
        100,
        [
            patch(entity("project", "p"), &[("flotilla.project", text("p")), ("display.label", text("P"))], &[]),
            patch(subject(), &[("flotilla.project", text("p")), ("display.label", text("Vee"))], &[]),
            empty.clone(),
        ],
    );
    let effects = plain.dispatch(Action::Activate { entity: subject() }).unwrap();
    assert!(!effects.iter().any(|effect| matches!(effect, HostEffect::Materialize { .. })), "{effects:?}");
    let mut sidebar = subject_session();
    sidebar.feed(150, [empty]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    assert!(matches!(&effects[..], [HostEffect::Materialize { recipe: None, .. }]), "{effects:?}");
}

// A workspace template's slots join the subject's baseline as facets of the
// subject, built from its facts: unavailable while a fact they name is
// missing, and replaced when it changes.
#[test]
fn template_slots_resolve_from_the_subjects_facts() {
    let template = r#"
workspace kind="vessel" {
  slot "files" role="files" kind="file" path="{git.root}"
  slot "shell" role="shell" kind="command" cwd="{git.root}" { argv "zsh" "-l"; }
}
"#;
    let mut sidebar = Sidebar::new(&format!("{CONFIG}\n{template}")).unwrap();
    sidebar.feed(
        100,
        [
            patch(entity("project", "p"), &[("flotilla.project", text("p")), ("display.label", text("P"))], &[]),
            patch(subject(), &[("flotilla.project", text("p")), ("display.label", text("Vee"))], &[]),
        ],
    );
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);
    assert_eq!(keys(&sidebar), ["primary", "t:files", "t:shell"]);
    let slots = sidebar.slots(worker()).unwrap();
    assert_eq!(slots[1].spec.role.as_deref(), Some("files"));
    assert_eq!(slots[1].spec.content, Content::ProviderFacet { entity: subject(), facet: "t:files".into() });
    assert!(slots[1].in_baseline);
    for key in ["t:files", "t:shell"] {
        assert_eq!(sidebar.plan_slot(worker(), key, "").unwrap().state, ContentState::Unavailable, "{key} before git.root");
    }

    sidebar.feed(200, [patch(subject(), &[("git.root", text("/src/v"))], &[])]);
    let files = sidebar.plan_slot(worker(), "t:files", "").unwrap();
    assert_eq!(files.state, ContentState::Updating);
    let applied = files.update.unwrap();
    assert_eq!(applied.resolution.recipe, LocalRecipe::File { path: "/src/v".into() });
    let shell = sidebar.plan_slot(worker(), "t:shell", "").unwrap().update.unwrap();
    assert_eq!(
        shell.resolution.recipe,
        LocalRecipe::Command { line: CommandLine::Argv(vec!["zsh".into(), "-l".into()]), cwd: Some("/src/v".into()) }
    );
    assert_eq!(sidebar.plan_slot(worker(), "t:files", &applied.id).unwrap().state, ContentState::Current);

    sidebar.feed(300, [patch(subject(), &[("git.root", text("/src/w"))], &[])]);
    let moved = sidebar.plan_slot(worker(), "t:files", &applied.id).unwrap();
    assert_eq!(moved.state, ContentState::Updating);
    assert_eq!(moved.update.unwrap().resolution.recipe, LocalRecipe::File { path: "/src/w".into() });
}

/// An agent's Facets are its own layout's slots: a terminal and a
/// conversation, each ready.
fn agent_facets() -> MetadataPatch {
    let facts = [
        ("layout.version", text("1")),
        ("layout.slots", list(&["terminal", "conversation"])),
        ("layout.slot.terminal.state", text("ready")),
        ("layout.slot.terminal.target", text("a#1")),
        ("layout.slot.terminal.kind", text("command")),
        ("layout.slot.terminal.command", text("attach a")),
        ("layout.slot.conversation.state", text("ready")),
        ("layout.slot.conversation.target", text("a#1")),
        ("layout.slot.conversation.kind", text("agent-session")),
        ("layout.slot.conversation.endpoint", text("/run/a.sock")),
        ("layout.slot.conversation.thread", text("t1")),
    ];
    patch(entity("agent", "a"), &facts, &[])
}

/// The subject's slot `a`: agent a's conversation, resolved by the subject.
fn agent_slot() -> MetadataPatch {
    let facts = vec![
        ("layout.slot.a.entity".to_owned(), MetadataValue::EntityRefs(vec![entity("agent", "a")])),
        ("layout.slot.a.facet".to_owned(), text("conversation")),
        ("layout.slot.a.state".to_owned(), text("ready")),
        ("layout.slot.a.target".to_owned(), text("a#1")),
        ("layout.slot.a.kind".to_owned(), text("agent-session")),
        ("layout.slot.a.endpoint".to_owned(), text("/run/a.sock")),
        ("layout.slot.a.thread".to_owned(), text("t1")),
    ];
    layout("1", vec![facts], &["a"])
}

/// Apply the slot's pending resolution; returns its recipe and identity.
fn apply(sidebar: &mut Sidebar, key: &str, applied: &str) -> (LocalRecipe, String) {
    let plan = sidebar.plan_slot(worker(), key, applied).unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    let update = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), key, update.token, true));
    (update.resolution.recipe, update.id)
}

#[test]
fn a_slot_switches_facet_in_place_and_keeps_following_its_provider() {
    let mut sidebar = session(agent_slot());
    sidebar.feed(150, [agent_facets()]);
    let facets = |sidebar: &Sidebar| -> Vec<_> {
        sidebar.slot_facets(worker(), "a").unwrap().into_iter().map(|f| (f.name, f.ready, f.current)).collect()
    };
    assert_eq!(facets(&sidebar), [("terminal".to_owned(), true, false), ("conversation".to_owned(), true, true)]);
    let (recipe, applied) = apply(&mut sidebar, "a", "");
    assert!(matches!(recipe, LocalRecipe::AgentSession { .. }));

    // Switching is a facet edit: the slot stays attached, and resolves from
    // the agent's own terminal slot.
    assert!(sidebar.set_slot_facet(worker(), "a", "terminal").unwrap());
    let slot = sidebar.slots(worker()).unwrap().remove(0);
    assert!(!slot.detached);
    assert_eq!(slot.flags, flag::FACET);
    assert!(matches!(&slot.spec.content, Content::ProviderFacet { facet, .. } if facet == "terminal"));
    assert_eq!(facets(&sidebar)[0], ("terminal".to_owned(), true, true));
    let (recipe, terminal) = apply(&mut sidebar, "a", &applied);
    assert!(matches!(recipe, LocalRecipe::Command { .. }));

    // The edit outlives a new baseline that keeps the provider's facet.
    let mut next = agent_slot();
    next.set.insert("layout.version".into(), update(text("2")));
    sidebar.feed(200, [next]);
    assert_eq!(sidebar.slots(worker()).unwrap()[0].flags, flag::FACET);
    assert_eq!(sidebar.plan_slot(worker(), "a", &terminal).unwrap().state, ContentState::Current);

    // Choosing the provider's facet drops the edit.
    assert!(sidebar.set_slot_facet(worker(), "a", "conversation").unwrap());
    assert_eq!(sidebar.slots(worker()).unwrap()[0].flags, 0);
    let (recipe, _) = apply(&mut sidebar, "a", &terminal);
    assert!(matches!(recipe, LocalRecipe::AgentSession { .. }));
    assert!(!sidebar.set_slot_facet(worker(), "a", "conversation").unwrap());
    assert!(sidebar.set_slot_facet(worker(), "a", "Not A Key").is_err());
    // A Facet the entity's layout doesn't list.
    assert!(sidebar.set_slot_facet(worker(), "a", "shell").is_err());
}

#[test]
fn setting_a_slot_keeps_its_facet_only_for_the_spec_it_shows() {
    let mut sidebar = session(agent_slot());
    sidebar.feed(150, [agent_facets()]);
    assert!(sidebar.set_slot_facet(worker(), "a", "terminal").unwrap());

    // The spec it shows, with another rebind policy: a rebind edit, still on
    // its chosen Facet and following its provider.
    let shown = sidebar.slots(worker()).unwrap().remove(0).spec;
    assert!(sidebar.set_slot(worker(), "a", shown.clone(), RebindPolicy::Ask).unwrap());
    let slot = sidebar.slots(worker()).unwrap().remove(0);
    assert_eq!(slot.flags, flag::FACET | flag::REBIND);
    assert_eq!(slot.spec, shown);

    // Any other spec overrides it, and the override replaces the choice:
    // reattached, it shows the provider's Facet.
    let other = ViewSpec { role: Some("other".into()), ..shown };
    assert!(sidebar.set_slot(worker(), "a", other, RebindPolicy::Ask).unwrap());
    assert!(sidebar.reattach_slot(worker(), "a").unwrap());
    let slot = sidebar.slots(worker()).unwrap().remove(0);
    assert_eq!(slot.flags, flag::REBIND);
    assert!(matches!(&slot.spec.content, Content::ProviderFacet { facet, .. } if facet == "conversation"));
}

#[test]
fn a_facet_edit_is_dropped_when_the_provider_names_another_entity() {
    let mut sidebar = session(agent_slot());
    sidebar.feed(150, [agent_facets()]);
    assert!(sidebar.set_slot_facet(worker(), "a", "terminal").unwrap());
    let mut next = agent_slot();
    next.set.insert("layout.version".into(), update(text("2")));
    next.set.insert("layout.slot.a.entity".into(), update(MetadataValue::EntityRefs(vec![entity("agent", "b")])));
    sidebar.feed(200, [next]);
    let slot = sidebar.slots(worker()).unwrap().remove(0);
    assert_eq!(slot.flags, 0);
    assert!(
        matches!(&slot.spec.content, Content::ProviderFacet { entity: e, facet } if *e == entity("agent", "b") && facet == "conversation")
    );
}

/// Facet `key` that vessel v publishes of itself: ready on `recipe`'s
/// facts, else unavailable.
fn own_facet(key: &str, recipe: Option<&[(&str, &str)]>) -> Vec<(String, MetadataValue)> {
    let at = |field: &str| format!("layout.slot.{key}.{field}");
    let mut facts = vec![(at("entity"), MetadataValue::EntityRefs(vec![subject()])), (at("facet"), text(key))];
    match recipe {
        Some(fields) => {
            facts.extend([(at("state"), text("ready")), (at("target"), text(key))]);
            facts.extend(fields.iter().map(|(field, value)| (at(field), text(value))));
        }
        None => facts.extend([(at("state"), text("unavailable")), (at("reason"), text("it has ended"))]),
    }
    facts
}

const TERMINAL: &[(&str, &str)] = &[("kind", "command"), ("command", "printf hello")];
const CONVERSATION: &[(&str, &str)] =
    &[("kind", "agent-session"), ("scope", "vessel/v"), ("name", "vessel/v/fearnought"), ("label", "agent-view"), ("thread", "t1")];

/// Vessel v's own Facets: its terminal, which its primary facts open, and
/// its conversation, each ready as given.
fn own_facets(terminal: bool, conversation: bool) -> MetadataPatch {
    let mut slots = Vec::new();
    let mut keys = Vec::new();
    if terminal {
        slots.push(own_facet("terminal", Some(TERMINAL)));
        keys.push("terminal");
    }
    slots.push(own_facet("conversation", conversation.then_some(CONVERSATION)));
    keys.push("conversation");
    let mut patch = layout("1", slots, &keys);
    for (key, value) in [("workspace.primary.state", "ready"), ("workspace.primary.target", "v#1"), ("action.primary.facet", "terminal")] {
        patch.set.insert(key.into(), update(text(value)));
    }
    patch
}

/// What the workspace's primary opens now.
fn primary(sidebar: &mut Sidebar) -> LocalRecipe {
    sidebar.plan_slot(worker(), "primary", "").unwrap().update.expect("the primary opens").resolution.recipe
}

fn printing() -> LocalRecipe {
    LocalRecipe::Command { line: CommandLine::Shell("printf hello".into()), cwd: None }
}

fn conversing() -> LocalRecipe {
    LocalRecipe::AgentBinding { scope: "vessel/v".into(), name: "vessel/v/fearnought".into(), thread: "t1".into() }
}

/// The Facets the primary lists, and the one it shows.
fn primary_facets(sidebar: &Sidebar) -> (Vec<String>, Option<String>) {
    let facets = sidebar.slot_facets(worker(), "primary").unwrap();
    let shown = facets.iter().find(|f| f.current).map(|f| f.name.clone());
    (facets.into_iter().map(|f| f.name).collect(), shown)
}

/// The Facets a subject publishes of itself are what its primary opens on
/// and switches among, not Slots beside it; the setting picks the one it
/// opens on, through its primary facts when they open that one.
#[test]
fn the_primary_opens_on_the_facet_agent_opens_as_picks() {
    let mut sidebar = session(own_facets(true, true));
    assert_eq!(keys(&sidebar), ["primary"]);
    let both = vec!["terminal".to_owned(), "conversation".to_owned()];
    assert_eq!(primary(&mut sidebar), conversing());
    assert_eq!(primary_facets(&sidebar), (both.clone(), Some("conversation".to_owned())));
    sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert_eq!(primary(&mut sidebar), printing());
    assert_eq!(primary_facets(&sidebar), (both.clone(), Some("terminal".to_owned())));
    sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    assert_eq!(primary(&mut sidebar), conversing());
}

/// A preferred Facet the subject hasn't ready gives way to what
/// `Automatic` picks, never an unavailable View.
#[test]
fn a_preferred_facet_that_isnt_ready_falls_back_to_automatic() {
    let mut sidebar = session(own_facets(true, false));
    sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    assert_eq!(primary(&mut sidebar), printing());
    let mut sidebar = session(own_facets(false, true));
    sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert_eq!(primary(&mut sidebar), conversing());
}

/// With no primary to open on them, a subject's own Facets are its
/// workspace's Slots, so they stay reachable.
#[test]
fn own_facets_are_slots_of_a_workspace_with_no_primary() {
    let mut facets = own_facets(true, true);
    facets.set.retain(|key, _| !key.starts_with("workspace.primary."));
    let sidebar = session(facets);
    assert_eq!(keys(&sidebar), ["terminal", "conversation"]);
}

/// Switching the primary is a facet edit, and choosing the Facet it opens
/// on drops it.
#[test]
fn the_primary_switches_among_its_subjects_own_facets() {
    let mut sidebar = session(own_facets(true, true));
    sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert!(sidebar.set_slot_facet(worker(), "primary", "conversation").unwrap());
    assert_eq!(sidebar.slots(worker()).unwrap()[0].flags, flag::FACET);
    assert_eq!(primary(&mut sidebar), conversing());
    assert_eq!(primary_facets(&sidebar).1.as_deref(), Some("conversation"));
    assert!(sidebar.set_slot_facet(worker(), "primary", "terminal").unwrap());
    assert_eq!(sidebar.slots(worker()).unwrap()[0].flags, 0);
    assert_eq!(primary(&mut sidebar), printing());
    assert!(sidebar.set_slot_facet(worker(), "primary", "primary").is_err());
}

// What a workspace's overlay reads beyond its content (#475): the host polls
// the overlay revision each frame, so it moves when a workspace registers and
// when its subject's label changes, open or closed, and not for facts about
// entities no overlay reads.
#[test]
fn the_overlay_revision_moves_only_for_what_overlays_read() {
    let mut sidebar = session(layout("1", vec![command_slot("a", "top")], &["a"]));
    let start = sidebar.overlay_revision();
    sidebar.feed(200, [patch(entity("issue", "unrelated"), &[("display.label", text("Unrelated"))], &[])]);
    assert_eq!(sidebar.overlay_revision(), start);

    sidebar.feed(300, [patch(subject(), &[("display.label", text("Vee renamed"))], &[])]);
    let renamed = sidebar.overlay_revision();
    assert!(renamed > start);
    assert_eq!(sidebar.overlay(worker()).unwrap().subject_name.as_deref(), Some("Vee renamed"));

    // Closed but registered, it still reads its subject's label.
    sidebar.observe(vec![], vec![]);
    let closed = sidebar.overlay_revision();
    sidebar.feed(400, [patch(subject(), &[("display.label", text("Vee again"))], &[])]);
    assert!(sidebar.overlay_revision() > closed);
    assert_eq!(sidebar.overlay(worker()).unwrap().subject_name.as_deref(), Some("Vee again"));
    let relabelled = sidebar.overlay_revision();
    sidebar.feed(500, [patch(entity("issue", "unrelated"), &[("display.label", text("Still unrelated"))], &[])]);
    assert_eq!(sidebar.overlay_revision(), relabelled);

    // A workspace the core didn't know registers.
    let other: wheelhouse_core::WorkspaceId = "01920a6b-7c3d-7e4f-8a1b-2c3d4e5f6a7d".parse().unwrap();
    assert!(sidebar.register_workspace(other));
    assert!(sidebar.overlay_revision() > relabelled);
}

fn document_of(plan: &SlotPlan) -> (String, String) {
    match plan.update.as_ref().map(|u| &u.resolution.recipe) {
        Some(LocalRecipe::AgentDocument { thread, key, .. }) => (thread.clone(), key.clone()),
        other => panic!("not a document: {other:?}"),
    }
}

/// Plan `key` and apply what it updates to; returns the thread and key.
fn follow(sidebar: &mut Sidebar, key: &str, applied: &mut String) -> (String, String) {
    let plan = sidebar.plan_slot(worker(), key, applied).unwrap();
    assert_eq!(plan.state, ContentState::Updating);
    let document = document_of(&plan);
    let update = plan.update.unwrap();
    assert!(sidebar.managed.complete_slot(worker(), key, update.token, true));
    *applied = update.id;
    document
}

// A docked View addressed relative to its host follows the host's agent
// session (#706, #777): as the host rebinds, and while it shows its
// terminal Facet, through the agent's conversation Facet (#734).
#[test]
fn a_host_relative_document_follows_its_host() {
    let mut sidebar = session(agent_slot());
    sidebar.feed(150, [agent_facets()]);
    let docked = sidebar.add_host_document_slot(worker(), "a", "checklist", 3).unwrap();
    assert_eq!(docked, "u:3", "no lower than the host asked");
    let mut applied = String::new();
    assert_eq!(follow(&mut sidebar, &docked, &mut applied), ("t1".into(), "checklist".into()));
    assert_eq!(sidebar.plan_slot(worker(), &docked, &applied).unwrap().state, ContentState::Current);

    // The host rebinds to another thread.
    let mut rebound = agent_slot();
    rebound.set.insert("layout.slot.a.thread".into(), update(text("t2")));
    sidebar.feed(200, [rebound]);
    assert_eq!(follow(&mut sidebar, &docked, &mut applied).0, "t2");

    // The host shows its terminal: the agent's conversation Facet still
    // names the session.
    assert!(sidebar.set_slot_facet(worker(), "a", "terminal").unwrap());
    assert_eq!(follow(&mut sidebar, &docked, &mut applied).0, "t1");

    // Pinned, it names that session and no longer follows the host.
    let pinned = sidebar.pin_slot(worker(), &docked).unwrap();
    assert!(matches!(&pinned.content, Content::Local(LocalRecipe::AgentDocument { thread, .. }) if thread == "t1"));
    assert_eq!(sidebar.slots(worker()).unwrap().iter().find(|s| s.key == docked).unwrap().spec, pinned);
    assert_eq!(sidebar.plan_slot(worker(), &docked, &applied).unwrap().state, ContentState::Current, "pinning changes nothing shown");
    assert!(sidebar.set_slot_facet(worker(), "a", "conversation").unwrap());
    assert_eq!(sidebar.plan_slot(worker(), &docked, &applied).unwrap().state, ContentState::Current);
    assert!(sidebar.pin_slot(worker(), &docked).is_err(), "pinned already");
}

// A host with no agent session holds its docked View rather than failing
// it, and pinning it has nothing to pin to; the next number past every
// numbered user slot keys the next one.
#[test]
fn a_host_without_an_agent_session_holds_its_documents() {
    let mut sidebar = session(agent_slot());
    let shell = ViewSpec { content: Content::Local(LocalRecipe::File { path: "/notes".into() }), presentation: None, role: None };
    sidebar.set_slot(worker(), "u:7", shell, RebindPolicy::Replace).unwrap();
    let docked = sidebar.add_host_document_slot(worker(), "u:7", "tasks", 0).unwrap();
    assert_eq!(docked, "u:8");
    assert_eq!(sidebar.plan_slot(worker(), &docked, "").unwrap().state, ContentState::Held);
    assert!(sidebar.pin_slot(worker(), &docked).is_err());
    assert!(sidebar.add_host_document_slot(worker(), "u:99", "tasks", 0).is_err(), "no such host");
    // Its host gone, it waits too.
    sidebar.remove_slot(worker(), "u:7").unwrap();
    assert_eq!(sidebar.plan_slot(worker(), &docked, "").unwrap().state, ContentState::Held);
    let own =
        ViewSpec { content: Content::HostDocument { relative_to: docked.clone(), key: "tasks".into() }, presentation: None, role: None };
    assert!(sidebar.set_slot(worker(), &docked, own, RebindPolicy::Replace).is_err(), "its own host");
}

// wheelhouse#918: a waiting slot says why, and names its host by the name
// its host entity gives, or by its hash, marked.
#[test]
fn a_waiting_primary_names_its_reason_and_its_host() {
    use wheelhouse_core::wait::{HostLabel, WaitReason};
    let on_feta = entity("vessel", "host:ab12cd34/vessel:v");
    let mut sidebar = Sidebar::new(&format!("{CONFIG}\nworkspace kind=\"vessel\"\n")).unwrap();
    sidebar.feed(
        100,
        [
            patch(entity("project", "p"), &[("flotilla.project", text("p")), ("display.label", text("P"))], &[]),
            patch(on_feta.clone(), &[("flotilla.project", text("p")), ("display.label", text("Vee"))], &[]),
        ],
    );
    let effects = sidebar.dispatch(Action::Activate { entity: on_feta.clone() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true }], vec![]);

    let wait = sidebar.slot_wait(worker(), "primary").unwrap();
    assert_eq!((wait.reason, wait.host.clone()), (WaitReason::NoRoute, Some(HostLabel::Hash("ab12cd34".into()))));

    sidebar.feed(150, [patch(on_feta.clone(), &[("action.primary.direct.reason", text("untrusted"))], &[])]);
    let wait = sidebar.slot_wait(worker(), "primary").unwrap();
    assert_eq!((wait.reason.clone(), wait.host.clone()), (WaitReason::Untrusted, Some(HostLabel::Hash("ab12cd34".into()))));
    assert!(wait.detail().unwrap().contains("host ab12cd34 (unnamed)"));

    sidebar.feed(160, [patch(EntityRef::local("host", "host:ab12cd34"), &[("display.label", text("feta"))], &[])]);
    let wait = sidebar.slot_wait(worker(), "primary").unwrap();
    assert_eq!(wait.host, Some(HostLabel::Named("feta".into())));
    assert!(wait.detail().unwrap().contains("Tender on feta doesn't trust this machine"));
}
