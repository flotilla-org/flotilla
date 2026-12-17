//! A workspace's name and mood in its Workspace Overlay, by intent (#676):
//! rename-workspace and set-workspace-mood set the user's over the
//! provider's, and clearing them returns the workspace to its subject's name
//! and to no mood.
mod common;
use common::{entity, patch, text, worker, Feed, CONFIG};
use hegel::generators as gs;
use hegel::TestCase;
use wheelhouse_core::sidebar::{Action, HostEffect, IntentReceipt, Workspace};
use wheelhouse_core::slots::OverlayView;
use wheelhouse_core::{EntityRef, Sidebar, WorkspaceId};

const NAMES: [&str; 3] = ["Build", "Notes", ""];
const MOODS: [&str; 3] = ["grove", "solarized_dark", ""];
const LABELS: [&str; 3] = ["Vee", "Vee 2", "Vessel"];

fn subject() -> EntityRef {
    entity("vessel", "v")
}

fn local() -> WorkspaceId {
    "01920a6b-7c3d-7e4f-8a1b-2c3d4e5f6a7d".parse().unwrap()
}

fn unknown() -> WorkspaceId {
    "01920a6b-7c3d-7e4f-8a1b-2c3d4e5f6a7e".parse().unwrap()
}

fn label(sidebar: &mut Sidebar, now: u64, label: &str) {
    sidebar.feed(now, [patch(subject(), &[("display.label", text(label))])]);
}

/// A subject workspace (`worker`, for vessel v) and a local one, both open.
fn session() -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.feed(100, [patch(subject(), &[("action.primary.recipe", text("true"))])]);
    label(&mut sidebar, 100, LABELS[0]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.dispatch(Action::NewWorkspace { workspace: local(), name: Some("Local".into()), home: Default::default() }).unwrap();
    sidebar.observe(
        vec![
            Workspace { id: worker(), position: 0, name: "Worker".into(), selected: true },
            Workspace { id: local(), position: 1, name: "Local".into(), selected: false },
        ],
        vec![],
    );
    sidebar
}

/// What the user has set of each workspace, and the subject's label now.
struct Model {
    names: [Option<String>; 2],
    moods: [Option<String>; 2],
    label: String,
}

impl Model {
    fn shown(&self, at: usize) -> Option<String> {
        self.names[at].clone().or_else(|| (at == 0).then(|| self.label.clone()))
    }
}

fn overlays(sidebar: &Sidebar) -> [OverlayView; 2] {
    [sidebar.overlay(worker()).unwrap(), sidebar.overlay(local()).unwrap()]
}

/// What a host copies of each workspace, and the name generation it copied
/// at.
type Copied = (u64, Vec<(Option<String>, Option<String>)>);

fn copy(sidebar: &Sidebar) -> Copied {
    let names = overlays(sidebar).into_iter().map(|overlay| (overlay.name.or(overlay.subject_name), overlay.mood)).collect();
    (sidebar.name_generation(), names)
}

/// The model's names and moods are the overlays' and the Semantic Tree's,
/// and a host copying them when the name generation moves misses none.
fn check(sidebar: &Sidebar, model: &Model, copied: &mut Copied) {
    let now = copy(sidebar);
    if now.1 != copied.1 {
        assert_ne!(now.0, copied.0, "a name or mood changed and the name generation didn't move");
    }
    *copied = now;
    let workspaces = [worker(), local()];
    let nodes = sidebar.semantic_workspaces();
    for (at, overlay) in overlays(sidebar).into_iter().enumerate() {
        // The user's name wins over the subject's while it is set; cleared,
        // the subject's shows again.
        assert_eq!(overlay.name.clone().or(overlay.subject_name.clone()), model.shown(at), "name of workspace {at}");
        assert_eq!(overlay.mood, model.moods[at], "mood of workspace {at}");
        let node = nodes.iter().find(|node| node.id == format!("workspace/{}", workspaces[at])).unwrap();
        assert_eq!((&node.name, &node.props.mood), (&model.shown(at), &model.moods[at]), "Semantic Tree of workspace {at}");
    }
}

/// Rename and set-mood, cleared or not, on either workspace or one the core
/// doesn't know, among the provider relabelling the subject: the overlay
/// always answers with the user's name and mood while set, else the
/// subject's name and no mood, and a refused intent changes nothing. The
/// name generation moves with any of them.
#[hegel::test(test_cases = 300)]
fn the_users_name_and_mood_win_until_cleared(tc: TestCase) {
    let mut sidebar = session();
    let mut model = Model { names: [None, Some("Local".into())], moods: [None, None], label: LABELS[0].into() };
    let mut copied = copy(&sidebar);
    check(&sidebar, &model, &mut copied);
    let pick = |tc: &TestCase, values: &[&str]| {
        tc.draw(gs::sampled_from(values.iter().map(|value| Some(value.to_string())).chain([None]).collect::<Vec<_>>()))
    };
    for now in 200..200 + tc.draw(gs::integers::<u64>().max_value(20)) {
        let at = tc.draw(gs::integers::<usize>().max_value(2));
        let workspace = [worker(), local(), unknown()][at];
        let (intent, refused) = match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => {
                let name = pick(&tc, &NAMES);
                let cleared = name.as_deref().unwrap_or("").is_empty();
                // A local workspace keeps a name: it has no subject's.
                let refused = at == 2 || (at == 1 && cleared);
                if !refused {
                    model.names[at] = name.clone().filter(|name| !name.is_empty());
                }
                (Action::RenameWorkspace { workspace, name }, refused)
            }
            1 => {
                let mood = pick(&tc, &MOODS);
                if at < 2 {
                    model.moods[at] = mood.clone().filter(|mood| !mood.is_empty());
                }
                (Action::SetWorkspaceMood { workspace, mood }, at == 2)
            }
            _ => {
                let next = tc.draw(gs::sampled_from(LABELS.to_vec()));
                label(&mut sidebar, now, next);
                model.label = next.into();
                check(&sidebar, &model, &mut copied);
                continue;
            }
        };
        let (before, revision) = (overlays(&sidebar), sidebar.content_revision());
        match sidebar.apply_intent(intent) {
            IntentReceipt::Accepted { effects, .. } => {
                assert!(!refused, "accepted what it should refuse");
                assert!(effects.is_empty(), "{effects:?}");
            }
            IntentReceipt::Refused { reason } => {
                assert!(refused, "refused: {reason}");
                assert_eq!(overlays(&sidebar), before, "a refusal ({reason}) changed an overlay");
                assert_eq!(sidebar.content_revision(), revision, "a refusal ({reason}) moved the content revision");
            }
        }
        check(&sidebar, &model, &mut copied);
    }
}

/// Renaming, then clearing the name, returns a subject workspace to its
/// subject's name; setting a mood, then clearing it, to none.
#[hegel::test(test_cases = 100)]
fn clearing_returns_to_the_subjects(tc: TestCase) {
    let mut sidebar = session();
    let before = sidebar.overlay(worker()).unwrap();
    let name = tc.draw(gs::text().min_size(1));
    let mood = tc.draw(gs::text().min_size(1));
    sidebar.dispatch(Action::RenameWorkspace { workspace: worker(), name: Some(name.clone()) }).unwrap();
    sidebar.dispatch(Action::SetWorkspaceMood { workspace: worker(), mood: Some(mood.clone()) }).unwrap();
    let set = sidebar.overlay(worker()).unwrap();
    assert_eq!((set.name.as_deref(), set.mood.as_deref()), (Some(name.as_str()), Some(mood.as_str())));
    let clear = tc.draw(gs::sampled_from(vec![None, Some(String::new())]));
    sidebar.dispatch(Action::RenameWorkspace { workspace: worker(), name: clear.clone() }).unwrap();
    sidebar.dispatch(Action::SetWorkspaceMood { workspace: worker(), mood: clear }).unwrap();
    assert_eq!(sidebar.overlay(worker()).unwrap(), before);
}

/// Registering or forgetting a workspace changes which names a host copies:
/// the name generation moves with either, even when the forgotten record's
/// generation was the greatest.
#[test]
fn registering_and_forgetting_move_the_name_generation() {
    let mut sidebar = session();
    sidebar.dispatch(Action::RenameWorkspace { workspace: local(), name: Some("Latest".into()) }).unwrap();
    let before = sidebar.name_generation();
    assert!(sidebar.forget_workspace(local()));
    let forgotten = sidebar.name_generation();
    assert!(forgotten > before, "forgetting left it at {before}");
    assert!(sidebar.register_workspace(unknown()));
    assert!(sidebar.name_generation() > forgotten, "registering left it at {forgotten}");
}
