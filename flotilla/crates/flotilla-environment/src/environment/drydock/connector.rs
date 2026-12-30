//! One vessel's agent connection, through drydock's inward exposure of the
//! agent's socket (drydock#132 case 4). Drydock holds the vessel's link and
//! key; this end only opens the local socket drydock hands back. A vessel whose
//! reach is a relay has no agent socket at the guest path (drydock's `local`
//! module keeps one in each vessel's directory): its host carries the
//! connection, so the agent is opened through drydock's relay route instead,
//! as drydock's own agent client does. Drydock installs the vessel's agent, and
//! alone decides which build it runs.
use super::*;
use crate::environment::agent::{
    client::{AgentClient, ByteStream},
    AgentConnector,
};
use flotilla_protocol::provider::AgentConnectionReport;

/// What the adapter reports for the agent's latest connection.
pub(super) const EXPOSURE_MODE: &str = "inward_exposure";
/// What the adapter reports for a connection through drydock's relay route.
pub(super) const RELAY_MODE: &str = "relay";

pub(super) struct DrydockAgentConnector {
    pub link: Arc<dyn AgentLink>,
    pub exposures: exposures::Exposures,
    pub module: String,
    /// The agent's socket in the vessel.
    pub socket: PathBuf,
    pub timeout: Duration,
    pub platform: wire::Platform,
    /// Where the latest connection went.
    pub report: Arc<std::sync::Mutex<Option<AgentConnectionReport>>>,
    /// Whether the vessel's reach is a relay, asked of drydock once: a provider
    /// declares one kind of reach per backing, which does not change after it is provisioned.
    pub relayed: tokio::sync::OnceCell<bool>,
}

#[async_trait]
impl AgentConnector for DrydockAgentConnector {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        let exposures = &self.exposures;
        let (connected, endpoint, mode) = if self.relayed().await? {
            // Each attempt is its own relayed connection.
            let mut open = || {
                Box::pin(async move {
                    exposures
                        .api
                        .relay(&exposures.instance, &exposures.backing)
                        .await
                        .map_err(|cause| std::io::Error::other(VesselError::from(cause)))
                }) as _
            };
            let connected = self
                .link
                .connect_running(&mut open, &self.platform, self.timeout)
                .await
                .map_err(|cause| VesselError::from(cause).within("agent through drydock relay"))?;
            (connected, RELAY_MODE.to_string(), RELAY_MODE)
        } else {
            let (local, error) = exposures.inward("agent", wire::InwardTarget::Unix(exposures::unix(&self.socket))).await?;
            // Each attempt is its own connection to the agent's socket.
            let mut open = || {
                let local = local.clone();
                Box::pin(async move { Ok(Box::new(tokio::net::UnixStream::connect(&local).await?) as ByteStream) }) as _
            };
            let connected = self.link.connect_running(&mut open, &self.platform, self.timeout).await.map_err(|cause| {
                let failure = VesselError::from(cause).within("agent through drydock");
                match &error {
                    Some(error) => failure.map(|cause| format!("{cause}; exposure {:?}: {}", error.code, error.reason)),
                    None => failure,
                }
            })?;
            (connected, local.display().to_string(), EXPOSURE_MODE)
        };
        *self.report.lock().expect("agent report") = Some(AgentConnectionReport {
            provider: exposures.instance.clone(),
            module: self.module.clone(),
            vessel: exposures.backing.clone(),
            endpoint,
            mode: mode.into(),
        });
        Ok(connected)
    }
}

impl DrydockAgentConnector {
    /// Whether drydock's host carries this vessel's agent connection itself.
    async fn relayed(&self) -> Result<bool, VesselError> {
        let exposures = &self.exposures;
        self.relayed
            .get_or_try_init(|| async {
                let reach = exposures.api.reach_kind(&exposures.instance, &exposures.backing).await?;
                Ok::<_, VesselError>(reach == wire::ReachKind::Relay)
            })
            .await
            .copied()
    }
}
