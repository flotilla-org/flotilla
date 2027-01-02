//! The picker's workflow start, from Start to an agent being up or failing,
//! and a convoy workspace's rename, against flotillad's tables as they
//! describe and send them.

mod support;

use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::lifecycle::{Home, Outcome, CLOSE_FINISHED_AFTER_MS};
use wheelhouse_core::picker::{Choices, ConvoyStart, Form, Origin};
use wheelhouse_core::presentation::PresentationState;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::{tab_workspace_id, WorkspaceId};

/// The picker's workspace: a new subjectless one, open and selected.
fn picker(fleet: &mut Fleet) -> WorkspaceId {
    let id = tab_workspace_id(7);
    // As the project row's + makes it: the project's entity ID.
    let home = Home { group: None, project: Some("project:wheelhouse".into()) };
    fleet.sidebar.dispatch(Action::NewWorkspace { workspace: id, name: Some("New…".into()), home }).unwrap();
    observe(fleet, id);
    id
}

fn observe(fleet: &mut Fleet, id: WorkspaceId) {
    fleet.sidebar.observe(vec![Workspace { id, position: 0, name: "New…".into(), selected: true }], vec![]);
}

/// The requests to read how a crew ended.
fn reads(effects: &[HostEffect]) -> Vec<u64> {
    let read = |effect: &HostEffect| match effect {
        HostEffect::ReadOutcome { request_id, .. } => *request_id,
        other => panic!("unexpected {other:?}"),
    };
    effects.iter().map(read).collect()
}

fn conversation(choices: &[(&str, &str)]) -> ConvoyStart {
    ConvoyStart {
        project: "wheelhouse".into(),
        workflow: "conversation".into(),
        brief: "Let's go over the picker".into(),
        choices: Choices::new(choices.iter().map(|(field, value)| ((*field).to_owned(), vec![(*value).to_owned()]))),
        ..ConvoyStart::default()
    }
}

/// The `+` workspace after `start`, and the name its convoy was given.
fn started(fleet: &mut Fleet, workspace: WorkspaceId, start: ConvoyStart) -> (Vec<String>, String) {
    let effects = fleet.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).unwrap();
    command(&effects)
}

fn command(effects: &[HostEffect]) -> (Vec<String>, String) {
    let [HostEffect::RunCommand { argv }] = effects else { panic!("expected the start: {effects:?}") };
    (argv.clone(), argv.iter().find_map(|word| word.strip_prefix("--name=")).unwrap().to_owned())
}

fn shown(fleet: &Fleet, workspace: WorkspaceId) -> (String, String, bool) {
    let shown = fleet.sidebar.start_shown(workspace).expect("it shows its start");
    assert_eq!(shown.message, "Let's go over the picker");
    (shown.heading, shown.detail, shown.over)
}

fn titled() -> ConvoyStart {
    conversation(&[("surface", "agent-view"), ("title", "Picker chat")])
}

fn row(name: &str, readiness: &str) -> Json {
    let mut row = convoy(name, "wheelhouse", "conversation", "Active");
    row["spec.title"] = json!("Picker chat");
    row["readiness"] = json!(readiness);
    row["host"] = json!("feta");
    row
}

/// Something else of the fleet changes.
fn another(fleet: &mut Fleet, readiness: &str) {
    let mut other = row("other", readiness);
    other["spec.title"] = json!("Another");
    fleet.upsert("convoys", json!(["other"]), other);
}

/// The convoy's row in the sidebar: its workspace, and how it ended.
fn crew_row(fleet: &Fleet, label: &str) -> (Option<WorkspaceId>, Option<Outcome>, Option<String>) {
    let node = find(&fleet.sidebar, "convoy", label).expect("its row");
    let open = match node.state {
        PresentationState::Live { workspace_id, .. } => Some(workspace_id),
        _ => None,
    };
    (open, node.outcome, node.why.clone())
}

/// What is saved of the workspace.
fn saved(fleet: &Fleet, workspace: WorkspaceId) -> String {
    fleet.sidebar.export_record(&format!("workspace/{workspace}")).unwrap()
}

/// The workspace is the convoy's from Start: under its title and project at
/// once, saying how the start goes, until its agent is up.
#[test]
fn what_plus_starts_takes_its_workspace_from_start_to_ready() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (argv, name) = started(&mut fleet, workspace, titled());
    assert!(argv.contains(&"--title=Picker chat".to_owned()), "{argv:?}");
    let convoy = fleet.sidebar.workspace_subject(workspace).expect("it is the convoy's");
    assert_eq!(convoy.id, format!("project:wheelhouse/convoy:{name}"));
    assert_eq!(crew_row(&fleet, "Picker chat"), (Some(workspace), None, None));
    assert_eq!(shown(&fleet, workspace), ("Starting".into(), "Asking flotilla to start it…".into(), false));
    assert!(saved(&fleet, workspace).contains("Let's go over the picker"));
    let again = Action::StartConvoy { workspace, start: conversation(&[]), stays: false };
    assert!(fleet.sidebar.dispatch(again).is_err(), "one start at a time");

    fleet.sidebar.convoy_start_accepted(workspace);
    assert!(shown(&fleet, workspace).1.starts_with("flotilla has taken it"));
    let remembered = fleet.sidebar.picker_memory().choices("wheelhouse", "conversation");
    assert_eq!(remembered, conversation(&[("surface", "agent-view")]).choices, "the next one opens with its choices, not its title");
    let last = |origin| fleet.sidebar.picker_memory().last(&origin).map(str::to_owned);
    assert_eq!(
        last(Origin::Project("wheelhouse".into())).as_deref(),
        Some("conversation"),
        "where + was pressed, though it is the convoy's now"
    );
    assert_eq!(last(Origin::Outside), None);

    fleet.upsert("convoys", json!([name]), row(&name, "provisioning"));
    assert_eq!(shown(&fleet, workspace).1, "Making its sandbox ready on feta…");
    fleet.upsert("convoys", json!([name]), row(&name, "ready"));
    assert_eq!(shown(&fleet, workspace).1, "Its sandbox on feta is ready. Starting its agent…");

    fleet.rows("agent_session", vec![session("s9", &name, "conversation", "Live")]);
    assert_eq!(fleet.sidebar.start_shown(workspace), None);
    assert_eq!(fleet.sidebar.workspace_subject(workspace), Some(convoy), "the same convoy's");
    assert_eq!(crew_row(&fleet, "Picker chat"), (Some(workspace), None, None));
    assert!(!fleet.sidebar.slots(workspace).unwrap().is_empty(), "its own content takes the picker's place");
    assert!(!saved(&fleet, workspace).contains("Let's go over"), "nothing of the message is kept: {}", saved(&fleet, workspace));
}

/// It failed as its sandbox was made: said there and in its row, and kept
/// over hours, a restart and its fleet's forgetting it.
#[test]
fn a_start_that_fails_says_so_in_its_workspace_until_the_person_acts() {
    const WHY: &str = "could not clone rjwittams/private: not found";
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (_, name) = started(&mut fleet, workspace, titled());
    fleet.sidebar.convoy_start_accepted(workspace);
    fleet.upsert("convoys", json!([name]), row(&name, "provisioning"));
    fleet.send("convoys", json!({"type": "delete", "key": [name]}));
    let mut asked = reads(&fleet.sidebar.follow_finished(1));
    assert_eq!(asked.len(), 1);
    assert_ne!(crew_row(&fleet, "Picker chat").1, Some(Outcome::Finished));
    fleet.sidebar.complete_outcome(asked.remove(0), Some("Failed"), Some(WHY));

    let failed = (Some(workspace), Some(Outcome::Failed), Some(WHY.to_owned()));
    assert_eq!(shown(&fleet, workspace), ("This failed".into(), WHY.into(), true));
    assert_eq!(crew_row(&fleet, "Picker chat"), failed);
    assert_eq!(fleet.sidebar.follow_finished(10 * CLOSE_FINISHED_AFTER_MS), [], "it isn't closed for having failed");

    // Wheelhouse closed and started again.
    let mut later = Fleet::new();
    for record in fleet.sidebar.record_names() {
        later.sidebar.import_record(&record, &fleet.sidebar.export_record(&record).unwrap()).unwrap();
    }
    later.sidebar.set_provider_stale(PROVIDER, true);
    observe(&mut later, workspace);
    assert_eq!(shown(&later, workspace), ("This failed".into(), WHY.into(), true));
    later.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    later.rows("convoys", vec![]);
    later.read();
    // It is asked once more, as it may have been run again; its record has
    // gone since, which takes nothing back.
    let asked = reads(&later.sidebar.follow_finished(20 * CLOSE_FINISHED_AFTER_MS));
    later.sidebar.complete_outcome(asked[0], None, None);
    assert_eq!(later.sidebar.follow_finished(30 * CLOSE_FINISHED_AFTER_MS), []);
    assert_eq!(crew_row(&later, "Picker chat"), failed);

    // Tried again there: another convoy, in the same workspace.
    let (_, second) = command(&later.sidebar.dispatch(Action::RetryStart { workspace }).unwrap());
    assert_ne!(second, name);
    later.sidebar.convoy_start_accepted(workspace);
    later.upsert("convoys", json!([second]), row(&second, "provisioning"));
    assert_eq!(shown(&later, workspace).0, "Starting");
    assert_eq!(crew_row(&later, "Picker chat"), (Some(workspace), None, None));
    later.rows("agent_session", vec![session("s9", &second, "conversation", "Live")]);
    assert_eq!(later.sidebar.start_shown(workspace), None);
}

/// It failed before its fleet listed it by the address it was started at: a
/// change to what is listed is when it is asked about, and no clock.
#[test]
fn a_start_that_was_never_listed_is_asked_about_once_its_fleet_lists_something_new() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    started(&mut fleet, workspace, titled());
    another(&mut fleet, "provisioning");
    assert_eq!(fleet.sidebar.follow_finished(1), [], "flotilla has yet to take it");
    fleet.sidebar.convoy_start_accepted(workspace);
    assert_eq!(fleet.sidebar.follow_finished(2), [], "it may be about to be listed");
    assert_eq!(fleet.sidebar.next_finished_close(), None);

    another(&mut fleet, "ready");
    let asked = reads(&fleet.sidebar.follow_finished(3));
    // It is under way, and is asked about when something else changes.
    fleet.sidebar.complete_outcome(asked[0], Some("Active"), None);
    assert_eq!(shown(&fleet, workspace).0, "Starting");
    assert_eq!(fleet.sidebar.follow_finished(4), []);
    another(&mut fleet, "provisioning");
    let asked = reads(&fleet.sidebar.follow_finished(5));
    fleet.sidebar.complete_outcome(asked[0], Some("Failed"), Some("no machine took it"));
    assert_eq!(shown(&fleet, workspace).1, "no machine took it");
    assert_eq!(crew_row(&fleet, "Picker chat").1, Some(Outcome::Failed));
}

/// No row, no state and a read that fails are no word that it finished.
#[test]
fn a_start_flotilla_says_nothing_of_has_ended_but_not_finished() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    started(&mut fleet, workspace, titled());
    fleet.sidebar.convoy_start_accepted(workspace);
    another(&mut fleet, "provisioning");
    let asked = reads(&fleet.sidebar.follow_finished(1));
    fleet.sidebar.complete_outcome(asked[0], None, None);
    assert_eq!(shown(&fleet, workspace), ("This has ended".into(), "flotilla didn't say how it ended.".into(), true));
    assert_eq!(crew_row(&fleet, "Picker chat").1, Some(Outcome::Unsaid));
}

/// A healthy start that flotilla couldn't be asked about, as the connection
/// went, isn't over: a second try would be a second convoy beside it. It is
/// asked about again once its fleet is back.
#[test]
fn a_start_that_couldnt_be_asked_about_is_waited_for() {
    const TAKEN: &str = "flotilla has taken it. Waiting to hear how it is going…";
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (_, name) = started(&mut fleet, workspace, titled());
    fleet.sidebar.convoy_start_accepted(workspace);
    another(&mut fleet, "provisioning");
    let asked = reads(&fleet.sidebar.follow_finished(1));
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    fleet.sidebar.outcome_unasked(asked[0]);
    let waits = |fleet: &mut Fleet, says: &str| {
        let (heading, detail, over) = shown(fleet, workspace);
        assert_eq!((heading.as_str(), detail.as_str(), over), ("Starting", says, false));
        assert_eq!(crew_row(fleet, "Picker chat"), (Some(workspace), None, None));
        assert!(fleet.sidebar.dispatch(Action::RetryStart { workspace }).is_err());
    };
    waits(&mut fleet, "Can't reach the fleet. Still trying.");
    assert_eq!(fleet.sidebar.follow_finished(2), [], "its fleet is away");
    fleet.sidebar.set_provider_stale(PROVIDER, false);
    let asked = reads(&fleet.sidebar.follow_finished(3));
    fleet.sidebar.outcome_unasked(asked[0]);
    assert_eq!(fleet.sidebar.follow_finished(4), [], "it isn't asked over and over");
    waits(&mut fleet, TAKEN);

    // Started again meanwhile, Wheelhouse knows no more than that it was taken.
    let mut later = Fleet::new();
    for record in fleet.sidebar.record_names() {
        later.sidebar.import_record(&record, &fleet.sidebar.export_record(&record).unwrap()).unwrap();
    }
    later.sidebar.set_provider_stale(PROVIDER, true);
    observe(&mut later, workspace);
    later.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    later.rows("convoys", vec![]);
    later.read();
    waits(&mut later, TAKEN);
    let asked = reads(&later.sidebar.follow_finished(5));
    later.sidebar.complete_outcome(asked[0], Some("Active"), None);
    waits(&mut later, TAKEN);
    later.upsert("convoys", json!([name]), row(&name, "ready"));
    assert!(shown(&later, workspace).1.contains("is ready"));
}

/// A start a person ended before its agent was up is finished with.
#[test]
fn a_start_says_what_cant_be_reached_until_it_can() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (_, name) = started(&mut fleet, workspace, titled());
    fleet.sidebar.convoy_start_accepted(workspace);
    fleet.upsert("convoys", json!([name]), row(&name, "provisioning"));
    let says = |fleet: &Fleet| shown(fleet, workspace).1;
    let making = "Making its sandbox ready on feta…";
    assert_eq!(says(&fleet), making);
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    fleet.sidebar.set_provider_unrouted(PROVIDER, Some("kiwi"));
    assert_eq!(says(&fleet), "Can't reach kiwi. Still trying.", "the machine the fleet is read through");
    fleet.sidebar.set_provider_unrouted(PROVIDER, None);
    assert_eq!(says(&fleet), "Can't reach the fleet. Still trying.");
    fleet.sidebar.set_provider_unrouted(PROVIDER, Some("kiwi"));
    fleet.sidebar.set_provider_stale(PROVIDER, false);
    assert_eq!(says(&fleet), making);
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    assert_eq!(says(&fleet), "Can't reach the fleet. Still trying.", "why it was away before isn't why it is now");
    fleet.sidebar.set_provider_stale(PROVIDER, false);

    // One that failed has nothing to wait for.
    fleet.upsert("convoys", json!([name]), convoy(&name, "wheelhouse", "conversation", "Failed"));
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    assert_eq!(shown(&fleet, workspace).0, "This failed");
}

#[test]
fn a_start_a_person_ended_is_over_and_forgotten() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (_, name) = started(&mut fleet, workspace, titled());
    fleet.sidebar.convoy_start_accepted(workspace);
    let mut ended = row(&name, "provisioning");
    ended["status.phase"] = json!("Abandoned");
    fleet.upsert("convoys", json!([name]), ended);
    assert_eq!(fleet.sidebar.start_shown(workspace), None);
    assert_eq!(crew_row(&fleet, "Picker chat").1, Some(Outcome::Abandoned));
}

/// "Change something first": the picker is filled with what was asked for,
/// and starts it, changed, in the same workspace.
#[test]
fn a_failed_start_can_be_changed_first() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let (_, name) = started(&mut fleet, workspace, titled());
    assert!(fleet.sidebar.change_start(workspace).is_err(), "it is still starting");
    fleet.sidebar.convoy_start_accepted(workspace);
    let mut failed = row(&name, "failed");
    failed["status.phase"] = json!("Failed");
    fleet.upsert("convoys", json!([name]), failed);

    assert_eq!(fleet.sidebar.change_start(workspace).unwrap(), titled());
    assert_eq!(fleet.sidebar.start_shown(workspace), None, "its picker shows");
    let origin = fleet.sidebar.picker_origin(workspace).unwrap();
    assert_eq!(origin, Origin::Project("wheelhouse".into()));
    let mut form = Form::new(&origin, fleet.sidebar.picker_memory());
    form.fill(fleet.sidebar.changing_start(workspace).unwrap(), fleet.sidebar.picker_memory());
    let command = form.command("Let's go over the picker").unwrap();
    assert!(command.contains("--surface=agent-view") && command.contains("Picker chat"), "{command}");

    let changed = ConvoyStart { brief: "Something else".into(), ..titled() };
    let (argv, second) = started(&mut fleet, workspace, changed);
    assert!(argv.iter().any(|word| word.contains("Something else")));
    // Refused outright, it is back at the choices, with the reason.
    fleet.sidebar.convoy_start_refused(workspace, "no such surface".into());
    assert_eq!((fleet.sidebar.start_shown(workspace), fleet.sidebar.start_refusal(workspace)), (None, Some("no such surface")));
    assert_eq!(crew_row(&fleet, "Picker chat").1, Some(Outcome::Failed), "it is as it was");
    let (_, third) = started(&mut fleet, workspace, titled());
    assert_eq!(third, second, "nothing was started by that name");
    assert_eq!(shown(&fleet, workspace).0, "Starting");
}

/// A picker beside other Views, in a workspace on a subject: the workspace
/// keeps its name and stays, and what the picker started opens in its own.
#[test]
fn a_picker_among_other_views_starts_a_convoy_and_stays() {
    let mut fleet = crewed();
    let workspace = tab_workspace_id(7);
    let open = Action::OpenTemplate { workspace, template: "inbox".into(), id: None, name: None };
    fleet.sidebar.dispatch(open).unwrap();
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "Inbox".into(), selected: true }], vec![]);
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: false }).is_err());

    let named = fleet.sidebar.overlay(workspace).unwrap().name;
    let effects = fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: true }).unwrap();
    let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
    let name = argv.iter().find_map(|word| word.strip_prefix("--name=")).unwrap().to_owned();
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name, named);

    fleet.sidebar.set_provider_stale(PROVIDER, true);
    assert_eq!(fleet.sidebar.started_out_of_reach(workspace).as_deref(), Some("Can't reach the fleet. Still trying."));
    fleet.sidebar.set_provider_stale(PROVIDER, false);
    assert_eq!(fleet.sidebar.started_out_of_reach(workspace), None);

    fleet.upsert("convoys", json!([name]), convoy(&name, "wheelhouse", "conversation", "Active"));
    let effects = fleet.sidebar.dispatch(Action::OpenStartedConvoy { workspace }).unwrap();
    assert!(matches!(&effects[..], [HostEffect::Materialize { entity, .. }] if entity.kind == "convoy"), "{effects:?}");
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name, named);
    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: true }).expect("it can start another");
}

/// A start flotilla refuses (its command fails) stops the wait: the picker
/// takes back its name and says why, nothing is remembered, and it can
/// start again.
#[test]
fn a_start_flotilla_refuses_hands_the_picker_back_with_the_reason() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let refused = conversation(&[("surface", "agentview")]);
    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: refused, stays: false }).unwrap();
    assert!(fleet.sidebar.workspace_subject(workspace).is_some(), "it is the convoy's at once");

    let reason = "error: invalid value 'agentview' for '--surface <SURFACE>'";
    fleet.sidebar.convoy_start_refused(workspace, reason.into());
    assert_eq!(
        (fleet.sidebar.workspace_subject(workspace), fleet.sidebar.start_shown(workspace)),
        (None, None),
        "it is the picker's again"
    );
    assert_eq!(fleet.sidebar.start_refusal(workspace), Some(reason));
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name.as_deref(), Some("New…"));
    assert!(!saved(&fleet, workspace).contains("Let's go over"));
    assert_eq!(fleet.sidebar.picker_memory().choices("wheelhouse", "conversation"), Choices::default(), "a refused start isn't remembered");

    started(&mut fleet, workspace, conversation(&[]));
    assert!(fleet.sidebar.has_start(workspace), "changed, it starts again");
    assert_eq!(fleet.sidebar.start_refusal(workspace), None);
}

/// A workflow starts from a message; a refused start changes nothing.
#[test]
fn a_start_without_a_message_is_refused() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let start = ConvoyStart { brief: " ".into(), ..conversation(&[]) };
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).is_err());
    assert!(!fleet.sidebar.has_start(workspace));
}

/// Renaming a convoy's workspace, from its header or Workspace Settings,
/// renames the convoy at its home (`convoy.rename`); the title comes back
/// on its row as flotilla publishes it.
#[test]
fn renaming_a_convoys_workspace_renames_the_convoy() {
    let mut fleet = crewed();
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: convoy }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    let workspace = tab_workspace_id(1);
    fleet.sidebar.complete(request_id, Ok(Some(workspace)));
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "coder".into(), selected: true }], vec![]);

    let effects = fleet.sidebar.dispatch(Action::RenameWorkspace { workspace, name: Some("Wheelhouse picker".into()) }).unwrap();
    assert_eq!(
        effects,
        [HostEffect::RunCommand {
            argv: ["flotilla", "host", "feta", "convoy", "rename", "c1@wheelhouse", "Wheelhouse picker"].map(str::to_owned).to_vec()
        }]
    );
    // Clearing the name leaves the title alone: it only drops a name of the user's.
    assert_eq!(fleet.sidebar.dispatch(Action::RenameWorkspace { workspace, name: None }).unwrap(), []);
}
