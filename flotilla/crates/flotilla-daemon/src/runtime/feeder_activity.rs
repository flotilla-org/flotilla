//! What each running feeder's agent is doing, read from its thread's `status` document as its
//! vessel's Fearnought server serves it, and recorded on its AgentSession: running is Working, an
//! answer awaited is NeedsInput, idle is Idle, and idle after a cancelled run is Interrupted.
//! Feeders run no hooks; this is their only activity. A feeder's thread also serves what its
//! harness reports of the account's usage windows (#5045), which is recorded as telemetry.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use conversation_events::{Event, Outcome, RunFinished, StateSnapshot, STATUS, STATUS_IDLE, STATUS_REQUIRES_ACTION, STATUS_RUNNING};
use fearnought_client::{Connection, Endpoint, Route, Update, Watch};
use flotilla_resources::{feeder_records::FeederRecord, lifecycle_reads::RecordChange};
use flotilla_state_machines::machines::agent_session::Activity;
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::JoinHandle,
};
use tracing::{debug, warn};

use flotilla_store::load_metrics::{attributed, caller};

use super::{fearnought::server_socket, feeder_runs::Reading, state::ControllerRuntimeState};

/// The cause an activity read from a feeder's thread is recorded with.
pub(super) const FEARNOUGHT_CAUSE: &str = "fearnought";

/// The state document a feeder publishes its harness's account usage report in, as the harness
/// wrote it: the Codex feeder's `account/rateLimits/read` result or `account/rateLimits/updated`
/// params (#5045).
pub(super) const RATE_LIMITS: &str = "rate-limits";

/// The usage windows `event` reports, if it is the rate-limits document of a feeder for `harness`.
fn usage(event: &Event, harness: &str) -> Option<Vec<flotilla_protocol::UsageWindowReport>> {
    match event {
        Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == RATE_LIMITS && harness == "codex" => {
            Some(flotilla_agent::usage::codex_app_server_usage(snapshot))
        }
        _ => None,
    }
}

/// One running feeder's watch: its AgentSession and harness, and whether its last run was
/// cancelled.
struct Watched {
    session: String,
    thread: String,
    harness: String,
    watch: Watch,
    cancelled: bool,
}

/// The activity `event` shows, given whether the run before it was cancelled.
fn activity(event: &Event, cancelled: &mut bool) -> Option<Activity> {
    match event {
        Event::RunStarted(_) => {
            *cancelled = false;
            None
        }
        Event::RunFinished(RunFinished { outcome: Some(Outcome::Cancelled), .. }) => {
            *cancelled = true;
            Some(Activity::Interrupted)
        }
        Event::RunFinished(RunFinished { outcome: Some(Outcome::Interrupt { .. }), .. }) => Some(Activity::NeedsInput),
        Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS => match snapshot.as_str()? {
            STATUS_RUNNING => Some(Activity::Working),
            STATUS_REQUIRES_ACTION => Some(Activity::NeedsInput),
            STATUS_IDLE if *cancelled => Some(Activity::Interrupted),
            STATUS_IDLE => Some(Activity::Idle),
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
        follow(&state, &mut watched, &woken).await;
        loop {
            tokio::select! {
                change = changes.recv() => match change {
                    Ok(RecordChange::Changed { .. } | RecordChange::Rescanned) | Err(RecvError::Lagged(_)) => {
                        follow(&state, &mut watched, &woken).await;
                    }
                    Err(RecvError::Closed) => return,
                },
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

/// Watches each running feeder not yet watched, and drops the watches of those that ended.
async fn follow(state: &Arc<ControllerRuntimeState>, watched: &mut BTreeMap<String, Watched>, woken: &mpsc::UnboundedSender<String>) {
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
        let socket = match server_socket(state, &record.environment, &record.vessel).await {
            Ok(socket) => socket,
            Err(error) => {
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
        watched.insert(record.name.clone(), Watched { session, thread, harness: record.harness.clone(), watch, cancelled: false });
    }
}

/// Records on the feeder's AgentSession the activity its newest updates show.
async fn observe(state: &Arc<ControllerRuntimeState>, watched: &mut Watched) {
    let mut newest = None;
    let mut reported = Vec::new();
    let mut events = Vec::new();
    for update in watched.watch.take() {
        match update {
            Update::Event(event) => {
                newest = activity(&event, &mut watched.cancelled).or(newest);
                reported.extend(usage(&event, &watched.harness).unwrap_or_default());
                events.push(event);
            }
            Update::Connection(connection) => state.feeder_runs.heard(&watched.thread, connection == Connection::Open),
            Update::Hello(_) | Update::Page(_) => {}
        }
    }
    // Before the record, so whoever its change wakes finds what was taken up.
    state.feeder_runs.read(&watched.session, &watched.thread, &events);
    record(state, &watched.session, &watched.harness, newest, &reported).await;
    state.feeder_runs.recorded(&watched.thread);
}

/// Records what a feeder's updates showed: the usage its harness `reported` and its activity.
async fn record(
    state: &Arc<ControllerRuntimeState>,
    session: &str,
    harness: &str,
    newest: Option<Activity>,
    reported: &[flotilla_protocol::UsageWindowReport],
) {
    let recorded = crate::account_usage::record_session_usage(&state.daemon, &state.namespace, session, harness, reported);
    if let Err(error) = recorded.await {
        debug!(%session, %error, "a feeder's reported usage could not be recorded");
    }
    let Some(activity) = newest else { return };
    let sessions = Arc::clone(state.daemon.message_primitives().sessions());
    let name = session.to_owned();
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    // A SQLite write: off the async workers.
    let observed = tokio::task::spawn_blocking(move || sessions.observe(&name, activity, FEARNOUGHT_CAUSE.to_owned(), now)).await;
    match observed {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => warn!(%session, %error, "a feeder's activity could not be recorded"),
        Err(error) => warn!(%session, %error, "a feeder's activity could not be recorded"),
    }
}

#[cfg(test)]
mod tests {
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
}
