//! What each running feeder's agent is doing, read from its thread's `status` document as its
//! vessel's Fearnought server serves it, and recorded on its AgentSession: running is Working, an
//! answer awaited is NeedsInput, idle is Idle, idle after a cancelled run is Interrupted, and idle
//! after a run that failed carries the harness's own notice of why, as a terminal's `StopFailure`
//! hook does (#4906). Feeders run no hooks; the thread says all of what those report: a prompt
//! taken up, a tool called, a turn ended. It also serves what its harness reports of the account's
//! usage windows (#5045), which is recorded as telemetry.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use conversation_events::{
    Event, Outcome, Role, RunError, RunFinished, StateSnapshot, STATUS, STATUS_IDLE, STATUS_REQUIRES_ACTION, STATUS_RUNNING,
};
use fearnought_client::{Connection, Endpoint, Route, Update, Watch};
use flotilla_resources::{agent_activity::ProgressFacts, feeder_records::FeederRecord, lifecycle_reads::RecordChange};
use flotilla_schema::Timestamp;
use flotilla_state_machines::machines::agent_session::{Activity, ObservedStop};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::JoinHandle,
};
use tracing::{debug, warn};

use flotilla_store::load_metrics::{attributed, caller};

use super::{environment_waits::EnvironmentWaits, fearnought::server_socket, feeder_runs::Reading, state::ControllerRuntimeState};

/// The cause an activity read from a feeder's thread is recorded with.
pub(super) const FEARNOUGHT_CAUSE: &str = "fearnought";

/// The state document a feeder publishes its harness's account usage report in, as the harness
/// wrote it: the Codex feeder's `account/rateLimits/read` result or `account/rateLimits/updated`
/// params (#5045), or the Claude feeder's `rate_limit_info`.
pub(super) const RATE_LIMITS: &str = "rate-limits";

/// The usage windows `event` reports, if it is the rate-limits document of a feeder for `harness`.
fn usage(event: &Event, harness: &str) -> Option<Vec<flotilla_protocol::UsageWindowReport>> {
    match event {
        Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == RATE_LIMITS => match harness {
            "codex" => Some(flotilla_agent::usage::codex_app_server_usage(snapshot)),
            "claude-code" => Some(flotilla_agent::usage::claude_agent_sdk_usage(snapshot)),
            _ => None,
        },
        _ => None,
    }
}

/// How a thread's last run ended, which its idle status does not say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum LastRun {
    #[default]
    Finished,
    Cancelled,
    Failed(ObservedStop),
}

impl LastRun {
    /// What an agent idle after it is doing.
    fn idle(&self) -> Seen {
        match self {
            Self::Finished => (Activity::Idle, None),
            Self::Cancelled => (Activity::Interrupted, None),
            Self::Failed(stop) => (Activity::Idle, Some(stop.clone())),
        }
    }
}

/// An activity shown, with the harness's notice when it stopped the turn itself.
type Seen = (Activity, Option<ObservedStop>);

/// The code of the error a server ends a run with when its feeder exits: the feeder's launch says
/// so, not its harness.
pub(super) const FEEDER_EXITED_CODE: &str = "feeder_exited";

/// One running feeder's watch: its launch, its AgentSession and harness, and how its last run
/// ended.
struct Watched {
    launch: String,
    session: String,
    thread: String,
    harness: String,
    watch: Watch,
    last: LastRun,
}

/// The stop `error` reports: its message is the harness's own notice.
fn stop(error: &RunError) -> ObservedStop {
    let resets_at = error.resets_at.and_then(DateTime::from_timestamp_millis);
    ObservedStop { notice: error.message.clone(), resets_at: resets_at.map(|at| Timestamp::from_datetime(&at)) }
}

/// The activity `event` shows, given how the run before it ended.
fn activity(event: &Event, last: &mut LastRun) -> Option<Seen> {
    match event {
        Event::RunStarted(_) => {
            *last = LastRun::Finished;
            None
        }
        Event::RunFinished(RunFinished { outcome: Some(Outcome::Cancelled), .. }) => {
            *last = LastRun::Cancelled;
            Some(last.idle())
        }
        Event::RunFinished(RunFinished { outcome: Some(Outcome::Interrupt { .. }), .. }) => Some((Activity::NeedsInput, None)),
        Event::RunError(error) if error.code.as_deref() != Some(FEEDER_EXITED_CODE) => {
            *last = LastRun::Failed(stop(error));
            Some(last.idle())
        }
        Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS => match snapshot.as_str()? {
            STATUS_RUNNING => Some((Activity::Working, None)),
            STATUS_REQUIRES_ACTION => Some((Activity::NeedsInput, None)),
            STATUS_IDLE => Some(last.idle()),
            _ => None,
        },
        _ => None,
    }
}

/// Watches the threads of this home's running feeders, following their launches' changes.
pub(super) fn spawn_feeder_activity(state: Arc<ControllerRuntimeState>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("FeederActivity"), async move {
        let _reading = Reading::new(&state);
        let reads = state.daemon.lifecycle_reads();
        let mut changes = match reads.feeders() {
            Ok(feeders) => feeders.changes(),
            Err(error) => return warn!(%error, "the feeder launches cannot be followed; no feeder's activity is read"),
        };
        let (woken, mut wakes) = mpsc::unbounded_channel::<String>();
        let mut watched = BTreeMap::<String, Watched>::new();
        let waits = Arc::new(EnvironmentWaits::new(Arc::clone(&state)));
        let (rechecks, mut rechecked) = mpsc::channel(64);
        let retry = Arc::clone(&waits).retry(rechecks);
        tokio::pin!(retry);
        follow(&state, &waits, &mut watched, &woken).await;
        loop {
            tokio::select! {
                change = changes.recv() => match change {
                    Ok(RecordChange::Changed { .. } | RecordChange::Rescanned) | Err(RecvError::Lagged(_)) => {
                        follow(&state, &waits, &mut watched, &woken).await;
                    }
                    Err(RecvError::Closed) => return,
                },
                () = &mut retry => return,
                Some(_) = rechecked.recv() => {
                    while rechecked.try_recv().is_ok() {}
                    follow(&state, &waits, &mut watched, &woken).await;
                }
                Some(feeder) = wakes.recv() => {
                    let mut due = BTreeSet::from([feeder]);
                    while let Ok(feeder) = wakes.try_recv() {
                        due.insert(feeder);
                    }
                    for feeder in due {
                        if let Some(watched) = watched.get_mut(&feeder) {
                            observe(&state, watched).await;
                        }
                    }
                }
            }
        }
    }))
}

/// Watches each running feeder not yet watched, and drops the watches of those that ended. One whose
/// server cannot be reached waits for its environment.
async fn follow(
    state: &Arc<ControllerRuntimeState>,
    waits: &EnvironmentWaits,
    watched: &mut BTreeMap<String, Watched>,
    woken: &mpsc::UnboundedSender<String>,
) {
    let reads = state.daemon.lifecycle_reads();
    // A store read: off the async workers.
    let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.feeders()?.live()))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    let running: Vec<FeederRecord> = match live {
        Ok(live) => live.into_iter().filter(FeederRecord::is_running).collect(),
        Err(error) => return warn!(%error, "this home's feeders could not be read; their activity waits for the next change"),
    };
    watched.retain(|name, watch| {
        let runs = running.iter().any(|record| &record.name == name);
        if !runs {
            state.feeder_runs.gone(&watch.thread);
        }
        runs
    });
    let unwatched: Vec<_> = running.into_iter().filter(|record| !watched.contains_key(&record.name)).collect();
    for record in unwatched {
        let Some(session) = record.agent_session.clone() else { continue };
        let sessions = state.daemon.message_primitives();
        let read = match sessions.sessions().get(&session) {
            Ok(read) => read,
            Err(error) => {
                warn!(feeder = %record.name, %error, "the feeder's session could not be read; its activity waits for the next change");
                continue;
            }
        };
        let Some(thread) = read.and_then(|session| session.state().identity().map(|(_, thread)| thread.to_owned())) else {
            continue;
        };
        // Before the look, so that no environment that comes during it is missed.
        waits.wait(&record.environment, &record.name);
        let socket = match server_socket(state, &record.environment, &record.vessel).await {
            Ok(socket) => {
                waits.found(&record.environment, &record.name);
                socket
            }
            Err(error) => {
                // No end of its runs will be read until it is watched.
                state.feeder_runs.heard(&thread, false);
                debug!(feeder = %record.name, %error, "the feeder's server has no socket here yet");
                continue;
            }
        };
        let endpoint = match Endpoint::shared(&Route::Local(socket)) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                warn!(feeder = %record.name, %error, "the feeder's server cannot be reached");
                continue;
            }
        };
        let (wake, name) = (woken.clone(), record.name.clone());
        let watch = endpoint.watch(&thread, Arc::new(move || drop(wake.send(name.clone()))));
        let (launch, harness) = (record.name.clone(), record.harness.clone());
        watched.insert(record.name, Watched { launch, session, thread, harness, watch, last: LastRun::default() });
    }
}

/// Records on the feeder's AgentSession the activity its newest updates show.
async fn observe(state: &Arc<ControllerRuntimeState>, watched: &mut Watched) {
    let mut newest = None;
    let mut ran = false;
    let mut reported = Vec::new();
    let mut events = Vec::new();
    let now = state.daemon.clock().now();
    for update in watched.watch.take() {
        match update {
            Update::Event(event) => {
                let shown = activity(&event, &mut watched.last);
                ran |= matches!(shown, Some((Activity::Working, _)));
                progress(&state.daemon.crew_progress(), &watched.session, &event, shown.as_ref(), now);
                newest = shown.or(newest);
                reported.extend(usage(&event, &watched.harness).unwrap_or_default());
                events.push(event);
            }
            Update::Connection(connection) => state.feeder_runs.heard(&watched.thread, connection == Connection::Open),
            Update::Hello(_) | Update::Page(_) => {}
        }
    }
    // Before the record, so whoever its change wakes finds what was taken up.
    state.feeder_runs.read(&watched.session, &watched.thread, &events);
    record(state, &watched.session, &watched.harness, newest, ran, &reported).await;
    state.feeder_runs.recorded(&watched.thread);
    // A turn's end inspects the checkouts it worked in, as a terminal's Stop hook does.
    if events.iter().any(turn_ended) {
        state.daemon.inspect_after_turn(&state.namespace, &watched.launch);
    }
}

/// Whether `event` ends a turn its agent finished itself.
pub(super) fn turn_ended(event: &Event) -> bool {
    matches!(event, Event::RunFinished(RunFinished { outcome, .. }) if !matches!(outcome, Some(Outcome::Cancelled | Outcome::Interrupt { .. })))
}

/// Notes in `facts` the progress `event`, read at `now`, shows `session`'s agent make: a prompt
/// taken up, a tool called or answering, and text or reasoning written; and, where the activity it has
/// `shown` is between turns, that every prompt before it is done. One read may hold both, and then the
/// activity it records may be the one already held.
fn progress(facts: &ProgressFacts, session: &str, event: &Event, shown: Option<&Seen>, now: DateTime<Utc>) {
    if matches!(shown, Some((Activity::Idle | Activity::Interrupted, _))) {
        facts.prompts_done(session);
    }
    match event {
        Event::TextMessageStart(start) if start.role == Role::User => facts.prompt_submit(session, now, None),
        Event::ToolCallStart(_) | Event::ToolCallOutput(_) | Event::ToolCallResult(_) => facts.tool(session, now),
        // Each is new output, told from the one before by its place in the thread.
        Event::TextMessageContent(content) => drop(facts.output(session, &content.seq.to_string(), now)),
        Event::ReasoningMessageContent(content) => drop(facts.output(session, &content.seq.to_string(), now)),
        _ => {}
    }
}

/// Records what a feeder's updates showed: the usage its harness `reported` and its activity.
///
/// `ran` says the updates showed a turn taken up. One taken up and ended between two reads shows only
/// its end, which leaves the notice an earlier stop left held: its taking up is recorded first then.
async fn record(
    state: &Arc<ControllerRuntimeState>,
    session: &str,
    harness: &str,
    newest: Option<Seen>,
    ran: bool,
    reported: &[flotilla_protocol::UsageWindowReport],
) {
    let recorded = crate::account_usage::record_session_usage(&state.daemon, &state.namespace, session, harness, reported);
    if let Err(error) = recorded.await {
        debug!(%session, %error, "a feeder's reported usage could not be recorded");
    }
    let Some((activity, stop)) = newest else { return };
    let sessions = Arc::clone(state.daemon.message_primitives().sessions());
    let name = session.to_owned();
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    // A SQLite write: off the async workers.
    let observed = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let held = || Ok::<_, String>(sessions.get(&name)?.and_then(|session| session.state().observation()?.stop).is_some());
        if ran && stop.is_none() && activity != Activity::Working && held()? {
            sessions.observe(&name, Activity::Working, FEARNOUGHT_CAUSE.to_owned(), now)?;
        }
        sessions.observe_stop(&name, activity, FEARNOUGHT_CAUSE.to_owned(), stop, now)
    }))
    .await;
    match observed {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => warn!(%session, %error, "a feeder's activity could not be recorded"),
        Err(error) => warn!(%session, %error, "a feeder's activity could not be recorded"),
    }
}

#[cfg(test)]
mod tests {
    use flotilla_resources::agent_activity::AgentActivityView;

    use super::*;

    // Behaviour (#5045): the Codex feeder's `rate-limits` document, as the feeder writes it with
    // the app-server's read result, is read for the windows it reports; another document, or the
    // same key from a feeder of another harness, reports none.
    #[test]
    fn a_codex_feeders_rate_limits_document_reports_its_windows() {
        let read: serde_json::Value =
            serde_json::from_str(include_str!("../../../flotilla-agent/tests/fixtures/codex-published/app-server-rate-limits-read.json"))
                .expect("JSON");
        let written = |key: &str| -> Event {
            // A line as the feeder writes it to its server.
            serde_json::from_value(serde_json::json!({
                "type": "StateSnapshot", "threadId": "th-main", "key": key, "mediaType": "application/json", "snapshot": read["result"],
            }))
            .expect("a contract event")
        };
        let reported = usage(&written(RATE_LIMITS), "codex").expect("a usage report");
        assert_eq!(reported, flotilla_agent::usage::codex_app_server_usage(&read["result"]));
        assert!(!reported.is_empty());
        assert_eq!(usage(&written(RATE_LIMITS), "claude-sdk"), None);
        assert_eq!(usage(&written(STATUS), "codex"), None);
    }

    /// The events of a thread, as its feeder writes them.
    fn events(written: &[serde_json::Value]) -> Vec<Event> {
        let event = |event: &serde_json::Value| serde_json::from_value(event.clone()).expect("a contract event");
        written.iter().map(event).collect()
    }

    // Behaviour (#5410): a turn its harness stopped reads as idle with the harness's own notice and
    // the reset it names, and the idle status after it, read with it or later, says the same; the next
    // turn's end carries no notice. A feeder that exited mid-run stopped no turn: its launch says so.
    #[test]
    fn a_failed_run_is_idle_with_its_notice_until_the_next_run() {
        // As the Claude feeder writes its recorded weekly limit.
        const NOTICE: &str = "You've hit your weekly limit · resets Dec 26, 6pm (UTC)";
        let resets = Timestamp::from_datetime(&"2026-12-26T18:00:00Z".parse().expect("time"));
        let status = |status: &str| serde_json::json!({ "type": "StateSnapshot", "threadId": "t", "key": STATUS, "snapshot": status });
        let limited = |fields: serde_json::Value| {
            let mut error = serde_json::json!({ "type": "RunError", "threadId": "t", "message": NOTICE });
            error.as_object_mut().expect("an object").extend(fields.as_object().expect("fields").clone());
            error
        };
        let started = serde_json::json!({ "type": "RunStarted", "threadId": "t", "runId": "r" });
        let finished = serde_json::json!({ "type": "RunFinished", "threadId": "t", "runId": "r" });
        let read = |last: &mut LastRun, written: &[serde_json::Value]| {
            events(written).iter().fold(None, |newest, event| activity(event, last).or(newest))
        };
        let stopped = |resets_at| Some((Activity::Idle, Some(ObservedStop { notice: NOTICE.into(), resets_at })));

        let error = limited(serde_json::json!({ "resetsAt": 1_798_308_000_000_i64 }));
        let mut last = LastRun::default();
        assert_eq!(read(&mut last, &[started.clone(), status(STATUS_RUNNING), error, status(STATUS_IDLE)]), stopped(Some(resets)));
        assert_eq!(read(&mut last, &[status(STATUS_IDLE)]), stopped(Some(resets)), "read on its own");
        assert_eq!(read(&mut last, &[started.clone(), status(STATUS_RUNNING)]), Some((Activity::Working, None)));
        assert_eq!(read(&mut last, &[finished.clone(), status(STATUS_IDLE)]), Some((Activity::Idle, None)));
        assert_eq!(read(&mut LastRun::default(), &[limited(serde_json::json!({ "code": FEEDER_EXITED_CODE }))]), None);
    }

    // Behaviour (#6055): a turn taken up and ended within one read of its thread is over, though the agent was idle
    // before it and is recorded so still; one taken up after another's end in the same read is under way.
    #[test]
    fn a_turn_is_over_once_its_end_is_read_however_much_is_read_at_once() {
        let status = |status: &str| serde_json::json!({ "type": "StateSnapshot", "threadId": "t", "key": STATUS, "snapshot": status });
        let prompt = serde_json::json!({ "type": "TextMessageStart", "threadId": "t", "messageId": "m", "role": "user" });
        let started = serde_json::json!({ "type": "RunStarted", "threadId": "t", "runId": "r" });
        let cancelled = serde_json::json!({ "type": "RunFinished", "threadId": "t", "runId": "r", "outcome": { "type": "cancelled" } });
        let turn = [started, status(STATUS_RUNNING), prompt.clone()];
        let idle_since: DateTime<Utc> = "2026-12-26T18:00:00Z".parse().expect("time");
        let facts = ProgressFacts::new(idle_since);
        let mut last = LastRun::default();
        let mut in_turn = |written: &[serde_json::Value], seconds: i64| {
            for event in events(written) {
                let shown = activity(&event, &mut last);
                progress(&facts, "s", &event, shown.as_ref(), idle_since + chrono::Duration::seconds(seconds));
            }
            let reading = flotilla_protocol::AgentSessionReading {
                ended: None,
                activity: Some(flotilla_protocol::AgentActivity::Idle),
                activity_since: Some(idle_since),
                activity_cause: Some(FEARNOUGHT_CAUSE.into()),
                stop_notice: None,
                stop_resets_at: None,
                stale: false,
            };
            AgentActivityView { reading, current: true, stale_at: None, progress: Some(facts.get("s")) }.in_turn()
        };
        let whole = |end: serde_json::Value| [&turn[..], &[end]].concat();

        assert!(!in_turn(&whole(status(STATUS_IDLE)), 1), "read whole");
        assert!(!in_turn(&whole(cancelled), 2), "cancelled");
        assert!(in_turn(&[&whole(status(STATUS_IDLE))[..], &[prompt]].concat(), 3), "another was taken up since");
        assert!(!in_turn(&[status(STATUS_IDLE)], 4), "its end is read later");
    }
}
