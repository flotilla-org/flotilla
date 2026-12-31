//! The one limit on a client verb, from its start to its last answer.
//!
//! A verb looks for its session, may start a daemon, connects, asks and asks
//! again, through functions that the daemon uses too. All of that happens on the
//! thread that called the verb, so the limit belongs to the thread: whatever
//! waits there asks [`remaining`] how long it may. A thread that runs no verb,
//! as every thread of a daemon, has no limit.

use std::{
    cell::RefCell,
    fs::File,
    io::{self, Read, Write},
    marker::PhantomData,
    time::{Duration, Instant},
};

use http::Method;

use crate::platform::ipc::SessionStream;

pub(crate) const ENV: &str = "CLEAT_DEADLINE";

/// Generous: starting a daemon alone may take 15 seconds on a loaded machine.
pub(crate) const DEFAULT: Duration = Duration::from_secs(60);

/// The longest limit that is told apart from none, which `Instant` can still add.
const LONGEST: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

#[derive(Clone)]
struct Verb {
    /// The verb and what it is about, as `cleat kill build`.
    name: String,
    limit: Duration,
    at: Instant,
    /// A change was asked for, and how that went is not known yet.
    unsettled: bool,
    expired: bool,
}

thread_local! {
    static VERB: RefCell<Option<Verb>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(Option<&mut Verb>) -> T) -> T {
    VERB.with(|verb| f(verb.borrow_mut().as_mut()))
}

/// The limit ends with this.
#[must_use]
pub(crate) struct Scope {
    /// What to go back to; `None` when this joined a verb that was under way.
    outer: Option<Option<Verb>>,
    /// It belongs to its thread.
    _thread: PhantomData<*const ()>,
}

impl Scope {
    fn enter(verb: Verb) -> Self {
        Self { outer: Some(VERB.replace(Some(verb))), _thread: PhantomData }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(outer) = self.outer.take() {
            VERB.set(outer);
        }
    }
}

/// Start a verb's limit. Part of a verb that is under way has that one's.
pub(crate) fn begin(name: impl Into<String>, limit: Duration) -> Scope {
    if with(|verb| verb.is_some()) {
        return Scope { outer: None, _thread: PhantomData };
    }
    let limit = limit.min(LONGEST);
    Scope::enter(Verb { name: name.into(), limit, at: Instant::now() + limit, unsettled: false, expired: false })
}

/// Give one step of a verb less time than the verb has.
pub(crate) fn within(name: &str, limit: Duration) -> Scope {
    let at = Instant::now() + limit;
    match with(|verb| verb.cloned()) {
        Some(verb) if verb.at <= at => Scope { outer: None, _thread: PhantomData },
        Some(verb) => Scope::enter(Verb { limit, at, ..verb }),
        None => begin(name, limit),
    }
}

/// Add the time that the verb asks the daemon to take.
pub(crate) fn allow(more: Duration) {
    let more = more.min(LONGEST);
    with(|verb| {
        if let Some(verb) = verb {
            verb.limit += more;
            verb.at += more;
        }
    });
}

/// The verb has connected, and stays so for as long as it likes.
pub(crate) fn lift() {
    VERB.set(None);
}

/// The limit of the verb under way, or that of one that starts here.
pub(crate) fn limit() -> Duration {
    with(|verb| verb.map(|verb| verb.limit)).unwrap_or_else(configured)
}

/// What the environment asks for. The command line refuses a value that is no
/// duration; a library's caller gets the default.
fn configured() -> Duration {
    std::env::var(ENV).ok().and_then(|value| parse(&value).ok()).unwrap_or(DEFAULT)
}

pub(crate) fn parse(value: &str) -> Result<Duration, String> {
    let limit = humantime::parse_duration(value).map_err(|err| err.to_string())?;
    if limit.is_zero() {
        return Err("a deadline must be longer than zero".into());
    }
    Ok(limit)
}

/// Whether the verb under way ran out of time.
pub(crate) fn has_expired() -> bool {
    with(|verb| verb.is_some_and(|verb| verb.expired))
}

/// Say whether a change was asked for whose outcome is not known.
pub(crate) fn unsettled(unsettled: bool) {
    with(|verb| {
        if let Some(verb) = verb {
            verb.unsettled = unsettled;
        }
    });
}

/// Whether a request changes anything. Some only carry their question in a body.
pub(crate) fn changes(method: &Method, path: &str) -> bool {
    let asks = ["/wait", "/expect", "/resolve-marker", "/resolve-next-marker"];
    *method != Method::GET && !asks.iter().any(|question| path.ends_with(question))
}

/// How long the verb under way may still wait: `None` for ever.
pub(crate) fn remaining() -> io::Result<Option<Duration>> {
    let left = with(|verb| verb.map(|verb| verb.at.saturating_duration_since(Instant::now())));
    match left {
        Some(Duration::ZERO) => Err(expired()),
        left => Ok(left),
    }
}

/// The error of a verb whose time is up.
pub(crate) fn expired() -> io::Error {
    let message = with(|verb| {
        let Some(verb) = verb else { return "timed out".to_string() };
        verb.expired = true;
        let limit = humantime::format_duration(verb.limit);
        let outcome = if verb.unsettled { "; it may have taken effect: its outcome is unknown" } else { "" };
        format!("{} timed out after {limit}{outcome}", verb.name)
    });
    io::Error::new(io::ErrorKind::TimedOut, message)
}

/// Take a lock that another process may hold.
pub(crate) fn lock(file: &File) -> io::Result<()> {
    let Some(left) = remaining()? else { return file.lock() };
    // The lock belongs to the open file, which the copy shares. One that is
    // taken too late is released with the copy.
    let copy = file.try_clone()?;
    let (tell, taken) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("cleat-lock".into()).spawn(move || {
        let _ = tell.send(copy.lock());
    })?;
    taken.recv_timeout(left).unwrap_or_else(|_| Err(expired()))
}

/// A stream whose reads and writes end with the verb's time. The limit is on
/// them all together, so a peer that sends a byte now and then does not extend
/// it. Nothing is left set on the stream.
pub(crate) struct Bounded<S>(pub S);

#[cfg(unix)]
mod stream {
    use std::{
        borrow::BorrowMut,
        os::fd::{AsFd, AsRawFd},
    };

    use nix::{
        errno::Errno,
        poll::{poll, PollFd, PollFlags, PollTimeout},
        sys::socket::{recv, MsgFlags},
    };

    use super::*;

    /// Wait for `ready`, then try. Darwin rejects timeout socket options after
    /// the peer closes, even while its answer is buffered, so none are used.
    fn when(stream: &SessionStream, ready: PollFlags, mut attempt: impl FnMut() -> nix::Result<usize>) -> io::Result<usize> {
        loop {
            let left = remaining()?.unwrap_or(LONGEST);
            let mut fds = [PollFd::new(stream.as_fd(), ready)];
            match poll(&mut fds, PollTimeout::try_from(left).unwrap_or(PollTimeout::MAX)) {
                Ok(0) | Err(Errno::EINTR) => continue,
                Err(err) => return Err(err.into()),
                Ok(_) => {}
            }
            match attempt() {
                Err(Errno::EAGAIN | Errno::EINTR) => continue,
                result => return result.map_err(Into::into),
            }
        }
    }

    impl<S: BorrowMut<SessionStream>> Read for Bounded<S> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let stream = self.0.borrow_mut();
            if remaining()?.is_none() || buffer.is_empty() {
                return stream.read(buffer);
            }
            let fd = stream.as_raw_fd();
            when(stream, PollFlags::POLLIN, || recv(fd, buffer, MsgFlags::MSG_DONTWAIT))
        }
    }

    impl<S: BorrowMut<SessionStream>> Write for Bounded<S> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let stream = self.0.borrow_mut();
            if remaining()?.is_none() || bytes.is_empty() {
                return stream.write(bytes);
            }
            // Darwin's send heeds only the socket's own mode, not MSG_DONTWAIT.
            // Nothing else uses the stream until it is connected.
            stream.set_nonblocking(true)?;
            let written = when(stream, PollFlags::POLLOUT, || {
                let mut writer: &SessionStream = stream;
                writer.write(bytes).map_err(|err| err.raw_os_error().map_or(Errno::EIO, Errno::from_raw))
            });
            stream.set_nonblocking(false)?;
            written
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.borrow_mut().flush()
        }
    }
}

#[cfg(not(unix))]
mod stream {
    use std::borrow::BorrowMut;

    use super::*;
    use crate::platform::ipc::{set_stream_read_timeout, set_stream_write_timeout};

    fn ended(err: io::Error) -> io::Error {
        if err.kind() == io::ErrorKind::TimedOut {
            expired()
        } else {
            err
        }
    }

    impl<S: BorrowMut<SessionStream>> Read for Bounded<S> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let stream = self.0.borrow_mut();
            let Some(left) = remaining()? else { return stream.read(buffer) };
            set_stream_read_timeout(stream, Some(left)).map_err(io::Error::other)?;
            let result = stream.read(buffer).map_err(ended);
            set_stream_read_timeout(stream, None).map_err(io::Error::other)?;
            result
        }
    }

    impl<S: BorrowMut<SessionStream>> Write for Bounded<S> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let stream = self.0.borrow_mut();
            let Some(left) = remaining()? else { return stream.write(bytes) };
            set_stream_write_timeout(stream, Some(left)).map_err(io::Error::other)?;
            let result = stream.write(bytes).map_err(ended);
            set_stream_write_timeout(stream, None).map_err(io::Error::other)?;
            result
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.borrow_mut().flush()
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    const SOON: Duration = Duration::from_millis(60);

    fn timed_out(result: io::Result<impl Sized>) -> String {
        let err = result.err().expect("a time-out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        err.to_string()
    }

    #[test]
    fn bytes_that_trickle_in_do_not_extend_it() {
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        let worker = std::thread::spawn(move || {
            while writer.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let started = Instant::now();
        let mut bytes = Vec::new();
        {
            let _limit = begin("cleat capture a", SOON);
            assert_eq!(timed_out(Bounded(&mut reader).read_to_end(&mut bytes)), "cleat capture a timed out after 60ms");
            assert!(has_expired());
        }
        assert!(!bytes.is_empty() && started.elapsed() >= SOON);
        assert!(!has_expired() && remaining().unwrap().is_none(), "the limit outlived its verb");
        drop(reader);
        worker.join().unwrap();
    }

    #[test]
    fn a_peer_that_reads_nothing_ends_a_write() {
        let (mut stream, _peer) = UnixStream::pair().unwrap();
        let _limit = begin("cleat send a", SOON);
        unsettled(true);
        let message = timed_out(Bounded(&mut stream).write_all(&vec![0; 16 << 20]));
        assert_eq!(message, "cleat send a timed out after 60ms; it may have taken effect: its outcome is unknown");
    }

    // A listener that accepts nothing lets clients connect until its queue is
    // full; the next one waits in connect. Darwin refuses it at once instead.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_queue_ends_a_connect() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("socket");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // SAFETY: the listener is open; this only shortens its queue.
        assert_eq!(unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 0) }, 0);
        let _limit = begin("cleat list", Duration::from_millis(300));
        let mut waiting = Vec::new();
        let err = loop {
            match crate::platform::ipc::try_connect_session_stream(&path) {
                Ok(stream) => waiting.push(stream),
                Err(err) => break err,
            }
        };
        assert_eq!(timed_out(Err::<(), _>(err)), "cleat list timed out after 300ms");
        assert!(!waiting.is_empty());
    }

    #[test]
    fn a_lock_that_is_held_ends_it() {
        let root = tempfile::tempdir().unwrap();
        let open = || File::create(root.path().join("lock")).unwrap();
        let held = open();
        held.lock().unwrap();
        let _limit = begin("cleat server handover", SOON);
        timed_out(lock(&open()));
    }

    #[test]
    fn a_step_has_at_most_its_verbs_time_and_gives_it_back() {
        let _verb = begin("cleat list", Duration::from_secs(60));
        allow(Duration::from_secs(5));
        assert_eq!(limit(), Duration::from_secs(65));
        {
            let _step = within("status", Duration::from_secs(2));
            assert_eq!(limit(), Duration::from_secs(2));
            let _longer = within("status", Duration::from_secs(9));
            assert_eq!(limit(), Duration::from_secs(2));
            VERB.with(|verb| verb.borrow_mut().as_mut().unwrap().at = Instant::now());
            assert!(remaining().is_err() && has_expired());
        }
        assert!(!has_expired(), "the verb has time left when a step has none");
        let _joined = begin("cleat inspect a", Duration::from_secs(1));
        assert_eq!(limit(), Duration::from_secs(65));
    }

    #[test]
    fn only_a_request_that_changes_something_leaves_its_outcome_open() {
        for (method, path, expected) in [
            (Method::GET, "/sessions/a", false),
            (Method::POST, "/sessions/a/wait", false),
            (Method::POST, "/sessions/a/resolve-marker", false),
            (Method::POST, "/sessions/a/mark", true),
            (Method::POST, "/sessions/a/input", true),
            (Method::DELETE, "/sessions/a", true),
        ] {
            assert_eq!(changes(&method, path), expected, "{method} {path}");
        }
        assert!(parse("0s").is_err() && parse("soon").is_err());
        assert_eq!(parse("2m"), Ok(Duration::from_secs(120)));
    }
}
