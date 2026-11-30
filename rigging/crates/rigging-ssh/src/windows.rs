//! OpenSSH on Windows, which has no ControlMaster: each operation runs its own
//! `ssh`, authenticating afresh, so no master is held and the session itself
//! never closes. Stream-local forwards and remote listeners need a master and
//! a local socket, so they are unsupported here; `open_unix` carries one
//! stream over `ssh -W` instead.

use std::{
    ffi::OsString,
    io,
    path::Path,
    pin::Pin,
    process::{Output, Stdio},
    task::{Context, Poll},
    time::Duration,
};

use async_trait::async_trait;
use rigging_stream::ByteStream;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
};

use crate::{SshListener, SshSession, Target, UnixForward, validate_destination};

/// One destination, reached by a fresh `ssh` for each operation.
pub struct OpenSsh {
    destination: String,
    timeout: Duration,
}

impl OpenSsh {
    /// Checks the target only: nothing connects until the first operation,
    /// which authenticates within `timeout`. Only an operator's ssh_config
    /// destination is supported; a pinned target is `Unsupported`.
    pub async fn connect(target: Target, timeout: Duration) -> io::Result<Self> {
        if timeout.is_zero() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "SSH timeout must be nonzero"));
        }
        match target {
            Target::Ambient { destination } => {
                validate_destination(&destination)?;
                Ok(Self { destination, timeout })
            }
            Target::Pinned { .. } => Err(io::Error::new(io::ErrorKind::Unsupported, "pinned SSH targets are Unix-only")),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new("ssh");
        command
            .args(["-T", "-o", "BatchMode=yes", "-o", "LogLevel=ERROR", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
            .arg("-o")
            .arg(format!("ConnectTimeout={}", self.timeout.as_secs().saturating_add(u64::from(self.timeout.subsec_nanos() != 0))))
            .kill_on_drop(true);
        command
    }
}

#[async_trait]
impl SshSession for OpenSsh {
    async fn exec(&self, command: &str) -> io::Result<Output> {
        self.command().arg(&self.destination).arg(command).stdin(Stdio::null()).output().await
    }

    async fn exec_with_input(&self, command: &str, input: &mut (dyn AsyncRead + Send + Unpin)) -> io::Result<Output> {
        let mut child = self
            .command()
            .arg(&self.destination)
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        // As on Unix: a read error must not look like a clean end of input.
        let feed = async move {
            let mut chunk = vec![0; 64 * 1024];
            loop {
                let n = input.read(&mut chunk).await?;
                if n == 0 {
                    return Ok(());
                }
                match stdin.write_all(&chunk[..n]).await {
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                    result => result?,
                }
            }
        };
        let (_, output) = tokio::try_join!(feed, child.wait_with_output())?;
        Ok(output)
    }

    /// One `ssh -W` carrying this stream alone; it ends when the stream is
    /// dropped. OpenSSH reads a `-W` target as a path only when it holds a
    /// `/`, so a Windows pipe name (`\\.\pipe\…`) is written with forward
    /// slashes, which Windows reads the same.
    async fn open_unix(&self, path: &Path) -> io::Result<ByteStream> {
        let target = path
            .to_str()
            .filter(|path| !path.is_empty() && !path.contains(['\n', '\r', ' ', '\t', '\0']))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SSH socket paths must be nonempty without whitespace"))?;
        let target: OsString = if target.starts_with(r"\\") { target.replace('\\', "/").into() } else { target.into() };
        let mut child = self
            .command()
            .arg("-W")
            .arg(target)
            .arg(&self.destination)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The stream only ends when ssh fails; why goes to this process's stderr.
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        Ok(Box::new(SshStdio { _child: child, stdin: Some(stdin), stdout }))
    }

    async fn forward_unix(&self, _: &Path) -> io::Result<Box<dyn UnixForward>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "OpenSSH on Windows holds no master for a forward"))
    }

    async fn listen_unix(&self, _: &Path) -> io::Result<Box<dyn SshListener>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "OpenSSH on Windows holds no master for a remote listener"))
    }

    async fn closed(&self) {
        std::future::pending().await
    }
}

/// An `ssh -W` process's standard streams as one byte stream. Shutting down
/// writes closes its input, as half-closing a socket would; dropping it kills
/// the process.
struct SshStdio {
    _child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
}

impl AsyncRead for SshStdio {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for SshStdio {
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
            std::task::ready!(Pin::new(stdin).poll_flush(cx))?;
        }
        self.stdin = None;
        Poll::Ready(Ok(()))
    }
}
