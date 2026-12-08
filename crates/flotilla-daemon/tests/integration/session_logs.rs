//! A terminal crew's AgentSession is identified with the thread its harness's hooks report, as a
//! feeder's is with the thread its feeder declares: the key its transcript ships under.

use flotilla_daemon_testkit::daemon::TestDaemon;

use crate::{host_direct_kind, lines, logged};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, table::Row, AgentEventType, AgentHarness, AgentHookTerminalRef, CommandAction};
use flotilla_resources::{ResourceObject, TerminalSession, CONVOY_LABEL};

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// The transcript of `harness`'s `thread` as the store holds it, once some of it has shipped:
/// waited for in virtual time.
async fn shipped(daemon: &TestDaemon, harness: &str, thread: &str) -> String {
    for _ in 0..600 {
        if let Ok(generations) = daemon.session_log(harness, thread).await {
            if let Some(generation) = generations.first().filter(|generation| !generation.bytes.is_empty()) {
                return String::from_utf8(generation.bytes.clone()).expect("a transcript is text");
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    panic!("nothing of {thread} shipped: {:?}", daemon.session_log(harness, thread).await);
}

// A terminal crew's Claude Code hooks report its session id: its AgentSession is identified with
// the harness and that thread. A clear starts a new session, whose id the next hooks report: the
// AgentSession is identified with that thread instead.
#[tokio::test(start_paused = true)]
async fn a_terminal_crews_hooks_identify_its_session_with_their_thread() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // A clear comes between turns: until its stalled turn stops, the crew's Claude Code still
    // reports its first session in every hook.
    let session = daemon
        .wait_row("the crew's turn stopped", "agent_session", "", |row| {
            text(row, "convoy") == convoy && text(row, "activity_cause") == "Stop"
        })
        .await;
    let name = text(&session, "resource.name").to_owned();
    // The dummy crew's Claude Code reports its crew id, in the characters a session id has.
    let reported: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    assert_eq!((text(&session, "harness"), text(&session, "thread_id")), ("claude-code", reported.as_str()));

    let terminal = daemon
        .wait("the crew's terminal", |terminal: &ResourceObject<TerminalSession>| {
            terminal.metadata.labels.get(CONVOY_LABEL) == Some(&convoy)
        })
        .await;
    let cleared = "5f0c2a9e-1b7d-4c3a-9e8f-0a1b2c3d4e5f";
    let payload = serde_json::json!({ "session_id": cleared, "source": "clear" }).to_string();
    let terminal = AgentHookTerminalRef { namespace: terminal.metadata.namespace.clone(), session_name: terminal.metadata.name.clone() };
    let event = flotilla_agent::hook_event("claude-code", "session-start", payload.as_bytes(), Some(terminal), None).expect("a hook");
    assert_eq!((event.harness.clone(), event.event_type.clone()), (AgentHarness::ClaudeCode, AgentEventType::Started));
    daemon.agent_hook(event).await;
    daemon
        .wait_row("the session identified with the cleared session's thread", "agent_session", "", |row| {
            text(row, "resource.name") == name && text(row, "thread_id") == cleared
        })
        .await;
}

// The shipper says it started, naming its store, and says once that a crew whose AgentSession
// names no harness or thread yet waits for its first hook: a later pass over the running crews
// says nothing more of it.
#[tokio::test(start_paused = true)]
async fn the_shipper_says_it_started_and_once_that_a_crew_waits_for_its_first_hook() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    // Claude Code takes a minute to start its session: until then its hooks name no thread.
    let daemon = TestDaemon::builder().session_log_store(true).agent("session_start_delay_ms = 60_000").start().await;
    logged(&logs, &["session log shipper started", flotilla_daemon_testkit::daemon::SESSION_LOG_STORE]).await;

    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let session = daemon.wait_row("the crew's AgentSession", "agent_session", "", |row| text(row, "convoy") == convoy).await;
    let launch = text(&session, "resource.name").to_owned();
    let waiting = ["waiting for the first hook", launch.as_str()];
    logged(&logs, &waiting).await;

    // Another crew's launch is another pass over the running crews.
    let other = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let other = daemon.wait_row("the other crew's AgentSession", "agent_session", "", |row| text(row, "convoy") == other).await;
    logged(&logs, &["waiting for the first hook", text(&other, "resource.name")]).await;
    assert_eq!(lines(&logs, &waiting), 1, "{}", logs.text());

    let identified = daemon
        .wait_row("the crew's hooks name its thread", "agent_session", "", |row| {
            text(row, "resource.name") == launch && !text(row, "thread_id").is_empty()
        })
        .await;
    let transcript = shipped(&daemon, "claude-code", text(&identified, "thread_id")).await;
    assert!(transcript.contains(r#""type":"session-start""#), "{transcript}");
    assert_eq!(lines(&logs, &waiting), 1, "{}", logs.text());
}

// A host-direct terminal crew with no bound account runs its Claude Code in the home its host
// gives it, and its launch records that home: its transcript ships from there.
#[tokio::test(start_paused = true)]
async fn a_host_direct_crew_ships_its_transcript_from_the_home_it_ran_with() {
    let daemon = TestDaemon::builder().host_direct(true).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;
    let identified = daemon
        .wait_row("the crew's hooks name its thread", "agent_session", "", |row| {
            text(row, "convoy") == convoy && !text(row, "thread_id").is_empty()
        })
        .await;
    let thread = text(&identified, "thread_id");
    let transcript = shipped(&daemon, "claude-code", thread).await;
    let first: serde_json::Value = serde_json::from_str(transcript.lines().next().expect("a line")).expect("a JSON line");
    assert_eq!((first["type"].as_str(), first["sessionId"].as_str()), (Some("session-start"), Some(thread)));
}

// A feeder on a dummy vessel (#4632) ships its thread's transcript from the home its launch
// recorded, by the session log of the harness version its placement observed: the stream is listed
// in `session_logs`, and the store holds the transcript from its start through the brief's run.
#[tokio::test(start_paused = true)]
async fn a_feeder_on_a_dummy_vessel_ships_its_transcript() {
    let daemon = TestDaemon::builder().session_log_store(true).start().await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("fed", CrewMix::Coder.workflow_name(), DUMMY_FEEDER_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "the feeder convoy was refused: {started:?}");
    let identified = daemon
        .wait_row("the feeder's session identified with its thread", "agent_session", "", |row| {
            text(row, "harness") == "dummy" && !text(row, "thread_id").is_empty()
        })
        .await;
    let thread = text(&identified, "thread_id").to_owned();

    let listed = daemon.wait_row("the feeder's stream listed", "session_logs", "", |row| text(row, "thread") == thread).await;
    assert_eq!(text(&listed, "harness"), "dummy");
    let transcript = shipped(&daemon, "dummy", &thread).await;
    let entries: Vec<serde_json::Value> = transcript.lines().map(|line| serde_json::from_str(line).expect("a JSON line")).collect();
    assert_eq!(entries[0]["type"], "session-start", "{transcript}");
    assert!(entries.iter().any(|line| line["type"] == "user"), "the brief's run: {transcript}");
}
