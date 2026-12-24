//! Connection-only CLI plumbing shared with the contained executable. That
//! executable always requires the host daemon.
use crate::cli::args::{Cli, CliPaths};
use color_eyre::Result;
use flotilla_client::{DaemonEndpoint, SocketDaemon};
use flotilla_daemon_api::daemon::DaemonHandle;
#[cfg(unix)]
use std::path::PathBuf;
use std::{path::Path, sync::Arc};

pub fn host_daemon_socket_required(marker: Option<&std::ffi::OsStr>) -> bool {
    marker.is_some()
}
pub fn cli_surface_from(role: Option<&str>, namespace: Option<&str>) -> flotilla_protocol::SurfaceDeclaration {
    let namespace = namespace.unwrap_or("flotilla");
    let principal_ref = match role.filter(|role| !role.trim().is_empty()) {
        Some(role) => flotilla_protocol::PrincipalRef { namespace: namespace.into(), name: format!("{role} agent") },
        None => flotilla_protocol::PrincipalRef::implicit_for_namespace(namespace),
    };
    flotilla_protocol::SurfaceDeclaration { principal_ref }
}
#[cfg(unix)]
pub fn reset_sigpipe() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}
#[cfg(not(unix))]
pub fn reset_sigpipe() {}

/// Connects to the daemon at `endpoint` as this process's caller, whose directories are
/// `config_dir` and `state_dir`. A contained process requires its host's daemon.
pub async fn connect_endpoint(endpoint: &DaemonEndpoint, config_dir: &Path, state_dir: &Path) -> Result<Arc<SocketDaemon>, String> {
    let surface =
        cli_surface_from(std::env::var("FLOTILLA_CREW_ROLE").ok().as_deref(), std::env::var("FLOTILLA_NAMESPACE").ok().as_deref());
    let contained = host_daemon_socket_required(std::env::var_os("FLOTILLA_CONTAINED_HOST_DAEMON").as_deref());
    flotilla_client::connect_client(endpoint, config_dir, state_dir, contained, surface).await
}

/// Connects to the daemon `cli` names.
pub async fn connect_socket(cli: &Cli) -> Result<Arc<SocketDaemon>, String> {
    let CliPaths { config_dir, state_dir, .. } = cli.client_paths()?;
    connect_endpoint(&cli.daemon_endpoint()?, &config_dir, &state_dir).await
}

pub async fn connect_daemon(cli: &Cli) -> Result<Arc<dyn DaemonHandle>> {
    Ok(connect_socket(cli).await.map_err(color_eyre::eyre::Report::msg)?)
}

/// The endpoint on this machine where the daemon `cli` names serves HTTP, once it answers there.
#[cfg(unix)]
pub async fn answering(cli: &Cli) -> Result<PathBuf, String> {
    let endpoint = cli.daemon_endpoint()?;
    let local = endpoint.local_endpoint().ok_or_else(|| format!("{endpoint} is reached over ssh, which serves no verbs or tables"))?;
    drop(connect_socket(cli).await?);
    Ok(local.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crew_cli_surface_identifies_the_agent_role() {
        let surface = cli_surface_from(Some("governor"), Some("fleet"));

        assert_eq!(surface.principal_ref.namespace, "fleet");
        assert_eq!(surface.principal_ref.name, "governor agent");
    }

    #[test]
    fn human_cli_surface_uses_the_implicit_principal() {
        let surface = cli_surface_from(None, Some("fleet"));

        assert_eq!(surface.principal_ref, flotilla_protocol::PrincipalRef::implicit_for_namespace("fleet"));
    }

    #[test]
    fn contained_cli_socket_environment_requires_the_host_daemon() {
        assert!(host_daemon_socket_required(Some(std::ffi::OsStr::new("1"))));
        assert!(!host_daemon_socket_required(None));
    }
}
