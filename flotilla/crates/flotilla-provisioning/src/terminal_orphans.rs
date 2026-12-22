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
    time::Duration,
};

use flotilla_resources::terminal_records::{TerminalRecord, TerminalRecords};

use crate::engine::terminal_actuator::TerminalProvider;

/// How often this home's pools are looked at for orphans: the provider edge.
pub const TERMINAL_ORPHAN_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Whether pool session `session` is one launched as `name`: under its name, or under the name a
/// launch replacing a lost one took (`<name>-<uuid>`).
fn launched_as(session: &str, name: &str) -> bool {
    session == name
        || session.strip_prefix(name).and_then(|rest| rest.strip_prefix('-')).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

/// Kills, in each pool this home's ended launches ran in, the sessions launched under a name none
/// of whose launches is live here. The failures, as errors; the rest are reclaimed.
pub async fn sweep_terminal_orphans<P: TerminalProvider + ?Sized>(records: &dyn TerminalRecords, provider: &Arc<P>) -> Vec<String> {
    let here = match records.at(records.home()) {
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
            // A pool that cannot be read is not judged.
            listed.insert(pool.clone(), provider.pool_sessions(&latest).await.ok());
        }
        let Some(Some(sessions)) = listed.get(&pool) else { continue };
        let orphans = sessions.iter().filter(|session| launched_as(session, &name)).cloned().collect::<BTreeSet<_>>();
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
