//! A subject's opens, from the Facets its row and its Facet rows describe,
//! grouped by the presentation each opens: each is a Facet of the subject's
//! own, which its primary opens on as Agent Opens As picks and switches
//! among in place; none is a Slot of its own.

mod support;

use serde_json::json;
use support::*;
use wheelhouse_core::managed::ContentState;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::suggested_layout::{AgentOpensAs, CommandLine, LocalRecipe};
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, WorkspaceId};

/// Opens `subject`'s workspace as the host does.
fn open(fleet: &mut Fleet, subject: &EntityRef) -> WorkspaceId {
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: subject.clone() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    let workspace = wheelhouse_core::tab_workspace_id(1);
    fleet.sidebar.complete(request_id, Ok(Some(workspace)));
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: subject.id.clone(), selected: true }], vec![]);
    workspace
}

/// The workspace's slots, and what its primary opens now.
fn opened(fleet: &mut Fleet, workspace: WorkspaceId) -> (Vec<String>, LocalRecipe) {
    let slots = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    let plan = fleet.sidebar.plan_slot(workspace, "primary", "").unwrap();
    (slots, plan.update.expect("the primary opens").resolution.recipe)
}

fn attaching(address: &str) -> LocalRecipe {
    LocalRecipe::Command { line: CommandLine::Shell(format!("flotilla attach {address}")), cwd: None }
}

/// The primary's Facets, and whether each is ready.
fn facets(fleet: &Fleet, workspace: WorkspaceId) -> Vec<(String, bool)> {
    fleet.sidebar.slot_facets(workspace, "primary").unwrap().into_iter().map(|facet| (facet.name, facet.ready)).collect()
}

/// The value `patches` set `key` to on `subject`.
fn published(patches: &[MetadataPatch], subject: &EntityRef, key: &str) -> Option<MetadataValue> {
    let of = |patch: &&MetadataPatch| matches!(&patch.target, MetadataTarget::Entity(entity) if entity.kind == subject.kind && entity.id == subject.id);
    patches.iter().filter(of).find_map(|patch| patch.set.get(key)).map(|update| update.value.clone())
}

fn binding() -> LocalRecipe {
    LocalRecipe::CleatBinding { scope: "vessel/v1".into(), name: "vessel/v1/cleat/default".into(), session: "cleat-t1".into() }
}

fn conversing() -> LocalRecipe {
    LocalRecipe::AgentBinding { scope: "vessel/v1".into(), name: "vessel/v1/fearnought".into(), thread: "thread-1".into() }
}

fn ready(names: &[(&str, bool)]) -> Vec<(String, bool)> {
    names.iter().map(|(name, ready)| (name.to_string(), *ready)).collect()
}

#[test]
fn a_subject_opens_through_its_attach_command() {
    let mut fleet = crewed();
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    assert_eq!(fleet.sidebar.detail_card(&subject).unwrap().primary_label, "Attach");
    let workspace = open(&mut fleet, &subject);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A project's workspace opens on its view, by the command its row describes (#1007).
#[test]
fn a_project_opens_on_its_view() {
    let mut fleet = crewed();
    let subject = fleet.entity("project", "project:wheelhouse");
    let workspace = open(&mut fleet, &subject);
    let viewing = LocalRecipe::Command { line: CommandLine::Shell("flotilla view project:wheelhouse".into()), cwd: None };
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], viewing));
}

/// A session's terminal has two routes, its Attach command and its Cleat
/// session's Tender publication; it opens once, through whichever the
/// Direct Cleat Attach setting prefers.
#[test]
fn a_sessions_terminal_opens_once_through_the_binding_or_the_command_as_direct_cleat_attach_says() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    let binding =
        LocalRecipe::CleatBinding { scope: "vessel/v1".into(), name: "vessel/v1/cleat/default".into(), session: "cleat-t1".into() };
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], binding));
    fleet.sidebar.set_direct_attach(false);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A terminal in no vessel has no publication, only its host's paths,
/// which open nothing from another machine.
#[test]
fn a_terminal_with_no_publication_leaves_its_session_opening_through_its_command() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![host_terminal("t1", "s1", "Realised")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A presentation whose route Wheelhouse can't open is a Facet that isn't
/// ready, and never the one the primary opens on.
#[test]
fn a_subject_opens_its_first_presentation_wheelhouse_can_open() {
    let mut fleet = Fleet::new();
    let mut schema = description("agent_session");
    let conversation = json!({"recipe": "agent-session", "label": "Conversation", "presentation": "conversation",
        "endpoint": {"thread": "resource.name"}});
    schema["facets"] = json!([conversation, attach("terminal")]);
    fleet.send("agent_session", json!({"type": "table", "schema": schema}));
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    fleet.rows("agent_session", vec![session("s1", "c1", "coder", "Live")]);
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    assert_eq!(facets(&fleet, workspace), ready(&[("conversation", false), ("terminal", true)]));
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// An SDK crew's feeder is its conversation, which it opens on.
#[test]
fn an_sdk_crew_opens_on_its_conversation() {
    let mut fleet = crewed();
    fleet.rows("process", vec![feeder("p1", "s1", "Realised")]);
    let subject = fleet.entity("session", &session_address("s1", "c1", "coder"));
    let workspace = open(&mut fleet, &subject);
    assert_eq!(facets(&fleet, workspace), ready(&[("terminal", true), ("conversation", true)]));
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], conversing()));
}

/// A crew with a terminal and a conversation opens on the one Agent Opens
/// As names, and switches to the other in place.
#[test]
fn a_crew_opens_on_the_facet_agent_opens_as_names_and_switches_in_place() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    fleet.rows("process", vec![feeder("p1", "s1", "Realised")]);
    let subject = fleet.entity("session", &session_address("s1", "c1", "coder"));
    let workspace = open(&mut fleet, &subject);
    assert_eq!(facets(&fleet, workspace), ready(&[("terminal", true), ("conversation", true)]));
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], binding()));
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], conversing()));
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert!(fleet.sidebar.set_slot_facet(workspace, "primary", "conversation").unwrap());
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], conversing()));
    // The terminal Facet opens through its Cleat publication before its command.
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    assert!(fleet.sidebar.set_slot_facet(workspace, "primary", "terminal").unwrap());
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], binding()));
}

/// An ended feeder's conversation isn't ready, and says why; the primary
/// opens on the terminal, else the command.
#[test]
fn an_ended_feeders_conversation_is_unavailable_and_the_primary_falls_back() {
    let mut fleet = crewed();
    let patches = fleet.rows("process", vec![feeder("p1", "s1", "Released")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let text = |value: &str| Some(MetadataValue::Text(value.into()));
    assert_eq!(published(&patches, &subject, "layout.slot.conversation.state"), text("unavailable"));
    assert_eq!(published(&patches, &subject, "layout.slot.conversation.reason"), text("the feeder has stopped"));
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    let workspace = open(&mut fleet, &subject);
    assert_eq!(facets(&fleet, workspace), ready(&[("terminal", true), ("conversation", false)]));
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], binding()));
}

/// A convoy's slot of its member in role `role`, whichever launch fills it.
fn member(role: &str) -> String {
    format!("host-feta-convoy-c1-role-{role}")
}

/// What `workspace`'s slot `key` opens now.
fn opens(fleet: &mut Fleet, workspace: WorkspaceId, key: &str) -> LocalRecipe {
    fleet.sidebar.plan_slot(workspace, key, "").unwrap().update.expect("the slot opens").resolution.recipe
}

/// A convoy has no route of its own: each of its sessions is a slot of
/// its workspace, which opens as opening that session directly does.
#[test]
fn a_convoy_opens_each_member_as_opening_it_directly_does() {
    let mut fleet = crewed();
    fleet.rows("agent_session", vec![session("s2", "c1", "reviewer", "Live")]);
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    fleet.rows("process", vec![feeder("p2", "s2", "Realised")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &convoy);
    let slots: Vec<String> = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(slots, [member("coder"), member("reviewer")], "the members, and no primary of the convoy's");
    assert_eq!(opens(&mut fleet, workspace, &member("reviewer")), conversing());
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), binding());
    fleet.sidebar.set_direct_attach(false);
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), attaching(&session_address("s1", "c1", "coder")));
    // Opened directly, each opens the same. The helper's workspace takes
    // the convoy's place.
    fleet.sidebar.set_direct_attach(true);
    for (name, role, through_convoy) in [("s1", "coder", binding()), ("s2", "reviewer", conversing())] {
        let session = fleet.entity("session", &session_address(name, "c1", role));
        let direct = open(&mut fleet, &session);
        assert_eq!(opened(&mut fleet, direct).1, through_convoy, "{name} opens as it does through its convoy");
    }
}

/// A member opens on the Facet Agent Opens As names, and switches in place
/// on the convoy's workspace; choosing the one it opens on follows Agent
/// Opens As again.
#[test]
fn a_convoys_member_opens_as_agent_opens_as_says_and_switches_in_place() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    fleet.rows("process", vec![feeder("p1", "s1", "Realised")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &convoy);
    let coder = member("coder");
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert_eq!(opens(&mut fleet, workspace, &coder), binding());
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Conversation);
    assert_eq!(opens(&mut fleet, workspace, &coder), conversing());
    let facets: Vec<(String, bool)> =
        fleet.sidebar.slot_facets(workspace, &coder).unwrap().into_iter().map(|facet| (facet.name, facet.ready)).collect();
    assert_eq!(facets, ready(&[("terminal", true), ("conversation", true)]));
    assert!(fleet.sidebar.set_slot_facet(workspace, &coder, "terminal").unwrap());
    assert_eq!(opens(&mut fleet, workspace, &coder), binding());
    assert!(fleet.sidebar.set_slot_facet(workspace, &coder, "conversation").unwrap());
    fleet.sidebar.set_agent_opens_as(AgentOpensAs::Terminal);
    assert_eq!(opens(&mut fleet, workspace, &coder), binding(), "back on the Facet it opens on, it follows Agent Opens As");
}

/// A session that opens nothing yet is no member, and one that has gone
/// takes its slot with it.
#[test]
fn a_convoys_members_come_and_go_with_their_sessions() {
    let mut fleet = crewed();
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let patches = fleet.rows("agent_session", vec![session("s2", "c1", "reviewer", "Live")]);
    let slots = |patches: &[MetadataPatch]| published(patches, &convoy, "layout.slots");
    assert_eq!(slots(&patches), Some(MetadataValue::StringList(vec![member("coder"), member("reviewer")])));
    fleet.send("agent_session", json!({"type": "delete", "key": ["feta", "s2"]}));
    let workspace = open(&mut fleet, &convoy);
    let keys: Vec<String> = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(keys, [member("coder")]);
}

/// A relaunch fills its seat with a new session (flotilla#4957), named for
/// its vessel launch: the convoy keeps its one workspace, whose slot for
/// the seat moves to the new launch's surface, and the ended launch is no
/// slot of its own (flotilla#4962).
#[test]
fn a_relaunch_moves_its_seats_slot_to_the_new_launch_in_the_same_workspace() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &convoy);
    let coder = member("coder");
    assert_eq!(opens(&mut fleet, workspace, &coder), binding());

    // The roll: the first launch ends, and a feeder crew comes up on the
    // work's next vessel launch.
    let relaunched = "host:feta/convoy:c1/role:coder/session:w2%231";
    fleet.upsert("agent_session", json!(["feta", "s1"]), session("s1", "c1", "coder", "Ended"));
    fleet.upsert("terminal_session", json!(["feta", "t1"]), terminal("t1", "s1", "Ended"));
    let mut second = session("w2#1", "c1", "coder", "Live");
    second["address"] = json!(relaunched);
    fleet.upsert("agent_session", json!(["feta", "w2#1"]), second);
    fleet.upsert("process", json!(["feta", "p2"]), feeder("p2", "w2#1", "Realised"));

    let keys: Vec<String> = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(keys, std::slice::from_ref(&coder), "one slot for the seat, none for the ended launch");
    assert_eq!(opens(&mut fleet, workspace, &coder), conversing(), "the seat shows the new launch's Agent View");
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: convoy.clone() }).unwrap();
    assert!(!effects.iter().any(|effect| matches!(effect, HostEffect::Materialize { .. })), "no second workspace: {effects:?}");
}

/// While a relaunch overlaps the launch it replaces, the seat shows the
/// later launch.
#[test]
fn a_seat_shows_its_latest_launch_while_both_run() {
    let mut fleet = crewed();
    fleet.rows("agent_session", vec![session("s1#1", "c1", "coder", "Live"), session("s1#2", "c1", "coder", "Live")]);
    fleet.rows("terminal_session", vec![terminal("t1", "s1#1", "Realised")]);
    fleet.rows("process", vec![feeder("p2", "s1#2", "Realised")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &convoy);
    let keys: Vec<String> = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(keys, [member("coder")]);
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), conversing());
}

/// A session's row once its agent has begun a conversation.
fn conversed(name: &str, role: &str, state: &str) -> serde_json::Value {
    let mut row = session(name, "c1", role, state);
    row["thread_id"] = json!("thread-1");
    row
}

fn saved(name: &str, role: &str, daemon: &str) -> LocalRecipe {
    LocalRecipe::SavedConversation { daemon: daemon.into(), session: session_address(name, "c1", role) }
}

/// A crew's panel, its own workspace's and its convoy's, goes over to the
/// conversation flotillad kept once the crew has ended, whether it had a
/// terminal or a feeder; the next launch takes the seat back.
#[test]
fn a_finished_crew_opens_on_its_saved_conversation() {
    for state in ["Ended", "Retired"] {
        let mut fleet = crewed();
        fleet.rows("agent_session", vec![conversed("s1", "coder", "Live"), conversed("s2", "reviewer", "Live")]);
        fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
        fleet.rows("process", vec![feeder("p1", "s2", "Realised")]);
        let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
        let workspace = open(&mut fleet, &convoy);
        assert_eq!(opens(&mut fleet, workspace, &member("coder")), binding());
        assert_eq!(opens(&mut fleet, workspace, &member("reviewer")), conversing());

        fleet.rows("agent_session", vec![conversed("s1", "coder", state), conversed("s2", "reviewer", state)]);
        fleet.rows("terminal_session", vec![terminal("t1", "s1", "Gone")]);
        fleet.rows("process", vec![feeder("p1", "s2", "Gone")]);
        for (name, role) in [("s1", "coder"), ("s2", "reviewer")] {
            assert_eq!(opens(&mut fleet, workspace, &member(role)), saved(name, role, ""), "{role} {state}");
        }

        let mut next = conversed("s1#2", "coder", "Live");
        next["address"] = json!("host:feta/convoy:c1/role:coder/session:s1%232");
        fleet.upsert("agent_session", json!(["feta", "s1#2"]), next);
        fleet.upsert("terminal_session", json!(["feta", "t2"]), terminal("t1", "s1#2", "Realised"));
        assert_eq!(opens(&mut fleet, workspace, &member("coder")), binding());

        // Opened directly, in place of the convoy's.
        for (name, role) in [("s1", "coder"), ("s2", "reviewer")] {
            let subject = fleet.entity("session", &session_address(name, "c1", role));
            let direct = open(&mut fleet, &subject);
            assert_eq!(opened(&mut fleet, direct).1, saved(name, role, ""), "{role} {state}");
        }
    }
}

/// flotillad drops a finished crew's session from its table once nothing holds
/// it, which may be as it ends. Whoever has its panel open keeps it, through
/// its convoy or by itself, whether or not its end was seen first.
#[test]
fn a_finished_crews_panel_outlives_its_sessions_row() {
    let drop_row = |fleet: &mut Fleet| fleet.send("agent_session", json!({"type": "delete", "key": ["feta", "s1"]}));
    for (end_seen, through_convoy) in [(true, true), (false, true), (true, false), (false, false)] {
        let mut fleet = crewed();
        fleet.rows("agent_session", vec![conversed("s1", "coder", "Live"), conversed("s2", "reviewer", "Live")]);
        fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
        let (subject, slot) = match through_convoy {
            true => (fleet.entity("convoy", "project:wheelhouse/convoy:c1"), member("coder")),
            false => (fleet.entity("session", &session_address("s1", "c1", "coder")), "primary".to_owned()),
        };
        let workspace = open(&mut fleet, &subject);
        assert_eq!(opens(&mut fleet, workspace, &slot), binding());
        if end_seen {
            fleet.upsert("agent_session", json!(["feta", "s1"]), conversed("s1", "coder", "Ended"));
        }
        drop_row(&mut fleet);
        assert_eq!(opens(&mut fleet, workspace, &slot), saved("s1", "coder", ""), "end seen {end_seen}, convoy {through_convoy}");
        fleet.rows("terminal_session", vec![]);
        fleet.upsert("convoys", json!(["c1"]), convoy("c1", "wheelhouse", "coder", "Landed"));
        assert_eq!(opens(&mut fleet, workspace, &slot), saved("s1", "coder", ""), "end seen {end_seen}, convoy {through_convoy}");
    }

    // Its seat's next launch takes the panel, and nothing is left of the one before.
    let mut fleet = crewed();
    fleet.rows("agent_session", vec![conversed("s1", "coder", "Live")]);
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &convoy);
    drop_row(&mut fleet);
    let mut next = conversed("s1#2", "coder", "Live");
    next["address"] = json!("host:feta/convoy:c1/role:coder/session:s1%232");
    let patches = fleet.upsert("agent_session", json!(["feta", "s1#2"]), next);
    fleet.upsert("terminal_session", json!(["feta", "t2"]), terminal("t1", "s1#2", "Realised"));
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), binding());
    let first = session_address("s1", "c1", "coder");
    let unset = |patch: &&MetadataPatch| {
        matches!(&patch.target, MetadataTarget::Entity(entity) if entity.id == first) && patch.unset.iter().any(|key| key == "entity.kind")
    };
    assert!(patches.iter().any(|patch| unset(&patch)), "{patches:?}");

    // One listed again is as its table says.
    fleet.send("agent_session", json!({"type": "delete", "key": ["feta", "s1#2"]}));
    fleet.rows("agent_session", vec![conversed("s1", "coder", "Live")]);
    drop_row(&mut fleet);
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), saved("s1", "coder", ""));
    fleet.upsert("agent_session", json!(["feta", "s1"]), conversed("s1", "coder", "Live"));
    fleet.upsert("terminal_session", json!(["feta", "t1"]), terminal("t1", "s1", "Realised"));
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), binding());
    drop_row(&mut fleet);

    // Its convoy's row goes too, once that is over: the panel stays, with what it shows.
    assert_eq!(opens(&mut fleet, workspace, &member("coder")), saved("s1", "coder", ""));
    fleet.send("convoys", json!({"type": "delete", "key": ["c1"]}));
    let slots: Vec<String> = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    assert_eq!(slots, [member("coder")]);
    assert_eq!(fleet.sidebar.plan_slot(workspace, &member("coder"), "").unwrap().state, ContentState::Unavailable);
}

/// It is read where its fleet is: a fleet read through Tender by its
/// publication, and this machine's own by none.
#[test]
fn a_saved_conversation_is_read_from_its_own_fleet() {
    let published = "tender/ab12:flotilla/http/f/h";
    for (daemon, from) in [(["--daemon", published], published), (["--socket", "/run/flotilla.sock"], "")] {
        let mut fleet = Fleet::new();
        fleet.subjects = std::mem::replace(&mut fleet.subjects, wheelhouse_tables::Subjects::new(&listing()))
            .read_from(daemon.map(str::to_owned).to_vec());
        fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
        fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Landed")]);
        fleet.rows("agent_session", vec![conversed("s1", "coder", "Ended")]);
        let subject = fleet.entity("session", &session_address("s1", "c1", "coder"));
        let workspace = open(&mut fleet, &subject);
        assert_eq!(opened(&mut fleet, workspace).1, saved("s1", "coder", from));
    }
}

/// A crew that is over says so where its terminal would be, a failed one
/// with the reason flotilla published, and none promises to connect.
#[test]
fn a_crew_that_failed_or_finished_says_so_in_place_of_its_terminal() {
    let words = |fleet: &Fleet, workspace| {
        let slots = fleet.sidebar.slots(workspace).unwrap();
        let [slot] = &slots[..] else { panic!("one slot: {slots:?}") };
        let wait = fleet.sidebar.slot_wait(workspace, &slot.key).unwrap();
        (wait.title().unwrap_or_default().to_owned(), wait.detail().unwrap_or_default())
    };
    let failed = || {
        let mut convoy = convoy("c1", "wheelhouse", "coder", "Failed");
        convoy["status.message"] = json!("codex exited before it was ready");
        convoy
    };
    let said = ("This crew failed".to_owned(), "codex exited before it was ready".to_owned());

    let mut fleet = crewed();
    let subject = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &subject);
    assert_eq!(words(&fleet, workspace), Default::default(), "one still coming keeps the terminal's own words");
    fleet.upsert("agent_session", json!(["feta", "s1"]), session("s1", "c1", "coder", "Ended"));
    let (title, detail) = words(&fleet, workspace);
    assert_eq!(title, "This session has ended", "its convoy may launch another");
    assert!(!detail.contains("connect"), "{detail}");
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    assert_eq!(words(&fleet, workspace).0, "This session has ended", "and still has while its fleet is out of reach");
    fleet.sidebar.set_provider_stale(PROVIDER, false);
    fleet.upsert("convoys", json!(["c1"]), failed());
    assert_eq!(words(&fleet, workspace), said);

    // One that failed before it had a session.
    let mut fleet = Fleet::new();
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![failed()]);
    let subject = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let workspace = open(&mut fleet, &subject);
    assert_eq!(words(&fleet, workspace), said);
    fleet.upsert("convoys", json!(["c1"]), convoy("c1", "wheelhouse", "coder", "Landed"));
    assert_eq!(words(&fleet, workspace).0, "This crew has finished");
    fleet.sidebar.set_provider_stale(PROVIDER, true);
    assert_eq!(words(&fleet, workspace).0, "This crew has finished", "and still has while its fleet is out of reach");
}
