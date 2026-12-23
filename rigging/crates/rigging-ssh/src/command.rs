//! One remote command whose standard streams are one byte stream, over an
//! `ssh` of its own. It needs no ControlMaster, so it is the same on every
//! platform.
use crate::{Target, invalid, process::StderrTail, target};
use std::{
    io,
    pin::Pin,
    process::{ExitStatus, Stdio},
    task::{Context, Poll, ready},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
};

/// A command running on a [`Target`]: reads are its stdout, writes its stdin.
/// Shutting down writes closes its input, as half-closing a socket would.
/// Dropping it kills this `ssh`, which closes the connection.
pub struct RemoteCommand {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    stderr: StderrTail,
    // Holds a pinned target's known hosts until ssh is gone.
    _directory: TempDir,
}

impl RemoteCommand {
    /// Starts `ssh` and returns at once: a destination that refuses or cannot
    /// be reached within `timeout` reads as end of stream, which
    /// [`Self::ended`] explains. The operator's ssh_config chooses the route
    /// and the account of an ambient target, but this connection is its own:
    /// it shares no master and carries no forward, agent or X11 display.
    ///
    /// On Linux `ssh` dies with the thread that calls this (see
    /// `rigging_process::dies_with_parent`): call it from a runtime worker,
    /// not a `spawn_blocking` or other short-lived thread.
    pub async fn start(target: Target, command: &str, timeout: Duration) -> io::Result<Self> {
        if timeout.is_zero() {
            return Err(invalid("SSH timeout must be nonzero"));
        }
        let directory =
            tokio::task::spawn_blocking(|| tempfile::Builder::new().prefix("rig-ssh-").tempdir()).await.map_err(io::Error::other)??;
        let (arguments, destination) = target::arguments(target, &directory.path().join("known_hosts")).await?;
        let mut ssh = Command::new("ssh");
        ssh.args(["-T", "-a", "-x"]);
        for option in [
            "ControlMaster=no",
            "ControlPath=none",
            "ClearAllForwardings=yes",
            "ForkAfterAuthentication=no",
            "PermitLocalCommand=no",
            "RemoteCommand=none",
            "SessionType=default",
            "StdinNull=no",
        ] {
            ssh.args(["-o", option]);
        }
        ssh.args(target::liveness(timeout))
            .args(arguments)
            .arg(destination)
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        rigging_process::dies_with_parent(&mut ssh);
        let mut child = ssh.spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = StderrTail::drain(child.stderr.take().expect("stderr is piped"));
        Ok(Self { child, stdin: Some(stdin), stdout, stderr, _directory: directory })
    }

    /// Waits for `ssh` to exit: its status, which is the command's own or 255
    /// when SSH failed, and the end of what it and the command wrote to
    /// stderr.
    pub async fn ended(&mut self) -> io::Result<(ExitStatus, String)> {
        self.stdin = None;
        let status = self.child.wait().await?;
        self.stderr.finished().await;
        Ok((status, self.stderr.text().trim().to_owned()))
    }
}

impl AsyncRead for RemoteCommand {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for RemoteCommand {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.stdin.as_mut() {
            Some(stdin) => Pin::new(stdin).poll_write(cx, buf),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.stdin.as_mut() {
            Some(stdin) => Pin::new(stdin).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(stdin) = self.stdin.as_mut() {
            ready!(Pin::new(stdin).poll_flush(cx))?;
        }
        self.stdin = None;
        Poll::Ready(Ok(()))
    }
}
