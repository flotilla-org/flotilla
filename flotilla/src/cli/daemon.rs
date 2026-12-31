use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use color_eyre::Result;
use flotilla_cli::cli::args::{Cli, CliPaths, DevModeSubCommand};

/// The remote half of `--daemon ssh://...`: copy stdio to this host's daemon
/// socket. A missing daemon is reported to the client.
pub(crate) async fn run_daemon_bridge(cli: &Cli) -> Result<()> {
    cli.require_local_daemon("daemon-bridge")?;
    #[cfg(unix)]
    {
        flotilla_client::bridge::bridge_stdio(&cli.socket_path()).await.map_err(|error| color_eyre::eyre::eyre!(error))
    }
    #[cfg(not(unix))]
    {
        Err(color_eyre::eyre::eyre!("daemon-bridge serves a local Unix daemon socket, which this platform does not host"))
    }
}

pub(crate) async fn run_daemon(cli: &Cli, timeout_secs: u64, http_listen: Option<&str>) -> Result<()> {
    cli.require_local_daemon("daemon")?;
    let daemon_binary = resolve_flotillad_binary()?;
    let CliPaths { config_dir, state_dir, socket_path } = cli.daemon_paths().map_err(|error| color_eyre::eyre::eyre!(error))?;
    flotilla_paths::path_policy::ensure_daemon_socket_belongs_to_config(&socket_path, &config_dir)
        .map_err(|error| color_eyre::eyre::eyre!(error))?;
    let mut command = tokio::process::Command::new(&daemon_binary);
    command.arg("--timeout").arg(timeout_secs.to_string());
    command.arg("--config-dir").arg(config_dir);
    command.arg("--state-dir").arg(state_dir);
    command.arg("--socket").arg(socket_path);
    if let Some(address) = http_listen {
        command.arg("--http-listen").arg(address);
    }
    let status = command.status().await.map_err(|error| color_eyre::eyre::eyre!("cannot run `{}`: {error}", daemon_binary.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(color_eyre::eyre::eyre!(
            "flotillad exited with status {}",
            status.code().map(|code| code.to_string()).unwrap_or_else(|| "signal".to_string())
        ))
    }
}

pub(crate) async fn run_daemon_stop(cli: &Cli) -> Result<()> {
    cli.require_local_daemon("daemon stop")?;
    let socket_path = cli.socket_path();
    let paths = cli.client_paths().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let outcome = flotilla_client::shutdown_existing_or_absent(&socket_path, &paths.state_dir)
        .await
        .map_err(|error| color_eyre::eyre::eyre!("could not stop daemon at {}: {error}", socket_path.display()))?;
    if outcome == flotilla_client::ShutdownOutcome::NotRunning {
        println!("Daemon is not running.");
        return Ok(());
    }
    wait_for_socket_removal(&socket_path).await?;
    println!("Daemon stopped.");
    Ok(())
}

async fn wait_for_socket_removal(socket_path: &Path) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        while socket_path.exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| color_eyre::eyre::eyre!("daemon accepted shutdown but did not exit within 30s"))?;
    Ok(())
}

pub(crate) async fn run_daemon_dev_mode(cli: &Cli, command: DevModeSubCommand) -> Result<()> {
    cli.require_local_daemon("daemon dev-mode")?;
    match command {
        DevModeSubCommand::Enable => {
            // Disable first. Even if graceful shutdown fails, the supervisor cannot
            // resurrect the fleet daemon while we finish unloading the job.
            set_fleet_daemon_enabled(false)?;
            let socket_path = cli.socket_path();
            let shutdown_error = if socket_path.exists() { flotilla_client::shutdown_existing(&socket_path).await.err() } else { None };
            stop_fleet_daemon_service()?;
            if socket_path.exists() {
                wait_for_socket_removal(&socket_path).await?;
            }
            if let Some(error) = shutdown_error {
                tracing::debug!(%error, "fleet daemon did not accept graceful shutdown before supervisor stop");
            }
            println!("Daemon dev mode enabled; the fleet daemon service is disabled and stopped.");
            Ok(())
        }
        DevModeSubCommand::Disable => {
            set_fleet_daemon_enabled(true)?;
            start_fleet_daemon_service()?;
            println!("Daemon dev mode disabled; the fleet daemon service is enabled and started.");
            Ok(())
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(unused_variables))]
fn set_fleet_daemon_enabled(enabled: bool) -> Result<()> {
    #[cfg(target_os = "macos")]
    return flotilla_client::launchd::set_agent_enabled(enabled).map_err(|error| color_eyre::eyre::eyre!(error));
    #[cfg(target_os = "linux")]
    return flotilla_client::systemd::set_unit_enabled(enabled).map_err(|error| color_eyre::eyre::eyre!(error));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(color_eyre::eyre::eyre!("daemon dev mode is only available on macOS and Linux fleet hosts"))
}

fn stop_fleet_daemon_service() -> Result<()> {
    #[cfg(target_os = "macos")]
    return flotilla_client::launchd::bootout_agent().map_err(|error| color_eyre::eyre::eyre!(error));
    #[cfg(target_os = "linux")]
    return flotilla_client::systemd::stop_unit().map_err(|error| color_eyre::eyre::eyre!(error));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(color_eyre::eyre::eyre!("daemon dev mode is only available on macOS and Linux fleet hosts"))
}

fn start_fleet_daemon_service() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        flotilla_client::launchd::bootstrap_agent().map_err(|error| color_eyre::eyre::eyre!(error))?;
        flotilla_client::launchd::kickstart_agent().map_err(|error| color_eyre::eyre::eyre!(error))
    }
    #[cfg(target_os = "linux")]
    return flotilla_client::systemd::start_unit().map_err(|error| color_eyre::eyre::eyre!(error));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(color_eyre::eyre::eyre!("daemon dev mode is only available on macOS and Linux fleet hosts"))
}

fn resolve_flotillad_binary() -> Result<PathBuf> {
    if let Ok(path) = std::env::var("FLOTILLAD_BIN") {
        return Ok(PathBuf::from(path));
    }

    let current = std::env::current_exe()?;
    let parent = current.parent().ok_or_else(|| color_eyre::eyre::eyre!("current executable has no parent directory"))?;
    let mut candidates = vec![parent.join("flotillad")];
    if parent.file_name().is_some_and(|name| name == "deps") {
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.join("flotillad"));
        }
    }

    candidates
        .into_iter()
        .find(|candidate| candidate.exists())
        .ok_or_else(|| color_eyre::eyre::eyre!("failed to locate flotillad next to {}", current.display()))
}
