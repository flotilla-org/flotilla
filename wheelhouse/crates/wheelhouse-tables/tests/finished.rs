//! Finished crews whose workspaces are still open (sidebar-rules.md,
//! decision 15): the group ending their project, how each says it ended,
//! and when their workspaces close.

mod support;

use std::collections::BTreeMap;

use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::item_actions::MenuAction;
use wheelhouse_core::lifecycle::{Outcome, CLOSE_FINISHED_AFTER_MS};
use wheelhouse_core::presentation::FINISHED_KIND;
use wheelhouse_core::sidebar::{Action, HostEffect, RunningIn, Workspace};
use wheelhouse_core::suggested_layout::{Content, LocalRecipe, RebindPolicy, ViewSpec};
use wheelhouse_core::{tab_workspace_id, EntityRef, MetadataValue, PlacementKey, WorkspaceId, LOCAL_PROVIDER};

const GROUP: &str = "Ended, still open";
/// The wall clock when each test starts.
const NOON: u64 = 1_790_000_000_000;
const MINUTE: u64 = 60_000;

/// A fleet, the workspaces its host has open, and the host's clock.
struct Host {
    fleet: Fleet,
    open: Vec<(String, WorkspaceId)>,
    shown: Option<WorkspaceId>,
    now: u64,
    /// The state each retired crew's record is read to have, where it can be.
    recorded: BTreeMap<String, &'static str>,
}

impl Host {
    /// The project's crews `names`, each running with its workspace open,
    /// and the first one's shown.
    fn new(names: &[&str]) -> Host {
        let mut fleet = Fleet::new();
        fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
        fleet.rows("convoys", names.iter().map(|name| convoy(name, "wheelhouse", name, "Active")).collect());
        fleet.read();
        let mut host = Host { fleet, open: vec![], shown: None, now: NOON, recorded: BTreeMap::new() };
        for name in names {
            host.open(name);
        }
        host.show(names[0]);
        host
    }

    fn crew(&self, name: &str) -> EntityRef {
        self.fleet.entity("convoy", &address(name))
    }

    fn workspace(&self, name: &str) -> WorkspaceId {
        self.open.iter().find(|(open, _)| open == name).expect("its workspace is open").1
    }

    fn open(&mut self, name: &str) {
        self.open_entity(name, self.crew(name));
    }

    fn open_entity(&mut self, name: &str, entity: EntityRef) {
        let effects = self.fleet.sidebar.dispatch(Action::Activate { entity }).unwrap();
        let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
        let workspace = tab_workspace_id(self.open.len() as u64 + 1);
        self.fleet.sidebar.complete(request_id, Ok(Some(workspace)));
        self.open.push((name.to_owned(), workspace));
        self.shown = Some(workspace);
        self.observe();
    }

    /// Terminals of the person's run these in `workspace`, and nowhere else.
    fn runs(&mut self, workspace: WorkspaceId, names: &[&str]) {
        let slots = ["u:1", "u:2"];
        let running = names.iter().zip(slots).map(|(name, slot)| RunningIn { workspace, slot, name, stops: true });
        self.fleet.sidebar.observe_running(running);
    }

    /// No terminal of the person's runs anything, as where each is a shell at
    /// its prompt.
    fn idle(&mut self) {
        self.fleet.sidebar.observe_running([]);
    }

    fn show(&mut self, name: &str) {
        self.shown = Some(self.workspace(name));
        self.observe();
    }

    fn observe(&mut self) {
        let workspaces = (self.open.iter().enumerate())
            .map(|(position, &(_, id))| Workspace { id, position, name: "crew".into(), selected: self.shown == Some(id) })
            .collect();
        self.fleet.sidebar.observe(workspaces, vec![]);
        self.follow();
    }

    fn state(&mut self, name: &str, state: &str) {
        self.fleet.upsert("convoys", json!([name]), convoy(name, "wheelhouse", name, state));
        self.follow();
    }

    /// It failed, for `why`; the fleet lists it still.
    fn fail(&mut self, name: &str, why: &str) {
        self.recorded.insert(name.to_owned(), "Failed");
        let mut row = convoy(name, "wheelhouse", name, "Failed");
        row["status.message"] = json!(why);
        self.fleet.upsert("convoys", json!([name]), row);
        self.follow();
    }

    /// The fleet no longer lists it.
    fn retire(&mut self, name: &str) {
        self.fleet.send("convoys", json!({"type": "delete", "key": [name]}));
    }

    /// What a host does after each change and at each closing time.
    fn follow(&mut self) -> Vec<HostEffect> {
        let effects = self.fleet.sidebar.follow_finished(self.now);
        self.apply(&effects);
        effects
    }

    fn apply(&mut self, effects: &[HostEffect]) {
        for effect in effects {
            match effect {
                HostEffect::CloseWorkspace { workspace, kept } => {
                    assert!(!kept, "a finished crew's workspace is discarded");
                    self.open.retain(|(_, open)| open != workspace);
                }
                HostEffect::ShowWorkspace { workspace } => self.shown = Some(*workspace),
                HostEffect::ReadOutcome { request_id, entity } => {
                    if let Some(state) = self.recorded.iter().find(|(name, _)| self.crew(name) == *entity).map(|(_, state)| *state) {
                        self.fleet.sidebar.complete_outcome(*request_id, Some(state), None);
                    }
                }
                HostEffect::Say { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        if !effects.is_empty() {
            self.observe();
        }
    }

    /// Whether the crew's workspace is open once `ms` more have passed.
    fn open_after(&mut self, ms: u64, name: &str) -> bool {
        self.now += ms;
        self.follow();
        self.open.iter().any(|(open, _)| open == name)
    }

    /// Pin the crew's row, and return the pin.
    fn pin(&mut self, name: &str) -> EntityRef {
        let refs = |entity: EntityRef| MetadataValue::EntityRefs([entity].into());
        let (section, pin) = (EntityRef::new(LOCAL_PROVIDER, ".section", "s"), EntityRef::new(LOCAL_PROVIDER, ".ref", "p"));
        let label = [("display.label".to_owned(), MetadataValue::Text("S".into()))].into();
        self.fleet.sidebar.set_local(section.clone(), label).unwrap();
        let target = self.crew(name);
        let edges = [(".section".to_owned(), refs(section)), (".target".to_owned(), refs(target))].into();
        self.fleet.sidebar.set_local(pin.clone(), edges).unwrap();
        pin
    }

    fn close_all(&mut self) -> Vec<HostEffect> {
        let effects = self.fleet.sidebar.dispatch(Action::CloseFinished { key: group() }).unwrap();
        self.apply(&effects);
        effects
    }

    /// Wheelhouse closed and started again: what it saved is all it has.
    fn restart(self) -> Host {
        let mut fleet = Fleet::new();
        for name in self.fleet.sidebar.record_names() {
            fleet.sidebar.import_record(&name, &self.fleet.sidebar.export_record(&name).unwrap()).unwrap();
        }
        fleet.sidebar.set_provider_stale(PROVIDER, true);
        let mut host = Host { fleet, ..self };
        host.observe();
        host
    }

    /// The restarted fleet is read: it lists these crews and no others.
    fn read(&mut self, crews: Vec<Json>) {
        self.fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
        self.fleet.rows("convoys", crews);
        self.fleet.read();
    }

    /// Why the row of the crew `name` says it failed.
    fn why(&self, name: &str) -> Option<String> {
        find(&self.fleet.sidebar, "convoy", name).expect("it has a row").why.clone()
    }

    /// The project's rows, each with how it says its crew ended, those of
    /// its finished group one step in.
    fn rows(&self) -> Vec<(usize, String, Option<Outcome>)> {
        let Some(project) = find(&self.fleet.sidebar, "project", "Wheelhouse") else { return vec![] };
        let row = |depth, node: &wheelhouse_core::presentation::PlacementNode| (depth, node.label.clone(), node.outcome);
        let mut rows = vec![];
        for node in &project.children {
            rows.push(row(0, node));
            if node.entity.kind == FINISHED_KIND {
                rows.extend(node.children.iter().map(|crew| row(1, crew)));
            }
        }
        rows
    }
}

fn address(name: &str) -> String {
    format!("project:wheelhouse/convoy:{name}")
}

fn group() -> PlacementKey {
    PlacementKey::Finished { parent: EntityRef::new(PROVIDER, "project", "project:wheelhouse") }
}

fn rows(rows: &[(usize, &str, Option<Outcome>)]) -> Vec<(usize, String, Option<Outcome>)> {
    rows.iter().map(|(depth, label, outcome)| (*depth, (*label).to_owned(), *outcome)).collect()
}

/// The requests to read how a crew ended.
fn asked(effects: &[HostEffect]) -> Vec<(u64, EntityRef)> {
    (effects.iter())
        .filter_map(|effect| match effect {
            HostEffect::ReadOutcome { request_id, entity } => Some((*request_id, entity.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn crews_that_finish_while_not_shown_go_to_the_group_with_how_they_ended() {
    let mut host = Host::new(&["alpha", "beta", "gamma"]);
    assert_eq!(host.rows(), rows(&[(0, "alpha", None), (0, "beta", None), (0, "gamma", None)]));
    host.state("alpha", "Review");
    host.state("beta", "Landed");
    host.state("gamma", "Abandoned");
    assert_eq!(
        host.rows(),
        rows(&[(0, "alpha", None), (0, GROUP, None), (1, "beta", Some(Outcome::Landed)), (1, "gamma", Some(Outcome::Abandoned))])
    );
    // It runs again.
    host.state("gamma", "Active");
    assert_eq!(host.rows(), rows(&[(0, "alpha", None), (0, "gamma", None), (0, GROUP, None), (1, "beta", Some(Outcome::Landed))]));
}

#[test]
fn a_crew_that_finishes_while_shown_keeps_its_place_until_another_is_shown() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.state("alpha", "Landed");
    assert_eq!(host.rows(), rows(&[(0, "alpha", Some(Outcome::Landed)), (0, "beta", None)]));
    host.retire("alpha");
    assert_eq!(host.rows(), rows(&[(0, "alpha", Some(Outcome::Landed)), (0, "beta", None)]));
    host.show("beta");
    assert_eq!(host.rows(), rows(&[(0, "beta", None), (0, GROUP, None), (1, "alpha", Some(Outcome::Landed))]));
    host.show("alpha");
    assert_eq!(host.rows(), rows(&[(0, "beta", None), (0, GROUP, None), (1, "alpha", Some(Outcome::Landed))]), "it doesn't jump back");
}

#[test]
fn a_finished_crew_with_no_open_workspace_has_no_row() {
    let mut host = Host::new(&["alpha"]);
    host.fleet.upsert("convoys", json!(["beta"]), convoy("beta", "wheelhouse", "beta", "Landed"));
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
}

#[test]
fn the_group_folds_and_stays_folded_over_a_restart() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.state("beta", "Landed");
    let folded = |host: &Host| find(&host.fleet.sidebar, FINISHED_KIND, GROUP).unwrap().collapsed;
    assert!(!folded(&host));
    host.fleet.sidebar.dispatch(Action::ActivatePlacement { key: group() }).unwrap();
    assert!(folded(&host));
    let mut host = host.restart();
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active"), convoy("beta", "wheelhouse", "beta", "Landed")]);
    assert!(folded(&host));
}

/// The fleet drops a crew from its list as it retires it, which may be before
/// its last state was seen: its row, read by address, has it.
#[test]
fn a_retired_crew_says_how_it_ended_from_its_row() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.retire("beta");
    let requests = asked(&host.follow());
    assert_eq!(requests.iter().map(|(_, crew)| crew.clone()).collect::<Vec<_>>(), [host.crew("beta")]);
    assert_eq!(host.rows()[1..], rows(&[(0, GROUP, None), (1, "beta", Some(Outcome::Unsaid))]));
    host.fleet.sidebar.complete_outcome(requests[0].0, Some("Abandoned"), None);
    assert_eq!(host.rows()[1..], rows(&[(0, GROUP, None), (1, "beta", Some(Outcome::Abandoned))]));
    let mut host = host.restart();
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active")]);
    assert_eq!(host.rows()[1..], rows(&[(0, GROUP, None), (1, "beta", Some(Outcome::Abandoned))]));
    assert_eq!(asked(&host.follow()), []);
}

/// A fleet on an older flotilla has no row at the address of a crew that
/// ended: that is no word that it finished.
#[test]
fn a_crew_whose_outcome_cant_be_read_says_only_that_it_ended() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.retire("beta");
    let requests = asked(&host.follow());
    host.fleet.sidebar.complete_outcome(requests[0].0, None, None);
    assert_eq!(host.rows()[1..], rows(&[(0, GROUP, None), (1, "beta", Some(Outcome::Unsaid))]));
    assert_eq!(Outcome::Unsaid.label(), "Ended");
    host.show("beta");
    assert_eq!(asked(&host.follow()), [], "it isn't asked over and over");
    let wait = host.fleet.sidebar.slot_wait(host.workspace("beta"), "primary").unwrap();
    assert_eq!((wait.title(), wait.detail().as_deref()), (Some("This crew has ended"), Some("Flotilla didn't say how it ended.")));
}

/// A crew that ended while its fleet couldn't be asked how: that is not
/// flotilla's answer, and it is asked again once it is back.
#[test]
fn a_crew_whose_fleet_couldnt_be_asked_is_asked_after_again() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.show("beta");
    host.retire("beta");
    let detail = |host: &Host| host.fleet.sidebar.slot_wait(host.workspace("beta"), "primary").unwrap().detail();
    let requests = asked(&host.follow());
    assert_eq!(detail(&host).as_deref(), Some("It isn't known yet how it ended."));
    host.fleet.sidebar.outcome_unasked(requests[0].0);
    assert_eq!(detail(&host).as_deref(), Some("It isn't known yet how it ended."));
    assert_eq!(asked(&host.follow()), [], "it isn't asked over and over");
    host.fleet.sidebar.set_provider_stale(PROVIDER, true);
    host.fleet.sidebar.set_provider_stale(PROVIDER, false);
    let requests = asked(&host.follow());
    host.fleet.sidebar.complete_outcome(requests[0].0, None, None);
    assert_eq!(detail(&host).as_deref(), Some("Flotilla didn't say how it ended."));
    host.fleet.sidebar.set_provider_stale(PROVIDER, true);
    host.fleet.sidebar.set_provider_stale(PROVIDER, false);
    assert_eq!(asked(&host.follow()), [], "it has answered");
}

#[test]
fn a_finished_crews_workspace_closes_four_hours_after_it_finished() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.now += 9 * 60 * MINUTE;
    host.state("beta", "Landed");
    assert_eq!(host.fleet.sidebar.next_finished_close(), Some(host.now + CLOSE_FINISHED_AFTER_MS));
    assert!(host.open_after(CLOSE_FINISHED_AFTER_MS - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
    assert_eq!(host.fleet.sidebar.next_finished_close(), None);
}

#[test]
fn looking_at_it_again_starts_the_four_hours_over() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.state("beta", "Landed");
    host.now += 3 * 60 * MINUTE;
    host.show("beta");
    // While shown it doesn't close.
    assert!(host.open_after(3 * CLOSE_FINISHED_AFTER_MS, "beta"));
    assert_eq!(host.fleet.sidebar.next_finished_close(), None);
    host.show("alpha");
    assert!(host.open_after(CLOSE_FINISHED_AFTER_MS - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
}

#[test]
fn a_running_crews_workspace_never_closes() {
    let mut host = Host::new(&["alpha", "beta"]);
    assert!(host.open_after(10 * CLOSE_FINISHED_AFTER_MS, "beta"));
}

#[test]
fn a_pinned_crews_workspace_stays_open() {
    let mut host = Host::new(&["alpha", "beta"]);
    let pin = host.pin("beta");
    host.state("beta", "Landed");
    assert!(host.open_after(2 * CLOSE_FINISHED_AFTER_MS, "beta"));
    host.fleet.sidebar.remove_local(&pin);
    assert!(!host.open_after(0, "beta"));
}

#[test]
fn a_crews_workspace_with_something_still_running_stays_open() {
    let mut host = Host::new(&["alpha", "beta"]);
    let beta = host.workspace("beta");
    host.runs(beta, &["htop"]);
    host.state("beta", "Landed");
    assert!(host.open_after(2 * CLOSE_FINISHED_AFTER_MS, "beta"));
    host.idle();
    assert!(!host.open_after(0, "beta"));
}

#[test]
fn the_closing_time_survives_a_restart() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.state("beta", "Landed");
    host.now += 3 * 60 * MINUTE;
    let mut host = host.restart();
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active"), convoy("beta", "wheelhouse", "beta", "Landed")]);
    assert!(host.open_after(60 * MINUTE - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
}

/// A crew whose last state doesn't say it finished is only known to have
/// once its fleet has been read again.
#[test]
fn the_closing_time_of_a_retired_crew_survives_a_restart() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.retire("beta");
    host.follow();
    host.now += 3 * 60 * MINUTE;
    let mut host = host.restart();
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active")]);
    assert!(host.open_after(60 * MINUTE - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
}

/// Past its time with Wheelhouse closed, it goes once the fleet says it is
/// still finished.
#[test]
fn a_crew_due_while_wheelhouse_was_closed_closes_after_the_restart() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.state("beta", "Landed");
    host.retire("beta");
    let mut host = host.restart();
    host.now += 2 * CLOSE_FINISHED_AFTER_MS;
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active")]);
    assert!(!host.open_after(0, "beta"));
}

/// One its fleet still lists can be run again: its row stays in the list, and
/// says why it failed.
#[test]
fn a_failed_crew_still_listed_keeps_its_row_and_says_why() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.fail("beta", "GitHub refused\n  an access token");
    assert_eq!(host.rows(), rows(&[(0, "alpha", None), (0, "beta", Some(Outcome::Failed))]));
    assert_eq!(host.why("beta").as_deref(), Some("GitHub refused an access token"));
    assert!(host.open_after(10 * CLOSE_FINISHED_AFTER_MS, "beta"));
    // It runs again, and what its fleet says of it is no longer a failure.
    host.state("beta", "Active");
    assert_eq!((host.rows()[1].2, host.why("beta")), (None, None));
}

/// One its fleet dropped, with nothing to open, doesn't wait the four hours.
#[test]
fn a_failed_crew_no_longer_listed_goes_when_it_has_nothing_to_open() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.fail("beta", "GitHub refused an access token");
    host.retire("beta");
    assert!(!host.open_after(0, "beta"));
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
}

/// It doesn't go from under the person, and goes once they look elsewhere.
#[test]
fn a_failed_crew_being_shown_stays_until_another_is_shown() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.show("beta");
    host.fail("beta", "GitHub refused an access token");
    host.retire("beta");
    assert!(host.open_after(CLOSE_FINISHED_AFTER_MS, "beta"));
    assert_eq!(host.rows(), rows(&[(0, "alpha", None), (0, "beta", Some(Outcome::Failed))]));
    assert_eq!(host.why("beta").as_deref(), Some("GitHub refused an access token"));
    host.show("alpha");
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
}

/// What a person put in it, or a pin, keeps it as any finished crew's is kept.
#[test]
fn a_failed_crew_with_something_of_the_persons_waits_as_any_finished_one() {
    let mut host = Host::new(&["alpha", "beta", "gamma", "delta"]);
    let spec = ViewSpec { content: Content::Local(LocalRecipe::Url { url: "wheelhouse:text".into() }), presentation: None, role: None };
    host.fleet.sidebar.set_slot(host.workspace("beta"), "u:1", spec, RebindPolicy::Replace).unwrap();
    let pin = host.pin("gamma");
    host.fleet.sidebar.dispatch(Action::SetWorkspaceMood { workspace: host.workspace("delta"), mood: Some("dusk".into()) }).unwrap();
    for name in ["beta", "gamma", "delta"] {
        host.fail(name, "GitHub refused an access token");
        host.retire(name);
        host.follow();
    }
    let failed = Some(Outcome::Failed);
    assert_eq!(host.rows(), rows(&[(0, "alpha", None), (0, GROUP, None), (1, "beta", failed), (1, "delta", failed), (1, "gamma", failed)]));
    assert!(host.open_after(CLOSE_FINISHED_AFTER_MS - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
    host.fleet.sidebar.remove_local(&pin);
    assert!(!host.open_after(0, "gamma"));
}

/// One an agent worked in has that to go back to, though the fleet drops the
/// agent with it.
#[test]
fn a_failed_crew_that_had_an_agent_waits_as_any_finished_one() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.fleet.rows("agent_session", vec![session("s1", "beta", "coder", "Live")]);
    host.follow();
    host.fail("beta", "GitHub refused an access token");
    host.fleet.rows("agent_session", vec![]);
    host.retire("beta");
    host.follow();
    // The host closes the agent's view, and lets its slot go.
    let workspace = host.workspace("beta");
    let departed = host.fleet.sidebar.overlay(workspace).unwrap().departed;
    assert!(!departed.is_empty());
    for key in departed.keys() {
        host.fleet.sidebar.release_slot_previous(workspace, key).unwrap();
    }
    assert!(host.open_after(CLOSE_FINISHED_AFTER_MS - 1, "beta"));
    assert!(!host.open_after(1, "beta"));
}

/// Its record says so, where its rows went without saying.
#[test]
fn a_crew_that_failed_unseen_goes_when_it_has_nothing_to_open() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.recorded.insert("beta".into(), "Failed");
    host.retire("beta");
    assert!(!host.open_after(0, "beta"));
}

/// The last its rows said was that it failed, but it was run again since.
#[test]
fn a_failed_crew_that_landed_unseen_says_it_landed() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.fail("beta", "GitHub refused an access token");
    host.recorded.insert("beta".into(), "Landed");
    host.retire("beta");
    assert!(host.open_after(0, "beta"));
    assert_eq!(host.rows()[1..], rows(&[(0, GROUP, None), (1, "beta", Some(Outcome::Landed))]));
}

/// A pin says which of the crews with one name it is of.
#[test]
fn a_pin_to_one_of_two_crews_with_one_name_has_its_number() {
    let mut host = Host::new(&["alpha"]);
    let attempts = ["g%231", "g%232"].map(|name| convoy(name, "wheelhouse", "governor", "Active"));
    for (name, row) in ["g%231", "g%232"].iter().zip(attempts) {
        host.fleet.upsert("convoys", json!([name]), row);
    }
    let pin = host.pin("g%232");
    // Pins are drawn in a group.
    let group = EntityRef::new(LOCAL_PROVIDER, ".group", "g");
    let refs = |entity: EntityRef| MetadataValue::EntityRefs([entity].into());
    let section = EntityRef::new(LOCAL_PROVIDER, ".section", "s");
    host.fleet.sidebar.set_local(group.clone(), [(".section".to_owned(), refs(section))].into()).unwrap();
    let edges = [(".group".to_owned(), refs(group)), (".target".to_owned(), refs(host.crew("g%232")))].into();
    host.fleet.sidebar.set_local(pin.clone(), edges).unwrap();
    assert_eq!(find(&host.fleet.sidebar, &pin.kind, "governor #2").expect("the pin's row").entity, pin);
}

/// Silence from a fleet out of reach is no word that the crew has gone.
#[test]
fn a_failed_crew_doesnt_go_while_its_fleet_is_out_of_reach() {
    let mut host = Host::new(&["alpha", "beta"]);
    host.fail("beta", "GitHub refused an access token");
    let mut host = host.restart();
    assert!(host.open_after(10 * CLOSE_FINISHED_AFTER_MS, "beta"));
    assert_eq!(host.why("beta").as_deref(), Some("GitHub refused an access token"), "kept with its workspace");
    host.read(vec![convoy("alpha", "wheelhouse", "alpha", "Active")]);
    assert!(!host.open_after(0, "beta"));
}

/// What the finished group's rows and button say before anything is clicked:
/// each crew with what holds it, and the words of Close all.
fn said(host: &Host) -> (Vec<(String, Option<String>)>, Option<String>) {
    let Some(group) = find(&host.fleet.sidebar, FINISHED_KIND, GROUP) else { return (vec![], None) };
    let crews = group.children.iter().map(|crew| (crew.label.clone(), crew.held.clone())).collect();
    (crews, group.closes.expect("it says what it closes").label())
}

fn holds(crews: &[(&str, Option<&str>)], button: Option<&str>) -> (Vec<(String, Option<String>)>, Option<String>) {
    (crews.iter().map(|(crew, held)| ((*crew).to_owned(), held.map(str::to_owned))).collect(), button.map(str::to_owned))
}

/// The menu of `entity`'s row past what any row's has: each item, and what it asks.
fn ways_out(host: &Host, entity: &EntityRef) -> Vec<(String, Option<String>)> {
    let menu = host.fleet.sidebar.row_menu::<()>(entity, []);
    let held =
        menu.into_iter().filter(|item| matches!(item.action, MenuAction::GoTo { .. } | MenuAction::CloseAnyway(_) | MenuAction::Remove));
    held.map(|item| (item.label.into_owned(), item.question)).collect()
}

#[test]
fn close_all_closes_what_says_nothing_holds_it_and_leaves_the_rest() {
    let mut host = Host::new(&["alpha", "beta", "gamma", "delta"]);
    for name in ["beta", "gamma", "delta"] {
        host.state(name, "Landed");
    }
    assert_eq!(said(&host), holds(&[("beta", None), ("delta", None), ("gamma", None)], Some("Close all")));
    host.runs(host.workspace("gamma"), &["htop"]);
    let pin = host.pin("delta");
    let gamma = ("gamma", Some("htop is running in “gamma”"));
    let delta = ("delta", Some("Pinned, which keeps “delta” open"));
    assert_eq!(said(&host), holds(&[("beta", None), delta, gamma], Some("Close 1 of 3")));
    let asks = "Close “delta”? Nothing of yours runs in it. The pin stays.";
    assert_eq!(ways_out(&host, &host.crew("delta")), [("Close “delta” anyway…".to_owned(), Some(asks.to_owned()))]);
    let close = |closed| HostEffect::CloseWorkspace { workspace: closed, kept: false };
    let beta = host.workspace("beta");
    assert_eq!(host.close_all(), [close(beta)], "no passing notice: the rows say why");

    // With none to close, it isn't offered, and the rows go on saying why.
    assert_eq!(said(&host), holds(&[delta, gamma], None));
    assert!(host.fleet.sidebar.dispatch(Action::CloseFinished { key: group() }).is_err());
    assert_eq!(said(&host), holds(&[delta, gamma], None));

    // The program ends: nothing is left to say of gamma.
    host.idle();
    assert_eq!(said(&host), holds(&[delta, ("gamma", None)], Some("Close 1 of 2")));
    host.close_all();
    host.fleet.sidebar.remove_local(&pin);
    assert_eq!(said(&host), holds(&[("delta", None)], Some("Close all")));
    host.close_all();
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
}

#[test]
fn a_held_crews_menu_goes_to_what_runs_or_closes_it_after_asking() {
    let mut host = Host::new(&["alpha", "beta", "gamma"]);
    for name in ["beta", "gamma"] {
        host.state(name, "Landed");
    }
    let (beta, crew) = (host.workspace("beta"), host.crew("beta"));
    let text = |text: &str| text.to_owned();
    assert_eq!(ways_out(&host, &crew), [(text("Remove from sidebar"), None)]);
    host.runs(beta, &["htop", "vim"]);
    let expected = [
        (text("Go to htop"), None),
        (text("Go to vim"), None),
        (text("Close “beta” anyway…"), Some(text("Close “beta”? This stops htop and vim."))),
    ];
    assert_eq!(ways_out(&host, &crew), expected);
    assert_eq!(said(&host).0[0].1.as_deref(), Some("htop and vim are running in “beta”"));

    // A session on a host goes on without the workspace.
    let cleat = RunningIn { workspace: beta, slot: "u:9", name: "make", stops: false };
    host.fleet.sidebar.observe_running([cleat]);
    assert_eq!(ways_out(&host, &crew)[1].1.as_deref(), Some("Close “beta”? make goes on running in Cleat."));

    // Nobody said what it is.
    host.runs(beta, &[""]);
    let expected = [(text("Go to a terminal"), None), (text("Close “beta” anyway…"), Some(text("Close “beta”? This stops a terminal.")))];
    assert_eq!(ways_out(&host, &crew), expected);
    assert_eq!(said(&host).0[0].1.as_deref(), Some("A terminal is running in “beta”"));

    let effects = host.fleet.sidebar.dispatch(Action::CloseWorkspace { workspace: beta, keep: false }).unwrap();
    host.apply(&effects);
    assert_eq!(said(&host), holds(&[("gamma", None)], Some("Close all")));
}

/// The issue's: the workspace open is its session's, and the convoy's row is
/// only there as that one's parent.
#[test]
fn a_crew_shown_only_for_its_sessions_workspace_closes_with_it() {
    let mut host = Host::new(&["alpha"]);
    host.fleet.upsert("convoys", json!(["beta"]), convoy("beta", "wheelhouse", "beta", "Active"));
    host.fleet.rows("agent_session", vec![session("s1", "beta", "coder", "Live")]);
    let coder = host.fleet.entity("session", &session_address("s1", "beta", "coder"));
    host.open_entity("coder", coder.clone());
    host.show("alpha");
    host.state("beta", "Landed");
    host.fleet.rows("agent_session", vec![]);
    host.follow();

    let row = find(&host.fleet.sidebar, "convoy", "beta").expect("its parent's row");
    assert!(row.revealed, "drawn as not open itself");
    assert_eq!(said(&host), holds(&[("beta", None)], Some("Close all")));
    host.runs(host.workspace("coder"), &["htop"]);
    assert_eq!(said(&host), holds(&[("beta", Some("htop is running in “coder”"))], None));
    assert_eq!(ways_out(&host, &host.crew("beta")), ways_out(&host, &coder));
    assert_eq!(ways_out(&host, &coder).len(), 2);
    host.idle();
    host.close_all();
    assert_eq!(host.rows(), rows(&[(0, "alpha", None)]));
}

/// The one shown is of the group too: another is shown in its place.
#[test]
fn close_all_shows_a_workspace_it_leaves_open() {
    let mut host = Host::new(&["alpha", "beta", "gamma"]);
    for name in ["beta", "gamma"] {
        host.state(name, "Landed");
    }
    host.show("gamma");
    host.close_all();
    assert_eq!((host.open.len(), host.shown), (1, Some(host.workspace("alpha"))));
}
