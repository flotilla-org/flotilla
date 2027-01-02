use drydock_host::{Host, parts, reference};
#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut registry = reference::registry();
    registry.insert("daytona".into(), std::sync::Arc::new(drydock_host::daytona::DaytonaModule));
    registry.insert("docker_engine".into(), std::sync::Arc::new(drydock_host::docker_engine::DockerEngineModule::default()));
    registry.insert("docker_sandboxes".into(), std::sync::Arc::new(drydock_host::docker_sandboxes::DockerSandboxesModule::new()?));
    registry.insert("e2b".into(), std::sync::Arc::new(drydock_host::e2b::E2bModule::new()));
    #[cfg(target_os = "linux")]
    registry.insert("firecracker".into(), std::sync::Arc::new(drydock_host::firecracker::FirecrackerModule));
    #[cfg(windows)]
    registry.insert("hyperv".into(), std::sync::Arc::new(drydock_host::hyperv::HyperVModule));
    #[cfg(unix)]
    registry.insert("local".into(), std::sync::Arc::new(drydock_host::local::LocalModule::default()));
    registry.insert("runtime".into(), std::sync::Arc::new(drydock_host::runtime::RuntimeModule));
    registry.insert("archil".into(), std::sync::Arc::new(drydock_host::archil::ArchilModule::new()?));
    registry.insert("sail".into(), std::sync::Arc::new(drydock_host::sail::SailModule::new()?));
    registry.insert("sprites".into(), std::sync::Arc::new(drydock_host::sprites::SpritesModule));
    #[cfg(unix)]
    registry.insert("ssh_host".into(), std::sync::Arc::new(drydock_host::ssh_host::SshHostModule));
    registry.insert("tensorlake".into(), std::sync::Arc::new(drydock_host::tensorlake::TensorlakeModule::new()?));
    let mut host = Host::new(registry);
    if let Some(files) = std::env::var_os(parts::VARIABLE) {
        let own = rigging_paths::PathPolicy::from_env("drydock", &rigging_process::ProcessEnvVars).map_err(std::io::Error::other)?;
        host = host.with_files(parts::Folders { files: files.into(), kept: own.cache_dir.join("provider-files") });
    }
    serve(host, &args).await
}

#[cfg(unix)]
async fn serve(host: Host, args: &[String]) -> std::io::Result<()> {
    // Register SIGTERM before binding so managed shutdown always drains streams.
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async move {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
    };
    match args {
        [flag, path] if flag == "--unix" => host.serve_unix(path, shutdown).await,
        [flag, address, token_flag, path] if flag == "--tcp" && token_flag == "--token-file" => {
            host.serve_tcp(address.parse().map_err(std::io::Error::other)?, path, shutdown).await
        }
        _ => Err(std::io::Error::other("usage: drydock-host --unix PATH | --tcp LOOPBACK:PORT --token-file PATH")),
    }
}

/// On Windows the host serves one named pipe, which only this account can open.
#[cfg(windows)]
async fn serve(host: Host, args: &[String]) -> std::io::Result<()> {
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
    };
    match args {
        [flag, name] if flag == "--pipe" => host.serve_pipe(name, shutdown).await,
        _ => Err(std::io::Error::other("usage: drydock-host --pipe \\\\.\\pipe\\NAME")),
    }
}
