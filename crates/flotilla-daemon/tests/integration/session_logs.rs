//! A terminal crew's AgentSession is identified with the thread its harness's hooks report, as a
//! feeder's is with the thread its feeder declares: the key its transcript ships under.

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, AgentEventType, AgentHarness, AgentHookTerminalRef};
use flotilla_resources::{ResourceObject, TerminalSession, CONVOY_LABEL};

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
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

/// Waits, in virtual time, until `logs` holds a line containing each of `parts`.
async fn logged(logs: &flotilla_log_testkit::Logs, parts: &[&str]) {
    for _ in 0..600 {
        if lines(logs, parts) > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    panic!("no line with {parts:?}: {}", logs.text());
}

fn lines(logs: &flotilla_log_testkit::Logs, parts: &[&str]) -> usize {
    logs.lines().iter().filter(|line| parts.iter().all(|part| line.contains(part))).count()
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

    daemon
        .wait_row("the crew's hooks name its thread", "agent_session", "", |row| {
            text(row, "resource.name") == launch && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!(lines(&logs, &waiting), 1, "{}", logs.text());
}
