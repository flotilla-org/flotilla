//! This daemon's own host as it reads it in memory (#3108).
//!
//! The stored Host keeps only what remote readers decide on. Figures that change with every
//! reading, or that only an operator looks at, stay here: the free disk, the daemon's version and
//! start time, and blob sync. Reads show them for the host answering; other hosts' come from
//! their daemons' metrics.

use std::{collections::BTreeSet, sync::Arc};

use chrono::{DateTime, Utc};
use flotilla_daemon_api::action_events::ActionEvents;
use flotilla_protocol::{BlobSyncStatus, Command, CommandValue, ProvisioningTarget};

use super::InProcessDaemon;

/// Where this daemon's blob sync stands, read from its blob store.
#[async_trait::async_trait]
pub trait BlobSyncReading: Send + Sync {
    async fn blob_sync(&self) -> BlobSyncStatus;
}

/// What the daemon runtime tells this daemon about itself once it starts.
pub struct LocalHostIdentity {
    pub version: String,
    pub started_at: DateTime<Utc>,
    pub blob_sync: Option<Arc<dyn BlobSyncReading>>,
}

/// The agent adapters this host is expected to have, and those an acceptance stopped expecting.
pub struct AcceptedAdapters {
    pub dropped: BTreeSet<String>,
    pub expected: BTreeSet<String>,
}

/// Takes the agent adapters this host has now as those it is expected to have, and records that
/// before it answers.
#[async_trait::async_trait]
pub trait AdapterAcceptance: Send + Sync {
    async fn accept_present(&self) -> Result<AcceptedAdapters, String>;
}

impl InProcessDaemon {
    /// Set once, by the daemon runtime as it starts; refused a second time.
    pub fn install_adapter_acceptance(&self, acceptance: Arc<dyn AdapterAcceptance>) -> Result<(), String> {
        self.adapter_acceptance.set(acceptance).map_err(|_| "the adapter acceptance is already installed".to_string())
    }

    pub(super) async fn execute_action_host_accept_adapters(&self, id: u64, command: &Command) -> Result<u64, String> {
        let events = ActionEvents { node_id: &self.node_id, sink: &self.event_sink };
        let identity = events.start(id, command.description().to_string());
        let result = match self.accept_adapters(command.provisioning_target.as_ref()).await {
            Ok(AcceptedAdapters { dropped, expected }) => {
                CommandValue::HostAdaptersAccepted { host: self.host_name.to_string(), dropped, expected }
            }
            Err(message) => CommandValue::Error { message },
        };
        events.finish(id, identity, result);
        Ok(id)
    }

    async fn accept_adapters(&self, target: Option<&ProvisioningTarget>) -> Result<AcceptedAdapters, String> {
        // A command about an SSH host runs here, at the daemon that drives it.
        if let Some(ProvisioningTarget::Host { host }) = target {
            if *host != self.host_name && host.as_str() != self.node_id.as_str() {
                return Err(format!("host `{host}` runs no flotillad of its own, so it is not held to a set of agent adapters"));
            }
        }
        self.adapter_acceptance.get().ok_or("this daemon is still starting: try again")?.accept_present().await
    }
}

/// One in-memory reading of this daemon's own host. Absent figures were not read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalHostReading {
    pub disk_free_bytes: Option<u64>,
    pub admission_free_space_floor_bytes: Option<u64>,
    pub daemon_version: Option<String>,
    pub daemon_started_at: Option<DateTime<Utc>>,
    pub blob_sync: Option<BlobSyncStatus>,
}
