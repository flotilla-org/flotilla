//! Work given to a crew around its completion claim: the claim covers only what the crew had been
//! given when it made it, so a convoy lands after the rest is done, or tells who sent it.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{dispatch, CrewMix, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{AgentHookTerminalRef, CommandAction, CommandValue, CrewCommandContext};
use flotilla_resources::{
    promises::{PromiseKind, PromiseState},
    ConvoyPhase, TASK_WORKFLOW,
};

use crate::{message_delivery::operator_message, person_push::person_inbox, text};

/// Turns of a minute, their start and end reported as a harness's hooks do.
const MINUTE_TURNS: &str = "turn_delay_ms = 60_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";

/// A convoy whose one worker did nothing with its brief and waits, idle, for a turn.
struct Waiting {
    convoy: String,
    worker: CrewCommandContext,
}

impl Waiting {
    async fn start(daemon: &TestDaemon, name: &str) -> Self {
        Self::start_as(daemon, name, DUMMY_FULFILMENT_KIND, "code=dummy:tui").await
    }

    async fn start_as(daemon: &TestDaemon, name: &str, kind: &str, choice: &str) -> Self {
        let mut start = dispatch(name, TASK_WORKFLOW, kind);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.agent_overrides = vec![choice.parse().expect("the dummy harness")];
        intent.instruction = Some(format!("Wait to be told.\n{SCRIPT_LINE_PREFIX} supervisor"));
        let started = daemon.execute(start).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = daemon.convoy_of(name).launch.name;
        let idle = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && text(row, "activity") == "Idle";
        let row = daemon.wait_row("the worker idle after its brief", "agent_session", "", idle).await;
        let worker = CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(convoy.clone()),
            vessel_ref: Some(text(&row, "vessel").to_owned()),
            role: Some("worker".into()),
            ..Default::default()
        };
        Self { convoy, worker }
    }

    async fn claims(&self, daemon: &TestDaemon) {
        let claim = CommandAction::CrewComplete { context: self.worker.clone(), message: None, disposition: None };
        assert_eq!(daemon.execute(claim).await, CommandValue::Ok);
    }
}

async fn resume(daemon: &TestDaemon, convoy: &str, prompt: &str) -> CommandValue {
    let resume = CommandAction::ConvoyResume {
        namespace: None,
        name: convoy.into(),
        prompt: prompt.into(),
        vessel: None,
        role: None,
        reopen: false,
        invocation: None,
    };
    daemon.execute(resume).await
}

async fn given(daemon: &TestDaemon, convoy: &str, prompt: &str) {
    let resumed = resume(daemon, convoy, prompt).await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "{prompt}: {resumed:?}");
}

/// Sends the crew message `name`, beside any other that waits: a resume supersedes the one before.
async fn sent(daemon: &TestDaemon, convoy: &str, name: &str, body: &str) {
    let project = flotilla_address::Address::project(flotilla_dummy_fleet::catalog::FLEET_PROJECT).expect("the fleet project");
    let seat = flotilla_resources::convoy::engine::seat_address(&project, convoy, "worker").expect("the seat");
    let mut document = operator_message(name, &seat.to_string());
    document["spec"]["body"] = body.into();
    let sent = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(sent, CommandValue::Error { .. }), "{name}: {sent:?}");
}

fn phase(daemon: &TestDaemon, convoy: &str) -> ConvoyPhase {
    daemon.convoy(convoy).expect("the convoy").phase
}

/// Whether the crew took up the message whose text is `prompt`.
async fn taken_up(daemon: &TestDaemon, prompt: &str) -> bool {
    let messages = daemon.rows("message", "").await;
    let row = messages.iter().find(|row| row.get("body").is_some_and(|body| body.to_string().contains(prompt)));
    !text(row.unwrap_or_else(|| panic!("{prompt} was sent: {messages:?}")), "receiver_id").is_empty()
}

/// Asserts that `convoy` lands, and only once its crew has taken `prompt` up and worked on it for
/// `turn` seconds from now.
async fn lands_after(daemon: &TestDaemon, convoy: &str, prompt: &str, turn: u32) {
    let mut worked = 0;
    for _ in 0..600 {
        if phase(daemon, convoy) == ConvoyPhase::Landed {
            assert!(worked + 2 >= turn, "{prompt}: it landed {worked} s into the turn that took this up");
            return;
        }
        worked += u32::from(taken_up(daemon, prompt).await);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{prompt}: the convoy is still {:?}", phase(daemon, convoy));
}

// Behaviour (#5986): work given to a crew just before its completion claim, which waits behind the
// turn under way as the claim is recorded, is taken up and done before the convoy lands. So is work
// given to an idle crew, typed to it but not yet taken up.
#[tokio::test(start_paused = true)]
async fn work_given_just_before_a_claim_is_done_before_the_convoy_lands() {
    for busy in [true, false] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "late").await;
        if busy {
            given(&daemon, &crew.convoy, "The first job.").await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        given(&daemon, &crew.convoy, "One job more.").await;
        assert!(!taken_up(&daemon, "One job more.").await, "busy {busy}: it waits as the crew claims");
        crew.claims(&daemon).await;
        lands_after(&daemon, &crew.convoy, "One job more.", 60).await;
    }
}

// Behaviour (#5986): a claim covers what its crew had already taken up, so a convoy lands on it though the turn
// goes on.
#[tokio::test(start_paused = true)]
async fn a_claim_covers_the_work_of_the_turn_it_is_made_in() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
    let crew = Waiting::start(&daemon, "prompt").await;
    given(&daemon, &crew.convoy, "The only job.").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(taken_up(&daemon, "The only job.").await);
    crew.claims(&daemon).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(phase(&daemon, &crew.convoy), ConvoyPhase::Landed);
}

// Behaviour (#5986): work given between a crew's claim and its convoy's landing is done before it lands, though the
// change request that claims it merges meanwhile.
#[tokio::test(start_paused = true)]
async fn work_given_between_the_claim_and_the_landing_is_done_before_the_convoy_lands() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).change_request("merge_after_ms = 90_000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let promised = |state| {
        daemon.convoy(&convoy).expect("the convoy").promises().any(|promise| promise.kind == PromiseKind::Pr && promise.state == state)
    };
    while !promised(PromiseState::Submitted) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    // It merges in the middle of the turn that takes this up.
    tokio::time::sleep(Duration::from_secs(60)).await;
    given(&daemon, &convoy, "One job more.").await;
    tokio::time::sleep(Duration::from_secs(45)).await;
    assert!(promised(PromiseState::Kept), "the change request has merged");
    assert!(taken_up(&daemon, "One job more.").await);
    assert!(!phase(&daemon, &convoy).is_terminal(), "the crew is still at work on it");
    lands_after(&daemon, &convoy, "One job more.", 15).await;
}

// Behaviour (#6055): a feeder that takes a message up and finishes it within one read of its thread has done it, so
// the convoy whose crew then claims lands.
#[tokio::test(start_paused = true)]
async fn a_message_a_feeder_finished_within_one_read_holds_no_landing() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let crew = Waiting::start_as(&daemon, "quick", DUMMY_FEEDER_FULFILMENT_KIND, "code=dummy:feeder").await;
    given(&daemon, &crew.convoy, "One job more.").await;
    crew.claims(&daemon).await;
    lands_after(&daemon, &crew.convoy, "One job more.", 0).await;
    assert!(taken_up(&daemon, "One job more.").await);
}

/// Longer than a notice quotes.
fn long(work: &str) -> String {
    format!("{work}\n\nWhy: {}\nand that is the end of {work}", "it matters, ".repeat(40))
}

// Behaviour (#5986): a convoy that ends with work its crew never took up, whether an operator ends or
// abandons it or its vessel is lost after the crew's claim, tells who sent it, once, with the whole text. More work is then
// refused, saying why.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_ends_with_work_untaken_tells_who_sent_it() {
    for way in ["ended", "abandoned", "lost"] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "ending").await;
        given(&daemon, &crew.convoy, "The first job.").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let work = long("One job more.");
        given(&daemon, &crew.convoy, &work).await;
        let (namespace, name, reason) = (Some(NAMESPACE.into()), crew.convoy.clone(), "not wanted".to_owned());
        match way {
            "ended" => {
                assert_eq!(daemon.execute(CommandAction::ConvoyEnd { namespace, name, reason: Some(reason) }).await, CommandValue::Ok)
            }
            "abandoned" => {
                let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace, name, reason }).await;
                assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
            }
            // Lost before the claim, it is replaced, and the replacement takes the work up.
            _ => {
                crew.claims(&daemon).await;
                let sessions = daemon.rows("terminal_session", "").await;
                assert!(daemon.vendor().vanish(text(&sessions[0], "environment")));
            }
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(phase(&daemon, &crew.convoy).is_terminal(), "{way}: {:?}", phase(&daemon, &crew.convoy));
        let waiting = person_inbox(&daemon).await;
        let told: Vec<_> = waiting.iter().filter(|item| item.body.contains("did not take up your message")).collect();
        assert_eq!(told.len(), 1, "{way}: {waiting:?}");
        assert!(told[0].body.contains(&work), "{way}: {}", told[0].body);

        let refused = resume(&daemon, &crew.convoy, "Another.").await;
        let CommandValue::Error { message } = &refused else { panic!("{way}: {refused:?}") };
        assert!(message.contains("cannot accept a brief"), "{way}: {message}");
    }
}

// Behaviour (#5986): a crew whose message another convoy ended without taking up is told in a turn.
#[tokio::test(start_paused = true)]
async fn a_crew_is_told_of_its_message_that_a_convoy_ended_without_taking_up() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
    let sender = Waiting::start(&daemon, "asking").await;
    let crew = Waiting::start(&daemon, "ending").await;
    given(&daemon, &crew.convoy, "The first job.").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let project = flotilla_address::Address::project(flotilla_dummy_fleet::catalog::FLEET_PROJECT).expect("the fleet project");
    let seat = |convoy: &str| flotilla_resources::convoy::engine::seat_address(&project, convoy, "worker").expect("the seat").to_string();
    let mut document = operator_message("from-a-crew", &seat(&crew.convoy));
    document["spec"]["sender"] = seat(&sender.convoy).into();
    document["spec"]["relation"] = "peer".into();
    document["spec"]["body"] = "A peer's request.".into();
    document["spec"].as_object_mut().expect("a spec").remove("principal");
    let sent = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    let end = CommandAction::ConvoyEnd { namespace: Some(NAMESPACE.into()), name: crew.convoy.clone(), reason: Some("not wanted".into()) };
    assert_eq!(daemon.execute(end).await, CommandValue::Ok);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let messages = daemon.rows("message", "").await;
    let told = |row: &&flotilla_protocol::table::Row| {
        text(row, "inbox") == seat(&sender.convoy) && row.get("body").is_some_and(|body| body.to_string().contains("A peer's request."))
    };
    let told: Vec<_> = messages.iter().filter(told).collect();
    assert_eq!(told.len(), 1, "{messages:?}");
    assert!(!text(told[0], "receiver_id").is_empty(), "the crew takes it up as a turn");
}

/// How far work given to a crew had got as its convoy was ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    Sent,
    Typed,
    /// The harness's hook has reported the prompt.
    Reported,
}

// Behaviour (#5986): who sent work to a crew as its convoy was ended is told that it was not taken up only where it
// was not, and never where the harness reported the prompt before it was stopped.
#[tokio::test(start_paused = true)]
async fn work_given_as_its_convoy_ends_is_either_taken_up_or_told_of() {
    for got in [Got::Sent, Got::Typed, Got::Reported] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "ending").await;
        let turns = daemon.counts().turns_received;
        given(&daemon, &crew.convoy, "One job more.").await;
        match got {
            Got::Sent => {}
            Got::Typed => {
                while daemon.counts().turns_received == turns {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            Got::Reported => {
                let reported = |row: &flotilla_protocol::table::Row| {
                    text(row, "convoy") == crew.convoy && text(row, "activity_cause") == "UserPromptSubmit"
                };
                daemon.wait_row("the prompt reported", "agent_session", "", reported).await;
            }
        }
        let end = CommandAction::ConvoyEnd { namespace: Some(NAMESPACE.into()), name: crew.convoy.clone(), reason: None };
        assert_eq!(daemon.execute(end).await, CommandValue::Ok);
        tokio::time::sleep(Duration::from_secs(600)).await;
        let waiting = person_inbox(&daemon).await;
        let told = waiting.iter().filter(|item| item.body.contains("did not take up your message")).count();
        let received = taken_up(&daemon, "One job more.").await;
        assert_eq!(told, usize::from(!received), "{got:?}, received {received}: {waiting:?}");
        assert!(received || got != Got::Reported, "the harness had it");
    }
}

/// What Claude Code 2.1.354 did with two messages typed behind a turn that called no tool.
fn taken_up_at_turn_end() -> Vec<serde_json::Value> {
    let recording = include_str!("../../../flotilla-connector-claude-code/tests/fixtures/prompts-2.1.354.json");
    let recording: serde_json::Value = serde_json::from_str(recording).expect("a recording");
    recording["scenarios"]["taken_up_at_turn_end"].as_array().expect("the scenario").clone()
}

/// A crew whose Claude Code does what a recording says it did, its hooks and its transcript's lines
/// each as recorded.
struct Recorded<'a> {
    daemon: &'a TestDaemon,
    terminal: AgentHookTerminalRef,
    thread: String,
    events: std::vec::IntoIter<serde_json::Value>,
    /// When each prompt that waits was queued: the line that shows it taken up says so.
    queued: std::collections::VecDeque<i64>,
}

impl<'a> Recorded<'a> {
    async fn of(daemon: &'a TestDaemon, convoy: &str, events: Vec<serde_json::Value>) -> Self {
        let session = daemon.wait_row("the crew's session", "agent_session", "", |row| text(row, "convoy") == convoy).await;
        let terminal = crate::crew_terminal(daemon, convoy, "worker").await;
        Self {
            daemon,
            terminal: AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: text(&terminal, "launch_of").to_owned() },
            thread: text(&session, "thread_id").to_owned(),
            events: events.into_iter(),
            queued: Default::default(),
        }
    }

    /// Plays on through the next hook, queue operation or prompt that is `what`.
    async fn play_through(&mut self, what: &str) {
        loop {
            let event = self.events.next().unwrap_or_else(|| panic!("no {what} is left in the recording"));
            let played = if event["hook"].is_object() { self.hook(&event["hook"]).await } else { self.write(&event["line"]) };
            // Long enough for what was played to be heard.
            tokio::time::sleep(Duration::from_secs(1)).await;
            if played == what {
                return;
            }
        }
    }

    async fn hook(&self, payload: &serde_json::Value) -> String {
        let name = payload["hook_event_name"].as_str().expect("a hook").to_owned();
        let kebab = name.char_indices().map(|(at, c)| if at > 0 && c.is_uppercase() { format!("-{c}") } else { c.into() });
        let event = kebab.collect::<String>().to_lowercase();
        let mut payload = payload.clone();
        payload["session_id"] = self.thread.as_str().into();
        let payload = payload.to_string();
        let event = flotilla_agent::hook_event("claude-code", &event, payload.as_bytes(), Some(self.terminal.clone()), None);
        self.daemon.agent_hook(event.expect("a hook Flotilla reads")).await;
        name
    }

    fn write(&mut self, line: &serde_json::Value) -> String {
        let mut line = line.clone();
        let now = flotilla_resources::clock::now();
        line["timestamp"] = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true).into();
        if line["operation"] == "enqueue" {
            self.queued.push_back(now.timestamp_millis());
        }
        if line["sentAtMs"].is_i64() {
            line["sentAtMs"] = self.queued.pop_front().expect("a queued prompt").into();
        }
        let (environment, path) = self.daemon.vendor().find(&format!("{}.jsonl", self.thread)).expect("the crew's transcript");
        assert!(self.daemon.vendor().append(&environment, &path, &format!("{line}\n")));
        let what = line["operation"].as_str().or(line["promptSource"].as_str()).or(line["type"].as_str());
        what.expect("a line's type").to_owned()
    }
}

// Behaviour (#6048): Claude Code takes messages that waited behind a turn that calls no more tools up as
// that turn ends, and no hook tells of the turn it gives them. The convoy whose crew had claimed lands once that turn
// ends, not before.
#[tokio::test(start_paused = true)]
async fn work_taken_up_at_the_end_of_a_turn_without_tools_is_done_before_the_convoy_lands() {
    // The crew's own script does nothing with what is typed: the recording says what its harness does.
    let daemon = TestDaemon::builder().agent("dropped_turns = 100").start().await;
    let crew = Waiting::start(&daemon, "toolless").await;
    let mut harness = Recorded::of(&daemon, &crew.convoy, taken_up_at_turn_end()).await;
    given(&daemon, &crew.convoy, "Turn B. TALK[5]").await;
    harness.play_through("UserPromptSubmit").await;
    assert!(taken_up(&daemon, "Turn B.").await);
    for (name, message) in [("third", "Waiting message 3."), ("fourth", "Waiting message 4.")] {
        sent(&daemon, &crew.convoy, name, message).await;
        harness.play_through("enqueue").await;
        assert!(!taken_up(&daemon, message).await, "{message} waits behind the turn");
    }
    crew.claims(&daemon).await;
    harness.play_through("Stop").await;
    assert!(!phase(&daemon, &crew.convoy).is_terminal(), "the messages still wait");

    for message in ["Waiting message 3.", "Waiting message 4."] {
        harness.play_through("queued").await;
        assert!(!phase(&daemon, &crew.convoy).is_terminal(), "it landed as the crew took up {message}");
        assert!(taken_up(&daemon, message).await, "{message} is taken up");
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!phase(&daemon, &crew.convoy).is_terminal(), "the crew is at work on them");

    harness.play_through("Stop").await;
    assert_eq!(phase(&daemon, &crew.convoy), ConvoyPhase::Landed, "it lands as the turn that handled them ends");
}

// Behaviour (#6048): Claude Code may write the line that shows a message taken up only after the hook that ends the
// turn it was given: the convoy then lands as the line is read, that turn being over.
#[tokio::test(start_paused = true)]
async fn a_turn_heard_to_end_before_its_message_is_seen_taken_up_holds_no_landing() {
    let mut events = taken_up_at_turn_end();
    events.retain(|event| !event.to_string().contains("Waiting message 3."));
    let ends = events.pop().expect("the last event");
    assert_eq!(ends["hook"]["hook_event_name"], "Stop");
    let shown = events.iter().position(|event| event["line"]["promptSource"] == "queued").expect("the message taken up");
    events.insert(shown, ends);

    let daemon = TestDaemon::builder().agent("dropped_turns = 100").start().await;
    let crew = Waiting::start(&daemon, "toolless").await;
    let mut harness = Recorded::of(&daemon, &crew.convoy, events).await;
    given(&daemon, &crew.convoy, "Turn B. TALK[5]").await;
    harness.play_through("UserPromptSubmit").await;
    sent(&daemon, &crew.convoy, "fourth", "Waiting message 4.").await;
    harness.play_through("enqueue").await;
    crew.claims(&daemon).await;
    harness.play_through("Stop").await;
    harness.play_through("Stop").await;
    assert!(!phase(&daemon, &crew.convoy).is_terminal(), "nothing shows the message taken up");
    harness.play_through("queued").await;
    assert!(taken_up(&daemon, "Waiting message 4.").await);
    assert_eq!(phase(&daemon, &crew.convoy), ConvoyPhase::Landed);
}

// Behaviour (#6051, #6048): a message taken up after a restart ends no permission prompt that was open
// before it: the inbox goes on saying what a helper asks. Once that is answered the message is known to
// be received, and is not typed again.
#[tokio::test(start_paused = true)]
async fn a_message_taken_up_after_a_restart_leaves_an_open_permission_prompt_told() {
    let daemon = TestDaemon::builder().agent("dropped_turns = 100").start().await;
    crate::stalls_to_people::ladder(&daemon).await;
    let convoy = crate::stalls_to_people::start(&daemon, "prompted", "supervisor").await;
    let idle = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && text(row, "activity") == "Idle";
    daemon.wait_row("the worker idle after its brief", "agent_session", "", idle).await;
    let mut harness = Recorded::of(&daemon, &convoy, taken_up_at_turn_end()).await;
    given(&daemon, &convoy, "Turn B. TALK[5]").await;
    harness.play_through("UserPromptSubmit").await;
    sent(&daemon, &convoy, "third", "Waiting message 3.").await;
    harness.play_through("enqueue").await;
    let asks = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-helper-approved.jsonl");
    let asks: Vec<_> = asks.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).expect("a recorded line")).collect();
    let recorded = |hook: &str| &asks.iter().find(|line| line["hook"] == hook).expect("a recorded hook")["payload"];
    harness.hook(recorded("PermissionRequest")).await;
    // The main agent's turn ends as the helper waits, which its end tells.
    let Recorded { terminal, thread, events, queued, .. } = harness;
    let mut events: Vec<_> = events.collect();
    let ends = events.iter_mut().find(|event| event["hook"]["hook_event_name"] == "Stop").expect("the turn's end");
    ends["hook"]["background_tasks"] = recorded("Stop")["background_tasks"].clone();
    let mut harness = Recorded { daemon: &daemon, terminal, thread, events: events.into_iter(), queued };
    harness.play_through("Stop").await;
    let told = async |daemon: &TestDaemon, when: &str| {
        let inbox = person_inbox(daemon).await;
        let asks = |item: &flotilla_protocol::PersonInboxItem| item.body.contains("asks permission for Bash: touch asked.txt");
        assert!(matches!(inbox.as_slice(), [one] if asks(one)), "{when}, the prompt is told: {inbox:#?}");
    };
    tokio::time::sleep(Duration::from_secs(60)).await;
    told(&daemon, "before the restart").await;
    let Recorded { terminal, thread, events, queued, .. } = harness;

    let daemon = daemon.restart().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    told(&daemon, "after the restart").await;
    assert!(!taken_up(&daemon, "Waiting message 3.").await);
    let mut harness = Recorded { daemon: &daemon, terminal, thread, events, queued };
    harness.play_through("queued").await;
    let typed = daemon.counts().turns_received;
    for second in 0..5 * 60 {
        told(&daemon, &format!("{second}s after the message was taken up")).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    let answer = asks.iter().skip_while(|line| line["person"].is_null()).nth(1).expect("what follows the answer");
    harness.hook(&answer["payload"]).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(person_inbox(&daemon).await.is_empty(), "the answer ends the entry");
    assert!(taken_up(&daemon, "Waiting message 3.").await);
    assert_eq!(daemon.counts().turns_received, typed, "it is typed once");
}
