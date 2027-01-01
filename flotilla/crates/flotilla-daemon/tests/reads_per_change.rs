//! What the whole daemon reads for one change to one terminal (#6148): as much with 30 crews as with
//! 3, and nothing for a tool that only prints. The counts are this process's, so the test has a
//! binary of its own.

use std::{collections::BTreeMap, future::Future, time::Duration};

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, DUMMY_PRINTS, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{
    table::Row, AgentEventType, AgentHarness, AgentHookEvent, AgentHookTerminalRef, AttachableId, CommandAction, CommandValue,
};
use flotilla_resources::{CrewSource, CrewSpec, StallNudgePolicy, SupervisionTarget, WorkflowTemplate, TASK_WORKFLOW};
use flotilla_schema::reads::{callers, counts_since, ReadCounts};

const WORKFLOW: &str = "asks-beside-a-tool";

fn text<'a>(row: &'a Row, field: &str) -> &'a str {
    row.get(field).and_then(|value| value.as_str()).unwrap_or_default()
}

/// A fleet of `crews` convoys, each an agent that asked a question nobody answers, its stall waiting
/// for a person, beside a tool that prints.
async fn fleet(crews: usize) -> TestDaemon {
    // No resync falls in the test: what is read is read for a change.
    let fleet = TestDaemon::builder().resync(Duration::from_secs(7 * 24 * 60 * 60)).start().await;
    let mut workflow = fleet.get::<WorkflowTemplate>(TASK_WORKFLOW).await.expect("the task workflow").spec;
    workflow.supervision = Some(vec![SupervisionTarget::Address { address: "person:operator".into() }]);
    workflow.stall_nudges.insert("work/worker".into(), StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(60).build());
    let source = CrewSource::Tool { command: DUMMY_PRINTS.into() };
    workflow.vessels[0].crew.push(CrewSpec::builder().role("tool".into()).source(source).build());
    fleet.apply::<WorkflowTemplate>(WORKFLOW, workflow).await;
    for n in 0..crews {
        let mut start = catalog::dispatch(&format!("asks-{n}"), WORKFLOW, DUMMY_FULFILMENT_KIND);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.instruction = Some(format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} reporter ask=Which-way?"));
        intent.agent_overrides = vec![DUMMY_AGENT_ADAPTER.parse().expect("the dummy adapter")];
        let started = fleet.execute(start).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {n}: {started:?}");
    }
    for _ in 0..3600 {
        if fleet.convoys().iter().filter(|convoy| convoy.stalled().is_some()).count() == crews {
            return fleet;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{crews} crews did not all stall: {:#?}", fleet.convoys().iter().map(|convoy| convoy.stalled().cloned()).collect::<Vec<_>>());
}

/// What reads on a timer of its own, whatever changed.
const TIMED: [&str; 2] = ["host heartbeat", "observation sweep"];

/// The daemon's controllers, each counted for itself.
const CONTROLLERS: [&str; 14] = [
    "Convoy",
    "Message",
    "SupervisorTurns",
    "CredentialDelivery",
    "AccountBinding",
    "Repository",
    "engine AccessDelivery",
    "engine Checkout",
    "engine Clone",
    "engine Environment",
    "engine ImageBuild",
    "engine Process",
    "engine TerminalSession",
    "engine Vessel",
];

/// All that has been read so far, by who read it.
fn read(fleet: &TestDaemon) -> BTreeMap<String, ReadCounts> {
    let mut by = callers();
    by.retain(|reader, _| !TIMED.contains(&reader.as_str()));
    for controller in CONTROLLERS {
        by.insert(format!("{controller} controller"), fleet.loop_reads(controller));
    }
    by
}

/// The records each reader reads in the two minutes from `change`, by kind.
async fn reads_for(fleet: &TestDaemon, change: impl Future<Output = ()>) -> BTreeMap<String, BTreeMap<String, u64>> {
    tokio::time::sleep(Duration::from_secs(120)).await;
    let before = read(fleet);
    change.await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let none = ReadCounts::new();
    let made = read(fleet).into_iter().map(|(reader, counts)| {
        let made = counts_since(&counts, before.get(&reader).unwrap_or(&none)).into_iter();
        (reader, made.map(|(kind, reads)| (kind, reads.keyed + reads.index + reads.whole_kind + reads.rows)).collect())
    });
    made.filter(|(_, reads): &(_, BTreeMap<_, _>)| reads.values().any(|reads| *reads > 0)).collect()
}

/// The agent in terminal session `session` reports `event`, as its harness's hook does.
async fn agent(fleet: &TestDaemon, session: &str, hook: &str, event: AgentEventType) {
    let terminal = AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: session.to_owned() };
    let event = AgentHookEvent::builder()
        .attachable_id(AttachableId::new(format!("terminal:{}/{}", terminal.namespace, terminal.session_name)))
        .harness(AgentHarness::ClaudeCode)
        .hook_event(hook.into())
        .event_type(event)
        .terminal(terminal)
        .build();
    fleet.agent_hook(event).await;
}

// Behaviour (#6148): a change to one agent is read for by what depends on that agent alone, so it costs
// the same however many crews run and however many of them wait for a person. So does a convoy's own
// change that no other's stall turns on. A tool that prints each second costs nothing.
#[tokio::test(start_paused = true)]
async fn one_terminals_change_costs_the_same_however_many_crews_run() {
    let mut costs = Vec::new();
    for crews in [3, 30] {
        let fleet = fleet(crews).await;
        let printed = fleet.counts().screens_changed;
        let printing = reads_for(&fleet, async {}).await;
        assert!(fleet.counts().screens_changed > printed + 200 * crews as u64, "the tools print");
        assert_eq!(printing, BTreeMap::new(), "{crews} tools that print are read for");
        let agents = fleet.wait_row("an agent's session", "terminal_session", "", |row| text(row, "role") == "worker").await;
        let session = text(&agents, "launch_of");
        let asks = reads_for(&fleet, agent(&fleet, session, "PermissionRequest", AgentEventType::WaitingForPermission)).await;
        let works = reads_for(&fleet, agent(&fleet, session, "UserPromptSubmit", AgentEventType::Active)).await;
        // What judges the stalls is all this asks of a convoy's own change: others probe every branch.
        let mut renamed = reads_for(&fleet, async {
            let (namespace, name) = (Some(NAMESPACE.to_owned()), text(&agents, "convoy").to_owned());
            let renamed = fleet.execute(CommandAction::ConvoyRename { namespace, name, title: "Still asking".into() }).await;
            assert!(!matches!(renamed, CommandValue::Error { .. }), "{renamed:?}");
        })
        .await;
        renamed.retain(|reader, _| reader == "Convoy controller");
        println!("{crews}: asks {asks:?}\n{crews}: works {works:?}\n{crews}: renamed {renamed:?}");
        costs.push([asks, works, renamed]);
    }
    let [few, many] = &costs[..] else { unreachable!("two fleets") };
    assert!(few.iter().all(|reads| !reads.is_empty()), "each change is read for: {few:?}");
    let total = |reads: &BTreeMap<String, BTreeMap<String, u64>>| reads.values().flat_map(BTreeMap::values).sum::<u64>();
    // How commits fall together moves a count a little, at either size: a pass reads for one or for
    // several, and a rename makes several. Judging each of the 27 crews more is over 1,000 reads.
    for ((few, many), may_grow) in few.iter().zip(many).zip([10, 10, 300]) {
        assert!(total(many) <= total(few) + may_grow, "the reads grow with the crews: {few:#?}\n{many:#?}");
    }
}
