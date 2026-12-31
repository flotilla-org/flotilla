use std::{io, net::Shutdown, path::Path, time::Duration};

use cleat_client::transport::connect_local;
pub use cleat_client::transport::LocalStream as SessionStream;

use crate::deadline;

pub type SessionListener = std::os::unix::net::UnixListener;

/// Connect, within the time of the verb that this thread runs.
pub fn try_connect_session_stream(socket_path: &Path) -> io::Result<SessionStream> {
    match deadline::remaining()? {
        Some(left) => connect_within(socket_path, left),
        None => connect_local(socket_path),
    }
}

/// A listener whose queue is full, as that of a daemon that stopped accepting,
/// makes a client wait. Linux ends that wait after the socket's send timeout.
#[cfg(target_os = "linux")]
fn connect_within(socket_path: &Path, left: Duration) -> io::Result<SessionStream> {
    use std::os::fd::AsRawFd;

    use nix::{
        errno::Errno,
        sys::{
            socket::{connect, setsockopt, socket, sockopt::SendTimeout, AddressFamily, SockFlag, SockType, UnixAddr},
            time::{TimeVal, TimeValLike},
        },
    };

    // For its error on a path that is too long.
    std::os::unix::net::SocketAddr::from_pathname(socket_path)?;
    let address = UnixAddr::new(socket_path)?;
    let socket = socket(AddressFamily::Unix, SockType::Stream, SockFlag::SOCK_CLOEXEC, None)?;
    // Zero would be no limit.
    let micros = i64::try_from(left.as_micros()).unwrap_or(i64::MAX).max(1);
    setsockopt(&socket, SendTimeout, &TimeVal::microseconds(micros))?;
    loop {
        match connect(socket.as_raw_fd(), &address) {
            Ok(()) => break,
            Err(Errno::EINTR) => {}
            Err(Errno::EAGAIN) => return Err(deadline::expired()),
            Err(err) => return Err(err.into()),
        }
    }
    setsockopt(&socket, SendTimeout, &TimeVal::microseconds(0))?;
    Ok(socket.into())
}

/// Darwin refuses a client when the queue is full, so connecting never waits.
#[cfg(not(target_os = "linux"))]
fn connect_within(socket_path: &Path, _left: Duration) -> io::Result<SessionStream> {
    connect_local(socket_path)
}

pub fn validate_session_socket_path(socket_path: &Path) -> Result<(), String> {
    std::os::unix::net::SocketAddr::from_pathname(socket_path).map(|_| ()).map_err(|err| {
        format!(
            "Unix socket path {} is too long or otherwise unusable: {err}; set CLEAT_RUNTIME_DIR to a shorter persistent path",
            socket_path.display()
        )
    })
}

pub fn connect_session_stream(socket_path: &Path) -> Result<SessionStream, String> {
    try_connect_session_stream(socket_path).map_err(|err| format!("connect {}: {err}", socket_path.display()))
}

pub fn bind_session_listener(socket_path: &Path) -> Result<SessionListener, String> {
    SessionListener::bind(socket_path).map_err(|err| format!("bind socket {}: {err}", socket_path.display()))
}

pub fn set_listener_nonblocking(listener: &SessionListener, nonblocking: bool) -> Result<(), String> {
    listener.set_nonblocking(nonblocking).map_err(|err| format!("set listener nonblocking: {err}"))
}

pub fn set_stream_nonblocking(stream: &SessionStream, nonblocking: bool) -> Result<(), String> {
    stream.set_nonblocking(nonblocking).map_err(|err| format!("set stream nonblocking: {err}"))
}

pub fn set_stream_read_timeout(stream: &SessionStream, timeout: Option<Duration>) -> Result<(), String> {
    stream.set_read_timeout(timeout).map_err(|err| format!("set stream read timeout: {err}"))
}

pub fn set_stream_write_timeout(stream: &SessionStream, timeout: Option<Duration>) -> Result<(), String> {
    stream.set_write_timeout(timeout).map_err(|err| format!("set stream write timeout: {err}"))
}

pub fn shutdown_stream(stream: &SessionStream) {
    let _ = stream.shutdown(Shutdown::Both);
}

/// The process at the other end of a connection.
pub(crate) struct PeerProcess(#[cfg(any(target_os = "linux", target_os = "macos"))] crate::child_observation::ChildObserver);

impl PeerProcess {
    pub fn of(stream: &SessionStream) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        let pid = nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)?.pid();
        #[cfg(target_os = "macos")]
        let pid = nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return crate::child_observation::ChildObserver::new(pid as u32).map(Self);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = stream;
            Err(std::io::ErrorKind::Unsupported.into())
        }
    }

    pub fn exits_within(&self, timeout: std::time::Duration) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return self.0.exits_within(timeout);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = timeout;
            false
        }
    }
}
