//! The byte streams a link runs over, and the error both halves report.
//!
//! A link is two connections to one Jackstay Local Endpoint, control first and
//! media second, so each stays a stream of self-contained messages that a
//! later transport could carry separately. Endpoints are local stream sockets
//! (Unix sockets; named pipes on Windows) from [`jackstay::local`], which
//! keeps them private to this user. Reaching another host is the forwarder's
//! job (Tender, or `ssh -L` between two socket paths); the link has no
//! authentication of its own.
//!
//! The halves only read, write, take a second handle for a second thread, and
//! shut a stream down to wake a blocked reader when stopping.

use std::{
    io::{self, Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use jackstay::local::{self, Endpoint, Listener, Stream};

/// How long a peer has to open the media connection after control.
pub const SECOND_CONNECTION: Duration = Duration::from_secs(10);
/// How long a peer has to send its hello once the link is open.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a wait for a link checks its stop flag.
const POLL: Duration = Duration::from_millis(20);

/// Why a half's run ended in failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("wire: {0}")]
    Wire(#[from] crate::wire::WireError),
    #[error("link closed before the peer's hello")]
    NoHello,
    #[error("peer sent {0:?} where a hello was expected")]
    BadHello(crate::wire::Kind),
    #[error("codec decision: {0}")]
    Decision(#[from] jackstay_graph::DecisionError),
    #[error("decided on {0:?}, which this half cannot handle")]
    Codec(jackstay_graph::Codec),
    #[error("peer configured {got:?} but the decision was {want:?}")]
    Mismatch {
        got: (jackstay_graph::Codec, jackstay_graph::Chroma),
        want: (jackstay_graph::Codec, jackstay_graph::Chroma),
    },
    #[error("{width}x{height} is not a size this receiver republishes")]
    Size { width: u32, height: u32 },
    #[error("source: {0}")]
    Source(String),
    #[cfg(feature = "vp9")]
    #[error("vp9: {0}")]
    Vp9(#[from] crate::vp9::Vp9Error),
}

/// One of a link's two byte streams.
#[derive(Debug)]
pub struct Socket(Stream);

impl From<Stream> for Socket {
    fn from(stream: Stream) -> Self {
        Self(stream)
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Socket {
    /// Another handle on the same stream, for a second thread. The one place
    /// that duplicates a stream: named pipes will need their own here.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// Ends both directions, waking any thread blocked on the stream.
    pub fn shutdown(&self) {
        if let Ok(handle) = local::shutdown_handle(&self.0) {
            handle.shutdown();
        }
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }
}

/// A bound link endpoint. A thread accepts connections for its whole life;
/// [`Self::accept`] pairs them. Dropping it cancels the endpoint.
pub struct LinkListener {
    listener: std::sync::Arc<Listener>,
    accepted: mpsc::Receiver<Result<Socket, local::Error>>,
    acceptor: Option<std::thread::JoinHandle<()>>,
}

impl LinkListener {
    /// Creates the endpoint; one served by a live listener is refused.
    pub fn bind(endpoint: &Endpoint) -> Result<Self, local::Error> {
        let listener = std::sync::Arc::new(Listener::bind(endpoint)?);
        let (send, accepted) = mpsc::sync_channel(1);
        let accepting = listener.clone();
        let acceptor = std::thread::Builder::new().name("jackstay-net-accept".into()).spawn(move || {
            loop {
                let next = match accepting.accept() {
                    // A peer the endpoint's policy refused never reaches a half.
                    Err(local::Error::RefusedPeer(_)) => continue,
                    Err(local::Error::Cancelled) => return,
                    next => next.map(|c| Socket(c.into_stream())),
                };
                let failed = next.is_err();
                if send.send(next).is_err() || failed {
                    return;
                }
            }
        })?;
        Ok(Self {
            listener,
            accepted,
            acceptor: Some(acceptor),
        })
    }

    /// The next connection, or `None` once `stop` is set or `deadline`
    /// passes. Polling `stop` lets a signal handler end the wait.
    fn next(&self, stop: &AtomicBool, deadline: Option<Instant>) -> Result<Option<Socket>, local::Error> {
        loop {
            if stop.load(Ordering::Relaxed) || deadline.is_some_and(|d| Instant::now() >= d) {
                return Ok(None);
            }
            match self.accepted.recv_timeout(POLL) {
                Ok(next) => return next.map(Some),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(local::Error::Cancelled),
            }
        }
    }

    /// Accepts one link, `(control, media)`, or `None` once `stop` is set.
    /// A peer gets [`SECOND_CONNECTION`] to open media after control; one
    /// that doesn't is dropped and the wait starts over, so an idle client
    /// cannot hold the listener. One link at a time: two peers connecting at
    /// once can be paired wrongly, and their hellos then fail.
    pub fn accept(&self, stop: &AtomicBool) -> Result<Option<(Socket, Socket)>, local::Error> {
        loop {
            let Some(control) = self.next(stop, None)? else {
                return Ok(None);
            };
            match self.next(stop, Some(Instant::now() + SECOND_CONNECTION))? {
                Some(media) => return Ok(Some((control, media))),
                None if stop.load(Ordering::Relaxed) => return Ok(None),
                None => drop(control),
            }
        }
    }
}

impl Drop for LinkListener {
    fn drop(&mut self) {
        self.listener.cancel();
        // Free an acceptor blocked handing over a connection; its next accept
        // then sees the cancel.
        while self.accepted.try_recv().is_ok() {}
        if let Some(acceptor) = self.acceptor.take() {
            let _ = acceptor.join();
        }
    }
}

/// Opens one link to `endpoint`: `(control, media)`. Each connection checks
/// that the server runs as this user before any bytes flow.
pub fn connect(endpoint: &Endpoint) -> Result<(Socket, Socket), local::Error> {
    let control = local::connect(endpoint)?.into_stream();
    let media = local::connect(endpoint)?.into_stream();
    Ok((Socket(control), Socket(media)))
}

#[cfg(test)]
mod tests {
    use jackstay::local::{Scope, Transport};

    use super::*;

    fn endpoint(name: &str) -> Endpoint {
        Endpoint::new(Scope::User, &format!("jsn-{name}-{}", std::process::id()), Transport::LocalStream).unwrap()
    }

    #[test]
    fn a_link_is_control_then_media_on_one_endpoint() {
        let endpoint = endpoint("link");
        let listener = LinkListener::bind(&endpoint).unwrap();
        assert!(matches!(LinkListener::bind(&endpoint), Err(local::Error::InUse)));
        let far = std::thread::spawn(move || {
            let link = listener.accept(&AtomicBool::new(false)).unwrap().unwrap();
            (listener, link)
        });
        let (mut control, mut media) = connect(&endpoint).unwrap();
        let (listener, (mut far_control, mut far_media)) = far.join().unwrap();
        control.write_all(b"c").unwrap();
        media.write_all(b"m").unwrap();
        let mut buf = [0; 1];
        far_control.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"c");
        far_media.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"m");
        assert!(listener.accept(&AtomicBool::new(true)).unwrap().is_none(), "stop ends the wait");
        drop(listener);
        assert!(connect(&endpoint).is_err(), "dropping the listener closes the endpoint");
    }

    #[test]
    fn shutting_a_socket_wakes_its_other_handles() {
        let endpoint = endpoint("shutdown");
        let listener = LinkListener::bind(&endpoint).unwrap();
        let far = std::thread::spawn(move || listener.accept(&AtomicBool::new(false)).unwrap().unwrap());
        let (mut a, _media) = connect(&endpoint).unwrap();
        let (b, _far_media) = far.join().unwrap();
        let mut b2 = b.try_clone().unwrap();
        a.write_all(b"hi").unwrap();
        let mut buf = [0; 2];
        b2.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hi");
        b.shutdown();
        assert_eq!(b2.read(&mut buf).unwrap(), 0);
    }
}
