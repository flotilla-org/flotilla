use clap::Parser;
use drydock::{
    config::{Config, resolve_paths},
    daemon::{Daemon, HostOption},
    local,
};
use std::path::{Path, PathBuf};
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
    /// Read the configuration as a start or a reload reads it, then exit, starting nothing.
    #[arg(long)]
    check: bool,
}
/// How serving ended.
enum Ended {
    Stopped,
    /// SIGHUP with a configuration that reads: this process execs itself, handing on the API
    /// socket, so the new configuration starts over this one's run directory.
    #[cfg(unix)]
    Reload(std::os::unix::net::UnixListener),
}
fn main() -> std::process::ExitCode {
    let args = Args::parse();
    // Taken while this process has one thread, as clearing the environment requires.
    #[cfg(unix)]
    let inherited = match service::inherited_listener() {
        Ok(inherited) => inherited,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    #[cfg(not(unix))]
    let inherited = None;
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let ended = runtime.block_on(run(args, inherited));
    // Its going ends every host and task, so none outlives an exec.
    drop(runtime);
    match ended {
        Ok(Ended::Stopped) => std::process::ExitCode::SUCCESS,
        #[cfg(unix)]
        Ok(Ended::Reload(listener)) => {
            eprintln!("reload failed to exec drydockd: {}", service::exec(listener));
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
/// The configuration as a start reads it.
async fn read(path: &Path) -> Result<Config, String> {
    let config = Config::load(path).await?;
    config.check_parents()?;
    Ok(config)
}
#[cfg(unix)]
type Inherited = Option<std::os::unix::net::UnixListener>;
#[cfg(not(unix))]
type Inherited = Option<std::convert::Infallible>;
async fn run(args: Args, inherited: Inherited) -> Result<Ended, String> {
    let (config, socket) = resolve_paths(args.config, args.socket, &rigging_process::ProcessEnvVars)?;
    if args.check {
        read(&config).await?;
        return Ok(Ended::Stopped);
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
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
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        let mut hangup = signal(SignalKind::hangup()).map_err(|e| e.to_string())?;
        // Bound before the daemon starts, so a client's connection waits in the backlog for it.
        let listener = match inherited {
            Some(listener) => listener,
            None => rigging_http_serve::UnixServer::bind(&local::api_endpoint(&socket), 0o600)
                .await
                .and_then(rigging_http_serve::UnixServer::into_std)
                .map_err(|e| e.to_string())?,
        };
        let handover = listener.try_clone().map_err(|e| e.to_string())?;
        let server = rigging_http_serve::UnixServer::inherited(listener).map_err(|e| e.to_string())?;
        let daemon = Daemon::start(read(&config).await?, run, run.join("keys"), options).await?;
        let (ended, reload) = tokio::sync::oneshot::channel();
        let signals = async move {
            let reload = loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => break false,
                    _ = terminate.recv() => break false,
                    _ = hangup.recv() => {
                        service::notify(&format!("RELOADING=1\nMONOTONIC_USEC={}", service::monotonic_usec()));
                        match read(&config).await {
                            Ok(_) => break true,
                            Err(reason) => {
                                tracing::warn!(%reason, "reload refused; the running configuration stays");
                                service::notify(&format!("STATUS=reload refused: {}\nREADY=1", reason.replace('\n', " ")));
                            }
                        }
                    }
                }
            };
            if !reload {
                service::notify("STOPPING=1");
            }
            let _ = ended.send(reload);
        };
        service::notify("READY=1");
        daemon.serve_on(server, signals).await.map_err(|e| e.to_string())?;
        drop(daemon);
        Ok(if reload.await.unwrap_or(false) { Ended::Reload(handover) } else { Ended::Stopped })
    }
    #[cfg(not(unix))]
    {
        let _ = inherited;
        let daemon = Daemon::start(read(&config).await?, run, run.join("keys"), options).await?;
        daemon
            .serve(&local::api_endpoint(&socket), async move {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(Ended::Stopped)
    }
}
/// systemd's service protocols, which drydockd speaks wherever it runs: socket activation hands it
/// its API socket, and the notify socket hears when it is ready, reloading and stopping.
#[cfg(unix)]
mod service {
    use std::os::{fd::FromRawFd, unix::net::UnixListener};
    const LISTEN_FD: i32 = 3;
    /// The API socket systemd's socket activation (or this process before an exec) passed as
    /// descriptor 3, and nothing when none was. The variables naming it are cleared, so no host
    /// started later takes it for its own.
    pub fn inherited_listener() -> Result<Option<UnixListener>, String> {
        let pid = std::env::var("LISTEN_PID").ok();
        let fds = std::env::var("LISTEN_FDS").ok();
        for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
            // SAFETY: main calls this before the runtime starts any thread.
            unsafe { std::env::remove_var(name) };
        }
        let (Some(pid), Some(fds)) = (pid, fds) else { return Ok(None) };
        if pid != std::process::id().to_string() {
            return Ok(None);
        }
        if fds != "1" {
            return Err(format!("drydockd serves one socket, and was passed {fds}"));
        }
        // SAFETY: descriptor 3 is the listening socket the LISTEN_* protocol passed to this process,
        // which nothing else here owns; marking it close-on-exec keeps it from the hosts.
        unsafe {
            if libc::fcntl(LISTEN_FD, libc::F_SETFD, libc::FD_CLOEXEC) != 0 {
                return Err(format!("passed socket: {}", std::io::Error::last_os_error()));
            }
            Ok(Some(UnixListener::from_raw_fd(LISTEN_FD)))
        }
    }
    /// Replace this process with drydockd again, under the same arguments and process id, with
    /// `listener` passed as socket activation passes it. Returns only on failure.
    pub fn exec(listener: UnixListener) -> std::io::Error {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let executable = if cfg!(target_os = "linux") {
            // The image this process runs, even when a roll has replaced the file at its path.
            std::path::PathBuf::from("/proc/self/exe")
        } else {
            match std::env::current_exe() {
                Ok(path) => path,
                Err(error) => return error,
            }
        };
        let fd = listener.as_raw_fd();
        let mut command = std::process::Command::new(executable);
        command.args(std::env::args_os().skip(1)).env("LISTEN_FDS", "1").env("LISTEN_PID", std::process::id().to_string());
        // SAFETY: dup2 and fcntl are async-signal-safe, touch only these descriptors, and run in
        // this process immediately before exec.
        unsafe {
            command.pre_exec(move || {
                let passed = if fd == LISTEN_FD { libc::fcntl(LISTEN_FD, libc::F_SETFD, 0) } else { libc::dup2(fd, LISTEN_FD).min(0) };
                if passed < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
            });
        }
        command.exec()
    }
    /// Tell the service manager `state`, when one listens on `NOTIFY_SOCKET`.
    pub fn notify(state: &str) {
        let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
        let sent = std::os::unix::net::UnixDatagram::unbound().and_then(|socket| {
            use std::os::unix::ffi::OsStrExt;
            match path.as_bytes().strip_prefix(b"@") {
                #[cfg(target_os = "linux")]
                Some(name) => {
                    use std::os::linux::net::SocketAddrExt;
                    socket.send_to_addr(state.as_bytes(), &std::os::unix::net::SocketAddr::from_abstract_name(name)?)
                }
                #[cfg(not(target_os = "linux"))]
                Some(_) => Err(std::io::Error::other("abstract notify sockets are Linux's")),
                None => socket.send_to(state.as_bytes(), &path),
            }
        });
        if let Err(error) = sent {
            tracing::warn!(%error, "the service manager did not hear drydockd's state");
        }
    }
    /// CLOCK_MONOTONIC in microseconds, which the reload notification carries.
    pub fn monotonic_usec() -> u64 {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `now` is a valid timespec for the call to write.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1_000
    }
}
