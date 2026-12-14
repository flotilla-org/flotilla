//! Suspending a waiting crew's metered vessel, and resuming it for a delivery.
//!
//! A crew between turns, quiet, with no message on its way, whose vessel shows no process activity
//! beyond the harness for its kind's grace, has its vessel suspended with its memory kept. A crew
//! mid-turn never is. A delivery to a suspended vessel first resumes it, and goes once the
//! provider has settled and the vessel's agent answers.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use flotilla_environment::environment::power::{Activity, ProcessTree};
use flotilla_protocol::AgentActivity;
use flotilla_resources::{
    agent_activity::AgentActivityView, ResourceObject, TerminalSession, TerminalSessionPhase, Vessel, VesselPhase, VesselPower,
    VesselPowerState, CONVOY_LABEL, VESSEL_LABEL,
};

use super::LeafSubscriptionTable;
use crate::ports::Suspendable;

/// The programs whose process trees carry the idle harness: flotilla's own daemons in the vessel,
/// under which the crew's harness and its terminals run.
const HARNESS_PROGRAMS: [&str; 2] = ["cleat", "fearnought"];

/// One activity sample as last read: when it was taken, in the vessel's Unix milliseconds, and
/// each tree's CPU, by its root's PID and start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sample {
    at_ms: u64,
    cpu_ms: HashMap<(u32, u64), u64>,
}

/// What a vessel's processes say of its idleness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Idleness {
    /// Every tree beyond the harness has been quiet for the grace.
    Quiet,
    /// Something ran or cannot be told; ask again this long after the sample.
    AskAfter(u64),
}

fn is_harness(tree: &ProcessTree) -> bool {
    tree.argv
        .first()
        .and_then(|program| std::path::Path::new(program).file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| HARNESS_PROGRAMS.contains(&name))
}

/// Judges `activity` against `grace_ms`: every tree beyond the harness quiet for the grace, by its
/// last activity, or, where the agent has none, by CPU unchanged since `previous`, a sample at
/// least the grace older.
pub(super) fn idleness(activity: &Activity, previous: Option<&Sample>, grace_ms: u64) -> Idleness {
    let Some(at) = activity.sampled_at_ms.filter(|_| activity.observed) else { return Idleness::AskAfter(grace_ms) };
    let mut ask_after = None::<u64>;
    let mut later = |after: u64| ask_after = Some(ask_after.map_or(after, |current| current.max(after)));
    for tree in activity.trees.iter().filter(|tree| !is_harness(tree)) {
        match tree.last_active_at_ms {
            Some(active) => {
                let quiet_for = at.saturating_sub(active);
                if quiet_for < grace_ms {
                    later(grace_ms - quiet_for);
                }
            }
            None => {
                let unchanged = previous.is_some_and(|previous| {
                    at.saturating_sub(previous.at_ms) >= grace_ms
                        && previous.cpu_ms.get(&(tree.pid, tree.started_at_ms)) == Some(&tree.cpu_ms)
                });
                if !unchanged {
                    later(grace_ms);
                }
            }
        }
    }
    ask_after.map_or(Idleness::Quiet, Idleness::AskAfter)
}

fn sample(activity: &Activity) -> Option<Sample> {
    let at_ms = activity.sampled_at_ms.filter(|_| activity.observed)?;
    Some(Sample { at_ms, cpu_ms: activity.trees.iter().map(|tree| ((tree.pid, tree.started_at_ms), tree.cpu_ms)).collect() })
}

/// A crew seat as the suspension judge reads it.
pub(super) struct Seat<'a> {
    pub(super) session: &'a ResourceObject<TerminalSession>,
    pub(super) vessel: &'a ResourceObject<Vessel>,
    pub(super) agent: Option<&'a AgentActivityView>,
    /// A message to the seat is on its way.
    pub(super) message_waiting: bool,
}

/// The vessel launch of work `work` among a convoy's `vessels` that runs or may run its crew.
pub(super) fn seat_vessel<'a>(vessels: &'a BTreeMap<String, ResourceObject<Vessel>>, work: &str) -> Option<&'a ResourceObject<Vessel>> {
    vessels
        .values()
        .filter(|vessel| vessel.metadata.labels.get(VESSEL_LABEL).is_some_and(|label| label == work))
        .find(|vessel| vessel.status.as_ref().is_some_and(|status| matches!(status.phase, VesselPhase::Ready | VesselPhase::Interrupted)))
}

fn suspended(vessel: &ResourceObject<Vessel>) -> bool {
    vessel.status.as_ref().and_then(|status| status.power.as_ref()).is_some_and(|power| power.state == VesselPowerState::Suspended)
}

impl LeafSubscriptionTable {
    async fn suspendable(&self, namespace: &str, vessel: &ResourceObject<Vessel>) -> Option<Suspendable> {
        let suspension = self.inner.vessel_suspension.lock().await.clone();
        match suspension.suspendable(namespace, vessel).await {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(vessel = %vessel.metadata.name, %error, "whether the vessel can be suspended is unknown");
                None
            }
        }
    }

    /// Records environment `environment`'s power; the write is a store transaction, so it runs
    /// off the async workers.
    async fn record_power(&self, environment: &str, state: VesselPowerState, since: DateTime<Utc>) -> Result<(), String> {
        let reads = std::sync::Arc::clone(&self.inner.lifecycle_reads);
        let environment = environment.to_owned();
        let power = VesselPower { state, since };
        tokio::task::spawn_blocking(flotilla_store::load_metrics::carry(move || reads.environments()?.record_power(&environment, &power)))
            .await
            .map_err(|error| format!("record environment power: {error}"))?
    }

    /// Judges whether `seat`'s vessel is suspended now: it is resumed for a message on its way,
    /// and suspended once its crew has idled waiting for the kind's grace with nothing running.
    /// The instant it is to be judged again, if one is.
    pub(super) async fn judge_suspension(&self, namespace: &str, now: DateTime<Utc>, seat: Seat<'_>) -> Option<DateTime<Utc>> {
        if suspended(seat.vessel) {
            if seat.message_waiting {
                if let Err(error) = self.wake_vessel(namespace, seat.vessel).await {
                    tracing::warn!(vessel = %seat.vessel.metadata.name, %error, "a message waits on a suspended vessel that did not resume");
                }
            }
            return None;
        }
        if seat.message_waiting || seat.session.status.as_ref().is_none_or(|status| status.phase != TerminalSessionPhase::Running) {
            return None;
        }
        // Between turns: a turn under way, a prompt to answer or an unknown reading never idles.
        let agent = seat.agent.filter(|agent| matches!(agent.live_activity(), Some(AgentActivity::Idle | AgentActivity::Interrupted)))?;
        // A resume restarts the quiet clock: the delivery it was for has yet to be answered.
        let resumed = seat.vessel.status.as_ref().and_then(|status| status.power.as_ref()).map(|power| power.since);
        let quiet_since = agent.quiet_since()?.max(resumed.unwrap_or(DateTime::<Utc>::MIN_UTC));
        let suspendable = self.suspendable(namespace, seat.vessel).await?;
        let due = quiet_since + suspendable.grace;
        if now < due {
            return Some(due);
        }
        let grace_ms = u64::try_from(suspendable.grace.num_milliseconds()).expect("a grace is not negative");
        let activity = match suspendable.power.activity().await {
            Ok(activity) => activity,
            Err(error) => {
                tracing::warn!(vessel = %seat.vessel.metadata.name, %error, "the vessel's process activity is unread; it stays running");
                return Some(now + suspendable.grace);
            }
        };
        let name = &seat.vessel.metadata.name;
        let previous = self.inner.activity_samples.lock().expect("activity samples").get(name).cloned();
        let judged = idleness(&activity, previous.as_ref(), grace_ms);
        if let Some(sample) = sample(&activity) {
            // The older sample stays until it is a grace behind, so an unknown tree is compared
            // across one.
            if previous.as_ref().is_none_or(|previous| sample.at_ms.saturating_sub(previous.at_ms) >= grace_ms) {
                self.inner.activity_samples.lock().expect("activity samples").insert(name.clone(), sample);
            }
        }
        if let Idleness::AskAfter(after) = judged {
            return Some(now + chrono::Duration::milliseconds(i64::try_from(after).expect("no longer than the grace")));
        }
        if let Err(error) = suspendable.power.suspend().await {
            tracing::warn!(vessel = %name, %error, "the idle vessel was not suspended");
            return Some(now + suspendable.grace);
        }
        self.inner.activity_samples.lock().expect("activity samples").remove(name);
        let settled = flotilla_resources::clock::now();
        tracing::info!(vessel = %name, environment = %suspendable.environment, %quiet_since, "suspended the idle vessel");
        if let Err(error) = self.record_power(&suspendable.environment, VesselPowerState::Suspended, settled).await {
            tracing::warn!(vessel = %name, %error, "the vessel is suspended, but its power is not recorded");
        }
        None
    }

    /// Resumes `vessel` when it is suspended, answering once its provider has settled and its
    /// agent answers.
    pub(super) async fn wake_vessel(&self, namespace: &str, vessel: &ResourceObject<Vessel>) -> Result<(), String> {
        if !suspended(vessel) {
            return Ok(());
        }
        let name = &vessel.metadata.name;
        let suspendable = self
            .suspendable(namespace, vessel)
            .await
            .ok_or_else(|| format!("vessel {name} is suspended, and this home cannot resume it"))?;
        // The view may not yet show a resume this pass recorded; the environment's record does.
        let reads = std::sync::Arc::clone(&self.inner.lifecycle_reads);
        let environment = suspendable.environment.clone();
        let recorded =
            tokio::task::spawn_blocking(flotilla_store::load_metrics::carry(move || reads.environments()?.get(&environment, None)))
                .await
                .map_err(|error| format!("read environment: {error}"))??;
        if recorded.and_then(|environment| environment.power).is_none_or(|power| power.state != VesselPowerState::Suspended) {
            return Ok(());
        }
        suspendable.power.resume().await.map_err(|error| format!("resume vessel {name}: {error}"))?;
        tracing::info!(vessel = %name, environment = %suspendable.environment, "resumed the suspended vessel");
        self.record_power(&suspendable.environment, VesselPowerState::Running, flotilla_resources::clock::now()).await
    }

    /// Delivers `request` through the turn actuator, once the receiving seat's vessel, if
    /// suspended, has resumed.
    pub(super) async fn deliver(&self, request: &super::CrewTurnIntent) -> Result<super::CrewTurnAdmission, String> {
        self.wake_seat(&request.namespace, &request.convoy, &request.vessel).await?;
        let actuator = self.inner.turn_delivery.lock().await.clone();
        actuator.deliver(request).await
    }

    /// Resumes work `work`'s vessel in `convoy` for a delivery, when it is suspended.
    async fn wake_seat(&self, namespace: &str, convoy: &str, work: &str) -> Result<(), String> {
        let labels = BTreeMap::from([(CONVOY_LABEL.to_owned(), convoy.to_owned()), (VESSEL_LABEL.to_owned(), work.to_owned())]);
        let vessels = self
            .inner
            .reads
            .vessels
            .query(namespace, &flotilla_store::StoreQuery::labels(&labels, true, true))
            .await
            .map_err(|error| error.to_string())?;
        let vessels = vessels.into_iter().map(|read| (read.object.metadata.name.clone(), read.object)).collect::<BTreeMap<_, _>>();
        match seat_vessel(&vessels, work) {
            Some(vessel) => self.wake_vessel(namespace, vessel).await,
            None => Ok(()),
        }
    }
}
