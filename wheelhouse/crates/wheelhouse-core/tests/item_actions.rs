//! Item Actions and opening an item's best workspace (wheelhouse#974):
//! every item has Open as its primary action, its kind's other openings
//! and its source's verbs; opening walks up the item's facet address, as
//! flotilla stamps it, to a workspace that can focus the item, stopping
//! before a level that only aggregates.
mod common;

use common::{entity, patch, text, update, Feed, PROVIDER};
use wheelhouse_core::host::PaneObservation;
use wheelhouse_core::item_actions::{best_workspace, item_actions, Best, Held, ItemAction, Opening, Role, SourceVerb};
use wheelhouse_core::sidebar::{HostEffect, Intent, IntentReceipt, Workspace};
use wheelhouse_core::subject_source::SubjectVerb;
use wheelhouse_core::{tab_workspace_id, EntityRef, MetadataPatch, MetadataTarget, PaneTarget, Sidebar, WorkspaceId};

const DAILY_DRIVER: &str = include_str!("../../../data/sidebar/daily-driver.kdl");

const SESSION: &str = "project:flotilla/convoy:fix%239/vessel:work/session:s1";
const VESSEL: &str = "project:flotilla/convoy:fix%239/vessel:work";
const CONVOY: &str = "project:flotilla/convoy:fix%239";
const PROJECT: &str = "project:flotilla";
const TERMINAL: &str = "host:feta/terminal:shell%232";
const HOST: &str = "host:feta";

fn kind_of(address: &str) -> &str {
    address.rsplit('/').next().and_then(|last| last.split_once(':')).map_or("", |(kind, _)| kind)
}

fn subject(address: &str) -> EntityRef {
    entity(kind_of(address), address)
}

/// Workspace `n`, its subject at `address` (if any) and its panes showing
/// `panes`.
fn held(n: u64, address: Option<&str>, panes: &[&str]) -> Held {
    Held {
        workspace: tab_workspace_id(n),
        subject: address.map(subject),
        panes: panes.iter().map(|p| subject(p)).collect(),
        selected: false,
    }
}

#[test]
fn opening_finds_the_best_workspace_by_walking_up_the_facet_address() {
    struct Case {
        what: &'static str,
        item: &'static str,
        held: Vec<Held>,
        best: Best,
    }
    let cases = [
        Case {
            what: "the subject is the item: a session's own workspace",
            item: SESSION,
            held: vec![held(1, Some(VESSEL), &[]), held(2, Some(SESSION), &[])],
            best: Best::Focus(tab_workspace_id(2)),
        },
        Case {
            what: "the subject is the item: a terminal in no vessel",
            item: TERMINAL,
            held: vec![held(1, Some(TERMINAL), &[TERMINAL])],
            best: Best::Focus(tab_workspace_id(1)),
        },
        Case {
            what: "the subject is the item, even one that aggregates",
            item: CONVOY,
            held: vec![held(1, Some(CONVOY), &[])],
            best: Best::Focus(tab_workspace_id(1)),
        },
        Case {
            what: "the workspace holds the item's pane: the vessel's shows the session",
            item: SESSION,
            held: vec![held(1, Some(VESSEL), &[SESSION]), held(2, None, &[SESSION])],
            best: Best::Focus(tab_workspace_id(1)),
        },
        Case {
            what: "a level above that doesn't hold the item's pane can't focus it",
            item: SESSION,
            held: vec![held(1, Some(VESSEL), &["project:flotilla/convoy:fix%239/vessel:work/session:s2"])],
            best: Best::Home,
        },
        Case {
            what: "the walk stops at the convoy, though it holds the pane",
            item: SESSION,
            held: vec![held(1, Some(CONVOY), &[SESSION]), held(2, Some(PROJECT), &[SESSION])],
            best: Best::Home,
        },
        Case {
            what: "the walk stops at the host, though it holds the terminal",
            item: TERMINAL,
            held: vec![held(1, Some(HOST), &[TERMINAL])],
            best: Best::Home,
        },
        Case {
            what: "of two that can focus it, the one shown",
            item: SESSION,
            held: vec![held(1, Some(VESSEL), &[SESSION]), Held { selected: true, ..held(2, Some(VESSEL), &[SESSION]) }],
            best: Best::Focus(tab_workspace_id(2)),
        },
        Case { what: "a new home is created: no workspaces", item: TERMINAL, held: vec![], best: Best::Home },
        Case {
            what: "a new home is created: only others' workspaces",
            item: SESSION,
            held: vec![held(1, Some(TERMINAL), &[TERMINAL]), held(2, None, &[])],
            best: Best::Home,
        },
    ];
    for case in cases {
        assert_eq!(best_workspace(&subject(case.item), &case.held), case.best, "{}", case.what);
    }
}

#[test]
fn a_workspace_of_another_provider_is_not_the_items() {
    let item = subject(SESSION);
    let other = Held {
        workspace: tab_workspace_id(1),
        subject: Some(EntityRef::new("elsewhere", "session", SESSION)),
        panes: vec![],
        selected: false,
    };
    assert_eq!(best_workspace(&item, &[other]), Best::Home);
}

#[test]
fn every_item_opens_first_then_its_kinds_openings_then_its_sources_verbs() {
    let verbs = [
        SourceVerb { verb: "look", label: "Look".into(), role: Role::Secondary },
        SourceVerb { verb: "land", label: "Land".into(), role: Role::Inline },
        // A verb asking to be primary stays behind Open.
        SourceVerb { verb: "split", label: "Split".into(), role: Role::Primary },
    ];
    for kind in ["session", "terminal", "convoy", "project", "host"] {
        let actions = item_actions(kind, verbs.clone());
        assert_eq!((actions.primary().action.clone(), actions.primary().label.as_ref()), (ItemAction::Open(Opening::Best), "Open"));
        let secondary: Vec<_> = actions.secondary().map(|a| (a.action.clone(), a.label.as_ref())).collect();
        assert_eq!(
            secondary,
            [
                (ItemAction::Open(Opening::OwnWorkspace), "Open as its own workspace"),
                (ItemAction::Open(Opening::InSplit), "Open in split"),
                (ItemAction::Verb("look"), "Look"),
                (ItemAction::Verb("split"), "Split"),
            ],
            "{kind}"
        );
        let inline: Vec<_> = actions.inline().map(|a| a.action.clone()).collect();
        assert_eq!(inline, [ItemAction::Verb("land")], "{kind}");
        assert_eq!(actions.iter().filter(|a| a.role == Role::Primary).count(), 1, "{kind}");
    }
}

/// A sidebar on the daily driver holding `subjects`.
fn sidebar(subjects: &[&str]) -> Sidebar {
    let mut sidebar = Sidebar::new(DAILY_DRIVER).unwrap();
    let patches: Vec<MetadataPatch> = (subjects.iter())
        .map(|address| {
            let subject = subject(address);
            patch(
                subject.clone(),
                &[("entity.kind", text(&subject.kind)), ("entity.id", text(&subject.id)), ("action.primary.recipe", text("true"))],
            )
        })
        .collect();
    sidebar.feed(1, patches);
    sidebar
}

/// Workspace `n` bound to `address`, its terminal pane `pane` showing `shows`.
fn open_workspace(sidebar: &mut Sidebar, n: u64, address: &str, pane: u32, shows: &str) -> WorkspaceId {
    let workspace = tab_workspace_id(n);
    sidebar.observe(
        vec![Workspace { id: workspace, position: 0, name: "w".into(), selected: true }],
        vec![PaneObservation {
            workspace_id: workspace,
            pane_id: PaneTarget::Terminal(pane),
            is_selectable: true,
            is_focused: true,
            ordinal: 0,
        }],
    );
    let bind = |target: MetadataTarget, entity: &EntityRef| MetadataPatch {
        target,
        source_id: "host".into(),
        set: [
            ("entity.kind".to_owned(), update(text(&entity.kind))),
            ("entity.id".to_owned(), update(text(&entity.id))),
            ("entity.provider".to_owned(), update(text(PROVIDER))),
        ]
        .into(),
        unset: vec![],
    };
    sidebar.feed(
        2,
        [bind(MetadataTarget::Tab(workspace), &subject(address)), bind(MetadataTarget::Pane(PaneTarget::Terminal(pane)), &subject(shows))],
    );
    workspace
}

fn effects(sidebar: &mut Sidebar, intent: Intent) -> Vec<HostEffect> {
    match sidebar.apply_intent(intent) {
        IntentReceipt::Accepted { effects, .. } => effects,
        IntentReceipt::Refused { reason } => panic!("refused: {reason}"),
    }
}

#[test]
fn activating_a_session_focuses_the_vessel_workspace_holding_its_pane() {
    let mut sidebar = sidebar(&[PROJECT, CONVOY, VESSEL, SESSION]);
    let vessel = open_workspace(&mut sidebar, 1, VESSEL, 7, SESSION);
    let opened = effects(&mut sidebar, Intent::Activate { entity: subject(SESSION) });
    let [HostEffect::Focus { request_id, workspace_id }] = opened[..] else { panic!("{opened:?}") };
    assert_eq!(workspace_id, vessel);
    sidebar.complete(request_id, Ok(Some(vessel)));
    // Its own workspace is one the vessel's isn't.
    let own = effects(&mut sidebar, Intent::OpenOwnWorkspace { entity: subject(SESSION) });
    assert!(matches!(&own[..], [HostEffect::Materialize { entity, .. }] if *entity == subject(SESSION)), "{own:?}");
}

#[test]
fn activating_a_session_whose_pane_only_a_convoy_holds_opens_its_home() {
    let mut sidebar = sidebar(&[PROJECT, CONVOY, VESSEL, SESSION]);
    open_workspace(&mut sidebar, 1, CONVOY, 7, SESSION);
    let opened = effects(&mut sidebar, Intent::Activate { entity: subject(SESSION) });
    assert!(matches!(&opened[..], [HostEffect::Materialize { entity, .. }] if *entity == subject(SESSION)), "{opened:?}");
}

#[test]
fn opening_in_a_split_runs_the_items_primary_open_or_not() {
    let mut sidebar = sidebar(&[TERMINAL]);
    let split = |sidebar: &mut Sidebar| {
        let opened = effects(sidebar, Intent::OpenInSplit { entity: subject(TERMINAL) });
        assert!(
            matches!(&opened[..], [HostEffect::OpenInSplit { entity, recipe: Some(recipe), .. }] if *entity == subject(TERMINAL) && recipe == "true"),
            "{opened:?}"
        );
    };
    split(&mut sidebar);
    // Once it has a workspace of its own, it still opens in a split.
    let opened = effects(&mut sidebar, Intent::Activate { entity: subject(TERMINAL) });
    let [HostEffect::Materialize { request_id, .. }] = opened[..] else { panic!("{opened:?}") };
    let workspace = tab_workspace_id(1);
    sidebar.complete(request_id, Ok(Some(workspace)));
    sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "t".into(), selected: true }], vec![]);
    let again = effects(&mut sidebar, Intent::Activate { entity: subject(TERMINAL) });
    let [HostEffect::Focus { request_id, workspace_id }] = again[..] else { panic!("it is open: {again:?}") };
    assert_eq!(workspace_id, workspace);
    sidebar.complete(request_id, Ok(Some(workspace)));
    split(&mut sidebar);
}

#[test]
fn a_subjects_item_actions_come_from_its_kind_and_the_verbs_it_offers() {
    let sidebar = sidebar(&[TERMINAL]);
    let actions = sidebar.entity_actions(&subject(TERMINAL));
    assert_eq!(actions.primary().action, ItemAction::Open(Opening::Best));
    // Activate is the subject's Open; a terminal with no URL, no failure and
    // no end offers no other verb.
    assert!(actions.iter().all(|a| a.action != ItemAction::Verb(SubjectVerb::Activate)));
    let intents: Vec<_> = actions.iter().map(|a| Sidebar::item_intent(&a.action, subject(TERMINAL)).name()).collect();
    assert_eq!(intents, ["activate", "open-own-workspace", "open-in-split"]);
}
