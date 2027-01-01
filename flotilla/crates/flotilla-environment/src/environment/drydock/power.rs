//! A drydock vessel suspended and resumed through drydockd, whose answers come once the vendor
//! has switched.
use super::*;
use crate::environment::power::{Activity, VesselPower};

/// The resume tokens of one provider instance's suspended vessels, by backing. A token is a
/// secret and is held only here: after a restart only a module whose token is the id resumes.
pub(super) type ResumeTokens = Arc<std::sync::Mutex<HashMap<String, wire::ResumeToken>>>;

/// Suspends and resumes one backing, whether or not its module keeps memory when it does.
pub(super) struct Switch {
    api: Arc<dyn ProviderApi>,
    instance: String,
    backing: String,
    suspends: bool,
    token_is_id: bool,
    tokens: ResumeTokens,
}

impl Switch {
    /// The switch of `backing`, keeping its resume token among the provider instance's `tokens`.
    pub(super) fn new(
        api: Arc<dyn ProviderApi>,
        instance: String,
        backing: String,
        capabilities: &wire::Capabilities,
        tokens: ResumeTokens,
    ) -> Self {
        let (suspends, token_is_id) = (capabilities.suspend_resume, capabilities.semantics.token_is_id);
        Self { api, instance, backing, suspends, token_is_id, tokens }
    }

    fn supported(&self) -> Result<(), String> {
        self.suspends.then_some(()).ok_or_else(|| format!("drydock provider {} does not stop or start a vessel", self.instance))
    }

    pub(super) async fn suspend(&self) -> Result<(), String> {
        self.supported()?;
        let token = self.api.suspend(&self.instance, &self.backing).await.map_err(api_error)?;
        self.tokens.lock().expect("resume tokens").insert(self.backing.clone(), token);
        Ok(())
    }

    pub(super) async fn resume(&self) -> Result<(), String> {
        self.supported()?;
        let held = self.tokens.lock().expect("resume tokens").get(&self.backing).cloned();
        let token = match held {
            Some(token) => token,
            None if self.token_is_id => wire::ResumeToken { token: self.backing.clone() },
            None => return Err(format!("no resume token is held for vessel {}", self.backing)),
        };
        self.api.resume(&self.instance, &self.backing, &token).await.map_err(api_error)?;
        self.tokens.lock().expect("resume tokens").remove(&self.backing);
        Ok(())
    }
}

pub(super) struct DrydockPower {
    switch: Arc<Switch>,
    agent: Option<Arc<AgentRunner>>,
}

impl DrydockPower {
    /// The power of `switch`'s backing, when its module suspends with memory kept; `agent` reaches its
    /// agent, absent for a handle not yet provisioned.
    pub(super) fn new(switch: Arc<Switch>, capabilities: &wire::Capabilities, agent: Option<Arc<AgentRunner>>) -> Option<Self> {
        keeps_memory(capabilities).then_some(Self { switch, agent })
    }
}

/// Whether the module suspends at all and keeps processes and memory when it does.
pub(super) fn keeps_memory(capabilities: &wire::Capabilities) -> bool {
    capabilities.suspend_resume && capabilities.suspend_preserves_memory == Some(true)
}

#[async_trait]
impl VesselPower for DrydockPower {
    async fn activity(&self) -> Result<Activity, String> {
        let agent = self.agent.as_ref().ok_or("the vessel's agent is not connected")?;
        Ok(agent.activity().await?)
    }

    async fn suspend(&self) -> Result<(), String> {
        self.switch.suspend().await?;
        // The connection does not outlive the suspend; the next use connects again.
        if let Some(agent) = &self.agent {
            agent.disconnect().await;
        }
        Ok(())
    }

    async fn resume(&self) -> Result<(), String> {
        self.switch.resume().await?;
        match &self.agent {
            Some(agent) => Ok(VesselAgent::ready(agent).await?),
            None => Ok(()),
        }
    }
}
