use clap::Parser;
use drydock::{
    config::{Config, resolve_paths},
    daemon::{Daemon, HostOption},
    local,
};
use std::path::PathBuf;
#[derive(Parser)]
#[command(about = "Supervise drydock providers and serve the provider API")]
struct Args {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Use these externally owned hosts instead of installed companions. Never part of provider configuration.
    #[arg(long)]
    external_host: Vec<PathBuf>,
}
#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
async fn run() -> Result<(), String> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    let (config, socket) = resolve_paths(args.config, args.socket, &rigging_process::ProcessEnvVars)?;
    let socket = std::path::absolute(socket).map_err(|e| e.to_string())?;
    let run = socket.parent().ok_or("socket needs parent directory")?;
    local::private_dir(run)?;
    // Held from before the hosts start; the server's own lock on `<socket>.lock` is taken only at bind.
    let _lock = local::lock(&local::socket_lock_path(&socket, local::DAEMON_LOCK))?;
    _lock.try_lock().map_err(|_| "another daemon owns this socket")?;
    // Before any host starts, so each one joins the job and ends with drydockd.
    #[cfg(windows)]
    local::children_end_with_this_process().map_err(|e| format!("cannot tie drydockd's hosts to its lifetime: {e}"))?;
    let mut options = if args.external_host.is_empty() { HostOption::installed().await? } else { Vec::new() };
    for (i, path) in args.external_host.into_iter().enumerate() {
        options.push(HostOption {
            optional: false,
            name: format!("external-{i}"),
            connection: drydock::HostConnection::ExternalUnix { path },
        });
    }
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|e| e.to_string())?;
    let daemon = Daemon::start(Config::load(&config).await?, run, run.join("keys"), options).await?;
    daemon
        .serve(&local::api_endpoint(&socket), async move {
            #[cfg(unix)]
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}
