use std::{
    io::IsTerminal,
    mem::ManuallyDrop,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use flotilla_config::{
    log_file::{rotating_log_writer, DAEMON_LOG_DIRECTORY, DAEMON_LOG_FILE},
    ConfigStore, DaemonConfig,
};
use flotilla_discovery::DiscoveryRuntime;
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_paths::path_policy::PathPolicy;
use flotilla_tracing::allocations::{self, traced};
use flotilla_tracing::TracerProvider as _;
use flotilla_tracing::{KeyValue, QueueIdGenerator, Resource, Sampler, SdkTracerProvider};
use tracing::{info, Subscriber};
use tracing_subscriber::{
    filter::filter_fn, fmt::MakeWriter, layer::SubscriberExt, registry::LookupSpan, util::SubscriberInitExt, Layer as _,
};

use crate::{
    blobs::FleetStore,
    resource_limits::raise_file_descriptor_limit,
    restart_history::DaemonLifecycle,
    runtime::{DaemonRuntime, RuntimeOptions},
    server::{DaemonServer, HttpListenAddress},
    DAEMON_SOCKET_DISCOVERY_RELATIVE_PATH,
};

/// What a start reads from `daemon.toml` before it does anything else.
struct Settings {
    daemon_config: DaemonConfig,
    http_listen: Option<HttpListenAddress>,
    filter: tracing_subscriber::EnvFilter,
    trace_provider: SdkTracerProvider,
}

impl Settings {
    /// `http_listen` overrides `daemon.toml`'s `[http] listen`.
    async fn read(config: &ConfigStore, http_listen: Option<&str>) -> Result<Self, String> {
        let daemon_config = config.load_daemon_config()?;
        // Refuse a non-loopback listener before doing anything else (ADR 0065).
        let http_listen = match http_listen.or(daemon_config.http.listen.as_deref()) {
            Some(spec) => Some(HttpListenAddress::resolve(spec).await?),
            None => None,
        };
        // A host names its fleet (#4980).
        daemon_config.fleet()?;
        let filter = log_filter(daemon_config.logging.filter.as_deref())?;
        let host_name =
            daemon_config.host_name.clone().map(flotilla_protocol::HostName::new).unwrap_or_else(flotilla_protocol::HostName::local);
        let trace_provider = trace_provider(daemon_config.tracing.as_ref(), host_name.as_str())?;
        Ok(Self { daemon_config, http_listen, filter, trace_provider })
    }
}

/// What is logged: `directives`, or `RUST_LOG`'s without them.
pub(crate) fn log_filter(directives: Option<&str>) -> Result<tracing_subscriber::EnvFilter, String> {
    // Hardcoded directives are appended after RUST_LOG and take precedence,
    // so these noisy crates stay at INFO even if RUST_LOG sets them to DEBUG.
    let builder = tracing_subscriber::EnvFilter::builder().with_default_directive(tracing_subscriber::filter::LevelFilter::DEBUG.into());
    let filter = match directives {
        Some(directives) => builder.parse(directives).map_err(|error| format!("invalid daemon logging filter: {error}"))?,
        None => builder.from_env_lossy(),
    };
    // An operation's span is never logged; it is what its allocations are counted by.
    let operations = format!("{}=info", flotilla_tracing::allocations::OPERATION_TARGET);
    Ok(["h2=info", "hyper=info", "reqwest=info", "rustls=info", operations.as_str()]
        .into_iter()
        .fold(filter, |f, d| f.add_directive(d.parse().expect("valid directive"))))
}

/// The rest of what a start refuses on in this host's configuration, read before the store is
/// opened so that a refused start leaves the store as the previous generation wrote it: `hosts.toml`
/// and the blob stores. Its callers read observation roots.
fn preflight(config: &ConfigStore, daemon_config: &DaemonConfig) -> Result<(), String> {
    config.load_hosts()?;
    FleetStore::connect_all(daemon_config)?;
    daemon_config.charter_token_repository()?;
    Ok(())
}

/// Everything a start would refuse on in this host's configuration, read as the start reads it,
/// without opening the store, binding a socket or starting anything.
pub async fn check_config(config_dir: &Path, state_dir: &Path, http_listen: Option<&str>) -> Result<(), String> {
    let config = ConfigStore::new(DaemonHostPath::new(config_dir), DaemonHostPath::new(state_dir));
    let settings = Settings::read(&config, http_listen).await?;
    config.load_observation_roots()?;
    with_trace_shutdown(settings.trace_provider, async { preflight(&config, &settings.daemon_config) }).await
}

/// `http_listen` overrides `daemon.toml`'s `[http] listen`.
pub async fn run(
    socket_path: &Path,
    config_dir: &Path,
    state_dir: &Path,
    timeout_secs: u64,
    http_listen: Option<&str>,
) -> Result<(), String> {
    // Held until the process ends: what is still running on a thread when this returns may yet
    // write to the store, and the next daemon must not have opened it by then.
    let lifecycle = ManuallyDrop::new(DaemonLifecycle::begin(state_dir)?);
    let config = Arc::new(ConfigStore::new(DaemonHostPath::new(config_dir), DaemonHostPath::new(state_dir)));
    let Settings { daemon_config, http_listen, filter, trace_provider } = Settings::read(&config, http_listen).await?;
    let log_dir = state_dir.join(DAEMON_LOG_DIRECTORY);
    let file_appender = rotating_log_writer(&log_dir, DAEMON_LOG_FILE, daemon_config.logging.max_bytes, daemon_config.logging.generations)
        .map_err(|err| format!("open rotating daemon log: {err}"))?;
    // Detached daemons redirect stderr to an unrotated panic log. Keep the
    // human-readable layer for interactive runs without duplicating the
    // structured stream into that file.
    let stderr_layer = std::io::stderr()
        .is_terminal()
        .then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_filter(filter_fn(traced)));
    let subscriber = subscriber(filter, &trace_provider, file_appender).with(stderr_layer);
    with_trace_shutdown(trace_provider, async {
        init_daemon_tracing(subscriber)?;
        raise_file_descriptor_limit();

        let timeout = if timeout_secs == 0 { Duration::from_secs(u64::MAX) } else { Duration::from_secs(timeout_secs) };

        let repo_roots = config.load_observation_roots()?;
        info!(repo_count = repo_roots.len(), "starting daemon");

        let mut discovery = DiscoveryRuntime::for_process();
        #[cfg(unix)]
        discovery.factories.link_vessel_agents(flotilla_drydock::agent::link());
        let dummy_fleet = crate::dummy_fleet::install_dummy_fleet(&daemon_config, state_dir, &mut discovery)?;
        preflight(&config, &daemon_config)?;
        let repo_root_paths = repo_roots.into_iter().map(|p| p.into_path_buf()).collect();
        let server = DaemonServer::new_with_socket_discovery_path(
            repo_root_paths,
            Arc::clone(&config),
            discovery,
            socket_path.to_path_buf(),
            stable_socket_discovery_path(),
            timeout,
        )
        .await?;
        let tender_runtime = tender_types::paths::runtime_dir_from_env();
        let server = server.with_tender_runtime(tender_runtime.clone());
        let server = match http_listen {
            Some(address) => server.with_http_listener(address),
            None => server,
        };
        let daemon = server.daemon();
        if let Some(fleet) = &dummy_fleet {
            fleet.resume();
        }
        let mut runtime = DaemonRuntime::start_with_options(
            daemon,
            Arc::clone(&config),
            Some(socket_path.to_path_buf()),
            RuntimeOptions {
                startup_ready: Some(server.startup_ready()),
                environment_sockets: Some(server.environment_socket_service()),
                hook_endpoint: Some(server.hook_endpoint()),
                tender_runtime: Some(tender_runtime),
                replication_metrics: server.replication_metrics(),
                ..RuntimeOptions::default()
            },
        )
        .await?;
        if let Some(fleet) = &dummy_fleet {
            runtime.stop_with_runtime(crate::dummy_fleet::dummy_fleet_component(fleet));
        }
        server.install_controller_metrics(Arc::clone(&runtime.controller_metrics));
        server.install_blob_store(Arc::clone(&runtime.blob_store))?;

        let result = server.run().await;
        // Stop background tasks after the accept loop ends. SIGTERM, SIGINT, idle
        // timeout, and explicit shutdown return Ok and clear the lifecycle marker;
        // a server error deliberately leaves it behind as an abnormal exit.
        runtime.shutdown().await;
        if result.is_ok() {
            lifecycle.finish()?;
        }
        result
    })
    .await
}

/// The daemon's subscriber: what each operation allocates, its spans exported through `traces`, and
/// its log written to `log`.
pub fn subscriber<W>(
    filter: tracing_subscriber::EnvFilter,
    traces: &SdkTracerProvider,
    log: W,
) -> impl for<'a> LookupSpan<'a> + Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(filter)
        .with(allocations::layer())
        .with(flotilla_tracing::layer().with_tracer(traces.tracer("flotilla-daemon")).with_filter(filter_fn(traced)))
        .with(flotilla_tracing::json_layer(log))
}

/// Always flush after the operation, including initialization errors. The SDK's
/// bounded blocking shutdown must never occupy a Tokio worker.
async fn with_trace_shutdown<T>(
    provider: SdkTracerProvider,
    operation: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let result = operation.await;
    match tokio::task::spawn_blocking(move || provider.shutdown_with_timeout(Duration::from_secs(5))).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "trace exporter shutdown failed"),
        Err(error) => tracing::warn!(%error, "trace exporter shutdown task failed"),
    }
    result
}

fn trace_provider(config: Option<&flotilla_config::DaemonTracingConfig>, host_name: &str) -> Result<SdkTracerProvider, String> {
    use opentelemetry_otlp::WithExportConfig;
    let mut builder = SdkTracerProvider::builder().with_id_generator(QueueIdGenerator::default());
    if let Some(config) = config {
        if !config.sampling.is_finite() || !(0.0..=1.0).contains(&config.sampling) {
            return Err("tracing sampling must be between 0 and 1".into());
        }
        let endpoint = url::Url::parse(&config.endpoint).map_err(|error| format!("invalid tracing endpoint: {error}"))?;
        if !matches!(endpoint.scheme(), "http" | "https") || endpoint.host_str().is_none() {
            return Err("tracing endpoint must be an HTTP(S) URL".into());
        }
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(&config.endpoint)
            .build()
            .map_err(|error| format!("initialize trace exporter: {error}"))?;
        builder = builder.with_batch_exporter(exporter).with_sampler(Sampler::TraceIdRatioBased(config.sampling)).with_resource(
            Resource::builder()
                .with_attributes([
                    KeyValue::new("service.name", config.service_name.clone()),
                    KeyValue::new("host.name", host_name.to_owned()),
                ])
                .build(),
        );
    }
    Ok(builder.build())
}

fn stable_socket_discovery_path() -> PathBuf {
    // This path is a dialer-facing contract derived from the remote user's
    // home, so deliberately do not inherit config-directory overrides.
    let home_policy = PathPolicy::from_env(|key| if key == "HOME" { std::env::var_os(key) } else { None });
    home_policy.config_dir.into_path_buf().join(DAEMON_SOCKET_DISCOVERY_RELATIVE_PATH)
}

pub(crate) fn init_daemon_tracing(subscriber: impl Subscriber + Send + Sync) -> Result<(), String> {
    subscriber.try_init().map_err(|error| format!("initialize daemon logging: {error}"))
}

#[cfg(test)]
mod tests {
    // Invalid export settings fail startup instead of silently exporting with
    // different sampling or an unusable endpoint. Off needs no endpoint.
    #[test]
    fn tracing_export_configuration_is_validated() {
        assert!(super::trace_provider(None, "test-host").is_ok());
        for sampling in [-1.0, 1.01, f64::NAN, f64::INFINITY] {
            let config = flotilla_config::DaemonTracingConfig {
                endpoint: "http://localhost:4318/v1/traces".into(),
                service_name: "test".into(),
                sampling,
            };
            assert!(super::trace_provider(Some(&config), "test-host").is_err());
        }
        for endpoint in ["", "garbage", "file:///tmp/traces"] {
            let config = flotilla_config::DaemonTracingConfig { endpoint: endpoint.into(), service_name: "test".into(), sampling: 1.0 };
            assert!(super::trace_provider(Some(&config), "test-host").is_err());
        }
    }

    use std::{fs, os::fd::AsRawFd};

    use flotilla_config::log_file::{rotating_log_writer, DAEMON_LOG_FILE};
    use tempfile::{tempdir, TempDir};
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, Registry};

    use super::*;

    #[test]
    fn tracing_init_failure_is_returned_with_operator_context() {
        // This must remain the only test in this binary that installs a global tracing subscriber; another would make ordering matter.
        tracing_subscriber::registry().try_init().expect("install first global tracing subscriber");

        let error = init_daemon_tracing(tracing_subscriber::registry()).expect_err("second global subscriber must be rejected");

        assert_eq!(error, "initialize daemon logging: a global default trace dispatcher has already been set");
    }

    #[tokio::test]
    async fn lifecycle_loser_never_removes_live_daemon_socket() {
        let temp = TempDir::new().expect("tempdir");
        let state_dir = temp.path().join("state");
        let config_dir = temp.path().join("config");
        let socket_path = config_dir.join("run/flotilla.sock");
        std::fs::create_dir_all(socket_path.parent().expect("socket parent")).expect("create socket parent");
        std::fs::write(&socket_path, "owned by live daemon").expect("create live socket stand-in");

        std::fs::create_dir_all(&state_dir).expect("create state dir");
        let lock_path = state_dir.join(flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE);
        let lifecycle =
            std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&lock_path).expect("open lifecycle lock");
        // SAFETY: the file owns this descriptor for the rest of the test.
        assert_eq!(unsafe { libc::flock(lifecycle.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0, "hold lifecycle lock");

        let error = run(&socket_path, &config_dir, &state_dir, 0, None).await.expect_err("competing daemon must lose lifecycle lock");

        assert!(error.contains("another flotillad process holds the lifecycle lock"), "unexpected error: {error}");
        assert_eq!(std::fs::read_to_string(&socket_path).expect("live socket stand-in survives"), "owned by live daemon");
    }

    // The refusal comes before logging or any listener, so a failed start leaves nothing behind.
    // The flag wins over daemon.toml: a loopback config cannot rescue a non-loopback flag.
    #[tokio::test]
    async fn daemon_refuses_to_start_on_a_non_loopback_http_address() {
        for (config, flag, refused) in
            [("10.1.2.3:7878", None, "10.1.2.3:7878"), ("127.0.0.1:7878", Some("[2001:db8::1]:7878"), "[2001:db8::1]:7878")]
        {
            let temp = TempDir::new().expect("tempdir");
            let state_dir = temp.path().join("state");
            let config_dir = temp.path().join("config");
            std::fs::create_dir_all(&config_dir).expect("create config dir");
            std::fs::write(config_dir.join("daemon.toml"), format!("[http]\nlisten = \"{config}\"\n")).expect("write daemon.toml");
            let socket_path = config_dir.join("run/flotilla.sock");

            let error = run(&socket_path, &config_dir, &state_dir, 0, flag).await.expect_err("non-loopback listener must refuse start");

            assert!(error.contains(refused) && error.contains("not loopback"), "unexpected error: {error}");
            assert!(!socket_path.exists(), "a refused start binds nothing");
        }
    }

    #[test]
    fn structured_file_layer_writes_boot_record() {
        let log_dir = tempdir().expect("log directory");
        let writer = rotating_log_writer(log_dir.path(), DAEMON_LOG_FILE, 1024 * 1024, 1).expect("rotating log writer");
        let file_layer = tracing_subscriber::fmt::layer().json().with_ansi(false).with_writer(writer);
        let subscriber = Registry::default().with(file_layer);

        tracing::dispatcher::with_default(&flotilla_log_testkit::dispatch(subscriber), || {
            tracing::info!(repo_count = 0, "starting daemon")
        });

        let contents = fs::read_to_string(log_dir.path().join(DAEMON_LOG_FILE)).expect("structured daemon log");
        let record: serde_json::Value = serde_json::from_str(contents.trim()).expect("JSON log record");
        assert_eq!(record["level"], "INFO");
        assert_eq!(record["fields"]["message"], "starting daemon");
        assert_eq!(record["fields"]["repo_count"], 0);
    }
    // Review #3715: a valid blocking HTTP exporter can be constructed inside
    // Tokio, and an unreachable collector cannot skip cleanup on startup error.
    #[tokio::test(start_paused = true)]
    async fn valid_exporter_flushes_after_startup_error_inside_tokio() {
        // Match flotillad's TLS bootstrap before constructing reqwest clients.
        rigging_tls::install_default_provider();
        // Port zero cannot be a listening collector; no fleet/network fixture.
        let config = flotilla_config::DaemonTracingConfig {
            endpoint: "http://127.0.0.1:0/v1/traces".into(),
            service_name: "test".into(),
            sampling: 1.0,
        };
        let provider = super::trace_provider(Some(&config), "test-host").expect("valid exporter inside Tokio");
        use flotilla_tracing::TracerProvider as _;
        let subscriber = tracing_subscriber::registry().with(flotilla_tracing::layer().with_tracer(provider.tracer("startup")));
        tracing::dispatcher::with_default(&flotilla_log_testkit::dispatch(subscriber), || {
            drop(tracing::info_span!("startup.failure"));
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            super::with_trace_shutdown(provider, async { Err::<(), _>("startup failed".to_owned()) }),
        )
        .await
        .expect("bounded cleanup");
        assert_eq!(result, Err("startup failed".into()));
    }

    #[derive(Debug)]
    struct ShutdownProbe {
        runtime_thread: std::thread::ThreadId,
        closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }
    impl opentelemetry_sdk::trace::SpanExporter for ShutdownProbe {
        async fn export(&self, _: Vec<opentelemetry_sdk::trace::SpanData>) -> opentelemetry_sdk::error::OTelSdkResult {
            Ok(())
        }
        fn shutdown_with_timeout(&self, _: std::time::Duration) -> opentelemetry_sdk::error::OTelSdkResult {
            // Network-boundary fake: a collector's synchronous close/flush.
            assert_ne!(std::thread::current().id(), self.runtime_thread, "shutdown must leave the async worker");
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    // Cleanup always runs after an error and executes on a blocking worker.
    #[tokio::test(flavor = "current_thread")]
    async fn trace_cleanup_runs_off_worker_even_when_operation_fails() {
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = flotilla_tracing::SdkTracerProvider::builder()
            .with_simple_exporter(ShutdownProbe { runtime_thread: std::thread::current().id(), closed: closed.clone() })
            .build();
        let result = super::with_trace_shutdown(provider, async { Err::<(), _>("early error".into()) }).await;
        assert_eq!(result, Err("early error".into()));
        assert!(closed.load(std::sync::atomic::Ordering::SeqCst));
    }
}
