//! An operator's ad-hoc shell in an environment at this home: a tool terminal session in no
//! vessel, requested here and realised by the TerminalSession controller. The CLI that asked
//! for it then views it by its address.

use flotilla_address::{Address, Kind};
use flotilla_daemon_api::action_events::ActionEvents;
use flotilla_discovery::environment_manager::ManagedEnvironmentKind;
use flotilla_protocol::{Command, CommandAction, CommandValue, EnvironmentId};
use flotilla_resources::{
    host_direct_environment_name,
    terminal_records::{TerminalLaunchRequest, TerminalLaunchSource},
};
use flotilla_schema::reads::carry;

use super::InProcessDaemon;

const SHELL_COMMAND: &str = "exec \"${SHELL:-/bin/sh}\" -l";
const SHELL_POOL: &str = "cleat";

impl InProcessDaemon {
    pub(super) async fn execute_action_environment_shell(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::EnvironmentShell { environment } = &command.action else {
            return Err("EnvironmentShell action selected the wrong handler".into());
        };
        let events = ActionEvents { node_id: &self.node_id, sink: &self.event_sink };
        let identity = events.start(id, command.description().to_string());
        let result = match self.start_environment_shell(environment).await {
            Ok(address) => CommandValue::TerminalStarted { address },
            Err(message) => CommandValue::Error { message },
        };
        events.finish(id, identity, result);
        Ok(id)
    }

    /// The address of the shell session started in `environment`, an environment id or name.
    async fn start_environment_shell(&self, environment: &str) -> Result<String, String> {
        let name = match EnvironmentId::parse(environment)? {
            EnvironmentId::Host(host) => host_direct_environment_name(host.as_str()),
            EnvironmentId::Provisioned(name) => name,
        };
        let reads = self.lifecycle_reads();
        let found = name.clone();
        let record = tokio::task::spawn_blocking(carry(move || reads.environments()?.find(&found)))
            .await
            .map_err(|error| format!("find environment {name}: {error}"))??
            .ok_or_else(|| format!("environment {name} not found"))?;
        if !record.is_ready() {
            let reading = &record.reading;
            return Err(format!("environment {name} is not live: {} ({})", reading.label(), reading.reason().unwrap_or_default()));
        }
        let resolved = self.resolve_environment_ref(&name).ok_or_else(|| format!("environment {name} is not registered on this host"))?;
        let managed = self.environment_manager.managed_environments().into_iter().find(|(id, _)| *id == resolved.id).map(|(_, kind)| kind);
        let (cwd, registry) = match managed {
            Some(ManagedEnvironmentKind::Provisioned(state)) => {
                (state.handle.capabilities().workspace_root.display().to_string(), state.registry)
            }
            Some(ManagedEnvironmentKind::Direct(state)) => {
                let root = record.spec.host_direct.as_ref().map(|direct| direct.repo_default_dir.clone());
                let home = state.env_bag.find_env_var("HOME").map(str::to_owned);
                (root.or(home).unwrap_or_else(|| "/".into()), state.registry)
            }
            None => return Err(format!("environment {name} has no live handle on this host")),
        };
        // Cleat where the environment offers it; otherwise the pool it prefers.
        let pool = registry
            .as_ref()
            .filter(|registry| !registry.terminal_pools.contains_key(SHELL_POOL))
            .and_then(|registry| registry.terminal_pools.preferred_name())
            .unwrap_or(SHELL_POOL)
            .to_owned();
        let request = TerminalLaunchRequest {
            session: format!("flotilla-shell-{}", uuid::Uuid::new_v4()),
            environment: name,
            vessel: None,
            role: "shell".into(),
            pool,
            cwd,
            env: Default::default(),
            source: TerminalLaunchSource::Tool { command: SHELL_COMMAND.into() },
        };
        let reads = self.lifecycle_reads();
        let (launch, home) = tokio::task::spawn_blocking(carry(move || {
            let terminals = reads.terminals()?;
            Ok::<_, String>((terminals.request(request)?, terminals.home().to_owned()))
        }))
        .await
        .map_err(|error| format!("request the shell: {error}"))??;
        let address =
            Address::root(Kind::Host, &home).and_then(|host| host.child(Kind::Terminal, &launch)).map_err(|error| error.to_string())?;
        Ok(address.to_string())
    }
}
