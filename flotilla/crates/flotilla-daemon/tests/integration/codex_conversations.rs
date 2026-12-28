//! A Codex terminal crew's conversation as a browser reads it, through the route a Claude Code crew's
//! is read by (`crew_conversations`). Each crew's rollout is written as its Codex would write it.

use std::{path::PathBuf, time::Duration};

use conversation_events::Event;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{dispatch, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandValue};
use hyper::StatusCode;
use serde_json::{json, Value};

use crate::{
    crew_away_from_home::{away, ON_HERE},
    crew_conversations::{page, refused, Crew, Door, Viewer},
    text,
    unreadable_records::ran_codex,
};

/// Where Codex keeps the thread that `crew`'s session names, in the crew's harness home.
fn rollout(crew: &Crew) -> PathBuf {
    let home = crew.transcript.ancestors().find(|path| path.ends_with("projects")).and_then(|projects| projects.parent());
    let thread = crew.transcript.file_stem().expect("a thread").to_string_lossy();
    home.expect("a harness home").join(format!("sessions/2026/12/28/rollout-2026-12-28T06-15-36-{thread}.jsonl"))
}

fn write(host: &TestDaemon, crew: &Crew, lines: &str) {
    assert!(host.vendor().append(&crew.environment, &rollout(crew), lines), "{} is held", crew.environment);
}

fn event(payload: Value) -> String {
    format!("{}\n", json!({"timestamp": "2026-12-28T06:15:36.113Z", "type": "event_msg", "payload": payload}))
}

fn header() -> String {
    let payload = json!({"id": "t", "cwd": "/work", "history_mode": "paginated", "cli_version": "0.179.0"});
    format!("{}\n", json!({"timestamp": "2026-12-28T06:15:36.113Z", "type": "session_meta", "payload": payload}))
}

/// A turn as Codex writes it: a prompt, a command that has finished, and an answer.
fn turn(n: usize) -> String {
    let id = format!("turn-{n}");
    let item = |item: Value| event(json!({"type": "item_completed", "turn_id": id, "item": item}));
    [
        event(json!({"type": "task_started", "turn_id": id})),
        item(json!({"type": "UserMessage", "id": format!("prompt-{n}"), "content": [{"type": "text", "text": format!("Prompt {n}.")}]})),
        item(json!({"type": "CommandExecution", "id": format!("call-{n}"), "command": ["/bin/bash", "-lc", "ls"], "cwd": "/work",
            "status": "completed", "aggregated_output": "a file\n", "exit_code": 0})),
        item(json!({"type": "AgentMessage", "id": format!("answer-{n}"), "content": [{"type": "Text", "text": format!("Answer {n}.")}]})),
        event(json!({"type": "task_complete", "turn_id": id, "last_agent_message": format!("Answer {n}.")})),
    ]
    .concat()
}

/// What `events` say, in order.
fn said(events: &[Event]) -> Vec<String> {
    let said = |event: &Event| match event {
        Event::TextMessageContent(text) => Some(text.delta.clone()),
        Event::ToolCallResult(result) => Some(format!("{}: {}", result.tool_call_id, result.content.trim())),
        _ => None,
    };
    events.iter().filter_map(said).collect()
}

fn turns(turns: std::ops::Range<usize>) -> Vec<String> {
    turns.flat_map(|n| [format!("Prompt {n}."), format!("call-{n}: a file"), format!("Answer {n}.")]).collect()
}

/// `daemon` holds that `crew` finished its turn: its stand-in, which says what it is in each hook, says
/// no more.
async fn quiet(daemon: &TestDaemon, crew: &Crew) {
    let idle = |row: &Row| text(row, "resource.name") == crew.session && text(row, "activity") == "Idle";
    daemon.wait_row("the crew idle", "agent_session", "", idle).await;
}

/// What a reader of `crew`, whose rollout is not there, is told, once the restarted daemon has its
/// vessel again.
async fn before_its_rollout(door: &Door, crew: &Crew) -> String {
    for _ in 0..60 {
        let (status, why) = refused(door, crew.address.as_str(), "").await;
        if status != StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(status, StatusCode::NOT_FOUND, "{why}");
            return why;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{} cannot be read", crew.address)
}

/// The events up to the end of turn `n`, which is what the last of them say.
async fn through(viewer: &mut Viewer, n: usize) -> Vec<Event> {
    let (mut events, mut finished) = (Vec::new(), false);
    loop {
        let event = viewer.next().await.expect("the stream goes on").expect("and does not break off");
        finished |= matches!(&event, Event::RunFinished(run) if run.run_id == format!("turn-{n}"));
        let idle = matches!(&event, Event::StateSnapshot(state) if state.snapshot == "idle");
        events.push(event);
        if finished && idle {
            return events;
        }
    }
}

/// All the events of `crew` before `oldest`, `limit` items a page.
async fn earlier(door: &Door, crew: &Crew, mut oldest: u64, limit: u32) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        let mut page = page(door, &crew.address, oldest, limit).await;
        assert!(page.events.iter().all(|event| event.seq() < oldest));
        if page.events.is_empty() {
            assert_eq!(page.earlier_items, 0, "nothing is before the start");
            return all;
        }
        page.events.append(&mut all);
        (all, oldest) = (page.events, page.oldest_seq);
    }
}

#[tokio::test(start_paused = true)]
async fn a_codex_crews_conversation_is_followed_resumed_paged_and_read_once_it_has_finished() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    quiet(&daemon, &crew).await;
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    ran_codex(&dir, &crew.session);
    let daemon = stopped.start().await;
    let door = Door::of(&daemon);
    let why = before_its_rollout(&door, &crew).await;
    assert!(why.contains("has not started its conversation yet"), "its rollout comes with its first turn: {why}");
    write(&daemon, &crew, &(header() + &(0..40).map(turn).collect::<String>()));

    let mut viewer = Viewer::open(&door, &crew.address, "").await;
    let opened = through(&mut viewer, 39).await;
    let oldest = viewer.snapshot.clone().expect("it starts with a snapshot").oldest_seq;
    let mut whole = earlier(&door, &crew, oldest, 7).await;
    whole.extend(opened);
    assert_eq!(said(&whole), turns(0..40));

    // A line comes once it is whole.
    let next = turn(40);
    let (start, end) = next.split_at(next.find("Answer 40").expect("its answer"));
    write(&daemon, &crew, start);
    let mut live = Vec::new();
    while said(&live).len() < 2 {
        live.push(viewer.next().await.expect("the stream goes on").expect("and does not break off"));
    }
    write(&daemon, &crew, end);
    live.extend(through(&mut viewer, 40).await);
    write(&daemon, &crew, &turn(41));
    live.extend(through(&mut viewer, 41).await);
    assert_eq!(said(&live), turns(40..42));
    for (at, event) in live.iter().enumerate().take(live.len() - 2) {
        let mut back = Viewer::open(&door, &crew.address, &format!("?after={}", event.seq())).await;
        assert_eq!(back.snapshot, None, "it goes on from {event:?}");
        assert_eq!(said(&through(&mut back, 41).await), said(&live[at + 1..]), "after {event:?}");
    }
    assert!(Viewer::open(&door, &crew.address, "?after=5").await.snapshot.is_some(), "one from nowhere starts over");

    assert!(daemon.end_crew(&convoy, "coder"));
    assert_eq!(viewer.rest().await.1, None, "the stream closes with the session");
    daemon.wait_logged("agent_session", &crew.session, "Retired").await;
    let finished = Viewer::open(&door, &crew.address, "").await;
    let oldest = finished.snapshot.clone().expect("a snapshot").oldest_seq;
    let (rest, broke) = finished.rest().await;
    assert_eq!(broke, None);
    let mut read = earlier(&door, &crew, oldest, 7).await;
    read.extend(rest);
    let texts = |events: &[Event]| -> Vec<Event> {
        events.iter().filter(|event| matches!(event, Event::TextMessageContent(_) | Event::ToolCallResult(_))).cloned().collect()
    };
    whole.extend(live);
    assert_eq!(texts(&read), texts(&whole), "the shipped log numbers each item as the live file did");
}

#[tokio::test(start_paused = true)]
async fn a_codex_crew_on_another_host_is_followed_through_that_host() {
    let mut hosts = away().await;
    let started = hosts.there.execute(dispatch("away", CrewMix::Coder.workflow_name(), ON_HERE)).await;
    let CommandValue::ConvoyStarted { .. } = &started else { panic!("not started: {started:?}") };
    let convoy = hosts.there.convoy_of("away").launch.name;
    let crew = Crew::of(&hosts.here, &hosts.there.home(), &convoy).await;
    quiet(&hosts.here, &crew).await;
    quiet(&hosts.there, &crew).await;
    let dirs = [hosts.here.config_dir(), hosts.there.config_dir()];
    let (here, there) = (hosts.here.stop().await, hosts.there.stop().await);
    dirs.iter().for_each(|dir| ran_codex(dir, &crew.session));
    (hosts.there, hosts.here) = (there.start().await, here.start().await);

    let (here, mut there) = (Door::of(&hosts.here), Door::of(&hosts.there));
    there.relays = true;
    before_its_rollout(&there, &crew).await;
    write(&hosts.here, &crew, &(header() + &turn(0)));
    let mut viewer = Viewer::open(&there, &crew.address, "").await;
    let read = through(&mut viewer, 0).await;
    assert_eq!(said(&read), turns(0..1));
    assert_eq!(read, through(&mut Viewer::open(&here, &crew.address, "").await, 0).await);
    write(&hosts.here, &crew, &turn(1));
    assert_eq!(said(&through(&mut viewer, 1).await), turns(1..2));

    TestDaemon::cut(&hosts.here, &hosts.there).await;
    assert!(viewer.rest().await.1.is_some(), "a stream cut off does not close as one that ended");
    let (status, why) = refused(&there, crew.address.as_str(), "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{why}");
}
