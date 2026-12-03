//! Ships each running feeder crew's session log to every fleet blob store as it grows (#3796).
//!
//! A Docker vessel's harness homes are kept on this host, under its environment's home in the
//! agent material registry ([`vessel_homes_mount`]), and mounted at the vessel's homes base. The
//! daemon reads a crew's transcript there ([`HomeTail`]), so the store's write credential never
//! enters the vessel, and teardown archives the homes with the rest of the environment's home. A
//! crew is shipped once its AgentSession has named its harness and thread; one stream per thread
//! and store, written by this AgentSession's launch. A turn's end flushes it; the feeder stopping
//! closes its generation; the daemon stopping leaves it open, and the next daemon carries it on
//! from the store.

use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

use flotilla_agent_connector::{StreamKey, ThreadId};
use flotilla_credentials::AgentMaterialRegistry;
use flotilla_environment::environment::{runner::CONTAINED_WRITABLE_CONFIG_BASE, ProvisionedMount, ProvisionedMountMode};
use flotilla_resources::{
    account_access::{requester_home, REQUESTER_HOME_DIR},
    feeder_records::{FeederChange, FeederRecord},
};
use flotilla_session_log_shipper::{spawn, HomeTail, Settings, Shipping, Stream};
use object_store::ObjectStore;
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use super::{fearnought::FearnoughtServers, state::ControllerRuntimeState};
use crate::blobs::FleetStore;

/// The wait before shipping again the feeders whose start failed, such as on a store that did not
/// answer. Nothing is looked at again while every running feeder is shipped.
const RETRY: Duration = Duration::from_secs(30);

/// The mount that keeps `environment`'s harness homes on this host: under the environment's home
/// in the agent material registry, which teardown archives, at the vessel's homes base.
pub(super) async fn vessel_homes_mount(registry: &AgentMaterialRegistry, environment: &str) -> Result<ProvisionedMount, String> {
    let host = registry.environment_home(environment)?.join(REQUESTER_HOME_DIR);
    tokio::fs::create_dir_all(&host).await.map_err(|error| format!("create the vessel's homes at {}: {error}", host.display()))?;
    Ok(ProvisionedMount::new(host, Path::new(CONTAINED_WRITABLE_CONFIG_BASE).join(REQUESTER_HOME_DIR), ProvisionedMountMode::Rw))
}

/// The task shipping session logs, when this host has a fleet store to ship them to.
pub(super) fn spawn_session_logs(state: Arc<ControllerRuntimeState>, turns: mpsc::UnboundedReceiver<String>) -> Option<JoinHandle<()>> {
    let config = match state.config.load_daemon_config() {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "daemon config unreadable: no session log is shipped");
            return None;
        }
    };
    if config.blob_stores.is_empty() {
        info!("no [[blob_stores]] configured: session logs stay in their vessels");
        return None;
    }
    let stores = match config.blob_stores.iter().map(|store| FleetStore::connect(store).map(|store| store.objects())).collect() {
        Ok(stores) => stores,
        Err(error) => {
            warn!(%error, "a blob store cannot be reached: no session log is shipped");
            return None;
        }
    };
    let settings = Settings {
        chunk_bytes: config.session_logs.chunk_bytes,
        flush_interval: Duration::from_secs(config.session_logs.flush_interval_secs),
        ..Settings::default()
    };
    Some(tokio::spawn(ship(state, stores, settings, turns)))
}

/// One running feeder's log being shipped, to each store.
struct Shipped {
    session: String,
    shipping: Vec<Shipping>,
}

async fn ship(
    state: Arc<ControllerRuntimeState>,
    stores: Vec<Arc<dyn ObjectStore>>,
    settings: Settings,
    mut turns: mpsc::UnboundedReceiver<String>,
) {
    let reads = state.daemon.lifecycle_reads();
    let mut changes = match reads.feeders() {
        Ok(feeders) => feeders.changes(),
        Err(error) => return warn!(%error, "the feeder launches cannot be followed; no session log is shipped"),
    };
    let mut shipped = BTreeMap::<String, Shipped>::new();
    let mut retry = follow(&state, &stores, &settings, &mut shipped).await;
    loop {
        tokio::select! {
            change = changes.recv() => match change {
                Ok(FeederChange::Changed { .. } | FeederChange::Rescanned) | Err(RecvError::Lagged(_)) => {
                    retry = follow(&state, &stores, &settings, &mut shipped).await;
                }
                Err(RecvError::Closed) => return,
            },
            () = tokio::time::sleep(RETRY), if retry => retry = follow(&state, &stores, &settings, &mut shipped).await,
            Some(session) = turns.recv() => {
                for shipped in shipped.values().filter(|shipped| shipped.session == session) {
                    for shipping in &shipped.shipping {
                        if let Err(error) = shipping.flush().await {
                            warn!(%session, %error, "session log: a turn's end was not shipped");
                        }
                    }
                }
            }
        }
    }
}

/// Ships each running feeder not yet shipped, and closes the logs of those that stopped. Whether
/// any start failed, to be tried again after [`RETRY`].
async fn follow(
    state: &Arc<ControllerRuntimeState>,
    stores: &[Arc<dyn ObjectStore>],
    settings: &Settings,
    shipped: &mut BTreeMap<String, Shipped>,
) -> bool {
    let reads = state.daemon.lifecycle_reads();
    // A store read: off the async workers.
    let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.feeders()?.live()))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    let running: Vec<FeederRecord> = match live {
        Ok(live) => live.into_iter().filter(FeederRecord::is_running).collect(),
        Err(error) => {
            warn!(%error, "this home's feeders could not be read; their logs are tried again");
            return true;
        }
    };
    let stopped: Vec<String> = shipped.keys().filter(|name| !running.iter().any(|record| &record.name == *name)).cloned().collect();
    for name in stopped {
        let Some(stopped) = shipped.remove(&name) else { continue };
        // Closing reads the transcript's last lines and writes the close marker: not on this loop.
        tokio::spawn(async move {
            for shipping in stopped.shipping {
                if let Err(error) = shipping.close().await {
                    warn!(feeder = %name, %error, "session log: the generation was not closed");
                }
            }
        });
    }
    let unshipped: Vec<FeederRecord> = running.into_iter().filter(|record| !shipped.contains_key(&record.name)).collect();
    let mut failed = false;
    for record in unshipped {
        match start(state, stores, settings, &record).await {
            Ok(Some(started)) => {
                info!(feeder = %record.name, session = %started.session, "session log: shipping");
                shipped.insert(record.name.clone(), started);
            }
            Ok(None) => {}
            Err(error) => {
                warn!(feeder = %record.name, %error, "session log: not shipped yet; tried again shortly");
                failed = true;
            }
        }
    }
    failed
}

/// Starts shipping `record`'s log, or none while there is nothing to ship it from: no thread named
/// yet, a vessel whose homes this host cannot read, or a harness version with no recorded log.
async fn start(
    state: &Arc<ControllerRuntimeState>,
    stores: &[Arc<dyn ObjectStore>],
    settings: &Settings,
    record: &FeederRecord,
) -> Result<Option<Shipped>, String> {
    let Some(session) = record.agent_session.clone() else { return Ok(None) };
    let sessions = state.daemon.message_primitives();
    let identity = sessions.sessions().get(&session).and_then(|found| {
        let (harness, thread) = found.state().identity()?;
        Some((harness.to_owned(), thread.to_owned()))
    });
    // No thread observed, no stream key assumed.
    let Some((harness, thread)) = identity else { return Ok(None) };
    let Some(registry) = &state.agent_material else { return Ok(None) };
    let homes = registry.environment_home(&record.environment)?;
    if !tokio::fs::try_exists(homes.join(REQUESTER_HOME_DIR)).await.unwrap_or(false) {
        debug!(feeder = %record.name, "session log: the vessel's homes are not on this host");
        return Ok(None);
    }
    let Some(version) = flotilla_resources::stdlib::stdlib_harness_pins().get(&harness) else {
        debug!(feeder = %record.name, %harness, "session log: no pinned harness version");
        return Ok(None);
    };
    let Some(log) = flotilla_protocol::agent_choice::session_log(&harness, version) else {
        debug!(feeder = %record.name, %harness, %version, "session log: no recorded log for this harness version");
        return Ok(None);
    };
    let role = FearnoughtServers::role(record)?;
    let reads = state.daemon.lifecycle_reads();
    let vessel = record.vessel.clone();
    let vessel = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.vessels()?.get(&vessel, None)))
        .await
        .map_err(|error| error.to_string())??
        .ok_or_else(|| format!("vessel {} is not held", record.vessel))?;
    let home = requester_home(&homes, &vessel.convoy, role, &harness);
    let thread = ThreadId::new(thread)?;
    let key = StreamKey::new(&harness, thread.clone())?;
    let mut shipping = Vec::with_capacity(stores.len());
    for store in stores {
        let stream =
            Stream::open(Arc::clone(store), key.clone(), &session, settings.chunk_bytes).await.map_err(|error| error.to_string())?;
        shipping.push(spawn(stream, Arc::new(HomeTail::new(home.clone(), log.files(), thread.clone())), settings.clone()));
    }
    Ok(Some(Shipped { session, shipping }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    // A crew's home as the vessel names it, under the mount's guest path, is the same home under
    // the mount's host path, inside the environment's home that teardown archives: the daemon
    // reads the file the harness writes, and the file goes with the environment's home.
    #[tokio::test]
    async fn the_host_reads_the_home_the_vessel_writes() {
        let host = tempfile::tempdir().unwrap();
        let env = flotilla_discovery_testkit::TestEnvVars::new([("HOME", host.path().display().to_string())]);
        let registry = AgentMaterialRegistry::new(Arc::new(env));
        let environment = "env-convoy-80d3-work-29934";
        let mount = vessel_homes_mount(&registry, environment).await.unwrap();
        assert!(mount.host_path.as_path().is_dir());
        let home = registry.environment_home(environment).unwrap();
        assert!(mount.host_path.as_path().starts_with(&home));
        for (convoy, role, harness) in [("convoy-80d3#29921", "coder", "codex"), ("c", "governor.1", "claude")] {
            let guest = requester_home(Path::new(CONTAINED_WRITABLE_CONFIG_BASE), convoy, role, harness);
            let below = guest.strip_prefix(mount.environment_path.as_path()).expect("the vessel's home is under the mount");
            assert_eq!(requester_home(&home, convoy, role, harness), mount.host_path.as_path().join(below));
        }
        assert!(vessel_homes_mount(&registry, "env/../escape").await.is_err(), "an environment names one directory");
    }
}
