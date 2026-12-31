//! Credential-free crew launch probe, discovered only by an isolated canary.

use super::*;

pub(super) struct FleetCanaryAdapter;

/// The probe is a checkout script run by `bash`, which the image must carry.
pub(super) const HARNESS: Harness = Harness { adapter: "fleet-canary", binary: "bash", account_access: None };

#[async_trait]
impl AgentAdapter for FleetCanaryAdapter {
    fn id(&self) -> &'static str {
        "fleet-canary"
    }

    async fn prepare(&self, _cwd: &ExecutionEnvironmentPath, _brief: &TerminalBrief) -> Result<(), String> {
        // The committed scratch repository supplies the probe; it writes only
        // container-local /tmp files, so no checkout cleanup is necessary.
        Ok(())
    }

    fn launch(&self, request: &AgentLaunchRequest) -> Result<AgentLaunchPlan, String> {
        if request.model.is_some() {
            return Err("fleet-canary adapter does not use a model".into());
        }
        Ok(AgentLaunchPlan {
            command: format!("{} .flotilla/fleet-canary-agent.sh", HARNESS.binary),
            env: request.environment.clone(),
            stance: TRUSTED_IMPLICIT_STANCE.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_discovery_api::EnvironmentAssertion;

    // The probe must be unavailable to ordinary daemons and preserve all
    // seam-selected launch values when explicitly enabled.
    #[test]
    fn canary_is_opt_in_and_preserves_the_selected_environment() {
        let runner = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let ordinary = AgentAdapterRegistry::discover(&EnvironmentBag::new(), runner.clone());
        assert!(ordinary.get("fleet-canary").is_none());
        let disabled = EnvironmentBag::new().with(EnvironmentAssertion::env_var("FLOTILLA_FLEET_CANARY", "0"));
        assert!(AgentAdapterRegistry::discover(&disabled, runner.clone()).get("fleet-canary").is_none());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::env_var("FLOTILLA_FLEET_CANARY", "1"));
        let registry = AgentAdapterRegistry::discover(&bag, runner);
        let adapter = registry.get("fleet-canary").expect("enabled canary");
        let mut request = AgentLaunchRequest {
            shape: super::BriefShape::Sectioned,
            role: "probe".into(),
            model: None,
            brief: TerminalBrief { path: "unused".into(), content: String::new(), artifact_digest: None, copies: Vec::new() },
            environment: Vec::new(),
            fulfilment_grants: None,
            resume: None,
            project: None,
        };
        // Adapter environment contains delivered material only; the terminal
        // pool adds the vessel baseline after the launch plan is prepared.
        request.environment = vec![("CLAUDE_CONFIG_DIR".into(), "/tmp/flotilla-config/canary/crews/probe".into())];
        let plan = adapter.launch(&request).expect("isolated launch");
        assert_eq!(plan.env, request.environment);
        assert_eq!(plan.command, "bash .flotilla/fleet-canary-agent.sh");
        request.model = Some("unused-model".into());
        assert!(adapter.launch(&request).is_err());
    }

    // Fulfilment probes look for the canary's harness only where discovery would offer the canary.
    #[test]
    fn the_canary_harness_is_probed_only_where_the_canary_is_enabled() {
        struct Env(Option<&'static str>);
        impl flotilla_provider_runtime::EnvVars for Env {
            fn get(&self, key: &str) -> Option<String> {
                (key == "FLOTILLA_FLEET_CANARY").then_some(self.0).flatten().map(str::to_owned)
            }
        }
        for (value, expected) in [(None, false), (Some("0"), false), (Some("1"), true)] {
            assert_eq!(built_in_harnesses(&Env(value)).any(|harness| harness == HARNESS), expected, "{value:?}");
        }
        assert_eq!(HARNESS.binary, "bash");
    }

    #[test]
    fn a_vessel_environment_carrying_the_enabling_variable_offers_the_canary() {
        let (name, value) = adapter_enabling_env("fleet-canary").expect("the canary is offered only on request");
        let bag = EnvironmentBag::new().with(flotilla_discovery_api::EnvironmentAssertion::env_var(name, value));
        let registry = AgentAdapterRegistry::discover(&bag, Arc::new(flotilla_provider_runtime::ProcessCommandRunner));
        assert!(registry.get("fleet-canary").is_some());
        assert_eq!(adapter_enabling_env("claude-code"), None);
        assert_eq!(adapter_enabling_env("codex"), None);
    }
}
