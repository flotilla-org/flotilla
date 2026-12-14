//! A drydock vessel suspended and resumed through drydockd, whose answers come once the vendor
//! has switched.
use super::*;
use crate::environment::power::{Activity, VesselPower};

/// The resume tokens of one provider instance's suspended vessels, by backing. A token is a
/// secret and is held only here: after a restart only a module whose token is the id resumes.
pub(super) type ResumeTokens = Arc<std::sync::Mutex<HashMap<String, wire::ResumeToken>>>;

pub struct DrydockPower {
    api: Arc<dyn ProviderApi>,
    instance: String,
    backing: String,
    token_is_id: bool,
    tokens: ResumeTokens,
    agent: Option<Arc<AgentRunner>>,
}

impl DrydockPower {
    /// The power of `backing`, when its module suspends with memory kept; `agent` reaches its
    /// agent, absent for a handle not yet provisioned.
    pub fn new(
        api: Arc<dyn ProviderApi>,
        instance: String,
        backing: String,
        capabilities: &wire::Capabilities,
        agent: Option<Arc<AgentRunner>>,
    ) -> Option<Self> {
        keeps_memory(capabilities).then(|| Self {
            api,
            instance,
            backing,
            token_is_id: capabilities.semantics.token_is_id,
            tokens: ResumeTokens::default(),
            agent,
        })
    }

    pub(super) fn with_tokens(self, tokens: ResumeTokens) -> Self {
        Self { tokens, ..self }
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
        agent.activity().await
    }

    async fn suspend(&self) -> Result<(), String> {
        let token = self.api.suspend(&self.instance, &self.backing).await.map_err(api_error)?;
        self.tokens.lock().expect("resume tokens").insert(self.backing.clone(), token);
        // The connection does not outlive the suspend; the next use connects again.
        if let Some(agent) = &self.agent {
            agent.disconnect().await;
        }
        Ok(())
    }

    async fn resume(&self) -> Result<(), String> {
        let held = self.tokens.lock().expect("resume tokens").get(&self.backing).cloned();
        let token = match held {
            Some(token) => token,
            None if self.token_is_id => wire::ResumeToken { token: self.backing.clone() },
            None => return Err(format!("no resume token is held for vessel {}", self.backing)),
        };
        self.api.resume(&self.instance, &self.backing, &token).await.map_err(api_error)?;
        self.tokens.lock().expect("resume tokens").remove(&self.backing);
        match &self.agent {
            Some(agent) => VesselAgent::ready(agent).await,
            None => Ok(()),
        }
    }
}
