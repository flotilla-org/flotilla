//! The sidebar is one tree, drawn by rules (docs/design/sidebar-rules.md,
//! decisions 1–3 and 8): a node's children are the entities whose parent
//! links name it, each placed by its parent's rule and drawn by its own.
//! These run the shipped daily driver.
mod common;
use std::collections::BTreeMap;
use std::rc::Rc;

use common::{entity, patch, refs, text, Feed};
use wheelhouse_core::presentation::{PlacementNode, PresentationState, Role, Section, SurfaceSnapshot, UNPLACED_WORKSPACES_SECTION};
use wheelhouse_core::sidebar::{Action, Workspace};
use wheelhouse_core::stream::StreamView;
use wheelhouse_core::template_config::SectionOpens;
use wheelhouse_core::{tab_workspace_id, EntityRef, MetadataPatch, MetadataTarget, MetadataValue, PlacementKey, Sidebar};

const DAILY_DRIVER: &str = include_str!("../../../data/sidebar/daily-driver.kdl");

/// The daily driver with LF line ends, for tests that edit its text: a
/// Windows checkout's copy has CRLF ones.
fn daily_driver() -> String {
    DAILY_DRIVER.replace("\r\n", "\n")
}

/// A subject as flotillad's tables publish it: its label, parents and state.
fn subject<const N: usize>(kind: &str, id: &str, label: &str, parents: [EntityRef; N], state: &str) -> MetadataPatch {
    let mut facts = vec![("display.label", text(label)), ("subject.state", text(state))];
    if N > 0 {
        facts.push(("subject.parent", MetadataValue::EntityRefs(parents.to_vec())));
    }
    patch(entity(kind, id), &facts)
}

fn project() -> MetadataPatch {
    subject("project", "p", "P", [], "Active")
}

fn convoy(id: &str, parent: EntityRef) -> MetadataPatch {
    subject("convoy", id, id, [parent], "Active")
}

fn tree(snapshot: &SurfaceSnapshot) -> &Section {
    snapshot.sections.iter().find(|section| section.name == "tree").expect("the tree")
}

/// The node presenting `entity` under `parent`.
fn child(parent: &PlacementNode, entity: &EntityRef) -> Rc<PlacementNode> {
    parent.children.iter().find(|node| node.entity == *entity).unwrap_or_else(|| panic!("no {entity:?} under {:?}", parent.entity)).clone()
}

/// Every node presenting `entity`, anywhere.
fn appearances(snapshot: &SurfaceSnapshot, entity: &EntityRef) -> Vec<PlacementNode> {
    common::nodes(snapshot).into_iter().filter(|node| node.entity == *entity).cloned().collect()
}

/// The rule entry (or loop) that placed `node`.
fn segment(node: &PlacementNode) -> &str {
    &node.loop_key.binding
}

/// The subject of the row `node` sits under.
fn parent_of(node: &PlacementNode) -> &EntityRef {
    node.loop_key.parent.subject().expect("a node under another")
}

fn workspace(tab: u64, name: &str) -> Workspace {
    Workspace { id: tab_workspace_id(tab), position: 0, name: name.into(), selected: true }
}

/// Bind workspace `tab` to `subject`, as a materialize completion does.
fn bind(tab: u64, subject: &EntityRef) -> MetadataPatch {
    let mut patch = patch(entity("unused", "unused"), &[("entity.kind", text(&subject.kind)), ("entity.id", text(&subject.id))]);
    patch.target = MetadataTarget::Tab(tab_workspace_id(tab));
    patch
}

/// The fallback section takes nothing: every workspace has a place in the tree.
fn assert_nothing_left_over(snapshot: &SurfaceSnapshot) {
    let leftover = snapshot.sections.iter().find(|section| section.name == UNPLACED_WORKSPACES_SECTION).expect("the fallback section");
    assert!(leftover.nodes.is_empty(), "left over: {:?}", leftover.nodes.iter().map(|node| &node.entity).collect::<Vec<_>>());
}

/// A child goes to the first entry of its parent's rule that lists its kind
/// and draws by its own rule; a kind no entry lists gets the default rule's
/// row, and a kind no rule names the default's template.
#[test]
fn each_child_is_placed_by_its_parents_rule_and_drawn_by_its_own() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, c) = (entity("project", "p"), entity("convoy", "c"));
    sidebar.feed(
        100,
        [
            project(),
            convoy("c", p.clone()),
            subject("cr", "r", "R", [c.clone()], "Open"),
            subject("issue", "i", "I", [c.clone()], "Open"),
            // No entry of the project's rule lists a note, and no rule names one.
            subject("note", "n", "N", [p.clone()], "Open"),
        ],
    );
    let snapshot = sidebar.snapshot().surface;
    assert!(snapshot.diagnostics.is_empty(), "{:?}", snapshot.diagnostics);
    let project = tree(&snapshot).nodes[0].clone();
    assert_eq!((project.role, segment(&project)), (Role::Card, "project"));
    assert_eq!(project.content.template_name.as_deref(), Some("project/native"));
    let convoy = child(&project, &c);
    assert_eq!((convoy.role, segment(&convoy), convoy.collapsed), (Role::Row, "convoy", true));
    assert_eq!(convoy.content.template_name.as_deref(), Some("convoy/native"));
    let cr = child(&convoy, &entity("cr", "r"));
    assert_eq!((cr.role, segment(&cr), cr.layout.as_deref()), (Role::Chip, "cr", Some("inline")));
    assert_eq!(cr.content.template_name.as_deref(), Some("cr/native"));
    let issue = child(&convoy, &entity("issue", "i"));
    assert_eq!((issue.role, issue.content.template_name.as_deref()), (Role::Chip, Some("link/native")));
    let note = child(&project, &entity("note", "n"));
    assert_eq!((note.role, segment(&note)), (Role::Row, "default"));
    assert_eq!(note.content.template_name.as_deref(), Some("wheelhouse/entry"));
    // Entries come in their declared order, then what no entry lists.
    assert_eq!(project.children.iter().map(|node| node.entity.kind.as_str()).collect::<Vec<_>>(), ["convoy", "note"]);
}

/// A running session is a row under its convoy; one that has ended is not
/// shown. There is no Sessions section.
#[test]
fn a_live_session_shows_under_its_convoy() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, c, s) = (entity("project", "p"), entity("convoy", "c"), entity("session", "s"));
    sidebar.feed(100, [project(), convoy("c", p), subject("session", "s", "coder", [c.clone()], "Live")]);
    let snapshot = sidebar.snapshot().surface;
    assert!(snapshot.sections.iter().all(|section| section.name != "sessions"));
    let convoy = child(&tree(&snapshot).nodes[0], &c);
    let session = child(&convoy, &s);
    assert_eq!((session.role, segment(&session), session.depth), (Role::Row, "session", 2));
    assert_eq!(session.content.template_name.as_deref(), Some("session/native"));
    // A row under it: the convoy opens and closes on it.
    assert!(convoy.discloses);

    sidebar.feed(200, [subject("session", "s", "coder", [c.clone()], "Ended")]);
    let snapshot = sidebar.snapshot().surface;
    assert!(appearances(&snapshot, &s).is_empty());
    assert!(!child(&tree(&snapshot).nodes[0], &c).discloses);
}

/// Nesting follows the parent links as deep as they go: a convoy's
/// sub-convoys are rows under it, holding their own change requests.
#[test]
fn a_sub_convoy_nests_under_its_convoy() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, big, api) = (entity("project", "p"), entity("convoy", "big"), entity("convoy", "api"));
    sidebar.feed(
        100,
        [
            project(),
            convoy("big", p),
            convoy("api", big.clone()),
            convoy("ui", big.clone()),
            subject("cr", "r", "R", [api.clone()], "Open"),
        ],
    );
    let snapshot = sidebar.snapshot().surface;
    let project = tree(&snapshot).nodes[0].clone();
    // Only the top convoy is the project's: the others are home under it.
    assert_eq!(project.children.iter().map(|node| node.entity.id.as_str()).collect::<Vec<_>>(), ["big"]);
    let big = child(&project, &big);
    assert_eq!(big.children.iter().map(|node| node.entity.id.as_str()).collect::<Vec<_>>(), ["api", "ui"]);
    let api = child(&big, &api);
    assert_eq!((api.role, api.depth, segment(&api), api.collapsed), (Role::Row, 2, "convoy", true));
    let cr = child(&api, &entity("cr", "r"));
    assert_eq!((cr.role, cr.depth), (Role::Chip, 3));
    assert!(big.discloses, "a sub-convoy is a row of its own");
}

/// A subject with several parents has one home, under the first by address;
/// under the others it is a reference, without children of its own there.
#[test]
fn a_change_request_under_two_convoys_has_one_home_and_a_reference() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, a, b, r) = (entity("project", "p"), entity("convoy", "a"), entity("convoy", "b"), entity("cr", "r"));
    sidebar.feed(100, [project(), convoy("a", p.clone()), convoy("b", p), subject("cr", "r", "R", [b.clone(), a.clone()], "Open")]);
    let snapshot = sidebar.snapshot().surface;
    let project = tree(&snapshot).nodes[0].clone();
    let home = child(&child(&project, &a), &r);
    let reference = child(&child(&project, &b), &r);
    assert!(!home.reference && reference.reference);
    assert_eq!((home.role, reference.role), (Role::Chip, Role::Chip));
    assert_eq!(appearances(&snapshot, &r).len(), 2);

    // Without its home parent, the other is home.
    let mut gone = patch(a.clone(), &[]);
    gone.unset = vec!["entity.kind".into(), "entity.id".into(), "display.label".into(), "subject.parent".into(), "subject.state".into()];
    sidebar.feed(200, [gone]);
    let snapshot = sidebar.snapshot().surface;
    let placed = appearances(&snapshot, &r);
    assert_eq!(placed.len(), 1);
    assert!(!placed[0].reference);
}

/// An open subject whose parent isn't shown sits at the top of the tree,
/// drawn by its own rule, and goes when its workspace closes. Nothing goes
/// to Other workspaces.
#[test]
fn an_orphan_shows_at_the_top_only_while_open() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let orphan = entity("convoy", "lost");
    sidebar.feed(100, [project(), convoy("lost", entity("project", "gone")), subject("cr", "r", "R", [orphan.clone()], "Open")]);
    let snapshot = sidebar.snapshot().surface;
    assert!(appearances(&snapshot, &orphan).is_empty(), "closed, an orphan isn't shown");

    sidebar.feed(200, [bind(7, &orphan)]);
    sidebar.observe(vec![workspace(7, "lost")], vec![]);
    let snapshot = sidebar.snapshot().surface;
    let top = tree(&snapshot).nodes.iter().find(|node| node.entity == orphan).expect("the orphan at the top").clone();
    assert_eq!(segment(&top), "orphan");
    assert_eq!(top.content.template_name.as_deref(), Some("convoy/native"));
    assert_eq!(top.state, PresentationState::Live { workspace_id: tab_workspace_id(7), selected: true });
    // Its own children come with it.
    assert_eq!(child(&top, &entity("cr", "r")).role, Role::Chip);
    assert_nothing_left_over(&snapshot);

    sidebar.observe(vec![], vec![]);
    let snapshot = sidebar.snapshot().surface;
    assert!(appearances(&snapshot, &orphan).is_empty());
}

/// A local workspace lives in its group, with its project, or, when that has
/// gone, in the default group; a workspace with no entity at all is covered
/// there too. None lands in Other workspaces.
#[test]
fn local_workspaces_live_in_their_group_or_the_default_one() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let local = |kind: &str, id: &str| EntityRef::local(kind, id);
    let (section, default, group) = (local(".section", "workspaces"), local(".group", "workspaces"), local(".group", "g"));
    let facts = |pairs: &[(&str, MetadataValue)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>();
    sidebar.set_local(section.clone(), facts(&[("display.label", text("Workspaces"))])).unwrap();
    sidebar
        .set_local(
            default.clone(),
            facts(&[(".section", refs(section.clone())), (".default", MetadataValue::Bool(true)), (".position", text("0"))]),
        )
        .unwrap();
    sidebar
        .set_local(group.clone(), facts(&[(".section", refs(section.clone())), ("display.label", text("G")), (".position", text("1"))]))
        .unwrap();
    let host = |tab: u64, id: &str| {
        let mut patch = patch(entity("unused", "unused"), &[(".host.kind", text(".workspace")), (".host.id", text(id))]);
        patch.target = MetadataTarget::Tab(tab_workspace_id(tab));
        patch
    };
    let homed = entity(".workspace", "homed");
    let stray = entity(".workspace", "stray");
    let with_project = entity(".workspace", "with-project");
    sidebar.feed(
        100,
        [
            project(),
            patch(homed.clone(), &[("display.label", text("homed")), (".group", refs(group.clone()))]),
            patch(stray.clone(), &[("display.label", text("stray")), (".group", refs(local(".group", "deleted")))]),
            patch(with_project.clone(), &[("display.label", text("with project")), ("flotilla.project", text("p"))]),
            host(1, "homed"),
            host(2, "stray"),
            host(3, "with-project"),
        ],
    );
    let mut open: Vec<Workspace> = (1..=4).map(|tab| workspace(tab, &format!("w{tab}"))).collect();
    for (position, workspace) in open.iter_mut().enumerate() {
        workspace.position = position;
        workspace.selected = position == 0;
    }
    sidebar.observe(open, vec![]);
    let snapshot = sidebar.snapshot().surface;
    assert!(snapshot.diagnostics.is_empty(), "{:?}", snapshot.diagnostics);
    let local_section = snapshot.sections.iter().find(|s| s.name == "local").expect("the local region");
    assert_eq!(local_section.role, Role::Container);
    let section_node = local_section.nodes[0].clone();
    assert_eq!(section_node.role, Role::Section);
    let in_group = child(&child(&section_node, &group), &homed);
    assert_eq!(segment(&in_group), "item");
    let default_node = child(&section_node, &default);
    let stray_node = child(&default_node, &stray);
    assert_eq!(segment(&stray_node), "orphan");
    assert!(matches!(stray_node.state, PresentationState::Live { .. }));
    // The tab with no entity is covered in the default group too.
    assert!(default_node.children.iter().any(|node| node.entity == common::fallback(4)));
    let project = tree(&snapshot).nodes[0].clone();
    assert_eq!(segment(&child(&project, &with_project)), "default");
    assert!(!child(&project, &with_project).open_line && !project.open_line, "an open workspace not active has no line");
    assert_nothing_left_over(&snapshot);
}

/// A change to one node evaluates only the path to it: the other project's
/// nodes, and the changed convoy's sibling, are the very nodes of the
/// snapshot before.
#[test]
fn a_change_keeps_the_subtrees_it_does_not_touch() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, q) = (entity("project", "p"), entity("project", "q"));
    sidebar.feed(
        100,
        [
            project(),
            subject("project", "q", "Q", [], "Active"),
            convoy("a", p.clone()),
            convoy("b", p.clone()),
            convoy("c", q.clone()),
            subject("cr", "r", "R", [entity("convoy", "c")], "Open"),
            subject("session", "s", "coder", [entity("convoy", "b")], "Live"),
        ],
    );
    let before = sidebar.snapshot().surface;
    let before_q = tree(&before).nodes.iter().find(|node| node.entity == q).unwrap().clone();
    let before_b = child(&tree(&before).nodes[0], &entity("convoy", "b"));
    sidebar.feed(200, [patch(entity("convoy", "a"), &[("display.label", text("a2"))])]);
    let after = sidebar.snapshot().surface;
    let after_p = tree(&after).nodes[0].clone();
    assert_eq!(child(&after_p, &entity("convoy", "a")).label, "a2");
    let after_q = tree(&after).nodes.iter().find(|node| node.entity == q).unwrap().clone();
    assert!(Rc::ptr_eq(&before_q, &after_q), "the other project's subtree is kept");
    assert!(Rc::ptr_eq(&before_b, &child(&after_p, &entity("convoy", "b"))), "the renamed convoy's sibling is kept");
    assert!(!Rc::ptr_eq(&tree(&before).nodes[0], &after_p), "the path to the change is evaluated again");
}

/// A frontend that applies every delta has what a fresh subscriber gets,
/// through sessions starting and ending, a second parent, an orphan opening
/// and closing, and a collapse.
#[test]
fn deltas_build_the_snapshot() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let (p, a, b) = (entity("project", "p"), entity("convoy", "a"), entity("convoy", "b"));
    sidebar.feed(100, [project(), convoy("a", p.clone()), convoy("b", p.clone()), subject("cr", "r", "R", [a.clone()], "Open")]);
    let subscription = sidebar.subscribe();
    let mut view = StreamView::default();
    let check = |sidebar: &mut Sidebar, view: &mut StreamView, step: &str| {
        if let Some(delta) = sidebar.poll(subscription).unwrap() {
            view.apply(&delta).unwrap();
        }
        assert_eq!(*view, StreamView::of(&sidebar.snapshot()), "after {step}");
    };
    check(&mut sidebar, &mut view, "subscribing");
    sidebar.feed(200, [subject("session", "s", "coder", [a.clone()], "Live")]);
    check(&mut sidebar, &mut view, "a session starting");
    sidebar.feed(300, [subject("cr", "r", "R", [a.clone(), b.clone()], "Open")]);
    check(&mut sidebar, &mut view, "a second parent");
    assert!(view.nodes.values().any(|node| node.entity == entity("cr", "r") && node.reference));
    let orphan = entity("convoy", "lost");
    sidebar.feed(400, [convoy("lost", entity("project", "gone")), bind(7, &orphan)]);
    sidebar.observe(vec![workspace(7, "lost")], vec![]);
    check(&mut sidebar, &mut view, "an orphan opening");
    let key = tree(&sidebar.snapshot().surface).nodes[0].children[0].key.clone();
    sidebar.dispatch(Action::TogglePlacement { key }).unwrap();
    check(&mut sidebar, &mut view, "a collapse");
    sidebar.feed(500, [subject("session", "s", "coder", [a.clone()], "Ended")]);
    sidebar.observe(vec![], vec![]);
    check(&mut sidebar, &mut view, "the session ending and the orphan closing");
}

/// One thing done to a sidebar, to do again to a fresh one.
#[derive(Clone)]
enum Step {
    Feed(u64, Vec<MetadataPatch>),
    Observe(Vec<Workspace>),
    /// A level's Show filter turned on or off, under the parent given.
    Show(EntityRef, &'static str, bool),
    Sort(EntityRef, Option<&'static str>),
    Order(wheelhouse_core::PlacementLoopKey, Vec<EntityRef>),
    Reset(EntityRef),
    Toggle(PlacementKey),
    Activate(PlacementKey),
}

/// A sidebar kept across steps, and what was done to it: after each step,
/// its kept evaluation must give what a fresh sidebar given the same steps
/// gives.
struct Twin {
    sidebar: Sidebar,
    steps: Vec<Step>,
}

impl Twin {
    fn new() -> Self {
        Self { sidebar: Sidebar::new(DAILY_DRIVER).unwrap(), steps: vec![] }
    }

    fn apply(sidebar: &mut Sidebar, step: &Step) {
        match step {
            Step::Feed(now, patches) => sidebar.feed(*now, patches.clone()),
            Step::Observe(workspaces) => sidebar.observe(workspaces.clone(), vec![]),
            Step::Sort(parent, sort) => {
                let key = PlacementKey::Subject(parent.clone());
                sidebar.dispatch(Action::SetLevelSort { key, sort: sort.map(str::to_owned) }).unwrap();
            }
            Step::Order(loop_key, order) => {
                sidebar.set_sibling_order(loop_key.clone(), order.clone()).unwrap();
            }
            Step::Activate(key) => {
                sidebar.dispatch(Action::ActivatePlacement { key: key.clone() }).unwrap();
            }
            Step::Reset(parent) => {
                sidebar.dispatch(Action::ResetLevel { key: PlacementKey::Subject(parent.clone()) }).unwrap();
            }
            Step::Show(parent, name, show) => {
                let key = PlacementKey::Subject(parent.clone());
                sidebar.dispatch(Action::SetLevelShow { key, name: (*name).into(), show: *show }).unwrap();
            }
            Step::Toggle(key) => {
                sidebar.dispatch(Action::TogglePlacement { key: key.clone() }).unwrap();
            }
        }
    }

    /// Do `step`, then check the kept sidebar against a fresh one.
    fn step(&mut self, what: &str, step: Step) -> SurfaceSnapshot {
        Self::apply(&mut self.sidebar, &step);
        self.steps.push(step);
        let mut fresh = Sidebar::new(DAILY_DRIVER).unwrap();
        for step in &self.steps {
            Self::apply(&mut fresh, step);
        }
        let kept = self.sidebar.snapshot();
        assert_eq!(StreamView::of(&kept), StreamView::of(&fresh.snapshot()), "kept and fresh differ after {what}");
        // Each row has a key of its own, which its state is kept by.
        let keys = common::nodes(&kept.surface).into_iter().map(|node| &node.key).collect::<Vec<_>>();
        let unique = keys.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), keys.len(), "two rows share a key after {what}");
        kept.surface
    }

    fn feed(&mut self, what: &str, now: u64, patches: impl IntoIterator<Item = MetadataPatch>) -> SurfaceSnapshot {
        self.step(what, Step::Feed(now, patches.into_iter().collect()))
    }
}

fn landed(id: &str, parent: EntityRef) -> MetadataPatch {
    subject("convoy", id, id, [parent], "Landed")
}

/// Every node presenting `entity` at home.
fn homes(snapshot: &SurfaceSnapshot, entity: &EntityRef) -> Vec<PlacementNode> {
    appearances(snapshot, entity).into_iter().filter(|node| !node.reference).collect()
}

/// An open subject stays at its home whatever would hide it there: a
/// session that ends while its workspace is open, a landed convoy with Show
/// finished off, an issue with Issues off. Closed, each is hidden.
#[test]
fn an_open_subject_stays_under_its_parent_whatever_hides_it() {
    let (p, c) = (entity("project", "p"), entity("convoy", "c"));
    let (session, done, issue) = (entity("session", "s"), entity("convoy", "done"), entity("issue", "i"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [
            project(),
            convoy("c", p.clone()),
            subject("session", "s", "coder", [c.clone()], "Live"),
            landed("done", p.clone()),
            subject("issue", "i", "I", [c.clone()], "Open"),
            bind(1, &session),
            bind(2, &done),
            bind(3, &issue),
        ],
    );
    twin.step("Issues off", Step::Show(c.clone(), "issues", false));
    let closed = twin.feed("the session ending", 200, [subject("session", "s", "coder", [c.clone()], "Ended")]);
    for entity in [&session, &done, &issue] {
        assert!(appearances(&closed, entity).is_empty(), "closed, {entity:?} is hidden");
    }
    let open: Vec<Workspace> =
        (1..=3).map(|tab| Workspace { position: tab as usize - 1, selected: tab == 1, ..workspace(tab, &format!("w{tab}")) }).collect();
    let shown = twin.step("their workspaces opening", Step::Observe(open));
    let project_node = tree(&shown).nodes.iter().find(|node| node.entity == p).unwrap().clone();
    let convoy_node = child(&project_node, &c);
    assert_eq!(segment(&child(&convoy_node, &session)), "session", "the ended session stays under its convoy");
    assert_eq!(segment(&child(&project_node, &done)), "convoy", "the landed convoy stays under its project");
    assert_eq!(segment(&child(&convoy_node, &issue)), "issue", "the issue stays under its convoy");
    for entity in [&session, &done, &issue] {
        assert_eq!(appearances(&shown, entity).len(), 1, "{entity:?} once, at home, not at the top");
    }
    assert!(tree(&shown).nodes.iter().all(|node| node.entity == p), "nothing jumps to the top");
    let closed = twin.step("their workspaces closing", Step::Observe(vec![]));
    for entity in [&done, &issue] {
        assert!(appearances(&closed, entity).is_empty(), "closed again, {entity:?} is hidden");
    }
}

/// A subject is home under its first parent by address that is shown: a
/// sub-convoy whose first parent has landed (and is hidden) is home under
/// the other, with its children; a shown parent that sorts first takes it
/// home, and it is home again under the other when that parent goes.
#[test]
fn home_is_the_first_parent_shown() {
    let p = entity("project", "p");
    let (a, b, sub, cr) = (entity("convoy", "a"), entity("convoy", "b"), entity("convoy", "sub"), entity("cr", "r"));
    let mut twin = Twin::new();
    let shown = twin.feed(
        "a sub-convoy whose first parent has landed",
        100,
        [
            project(),
            landed("a", p.clone()),
            convoy("b", p.clone()),
            subject("convoy", "sub", "sub", [a.clone(), b.clone()], "Active"),
            subject("cr", "r", "R", [sub.clone()], "Open"),
        ],
    );
    let home = homes(&shown, &sub);
    assert_eq!(home.len(), 1);
    assert_eq!(home[0].key, PlacementKey::Subject(sub.clone()));
    assert_eq!(parent_of(&home[0]), &b);
    assert_eq!(child(&home[0], &cr).role, Role::Chip, "its children come with it");

    let shown = twin.step("its first parent shown", Step::Show(p.clone(), "finished", true));
    let home = homes(&shown, &sub);
    assert_eq!(parent_of(&home[0]), &a, "home under the first parent by address once it is shown");
    let under_b = child(&child(&tree(&shown).nodes[0], &b), &sub);
    assert!(under_b.reference && under_b.children.is_empty());
    assert_eq!(under_b.key, PlacementKey::Reference { parent: b.clone(), subject: sub.clone() });
    twin.step("Show finished off", Step::Show(p.clone(), "finished", false));

    // A shown parent that sorts first comes, and goes.
    let a0 = entity("convoy", "a0");
    let shown = twin.feed(
        "a parent that sorts first",
        200,
        [convoy("a0", p.clone()), subject("convoy", "sub", "sub", [a0.clone(), a.clone(), b.clone()], "Active")],
    );
    assert_eq!(parent_of(&homes(&shown, &sub)[0]), &a0);
    assert!(child(&child(&tree(&shown).nodes[0], &b), &sub).reference);
    let shown = twin.feed("that parent landing", 300, [landed("a0", p.clone())]);
    assert_eq!(parent_of(&homes(&shown, &sub)[0]), &b);
    assert_eq!(appearances(&shown, &sub).len(), 1);
}

/// What the tree shows, kept across changes, is what a fresh sidebar shows:
/// re-parenting, a home parent hidden, a parent that sorts first, a
/// filtered subject opened and closed, and the Show toggles.
#[test]
fn kept_evaluation_matches_a_fresh_one() {
    let p = entity("project", "p");
    let (a, b, r) = (entity("convoy", "a"), entity("convoy", "b"), entity("cr", "r"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [
            project(),
            convoy("a", p.clone()),
            convoy("b", p.clone()),
            subject("cr", "r", "R", [b.clone()], "Open"),
            subject("issue", "i", "I", [a.clone()], "Open"),
            subject("session", "s", "coder", [b.clone()], "Live"),
        ],
    );
    twin.feed("re-parenting", 200, [subject("cr", "r", "R", [a.clone()], "Open")]);
    twin.feed("a second parent", 300, [subject("cr", "r", "R", [a.clone(), b.clone()], "Open")]);
    twin.feed("the home parent hidden", 400, [landed("a", p.clone())]);
    twin.feed(
        "a parent that sorts first",
        500,
        [convoy("a0", p.clone()), subject("cr", "r", "R", [entity("convoy", "a0"), a.clone(), b.clone()], "Open")],
    );
    twin.step("Issues off", Step::Show(a.clone(), "issues", false));
    twin.feed("the issue bound", 600, [bind(4, &entity("issue", "i"))]);
    twin.step("the issue opened", Step::Observe(vec![workspace(4, "issue")]));
    twin.step("Show finished on", Step::Show(p.clone(), "finished", true));
    twin.step("Show finished off", Step::Show(p.clone(), "finished", false));
    twin.step("the issue closed", Step::Observe(vec![]));
    twin.step("Issues on", Step::Show(a.clone(), "issues", true));
    let shown = twin.feed("the cr closing its links", 700, [subject("cr", "r", "R", [b.clone()], "Open")]);
    assert_eq!(parent_of(&homes(&shown, &r)[0]), &b);
}

/// A row's expanded state is kept by its subject at home, so it follows the
/// subject when its home moves; a reference's is its own (decision 14).
#[test]
fn expanded_state_follows_the_subject() {
    let p = entity("project", "p");
    let (a, b, sub) = (entity("convoy", "a"), entity("convoy", "b"), entity("convoy", "sub"));
    let mut twin = Twin::new();
    twin.feed(
        "a sub-convoy with a change request",
        100,
        [
            project(),
            convoy("a", p.clone()),
            convoy("b", p.clone()),
            subject("convoy", "sub", "sub", [b.clone()], "Active"),
            subject("cr", "r", "R", [sub.clone()], "Open"),
        ],
    );
    let collapsed = |shown: &SurfaceSnapshot| homes(shown, &sub)[0].collapsed;
    let before = homes(&twin.sidebar.snapshot().surface, &sub)[0].collapsed;
    let shown = twin.step("the sub-convoy toggled", Step::Toggle(PlacementKey::Subject(sub.clone())));
    assert_ne!(collapsed(&shown), before);
    let shown = twin.feed("moved under a", 200, [subject("convoy", "sub", "sub", [a.clone(), b.clone()], "Active")]);
    assert_eq!(parent_of(&homes(&shown, &sub)[0]), &a);
    assert_ne!(collapsed(&shown), before, "the toggle went with it");
    let reference = PlacementKey::Reference { parent: b.clone(), subject: sub.clone() };
    let shown = twin.step("its reference toggled", Step::Toggle(reference.clone()));
    assert_ne!(collapsed(&shown), before, "the reference's toggle is its own");
    assert!(appearances(&shown, &sub).iter().any(|node| node.key == reference));
}

/// Each roots block is drawn by one region, and an entity two roots entries
/// match is placed once, by the first.
#[test]
fn a_root_has_one_home() {
    let shared = daily_driver().replace(
        r#"region "git" root-template="wheelhouse/git" form="compact" placement="git""#,
        r#"region "git" root-template="wheelhouse/git" form="compact" roots="tree""#,
    );
    assert_ne!(shared, daily_driver());
    let error = Sidebar::new(&shared).err().expect("two regions drawing one roots block are refused");
    assert!(error.to_string().contains("both name roots tree"), "{error}");

    let twice = daily_driver().replace(
        r#"roots "tree" {
  kind "project" order="display.label"
}"#,
        r#"roots "tree" {
  kind "project" order="display.label"
  kind "project" name="again"
}"#,
    );
    assert_ne!(twice, daily_driver());
    let mut sidebar = Sidebar::new(&twice).unwrap();
    sidebar.feed(100, [project(), convoy("c", entity("project", "p"))]);
    let snapshot = sidebar.snapshot().surface;
    let placed = appearances(&snapshot, &entity("project", "p"));
    assert_eq!(placed.len(), 1);
    assert_eq!(segment(&placed[0]), "project");
}

/// A reference (`.ref`) meets a rule's matches only on its own placement
/// facts, not on the target's it carries for presentation.
#[test]
fn a_reference_matches_on_its_own_facts_only() {
    let config = daily_driver().replace(
        r#"  children {
    any order=".position" natural=true
  }"#,
        r#"  children {
    kind ".ref" name="live-ref" {
      match "subject.state" value="Live"
    }
    kind ".workspace" order=".position" natural=true
  }"#,
    );
    assert_ne!(config, daily_driver());
    let mut sidebar = Sidebar::new(&config).unwrap();
    let local = |kind: &str, id: &str| EntityRef::local(kind, id);
    let facts = |pairs: &[(&str, MetadataValue)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>();
    let (section, group, pin) = (local(".section", "s"), local(".group", "g"), local(".ref", "pin"));
    let session = entity("session", "s");
    sidebar.feed(100, [project(), convoy("c", entity("project", "p")), subject("session", "s", "coder", [entity("convoy", "c")], "Live")]);
    sidebar.set_local(section.clone(), facts(&[("display.label", text("S"))])).unwrap();
    sidebar.set_local(group.clone(), facts(&[(".section", refs(section)), ("display.label", text("G"))])).unwrap();
    sidebar.set_local(pin.clone(), facts(&[(".group", refs(group.clone())), (".target", refs(session))])).unwrap();
    let snapshot = sidebar.snapshot().surface;
    // Its target is Live, but the reference itself has no state: the entry
    // listing references doesn't match it, so it isn't shown.
    assert!(appearances(&snapshot, &pin).is_empty(), "a reference isn't matched on its target's facts");
}

/// An open subject whose parent is hidden (a landed convoy with Show
/// finished off) reveals it in place (decision 6): the convoy shows under
/// its project, marked revealed, with only the open session under it. Show
/// finished shows it, still marked as the filter's (decision 12); closed,
/// both are hidden.
#[test]
fn an_open_subject_under_a_hidden_parent_reveals_it() {
    let (p, done, session, other) = (entity("project", "p"), entity("convoy", "done"), entity("session", "s"), entity("convoy", "other"));
    let mut twin = Twin::new();
    let closed = twin.feed(
        "the fleet",
        100,
        [
            project(),
            landed("done", p.clone()),
            landed("other", p.clone()),
            subject("session", "s", "coder", [done.clone()], "Live"),
            bind(1, &session),
        ],
    );
    assert!(appearances(&closed, &session).is_empty(), "closed, under a hidden convoy, the session is hidden");
    let open = twin.step("its workspace opening", Step::Observe(vec![workspace(1, "coder")]));
    let project_node = tree(&open).nodes.iter().find(|node| node.entity == p).expect("the project").clone();
    let convoy_node = child(&project_node, &done);
    assert!(convoy_node.revealed, "the landed convoy is revealed");
    assert!(convoy_node.open_line && project_node.open_line);
    let session_node = child(&convoy_node, &session);
    assert_eq!(segment(&session_node), "session");
    assert!(!session_node.revealed, "the open session itself isn't marked");
    assert!(appearances(&open, &other).is_empty(), "its landed sibling stays hidden");
    assert!(tree(&open).nodes.iter().all(|node| node.entity == p), "nothing at the top");
    let finished = twin.step("Show finished on", Step::Show(p.clone(), "finished", true));
    let shown = homes(&finished, &done);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].revealed, "shown by the filter, it is marked as the filter's");
    assert_eq!(appearances(&finished, &other).len(), 1);
    let hidden = twin.step("Show finished off", Step::Show(p.clone(), "finished", false));
    assert!(homes(&hidden, &done)[0].revealed);
    let closed = twin.step("its workspace closing", Step::Observe(vec![]));
    assert!(appearances(&closed, &session).is_empty());
    assert!(appearances(&closed, &done).is_empty(), "closed, the convoy is hidden again");
}

/// A line of hidden parents is revealed all the way up: a landed convoy's
/// landed sub-convoy, with the open session under it, each marked.
#[test]
fn a_line_of_hidden_parents_is_revealed() {
    let (p, done, sub, session) = (entity("project", "p"), entity("convoy", "done"), entity("convoy", "sub"), entity("session", "s"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [
            project(),
            landed("done", p.clone()),
            subject("convoy", "sub", "sub", [done.clone()], "Landed"),
            subject("session", "s", "coder", [sub.clone()], "Live"),
            bind(1, &session),
        ],
    );
    let open = twin.step("its workspace opening", Step::Observe(vec![workspace(1, "coder")]));
    let project_node = tree(&open).nodes.iter().find(|node| node.entity == p).expect("the project").clone();
    let done_node = child(&project_node, &done);
    let sub_node = child(&done_node, &sub);
    assert!(done_node.revealed && sub_node.revealed);
    assert_eq!(segment(&child(&sub_node, &session)), "session");
    assert_eq!(appearances(&open, &session).len(), 1);
}

/// An open subject whose line ends at a parent with none of its own shown
/// (its project gone) has that parent at the top, revealed, with the
/// subject under it.
#[test]
fn a_revealed_parent_with_no_parent_shows_at_the_top() {
    let (lost, session) = (entity("convoy", "lost"), entity("session", "s"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [project(), convoy("lost", entity("project", "gone")), subject("session", "s", "coder", [lost.clone()], "Live"), bind(1, &session)],
    );
    let open = twin.step("its workspace opening", Step::Observe(vec![workspace(1, "coder")]));
    let top = tree(&open).nodes.iter().find(|node| node.entity == lost).expect("the convoy at the top").clone();
    assert_eq!(segment(&top), "orphan");
    assert!(top.revealed);
    assert_eq!(segment(&child(&top, &session)), "session");
    let closed = twin.step("its workspace closing", Step::Observe(vec![]));
    assert!(appearances(&closed, &lost).is_empty());
}

/// A collapsed convoy with an open session under it stays collapsed, but
/// the session is on the open line, so it shows where its siblings don't;
/// toggling the convoy works as without it (decision 6).
#[test]
fn a_collapsed_parent_shows_only_the_open_line() {
    let (p, c, open_session, idle) = (entity("project", "p"), entity("convoy", "c"), entity("session", "s"), entity("session", "t"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [
            project(),
            convoy("c", p.clone()),
            subject("session", "s", "coder", [c.clone()], "Live"),
            subject("session", "t", "other", [c.clone()], "Live"),
            bind(1, &open_session),
        ],
    );
    let open = twin.step("its workspace opening", Step::Observe(vec![workspace(1, "coder")]));
    let convoy_node = homes(&open, &c)[0].clone();
    assert!(convoy_node.collapsed, "a convoy starts collapsed, and opening doesn't change it");
    assert!(convoy_node.open_line);
    assert!(child(&convoy_node, &open_session).open_line);
    assert!(!child(&convoy_node, &idle).open_line, "its sibling stays hidden");
    let toggled = twin.step("the convoy expanded", Step::Toggle(PlacementKey::Subject(c.clone())));
    assert!(!homes(&toggled, &c)[0].collapsed);
    let toggled = twin.step("the convoy collapsed again", Step::Toggle(PlacementKey::Subject(c.clone())));
    assert!(homes(&toggled, &c)[0].collapsed);
    assert!(child(&homes(&toggled, &c)[0], &open_session).open_line, "still on the line");
    let closed = twin.step("its workspace closing", Step::Observe(vec![]));
    assert!(!homes(&closed, &c)[0].open_line);
    assert!(!child(&homes(&closed, &c)[0], &open_session).open_line);
}

/// A subject's row is the Core's, whether or not a frontend builds it: a
/// session under a collapsed convoy is found, and a role no row presents
/// isn't (#916).
#[test]
fn a_subject_under_a_collapsed_parent_has_its_row() {
    let (p, c, session) = (entity("project", "p"), entity("convoy", "c"), entity("session", "s"));
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    sidebar.feed(100, [project(), convoy("c", p.clone()), subject("session", "s", "coder", [c.clone()], "Live")]);
    let snapshot = sidebar.snapshot();
    let convoy_node = homes(&snapshot.surface, &c)[0].clone();
    assert!(convoy_node.collapsed && !child(&convoy_node, &session).open_line, "the session is folded away");
    assert_eq!(sidebar.row_for_entity(&session), Some(child(&convoy_node, &session).key.clone()));
    assert_eq!(sidebar.row_for_entity(&entity("role", "project:ghostty/role:governor")), None);
}

/// Only the active workspaces' lines show through collapsed parents: with
/// two open, the line follows the one selected.
#[test]
fn a_collapsed_parent_shows_only_the_active_line() {
    let (p, c) = (entity("project", "p"), entity("convoy", "c"));
    let (s, t, ended) = (entity("session", "s"), entity("session", "t"), entity("session", "e"));
    let mut twin = Twin::new();
    twin.feed(
        "the fleet",
        100,
        [
            project(),
            convoy("c", p.clone()),
            subject("session", "s", "coder", [c.clone()], "Live"),
            subject("session", "t", "other", [c.clone()], "Live"),
            subject("session", "e", "ended", [c.clone()], "Ended"),
            bind(1, &s),
            bind(2, &t),
            bind(3, &ended),
        ],
    );
    let selecting = |selected: u64| {
        (1..=3).map(|tab| Workspace { position: tab as usize - 1, selected: tab == selected, ..workspace(tab, "w") }).collect()
    };
    let first = twin.step("both open, the first active", Step::Observe(selecting(1)));
    let convoy_node = homes(&first, &c)[0].clone();
    assert!(convoy_node.collapsed && convoy_node.open_line);
    assert!(child(&convoy_node, &s).open_line);
    assert!(!child(&convoy_node, &t).open_line, "an open workspace not active stays folded away");
    // Past a filter, an open workspace not active still reveals its line:
    // its ended session, which the convoy's rule hides, is there (`child`
    // finds it), but not on the line through the collapsed convoy.
    assert!(!child(&convoy_node, &ended).open_line, "an ended session open in a workspace not active is revealed, off the line");
    let second = twin.step("the second active", Step::Observe(selecting(2)));
    let convoy_node = homes(&second, &c)[0].clone();
    assert!(!child(&convoy_node, &s).open_line && child(&convoy_node, &t).open_line, "the line follows the active one");
}

/// A child its parent's rule doesn't admit (an ended session) shows once
/// its own facts change to be admitted (it runs again), with no change to
/// any parent link: kept, the convoy's children are worked out again.
#[test]
fn a_hidden_child_shows_when_its_own_facts_change() {
    let (p, c, session) = (entity("project", "p"), entity("convoy", "c"), entity("session", "s"));
    let mut twin = Twin::new();
    let ended = twin.feed("the fleet", 100, [project(), convoy("c", p.clone()), subject("session", "s", "coder", [c.clone()], "Ended")]);
    assert!(appearances(&ended, &session).is_empty(), "an ended session is hidden");
    let live = twin.feed("the session running again", 200, [subject("session", "s", "coder", [c.clone()], "Live")]);
    let project_node = tree(&live).nodes.iter().find(|node| node.entity == p).unwrap().clone();
    assert_eq!(segment(&child(&child(&project_node, &c), &session)), "session");
    let ended = twin.feed("the session ending again", 300, [subject("session", "s", "coder", [c.clone()], "Ended")]);
    assert!(appearances(&ended, &session).is_empty());
}

/// Each level shows what its own view turns on (decisions 10 and 12): a
/// project's finished convoys with Show finished on for that project only,
/// a convoy's issues until Show issues is off for that convoy. Reset
/// returns the level to its template's defaults.
#[test]
fn each_level_shows_what_its_own_view_turns_on() {
    let (p, q) = (entity("project", "p"), entity("project", "q"));
    let (a, b, done, done_q) = (entity("convoy", "a"), entity("convoy", "b"), entity("convoy", "done"), entity("convoy", "done-q"));
    let (i, j) = (entity("issue", "i"), entity("issue", "j"));
    let mut twin = Twin::new();
    let fleet = twin.feed(
        "two projects, each with a landed convoy, and two convoys with an issue each",
        100,
        [
            project(),
            subject("project", "q", "Q", [], "Active"),
            convoy("a", p.clone()),
            convoy("b", p.clone()),
            landed("done", p.clone()),
            landed("done-q", q.clone()),
            subject("issue", "i", "I", [a.clone()], "Open"),
            subject("issue", "j", "J", [b.clone()], "Open"),
        ],
    );
    assert!(appearances(&fleet, &done).is_empty() && appearances(&fleet, &done_q).is_empty(), "finished is hidden by default");
    assert!(!appearances(&fleet, &i).is_empty() && !appearances(&fleet, &j).is_empty(), "issues show by default");
    let shown = twin.step("Show finished on for p", Step::Show(p.clone(), "finished", true));
    assert_eq!(homes(&shown, &done).len(), 1);
    assert!(appearances(&shown, &done_q).is_empty(), "q's view is its own");
    let quiet = twin.step("Show issues off for a", Step::Show(a.clone(), "issues", false));
    assert!(appearances(&quiet, &i).is_empty());
    assert_eq!(appearances(&quiet, &j).len(), 1, "b's issues still show");
    let reset = twin.step("a reset", Step::Reset(a.clone()));
    assert_eq!(appearances(&reset, &i).len(), 1, "reset, a's issues show again");
    assert_eq!(homes(&reset, &done).len(), 1, "p's view is untouched");
}

/// The summaries ending a node's level: label and role.
fn summaries(node: &PlacementNode) -> Vec<(String, Role)> {
    node.children.iter().filter(|child| child.layout.as_deref() == Some("summary")).map(|child| (child.label.clone(), child.role)).collect()
}

/// A level that hides things ends with a summary of each filter's: a row,
/// or for what would be chips a chip in the parent's row. Activating one
/// shows what it hides, and the level then ends with a row to hide them
/// again, but a filter shown by default has none. What an open workspace
/// reveals isn't counted, nor what a rule hides outright (decision 12).
#[test]
fn a_level_ends_with_a_summary_of_what_it_hides() {
    let (p, a) = (entity("project", "p"), entity("convoy", "a"));
    let mut twin = Twin::new();
    let fleet = twin.feed(
        "a project with two landed convoys and one running, whose issue and session",
        100,
        [
            project(),
            convoy("a", p.clone()),
            landed("done", p.clone()),
            landed("gone", p.clone()),
            subject("issue", "i", "I", [a.clone()], "Open"),
            subject("session", "s", "coder", [a.clone()], "Live"),
        ],
    );
    let project_node = homes(&fleet, &p)[0].clone();
    assert_eq!(summaries(&project_node), [("2 finished".to_owned(), Role::Row)]);
    assert!(summaries(&child(&project_node, &a)).is_empty(), "issues show by default, and sessions are hidden outright");
    let summary = project_node.children.iter().find(|child| child.layout.as_deref() == Some("summary")).unwrap().key.clone();
    let shown = twin.step("the summary activated", Step::Activate(summary.clone()));
    let project_node = homes(&shown, &p)[0].clone();
    assert_eq!(homes(&shown, &entity("convoy", "done")).len(), 1);
    assert_eq!(summaries(&project_node), [("Hide 2 finished".to_owned(), Role::Row)]);
    let rows = project_node.children.iter().map(|node| (node.entity.id.clone(), node.revealed)).collect::<Vec<_>>();
    assert_eq!(
        rows[..3],
        [("a".to_owned(), false), ("done".to_owned(), true), ("gone".to_owned(), true)],
        "what it shows comes last, where its summary was, drawn as revealed"
    );
    let hidden = twin.step("hidden again", Step::Activate(summary));
    assert_eq!(summaries(&homes(&hidden, &p)[0]), [("2 finished".to_owned(), Role::Row)]);
    let quiet = twin.step("Show issues off for a", Step::Show(a.clone(), "issues", false));
    assert_eq!(summaries(&child(&homes(&quiet, &p)[0], &a)), [("+1 issue".to_owned(), Role::Chip)], "one issue, as the template words it");
    // A child's own facts move it between shown and hidden with nothing
    // else at its level changing.
    let three = twin.feed("a lands", 150, [landed("a", p.clone())]);
    assert_eq!(summaries(&homes(&three, &p)[0]), [("3 finished".to_owned(), Role::Row)]);
    let more = twin.feed("another lands", 160, [landed("late", p.clone())]);
    assert_eq!(summaries(&homes(&more, &p)[0]), [("4 finished".to_owned(), Role::Row)]);
    let mut gone = patch(entity("convoy", "late"), &[]);
    gone.unset = vec!["entity.kind".into(), "entity.id".into(), "display.label".into(), "subject.parent".into(), "subject.state".into()];
    let back = twin.feed("a runs again, and late is gone", 170, [convoy("a", p.clone()), gone]);
    assert_eq!(summaries(&homes(&back, &p)[0]), [("2 finished".to_owned(), Role::Row)]);
    twin.feed("a landed convoy's workspace", 200, [bind(1, &entity("convoy", "done"))]);
    let opened = twin.step("open", Step::Observe(vec![Workspace { selected: true, ..workspace(1, "w") }]));
    assert_eq!(summaries(&homes(&opened, &p)[0]), [("1 finished".to_owned(), Role::Row)], "the open one shows, and isn't counted");
}

/// A level sorts by a sort its rule offers, within each entry's run; a hand
/// order applies only with no sort chosen, and ordering a sorted level by
/// hand returns it to its default order (decisions 5 and 10).
#[test]
fn a_level_sorts_by_what_its_rule_offers() {
    let p = entity("project", "p");
    let mut twin = Twin::new();
    let labels =
        |snapshot: &SurfaceSnapshot| tree(snapshot).nodes[0].children.iter().map(|node| node.entity.id.clone()).collect::<Vec<_>>();
    let fleet = twin.feed(
        "three convoys in different states",
        100,
        [
            project(),
            subject("convoy", "a", "a", [p.clone()], "Review"),
            subject("convoy", "b", "b", [p.clone()], "Active"),
            subject("convoy", "c", "c", [p.clone()], "Blocked"),
        ],
    );
    assert_eq!(labels(&fleet), ["a", "b", "c"], "by name, the entry's order");
    let by_state = twin.step("sorted by state", Step::Sort(p.clone(), Some("subject.state")));
    assert_eq!(labels(&by_state), ["b", "c", "a"], "Active, Blocked, Review");
    let loop_key = tree(&by_state).nodes[0].children[0].loop_key.clone();
    let by_hand = vec![entity("convoy", "c"), entity("convoy", "a"), entity("convoy", "b")];
    let ordered = twin.step("ordered by hand", Step::Order(loop_key.clone(), by_hand));
    assert_eq!(labels(&ordered), ["c", "a", "b"], "a hand order returns the level to its default order, and applies");
    let resorted = twin.step("sorted by state again", Step::Sort(p.clone(), Some("subject.state")));
    assert_eq!(labels(&resorted), ["b", "c", "a"], "a sort sets the hand order aside");
    let default = twin.step("default order", Step::Sort(p.clone(), None));
    assert_eq!(labels(&default), ["c", "a", "b"], "the hand order is back");
    let cleared = twin.step("sorted, then a hand order cleared", Step::Sort(p.clone(), Some("subject.state")));
    assert_eq!(labels(&cleared), ["b", "c", "a"]);
    let cleared = twin.step("hand order cleared", Step::Order(loop_key.clone(), vec![]));
    assert_eq!(labels(&cleared), ["b", "c", "a"], "clearing a hand order leaves the sort");
    let reset = twin.step("reset", Step::Reset(p.clone()));
    assert_eq!(labels(&reset), ["a", "b", "c"], "reset forgets the hand order too");
}

/// A saved sort the template no longer offers is no sort: the level's hand
/// order applies again, and the menu has Default order checked.
#[test]
fn a_sort_no_longer_offered_is_no_sort() {
    let p = entity("project", "p");
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    sidebar.feed(
        100,
        [
            project(),
            subject("convoy", "a", "a", [p.clone()], "Review"),
            subject("convoy", "b", "b", [p.clone()], "Active"),
            subject("convoy", "c", "c", [p.clone()], "Blocked"),
        ],
    );
    let key = PlacementKey::Subject(p.clone());
    let labels = |sidebar: &Sidebar| {
        tree(&sidebar.snapshot().surface).nodes[0].children.iter().map(|node| node.entity.id.clone()).collect::<Vec<_>>()
    };
    let loop_key = tree(&sidebar.snapshot().surface).nodes[0].children[0].loop_key.clone();
    sidebar.set_sibling_order(loop_key, vec![entity("convoy", "c"), entity("convoy", "a"), entity("convoy", "b")]).unwrap();
    sidebar.dispatch(Action::SetLevelSort { key: key.clone(), sort: Some("subject.state".into()) }).unwrap();
    assert_eq!(labels(&sidebar), ["b", "c", "a"]);
    sidebar.configure(&DAILY_DRIVER.replace("sort \"subject.state\" label=\"state\"", "")).unwrap();
    assert_eq!(labels(&sidebar), ["c", "a", "b"], "the hand order applies again");
    let menu = sidebar.level_menu(&key);
    assert!(menu.iter().any(|item| item.label == "Default order" && item.checked));
    assert!(!menu.iter().any(|item| item.label == "Sort by state"));
}

/// A level's view menu: a check per Show filter, its orders as radio items,
/// and Reset once there is something to reset. The core refuses a filter or
/// sort the level doesn't offer.
#[test]
fn a_levels_menu_offers_its_filters_and_sorts() {
    use wheelhouse_core::sidebar::LevelMenuKind;
    let (p, a) = (entity("project", "p"), entity("convoy", "a"));
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    sidebar.feed(100, [project(), convoy("a", p.clone())]);
    let key = PlacementKey::Subject(p.clone());
    let menu =
        |sidebar: &Sidebar| sidebar.level_menu(&key).into_iter().map(|item| (item.label, item.kind, item.checked)).collect::<Vec<_>>();
    assert_eq!(
        menu(&sidebar),
        [
            ("Show finished".to_owned(), LevelMenuKind::Check, false),
            ("Default order".to_owned(), LevelMenuKind::Radio, true),
            ("Sort by name".to_owned(), LevelMenuKind::Radio, false),
            ("Sort by state".to_owned(), LevelMenuKind::Radio, false),
        ]
    );
    let show = sidebar.level_menu(&key).remove(0).intent;
    sidebar.dispatch(show).unwrap();
    let after = menu(&sidebar);
    assert_eq!(after[0], ("Show finished".to_owned(), LevelMenuKind::Check, true));
    assert_eq!(after.last().unwrap(), &("Reset view".to_owned(), LevelMenuKind::Action, false));
    // Turned back off, the filter is at its default: the level has no view.
    let hide = sidebar.level_menu(&key).remove(0).intent;
    sidebar.dispatch(hide).unwrap();
    assert_eq!(menu(&sidebar).len(), 4, "no Reset once the level is at its defaults");
    let convoy_menu = sidebar.level_menu(&PlacementKey::Subject(a.clone()));
    assert_eq!(convoy_menu.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["Show issues", "Show finished"]);
    assert!(convoy_menu[0].checked, "issues show by default");
    assert!(sidebar.dispatch(Action::SetLevelShow { key: key.clone(), name: "issues".into(), show: true }).is_err(), "p hides no issues");
    assert!(sidebar.dispatch(Action::SetLevelSort { key: key.clone(), sort: Some("subject.number".into()) }).is_err());
    assert!(sidebar.level_menu(&PlacementKey::Subject(entity("session", "nope"))).is_empty());
}

/// A level's view is kept in the dashboard record, by its parent.
#[test]
fn a_levels_view_is_kept_in_the_dashboard_record() {
    let (p, done) = (entity("project", "p"), entity("convoy", "done"));
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    sidebar.feed(100, [project(), landed("done", p.clone())]);
    let key = PlacementKey::Subject(p.clone());
    sidebar.dispatch(Action::SetLevelShow { key: key.clone(), name: "finished".into(), show: true }).unwrap();
    sidebar.dispatch(Action::SetLevelSort { key, sort: Some("subject.state".into()) }).unwrap();
    let record = sidebar.export_record("dashboard").unwrap();
    let mut restored = Sidebar::new(DAILY_DRIVER).unwrap();
    restored.import_record("dashboard", &record).unwrap();
    restored.feed(100, [project(), landed("done", p.clone())]);
    assert_eq!(homes(&restored.snapshot().surface, &done).len(), 1);
}

/// A Show filter is a rule's children's: a roots entry can't hide, and one
/// name can't both show and hide by default.
#[test]
fn a_show_filter_is_declared_once() {
    let roots = daily_driver().replace(r#"kind "project" order="display.label""#, r#"kind "project" order="display.label" { hide "x"; }"#);
    assert!(Sidebar::new(&roots).is_err());
    let mixed = daily_driver()
        .replace(r#"hide "issues" shown=true one="issue""#, r#"hide "issues" shown=true one="issue"; hide "finished" shown=true"#);
    assert!(Sidebar::new(&mixed).is_err());
}

/// The facts `flotilla attach` stamps on a pane (`flotilla-manifest`'s
/// `pane_stamp`): the facet's address as `entity.id`, its kind as `entity.kind`.
const TERMINAL_ADDRESS: &str = "host:feta/terminal:shell%232";

/// A session in no vessel is a `terminal`: it is drawn as a session,
/// not by the generic default, and it opens at the top while it has a workspace.
#[test]
fn a_terminal_stamped_with_its_address_is_drawn_as_a_terminal() {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let t = entity("terminal", TERMINAL_ADDRESS);
    sidebar.feed(100, [project(), subject("terminal", TERMINAL_ADDRESS, "shell#2", [], "Live"), bind(7, &t)]);
    sidebar.observe(vec![workspace(7, "shell")], vec![]);
    let snapshot = sidebar.snapshot().surface;
    let node = tree(&snapshot).nodes.iter().find(|node| node.entity == t).expect("the terminal at the top").clone();
    assert_eq!(node.content.template_name.as_deref(), Some("session/native"));
    assert_eq!(node.state, PresentationState::Live { workspace_id: tab_workspace_id(7), selected: true });
    assert_nothing_left_over(&snapshot);
}

/// The inbox is a region like the others, the first of them, given a table's
/// rows in place of entities.
#[test]
fn the_sidebar_starts_with_the_inbox_whose_rows_are_a_tables() {
    let sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let snapshot = sidebar.snapshot().surface;
    let inbox = &snapshot.sections[0];
    let table = inbox.table.as_ref().expect("its table");
    assert_eq!((inbox.name.as_str(), table.opens), ("inbox", SectionOpens::Inbox));
    assert!(table.link.starts_with("flotilla:/tables/inbox?"), "{}", table.link);
    assert!(inbox.nodes.is_empty() && snapshot.sections[1..].iter().all(|section| section.table.is_none()));
}

/// A region lists one thing, and a table's says what choosing its rows does.
#[test]
fn a_region_lists_a_table_or_entities_and_says_what_choosing_a_row_opens() {
    for (region, refusal) in [
        (r#"table="t" opens="inbox" roots="tree""#, "both a table and entities"),
        (r#"table="t" opens="inbox" placement="git""#, "both a table and entities"),
        (r#"table=" " opens="inbox""#, "table cannot be empty"),
        (r#"table="t" opens="letters""#, "unsupported region opens: letters"),
        (r#"table="t""#, "opens"),
        (r#"opens="inbox""#, "table"),
    ] {
        let mut config = daily_driver();
        let start = config.find("\nregion \"inbox\"").unwrap() + 1;
        let end = start + config[start..].find('\n').unwrap();
        config.replace_range(start..end, &format!(r#"region "inbox" root-template="wheelhouse/inbox" form="compact" {region}"#));
        let refused = Sidebar::new(&config).err().unwrap_or_else(|| panic!("accepted {region}")).to_string();
        assert!(refused.contains(refusal), "{region}: {refused}");
    }
}
