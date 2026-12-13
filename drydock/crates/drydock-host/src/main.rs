use drydock_host::{Host, reference};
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
    registry.insert("docker_engine".into(), std::sync::Arc::new(drydock_host::docker_engine::DockerEngineModule));
    registry.insert("docker_sandboxes".into(), std::sync::Arc::new(drydock_host::docker_sandboxes::DockerSandboxesModule::new()?));
    registry.insert("e2b".into(), std::sync::Arc::new(drydock_host::e2b::E2bModule::new()));
    #[cfg(target_os = "linux")]
    registry.insert("firecracker".into(), std::sync::Arc::new(drydock_host::firecracker::FirecrackerModule));
    registry.insert("local".into(), std::sync::Arc::new(drydock_host::local::LocalModule));
    registry.insert("runtime".into(), std::sync::Arc::new(drydock_host::runtime::RuntimeModule));
    registry.insert("archil".into(), std::sync::Arc::new(drydock_host::archil::ArchilModule::new()?));
    registry.insert("sail".into(), std::sync::Arc::new(drydock_host::sail::SailModule::new()?));
    registry.insert("sprites".into(), std::sync::Arc::new(drydock_host::sprites::SpritesModule::new()?));
    registry.insert("ssh_host".into(), std::sync::Arc::new(drydock_host::ssh_host::SshHostModule));
    registry.insert("tensorlake".into(), std::sync::Arc::new(drydock_host::tensorlake::TensorlakeModule::new()?));
    let host = Host::new(registry);
    // Register SIGTERM before binding so managed shutdown always drains streams.
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async move {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
    };
    match args.as_slice() {
        [flag, path] if flag == "--unix" => host.serve_unix(path, shutdown).await,
        [flag, address, token_flag, path] if flag == "--tcp" && token_flag == "--token-file" => {
            host.serve_tcp(address.parse().map_err(std::io::Error::other)?, path, shutdown).await
        }
        _ => Err(std::io::Error::other("usage: drydock-host --unix PATH | --tcp LOOPBACK:PORT --token-file PATH")),
    }
}
