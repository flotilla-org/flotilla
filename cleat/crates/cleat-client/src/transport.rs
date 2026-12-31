//! The streams a desktop client opens: a local socket, and a command's stdin
//! and stdout. Any other byte stream joins them by implementing [`Open`].

#[cfg(unix)]
use std::path::Path;
use std::{
    any::Any,
    io::{self, Read, Write},
    path::PathBuf,
};

use cleat_protocol::message::ClientMessage;

use crate::{client::Retry, handshake::REMOTE_OUTPUT_CONTEXT};

/// How a [`crate::connection::Connection`] reaches its daemon.
pub trait Open: Any + Send + Sync {
    /// A short name for the transport, for a host to show.
    fn kind(&self) -> &'static str;

    /// Open a stream to the daemon. This may block.
    fn open(&self) -> Result<ByteStream, String>;

    fn retry(&self) -> Retry {
        Retry::Always
    }

    /// What to declare as the output's destination. A daemon can check only a
    /// client on its own machine that reached it directly.
    fn output_context(&self) -> Result<String, String> {
        Ok(REMOTE_OUTPUT_CONTEXT.into())
    }

    /// Hear of the daemon's warning as a connection opens. The host can also
    /// read it from the connection's status.
    fn warned(&self, _warning: &str) {}
}

/// A host in this process, which takes the client's messages as they are and
/// answers with [`crate::connection::Connection::deliver`].
pub trait Host: Any + Send + Sync {
    /// As [`Open::kind`].
    fn kind(&self) -> &'static str;

    /// Take the next message. The connection is locked, so this must not wait
    /// for anything that uses it.
    fn send(&self, message: ClientMessage);

    /// Stop. Nothing is delivered once this returns.
    fn close(&self);
}

/// An open stream. Its halves are used from different threads.
pub struct ByteStream {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub link: Box<dyn Link>,
}

/// What can be done with an open stream while it is being read. Dropping it
/// releases whatever carried the stream.
pub trait Link: Send + Sync {
    /// End the stream. A read that waits on it returns.
    fn close(&self);

    /// End the stream at once, with whatever carries it.
    fn abort(&self) {
        self.close();
    }

    /// Why the stream ended, or failed to open, once it has. This may wait
    /// for whatever carried it.
    fn ended(&self) -> Option<Ended> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub reason: String,
    /// It ended without an error.
    pub clean: bool,
}

#[cfg(unix)]
pub use std::os::unix::net::UnixStream as LocalStream;

#[cfg(windows)]
pub use crate::pipe::PipeStream as LocalStream;

/// Connect to a socket on this machine: a Unix socket, or on Windows a named
/// pipe or the marker file that names one.
#[cfg(unix)]
pub fn connect_local(path: &Path) -> io::Result<LocalStream> {
    LocalStream::connect(path)
}

#[cfg(windows)]
pub use crate::pipe::connect as connect_local;

#[cfg(unix)]
fn close_local(stream: &LocalStream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

#[cfg(windows)]
fn close_local(stream: &LocalStream) {
    stream.cancel();
}

struct LocalLink(std::sync::Mutex<LocalStream>);

impl Link for LocalLink {
    fn close(&self) {
        close_local(&self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    }
}

impl ByteStream {
    pub fn local(stream: LocalStream) -> io::Result<Self> {
        Ok(Self {
            writer: Box::new(stream.try_clone()?),
            link: Box::new(LocalLink(std::sync::Mutex::new(stream.try_clone()?))),
            reader: Box::new(stream),
        })
    }
}

/// A socket on this machine that leads to a daemon, perhaps on another: one
/// that ssh forwards, or a Tender Binding's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Socket(pub PathBuf);

impl Open for Socket {
    fn kind(&self) -> &'static str {
        "unix_socket"
    }

    fn open(&self) -> Result<ByteStream, String> {
        let failed = |err: io::Error| format!("connect {}: {err}", self.0.display());
        connect_local(&self.0).and_then(ByteStream::local).map_err(failed)
    }
}

/// A command whose stdin and stdout carry the stream, such as
/// `ssh host cleat proxy --daemon work`. It is started again when it ends
/// without an error, as `cleat proxy` does when an update of the daemon closes
/// the connection. A failed one is not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command(pub Vec<String>);

impl Open for Command {
    fn kind(&self) -> &'static str {
        "command"
    }

    fn retry(&self) -> Retry {
        Retry::UntilFailure
    }

    #[cfg(all(unix, not(target_os = "ios")))]
    fn open(&self) -> Result<ByteStream, String> {
        command::spawn(&self.0)
    }

    #[cfg(not(all(unix, not(target_os = "ios"))))]
    fn open(&self) -> Result<ByteStream, String> {
        Err("command transports are unsupported on this platform".into())
    }
}

#[cfg(all(unix, not(target_os = "ios")))]
mod command {
    use std::{
        io::Read,
        os::fd::OwnedFd,
        process::{Child, Stdio},
        sync::{Arc, Mutex, MutexGuard, PoisonError},
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    use super::{close_local, ByteStream, Ended, Link, LocalStream};

    /// Keep the end of a command's stderr: enough for its last reason line.
    const STDERR_LIMIT: usize = 4096;
    /// How long a failed command gets to exit and finish its stderr before the
    /// reason is read.
    const EXIT_GRACE: Duration = Duration::from_secs(2);
    /// How long a stopped command's stderr gets to drain. A descendant such as
    /// an ssh ControlMaster can hold the pipe open indefinitely, so the reader
    /// is detached after this rather than joined.
    const STDERR_DRAIN: Duration = Duration::from_millis(200);
    const POLL_STEP: Duration = Duration::from_millis(10);

    /// A command and the stderr it has written so far.
    struct CommandLink {
        stream: LocalStream,
        child: Mutex<Child>,
        stderr: Arc<Mutex<String>>,
        stderr_reader: Mutex<Option<JoinHandle<()>>>,
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn spawn(argv: &[String]) -> Result<ByteStream, String> {
        let (program, args) = argv.split_first().ok_or("command transport needs a program")?;
        let socket = |err: std::io::Error| format!("create command transport socket: {err}");
        let (ours, theirs) = LocalStream::pair().map_err(socket)?;
        let (writer, reader) = (ours.try_clone().map_err(socket)?, ours.try_clone().map_err(socket)?);
        let stdin = OwnedFd::from(theirs.try_clone().map_err(socket)?);
        let mut child = std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("spawn {program}: {err}"))?;
        let stderr = Arc::new(Mutex::new(String::new()));
        let mut pipe = child.stderr.take().expect("piped stderr");
        let sink = Arc::clone(&stderr);
        let link = CommandLink { stream: ours, child: Mutex::new(child), stderr, stderr_reader: Mutex::new(None) };
        let stderr_reader = std::thread::Builder::new()
            .name("cleat-transport-stderr".into())
            .spawn(move || {
                let mut buffer = [0u8; 1024];
                while let Ok(read) = pipe.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    let mut text = lock(&sink);
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    if text.len() > STDERR_LIMIT {
                        let mut cut = text.len() - STDERR_LIMIT;
                        while !text.is_char_boundary(cut) {
                            cut += 1;
                        }
                        text.drain(..cut);
                    }
                }
            })
            .map_err(|err| format!("spawn command transport stderr reader: {err}"))?;
        *lock(&link.stderr_reader) = Some(stderr_reader);
        Ok(ByteStream { reader: Box::new(reader), writer: Box::new(writer), link: Box::new(link) })
    }

    impl CommandLink {
        fn stop(&self) {
            {
                let mut child = lock(&self.child);
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(reader) = lock(&self.stderr_reader).take() {
                let deadline = Instant::now() + STDERR_DRAIN;
                while !reader.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(POLL_STEP);
                }
                if reader.is_finished() {
                    let _ = reader.join();
                }
            }
        }
    }

    impl Link for CommandLink {
        fn close(&self) {
            close_local(&self.stream);
        }

        fn abort(&self) {
            self.close();
            let _ = lock(&self.child).kill();
        }

        /// The command's last stderr line, or its exit status. Waits briefly
        /// for it to exit on its own, then kills it.
        fn ended(&self) -> Option<Ended> {
            let deadline = Instant::now() + EXIT_GRACE;
            let status = loop {
                let polled = lock(&self.child).try_wait();
                match polled {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL_STEP),
                    Ok(None) => break Err("transport command stopped carrying the stream".to_string()),
                    Err(err) => break Err(format!("transport command status unavailable: {err}")),
                }
            };
            self.stop();
            let clean = status.as_ref().is_ok_and(|status| status.success());
            let line = lock(&self.stderr).lines().rev().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned);
            let reason =
                line.unwrap_or_else(|| status.map_or_else(|reason| reason, |status| format!("transport command exited ({status})")));
            Some(Ended { reason, clean })
        }
    }

    impl Drop for CommandLink {
        fn drop(&mut self) {
            self.stop();
        }
    }
}
