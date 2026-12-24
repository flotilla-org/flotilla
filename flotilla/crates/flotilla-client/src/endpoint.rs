//! Where a client reaches its daemon.
//!
//! A local endpoint is this host's daemon socket. A Tender endpoint is a home's
//! front door, reached at this machine's Binding of its publication, which
//! speaks what the home's own socket does. An SSH endpoint reaches a daemon on
//! another host by running `flotilla daemon-bridge` there, which copies the
//! session's bytes to and from that host's daemon socket. Reaching a daemon
//! never starts one.

pub use crate::tender::TenderEndpoint;

use std::{
    ffi::{OsStr, OsString},
    fmt,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use flotilla_paths::path_policy::{daemon_socket_path, PathPolicy};
use flotilla_protocol::arg::shell_quote;
use flotilla_transport::message::{stream_message_session, MessageSession};
use rigging_process::{EnvVars, ProcessEnvVars};
use rigging_stream::{local, ByteStream};
use tokio::{
    io::{AsyncRead, AsyncReadExt, ReadBuf},
    process::{Child, ChildStderr, ChildStdout, Command},
    task::JoinHandle,
};

/// Bytes of ssh's stderr retained for diagnostics.
const STDERR_TAIL_BYTES: usize = 4096;

/// Where a client reaches its daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonEndpoint {
    /// This host's daemon socket.
    Local(PathBuf),
    /// A home's front door, at this machine's Binding of it.
    Tender(TenderEndpoint),
    /// A daemon on another host reached over SSH.
    Ssh(SshEndpoint),
}

impl fmt::Display for DaemonEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DaemonEndpoint::Local(path) => write!(f, "{}", path.display()),
            DaemonEndpoint::Tender(endpoint) => write!(f, "{endpoint}"),
            DaemonEndpoint::Ssh(endpoint) => write!(f, "{endpoint}"),
        }
    }
}

impl DaemonEndpoint {
    /// Parse the daemon `--daemon` or `FLOTILLA_DAEMON` names: a home's
    /// publication, reached through the Tender `env` finds, or an `ssh://` destination.
    pub fn parse(spec: &str, env: &dyn EnvVars) -> Result<Self, String> {
        if spec.starts_with("tender/") {
            let runtime = tender_types::paths::runtime_dir(env).map_err(|error| format!("this machine's Tender: {error}"))?;
            return TenderEndpoint::parse(spec, &runtime).map(Self::Tender);
        }
        if spec.starts_with("ssh://") {
            return SshEndpoint::parse(spec).map(Self::Ssh);
        }
        Err(format!(
            "unsupported daemon endpoint {spec:?}: expected tender/<fingerprint>:flotilla/http/<fleet>/<home> or ssh://[user@]host"
        ))
    }

    /// The endpoint on this machine that speaks the daemon's protocols: its socket, or the
    /// Binding of its front door. None over ssh, which has only a byte stream.
    pub fn local_endpoint(&self) -> Option<&Path> {
        match self {
            Self::Local(socket) => Some(socket),
            Self::Tender(endpoint) => Some(endpoint.local_endpoint()),
            Self::Ssh(_) => None,
        }
    }

    /// A byte stream to the daemon, or why it cannot be reached and what to do about it.
    pub async fn open(&self) -> Result<ByteStream, String> {
        match self {
            Self::Local(socket) => local::connect(socket).await.map_err(|_| crate::no_daemon_error(socket)),
            Self::Tender(endpoint) => endpoint.open().await,
            Self::Ssh(endpoint) => Ok(Box::new(endpoint.bridge()?)),
        }
    }
}

/// A daemon on another host, reached by running `flotilla daemon-bridge`
/// there over OpenSSH.
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
#[builder(start_fn(vis = "pub(crate)"))]
pub struct SshEndpoint {
    /// `ssh://[user@]host[:port]`, which OpenSSH accepts as a destination.
    destination: String,
    /// Remote `flotilla` executable: a name resolved on the remote PATH, or a path.
    remote_flotilla: String,
    /// Remote daemon socket; the remote default when absent.
    remote_socket: Option<String>,
    #[builder(default = "ssh".into())]
    ssh_program: OsString,
}

impl SshEndpoint {
    /// Parse `ssh://[user@]host[:port][/path/to/flotilla]`.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let rest =
            spec.strip_prefix("ssh://").ok_or_else(|| format!("unsupported daemon endpoint {spec:?}: expected ssh://[user@]host"))?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], Some(&rest[index..])),
            None => (rest, None),
        };
        if authority.is_empty() || authority.starts_with('-') || authority.chars().any(char::is_whitespace) {
            return Err(format!("invalid daemon endpoint {spec:?}: expected ssh://[user@]host[:port]"));
        }
        let remote_flotilla = match path {
            Some("/") | None => "flotilla".to_string(),
            Some(path) => path.to_string(),
        };
        Ok(Self::builder().destination(format!("ssh://{authority}")).remote_flotilla(remote_flotilla).build())
    }

    /// Use a non-default daemon socket on the remote host.
    pub fn with_remote_socket(mut self, socket: impl Into<String>) -> Self {
        self.remote_socket = Some(socket.into());
        self
    }

    /// Run a different OpenSSH client executable.
    pub fn with_ssh_program(mut self, program: impl Into<OsString>) -> Self {
        self.ssh_program = program.into();
        self
    }

    /// The remote shell command that bridges stdio to the remote daemon socket.
    fn remote_command(&self) -> String {
        let mut command = shell_quote(&self.remote_flotilla);
        if let Some(socket) = &self.remote_socket {
            command.push_str(" --socket ");
            command.push_str(&shell_quote(socket));
        }
        command.push_str(" daemon-bridge");
        command
    }

    /// Arguments for the local OpenSSH client. Batch mode refuses to prompt:
    /// a viewer process has no terminal to answer on.
    fn ssh_args(&self) -> Vec<String> {
        [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "--",
            &self.destination,
            &self.remote_command(),
        ]
        .into_iter()
        .map(str::to_string)
        .collect()
    }

    /// Start ssh and wrap its stdio as a message session. The session owns the
    /// child: dropping the session kills ssh.
    pub(crate) fn open(&self) -> Result<(MessageSession, StderrTail), String> {
        let mut child = Command::new(&self.ssh_program)
            .args(self.ssh_args())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", PathBuf::from(&self.ssh_program).display()))?;
        let stdin = child.stdin.take().expect("ssh stdin is piped");
        let stdout = child.stdout.take().expect("ssh stdout is piped");
        let stderr = StderrTail::capture(child.stderr.take().expect("ssh stderr is piped"));
        let reader = ChildOutput { stdout, _child: child };
        Ok((stream_message_session(reader, stdin), stderr))
    }
}

impl SshEndpoint {
    /// A byte stream to the remote daemon's socket, over ssh running the remote `daemon-bridge`,
    /// for as long as the stream is held; ssh's own complaints go to this process's stderr.
    pub fn bridge(&self) -> Result<Bridge, String> {
        let mut child = Command::new(&self.ssh_program)
            .args(self.ssh_args())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", PathBuf::from(&self.ssh_program).display()))?;
        let stdin = child.stdin.take().expect("ssh stdin is piped");
        let stdout = child.stdout.take().expect("ssh stdout is piped");
        Ok(Bridge { stdin, stdout, _child: child })
    }
}

/// A remote daemon's socket through ssh: reads are ssh's stdout, writes its stdin. Dropping it
/// kills ssh.
pub struct Bridge {
    stdin: tokio::process::ChildStdin,
    stdout: ChildStdout,
    _child: Child,
}

impl AsyncRead for Bridge {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Bridge {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stdin).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_shutdown(cx)
    }
}

impl fmt::Display for SshEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.destination)?;
        if self.remote_flotilla != "flotilla" {
            write!(f, "{}", self.remote_flotilla)?;
        }
        Ok(())
    }
}

/// ssh's stdout, holding the child so it lives exactly as long as the session.
struct ChildOutput {
    stdout: ChildStdout,
    _child: Child,
}

impl AsyncRead for ChildOutput {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

/// The last few KiB of ssh's stderr, kept to explain a failed connection.
pub(crate) struct StderrTail {
    buffer: Arc<Mutex<Vec<u8>>>,
    reader: JoinHandle<()>,
}

impl StderrTail {
    fn capture(mut stderr: ChildStderr) -> Self {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&buffer);
        let reader = tokio::spawn(async move {
            let mut chunk = [0; STDERR_TAIL_BYTES];
            while let Ok(count) = stderr.read(&mut chunk).await {
                if count == 0 {
                    break;
                }
                let mut buffer = sink.lock().expect("stderr tail lock");
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.len() > STDERR_TAIL_BYTES {
                    let excess = buffer.len() - STDERR_TAIL_BYTES;
                    buffer.drain(..excess);
                }
            }
        });
        Self { buffer, reader }
    }

    /// Wait briefly for ssh to finish writing, then return what it said.
    pub(crate) async fn finish(mut self, wait: Duration) -> String {
        if tokio::time::timeout(wait, &mut self.reader).await.is_err() {
            self.reader.abort();
        }
        let buffer = self.buffer.lock().expect("stderr tail lock");
        String::from_utf8_lossy(&buffer).trim().to_string()
    }
}

/// The daemon a client reaches, of those named to it, the most explicit first: `flag`
/// (`--daemon`), `socket` (`--socket`), `FLOTILLA_DAEMON`, `FLOTILLA_DAEMON_SOCKET`. With none, or
/// an empty `FLOTILLA_DAEMON`, this host's own.
pub fn daemon_endpoint_from(
    flag: Option<&str>,
    socket: Option<&Path>,
    config_dir: &Path,
    env: &dyn EnvVars,
) -> Result<DaemonEndpoint, String> {
    let variable = env.get("FLOTILLA_DAEMON").filter(|named| !named.is_empty() && socket.is_none());
    match flag.or(variable.as_deref()) {
        Some(spec) => DaemonEndpoint::parse(spec, env),
        None => Ok(DaemonEndpoint::Local(socket_path_from(socket, config_dir, env.get_os("FLOTILLA_DAEMON_SOCKET").as_deref()))),
    }
}

/// [`daemon_endpoint_from`] this process's environment, `config_dir` the default one when `None`.
/// `flotilla` and its sibling binaries resolve their daemon the same way.
pub fn daemon_endpoint(flag: Option<&str>, socket: Option<&Path>, config_dir: Option<&Path>) -> Result<DaemonEndpoint, String> {
    let config_dir = config_dir.map(Path::to_path_buf).unwrap_or_else(|| PathPolicy::from_process_env().config_dir.into_path_buf());
    daemon_endpoint_from(flag, socket, &config_dir, &ProcessEnvVars)
}

/// This host's daemon socket for a client: `FLOTILLA_DAEMON_SOCKET`, else `explicit` (`--socket`),
/// else the one under `config_dir` (the default config directory when `None`). The commands
/// that manage this host's daemon use it whatever other daemon is named.
pub fn client_socket_path(explicit: Option<&Path>, config_dir: Option<&Path>) -> PathBuf {
    let config_dir = config_dir.map(Path::to_path_buf).unwrap_or_else(|| PathPolicy::from_process_env().config_dir.into_path_buf());
    socket_path_from(explicit, &config_dir, std::env::var_os("FLOTILLA_DAEMON_SOCKET").as_deref())
}

/// [`client_socket_path`] with the environment's socket given.
pub fn socket_path_from(explicit: Option<&Path>, config_dir: &Path, environment: Option<&OsStr>) -> PathBuf {
    environment.map(PathBuf::from).or_else(|| explicit.map(PathBuf::from)).unwrap_or_else(|| daemon_socket_path(config_dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_user_port_and_remote_path() {
        let endpoint = SshEndpoint::parse("ssh://udder").expect("bare host");
        assert_eq!(endpoint.destination, "ssh://udder");
        assert_eq!(endpoint.remote_flotilla, "flotilla");

        let endpoint = SshEndpoint::parse("ssh://robert@udder:2222/home/robert/.local/bin/flotilla").expect("full form");
        assert_eq!(endpoint.destination, "ssh://robert@udder:2222");
        assert_eq!(endpoint.remote_flotilla, "/home/robert/.local/bin/flotilla");
        assert_eq!(endpoint.to_string(), "ssh://robert@udder:2222/home/robert/.local/bin/flotilla");

        assert_eq!(SshEndpoint::parse("ssh://udder/").expect("trailing slash").remote_flotilla, "flotilla");
    }

    #[test]
    fn rejects_other_schemes_and_option_like_hosts() {
        for spec in ["udder", "http://udder", "ssh://", "ssh://-oProxyCommand=evil", "ssh://ud der", "ssh:///flotilla"] {
            assert!(SshEndpoint::parse(spec).is_err(), "{spec} should be rejected");
        }
    }

    #[test]
    fn ssh_invocation_refuses_prompts_and_quotes_the_remote_command() {
        let endpoint =
            SshEndpoint::parse("ssh://udder/opt/flotilla tools/flotilla").expect("parse").with_remote_socket("/run/my daemon.sock");
        assert_eq!(
            endpoint.ssh_args(),
            vec![
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "--",
                "ssh://udder",
                "'/opt/flotilla tools/flotilla' --socket '/run/my daemon.sock' daemon-bridge",
            ]
        );
        assert_eq!(SshEndpoint::parse("ssh://udder").expect("parse").remote_command(), "'flotilla' daemon-bridge");
    }

    /// A stand-in OpenSSH client that refuses authentication like a host
    /// without the viewer's key.
    fn refusing_ssh(dir: &std::path::Path) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join("ssh.cmd");
            std::fs::write(
                &path,
                "@echo robert@udder: Permission denied (publickey). 1>&2
@exit /b 255
",
            )
            .expect("write fake ssh");
            path
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("ssh");
            std::fs::write(
                &path,
                "#!/bin/sh
echo 'robert@udder: Permission denied (publickey).' >&2
exit 255
",
            )
            .expect("write fake ssh");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("make fake ssh executable");
            path
        }
    }

    // A refused ssh connection reports ssh's own diagnosis and spawns nothing.
    #[tokio::test]
    async fn failed_ssh_reports_its_stderr() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = DaemonEndpoint::Ssh(SshEndpoint::parse("ssh://udder").expect("parse").with_ssh_program(refusing_ssh(dir.path())));

        let error = match crate::SocketDaemon::connect_endpoint(&endpoint).await {
            Ok(_) => panic!("refused ssh must not yield a daemon"),
            Err(error) => error,
        };

        assert!(error.contains("cannot reach daemon via ssh://udder"), "{error}");
        assert!(error.contains("Permission denied (publickey)"), "{error}");
    }

    struct Env(Vec<(&'static str, String)>);

    impl EnvVars for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())
        }
    }

    /// An environment whose Tender root is this platform's kind of absolute path.
    fn tender_env() -> Env {
        Env(vec![("TENDER_ROOT", std::env::temp_dir().join("t").display().to_string())])
    }

    const DOOR: &str = "tender/ab12:flotilla/http/lab/home-1";

    // Each way of naming a daemon wins over those after it, in every combination of them, and an
    // empty FLOTILLA_DAEMON names none.
    #[test]
    fn the_most_explicit_name_selects_the_daemon() {
        for named in 0..16_u32 {
            let has = |bit: u32| named & (1 << bit) != 0;
            let variable = if has(2) { "ssh://environment" } else { "" };
            let mut env = tender_env();
            env.0.push(("FLOTILLA_DAEMON", variable.into()));
            if has(3) {
                env.0.push(("FLOTILLA_DAEMON_SOCKET", "/environment.sock".into()));
            }
            let socket = has(1).then(|| Path::new("/flag.sock"));
            let selected = daemon_endpoint_from(has(0).then_some(DOOR), socket, Path::new("/c"), &env).expect("a daemon");
            let default = daemon_socket_path(Path::new("/c")).display().to_string();
            let expected = match (has(0), has(1), has(2), has(3)) {
                (true, ..) => DOOR,
                (_, false, true, _) => "ssh://environment",
                (_, _, _, true) => "/environment.sock",
                (_, true, ..) => "/flag.sock",
                _ => &default,
            };
            assert_eq!(selected.to_string(), expected, "{named:04b}");
        }
    }

    // A front door is reached at the Binding under the runtime directory of this machine's Tender.
    #[test]
    fn a_front_door_is_reached_at_this_machines_binding() {
        let door = DaemonEndpoint::parse(DOOR, &tender_env()).expect("a front door");
        let runtime = tender_types::paths::runtime_dir(&tender_env()).expect("the runtime directory");
        let binding = tender_types::paths::binding_path(&runtime, &DOOR.parse().expect("a publication"));
        assert_eq!(door.local_endpoint(), Some(binding.as_path()));
    }

    // Only a home's front door is a daemon: another publication of the same instance, or a bare
    // host, is not taken for one.
    #[test]
    fn only_front_doors_and_ssh_destinations_name_a_daemon() {
        let env = tender_env();
        for spec in
            ["udder", "", "tender/ab12", "tender/ab12:cleat/default", "tender/ab12:flotilla/http/lab", "tender/:flotilla/http/lab/h"]
        {
            let error = DaemonEndpoint::parse(spec, &env).expect_err(spec);
            assert!(error.contains("tender/<fingerprint>:flotilla/http/<fleet>/<home>"), "{spec}: {error}");
        }
    }
}
