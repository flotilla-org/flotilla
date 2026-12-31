//! Host-local recovery for terminal sessions whose launches ended without stopping them.
//!
//! A TerminalSession launch ends once its release has been tried, whatever the kill left running.
//! Only this home's records name the sessions it launched: a pool session named as a session this
//! home launched, none of whose launches is live here, is an orphan, and is killed with its exit
//! receipt and harness files. A session of an environment whose pool cannot be read (a container
//! gone with its processes) is left alone.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::{
    clone_records::launched,
    lifecycle_reads::RecordChange,
    terminal_records::{TerminalRecord, TerminalRecords},
    LOCAL_RETRY_BACKOFF, LOCAL_RETRY_LIMIT,
};
use futures::{Stream, StreamExt as _};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

use crate::engine::terminal_actuator::TerminalProvider;

/// Whether pool session `session` is one launched as `name`: under its name, or under the name a
/// launch replacing a lost one took (`<name>-<uuid>`).
fn launched_as(session: &str, name: &str) -> bool {
    session == name
        || session.strip_prefix(name).and_then(|rest| rest.strip_prefix('-')).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

/// Which of this home's ended launches are looked for in their pools.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Swept {
    Every,
    /// Those that ran in this environment.
    Environment(String),
    /// That of this session, which has just ended.
    Session(String),
}

impl Swept {
    fn launches(&self, records: &dyn TerminalRecords) -> Result<Vec<TerminalRecord>, String> {
        match self {
            Self::Every => records.at(records.home()),
            Self::Environment(environment) => records.of_environment(environment, records.home()),
            Self::Session(name) => Ok(records.get(name, None)?.into_iter().collect()),
        }
    }
}

/// Looks for the orphans of each launch as it ends, for those an environment's launches left as
/// `taken_up` names it (or every one's, where it names none), and for every one now: that is how it
/// finds what it was not told of. What fails is tried again on [`LOCAL_RETRY_BACKOFF`], each error
/// told to `failed`. Runs until the records' changes end.
pub async fn reclaim_terminal_orphans<P: TerminalProvider + ?Sized>(
    records: Arc<dyn TerminalRecords>,
    provider: Arc<P>,
    mut taken_up: impl Stream<Item = Option<String>> + Unpin,
    failed: impl Fn(&str),
) {
    let mut changes = records.changes();
    // What is looked at, when, and how often that has failed.
    let mut due = BTreeMap::from([(Swept::Every, (Instant::now(), 0))]);
    loop {
        let now = Instant::now();
        let ready = due.iter().filter(|(_, (at, _))| *at <= now).map(|(swept, _)| swept.clone()).collect::<Vec<_>>();
        for swept in ready {
            let (_, failures) = due.remove(&swept).unwrap_or((now, 0));
            let errors = sweep_terminal_orphans(&*records, &provider, &swept).await;
            errors.iter().for_each(|error| failed(error));
            if !errors.is_empty() && failures < LOCAL_RETRY_LIMIT {
                due.insert(swept, (Instant::now() + LOCAL_RETRY_BACKOFF.delay(failures + 1), failures + 1));
            }
        }
        let next = due.values().map(|(at, _)| *at).min();
        let swept = tokio::select! {
            change = changes.recv() => match change {
                Ok(RecordChange::Changed { name, home }) if home == records.home() => Swept::Session(launched(&name).to_owned()),
                Ok(RecordChange::Changed { .. }) => continue,
                Ok(RecordChange::Rescanned) | Err(RecvError::Lagged(_)) => Swept::Every,
                Err(RecvError::Closed) => return,
            },
            Some(environment) = taken_up.next() => environment.map_or(Swept::Every, Swept::Environment),
            () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => continue,
        };
        due.insert(swept, (Instant::now(), 0));
    }
}

/// Kills, in each pool the ended launches `swept` names ran in, the sessions launched under a name
/// none of whose launches is live here. The failures, as errors; the rest are reclaimed.
pub async fn sweep_terminal_orphans<P: TerminalProvider + ?Sized>(
    records: &dyn TerminalRecords,
    provider: &Arc<P>,
    swept: &Swept,
) -> Vec<String> {
    let here = match swept.launches(records) {
        Ok(here) => here,
        Err(error) => return vec![format!("read this home's terminal launches: {error}")],
    };
    let mut launches: BTreeMap<String, Vec<TerminalRecord>> = BTreeMap::new();
    for record in here {
        launches.entry(record.session_name().to_owned()).or_default().push(record);
    }
    let mut errors = Vec::new();
    let mut listed: BTreeMap<(String, String), Option<Vec<String>>> = BTreeMap::new();
    for (name, launches) in launches {
        if launches.iter().any(|launch| !launch.reading.ended()) {
            continue;
        }
        let Some(latest) = launches.into_iter().max_by_key(|launch| launch.requested_at) else { continue };
        let pool = (latest.environment.clone(), latest.pool.clone());
        if !listed.contains_key(&pool) {
            // A pool that cannot be read is not judged: its environment is swept as it is taken up.
            listed.insert(pool.clone(), provider.pool_sessions(&latest).await.ok());
        }
        let Some(Some(sessions)) = listed.get(&pool) else { continue };
        let orphans = sessions.iter().filter(|session| launched_as(session, &name)).cloned().collect::<BTreeSet<_>>();
        if orphans.is_empty() {
            continue;
        }
        // The session listed may be its next launch's, whose record came before it.
        match records.get(&name, None) {
            Ok(newest) if newest.as_ref().is_some_and(|newest| !newest.reading.ended()) => continue,
            Ok(_) => {}
            Err(error) => {
                errors.push(format!("read terminal session {name} again: {error}"));
                continue;
            }
        }
        for session in orphans {
            tracing::warn!(launch = %latest.name, %session, "reclaiming an orphan terminal session");
            let reclaimed = async {
                provider.kill(&latest, &session).await?;
                if latest.is_agent() {
                    provider.remove_exit_receipt(&latest).await?;
                }
                provider.cleanup_artifacts(&latest).await
            };
            if let Err(error) = reclaimed.await {
                errors.push(format!("orphan terminal session {session}: {error}"));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::launched_as;

    #[test]
    fn a_session_is_launched_under_its_name_or_a_replacement_of_it() {
        assert!(launched_as("terminal-v1-lead", "terminal-v1-lead"));
        assert!(launched_as("terminal-v1-lead-6f1c2a3e-2b4d-4c7e-9f00-0123456789ab", "terminal-v1-lead"));
        assert!(!launched_as("terminal-v1-lead-2", "terminal-v1-lead"));
        assert!(!launched_as("terminal-v1-leader", "terminal-v1-lead"));
    }
}
