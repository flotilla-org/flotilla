use std::time::Duration;

use color_eyre::Result;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction};

use crate::cli::args::{Cli, CliPaths};

use super::connection::{connect_cli_socket, connect_daemon, host_daemon_socket_required, reset_sigpipe};
use super::targets::resolve_optional_host_node;

pub async fn run_status(cli: &Cli, format: OutputFormat) -> Result<()> {
    reset_sigpipe();
    let endpoint = cli.daemon_endpoint().map_err(|e| color_eyre::eyre::eyre!(e))?;
    crate::cli::run_status(&endpoint, format).await.map_err(|e| color_eyre::eyre::eyre!(e))
}

pub async fn run_watch(cli: &Cli, format: OutputFormat) -> Result<()> {
    reset_sigpipe();
    let endpoint = cli.daemon_endpoint().map_err(|e| color_eyre::eyre::eyre!(e))?;
    crate::cli::run_watch(&endpoint, format).await.map_err(|e| color_eyre::eyre::eyre!(e))
}

pub async fn run_wait(
    cli: &Cli,
    leaves: Vec<flotilla_protocol::Leaf>,
    namespace: String,
    freshness_demand: Option<chrono::DateTime<chrono::Utc>>,
    timeout_seconds: Option<u64>,
    format: OutputFormat,
) -> Result<()> {
    reset_sigpipe();
    let CliPaths { config_dir, state_dir, socket_path } = cli.client_paths().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let remote = cli.remote_daemon().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let daemon = connect_cli_socket(
        remote.as_ref(),
        &socket_path,
        &config_dir,
        &state_dir,
        host_daemon_socket_required(std::env::var_os("FLOTILLA_CONTAINED_HOST_DAEMON").as_deref()),
    )
    .await
    .map_err(|error| color_eyre::eyre::eyre!(error))?;
    let request = flotilla_protocol::WaitSubscriptionRequest { namespace, leaves, freshness_demand };
    let (subscription_id, mut events) = daemon.subscribe_wait(request).await.map_err(|error| color_eyre::eyre::eyre!(error))?;
    let wait = async move {
        loop {
            match events.recv().await {
                Ok(Ok(fire)) if fire.subscription_id == subscription_id => break Ok(fire),
                Ok(Err(failure)) if failure.subscription_id == subscription_id => {
                    break Err(color_eyre::eyre::eyre!("wait failed: {}", failure.reason));
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    break Err(color_eyre::eyre::eyre!("wait event stream lagged by {skipped} event(s); condition may have fired"));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break Err(color_eyre::eyre::eyre!("daemon restarted"));
                }
            }
        }
    };
    let fire = match timeout_seconds {
        Some(seconds) => tokio::time::timeout(Duration::from_secs(seconds), wait)
            .await
            .map_err(|_| color_eyre::eyre::eyre!("timed out waiting for condition after {seconds}s"))??,
        None => wait.await?,
    };
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string(&fire)?),
        OutputFormat::Human => println!("condition fired: {} (value: {})", fire.leaf, fire.value),
    }
    Ok(())
}

pub async fn run_logs(cli: &Cli, host: Option<&str>, since: Option<Duration>, level: Option<String>, target: Option<String>) -> Result<()> {
    reset_sigpipe();
    let node_id = resolve_optional_host_node(cli, host).await?;
    let daemon = connect_daemon(cli).await?;
    let result = daemon
        .execute_query(
            Command {
                node_id,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::QueryDaemonLogs {
                    query: flotilla_protocol::commands::DaemonLogQuery {
                        since_seconds: since.map(|duration| duration.as_secs()),
                        level,
                        target,
                    },
                },
            },
            uuid::Uuid::new_v4(),
        )
        .await
        .map_err(|error| color_eyre::eyre::eyre!(error))?;
    match result {
        CommandValue::DaemonLogs { lines } => {
            for line in lines {
                println!("{line}");
            }
            Ok(())
        }
        CommandValue::Error { message } => Err(color_eyre::eyre::eyre!(message)),
        other => Err(color_eyre::eyre::eyre!("unexpected daemon logs response: {other:?}")),
    }
}
