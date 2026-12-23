//! Many Tender streams over one byte stream, such as one remote command's
//! standard streams.
//!
//! `tender bridge` runs on the far machine, where an ordinary SSH login runs
//! it or a restricted key forces it. It says [`GREETING`] on its stdout, then
//! serves HTTP/2 over its stdio: each `CONNECT` is one stream, joined to one
//! connection to that account's peer socket. HTTP/2 brings the streams' own
//! flow control, half-close and resets. A [`Bridge`] is the dialling end.
//!
//! Reaching the peer socket is not trust: each stream carries Tender's own
//! signed handshake, end to end, and the bridge reads none of it.

use std::{
    convert::Infallible,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use http_body_util::Empty;
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http2 as client,
    rt::Executor,
    server::conn::http2 as server,
    service::service_fn,
    upgrade,
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rigging_stream::local;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional_with_sizes},
    spawn,
    task::JoinSet,
};

use crate::{ByteStream, Dial, Fingerprint};

/// Begins the far end's first line. The rest is empty when the bridge serves,
/// or says why it does not. The number changes with the protocol after it.
const GREETING: &str = "tender-bridge/1";
/// A login shell may print this much before the far end's greeting.
const MAX_PREAMBLE: u64 = 64 * 1024;
/// Streams at once: past the peer socket's own limit (`MAX_CHANNELS` in
/// `ssh`), which refuses by closing a stream rather than holding it back.
const MAX_STREAMS: u32 = 512;
/// What one stream may have in flight. The connection's window is as many as
/// every stream together, so readers that stall never hold up the others; the
/// SSH channel's own window bounds what is in flight for all of them.
const STREAM_WINDOW: u32 = 1024 * 1024;
const BUFFER: usize = 64 * 1024;
/// The far end asks a silent dialling end to answer, and gives up without one:
/// it leaves when the network goes without a word. The dialling end relies on
/// its `ssh`, whose own probes notice sooner.
const PROBE_INTERVAL: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(90);

/// The far end: greet, then join every stream the other end opens to a fresh
/// connection to `peer`, until the other end goes. The error is why it could
/// not serve, which the other end has been told.
pub async fn serve(mut stdio: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, peer: PathBuf) -> io::Result<()> {
    // Nothing is sent on this connection; it only shows that a daemon listens.
    if let Err(error) = local::connect(&peer).await {
        let error = io::Error::new(error.kind(), format!("no Tender daemon is listening at {}: {error}", peer.display()));
        stdio.write_all(format!("{GREETING} {error}\n").as_bytes()).await?;
        stdio.flush().await?;
        return Err(error);
    }
    stdio.write_all(format!("{GREETING}\n").as_bytes()).await?;
    stdio.flush().await?;
    serve_streams(stdio, peer).await
}

async fn serve_streams(stdio: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, peer: PathBuf) -> io::Result<()> {
    let peer = Arc::new(peer);
    let service = service_fn(move |request| join(request, peer.clone()));
    let mut http = server::Builder::new(TokioExecutor::new());
    http.timer(TokioTimer::new())
        .keep_alive_interval(PROBE_INTERVAL)
        .keep_alive_timeout(PROBE_TIMEOUT)
        .max_concurrent_streams(MAX_STREAMS)
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(STREAM_WINDOW * MAX_STREAMS)
        .max_send_buf_size(BUFFER)
        // These bound a hostile client. This one already holds the account's
        // key, and may drop many streams at once. `None` would be h2's own
        // limit of 20 for the first, and no limit for the second.
        .max_pending_accept_reset_streams(usize::MAX)
        .max_local_error_reset_streams(None);
    http.serve_connection(TokioIo::new(stdio), service).await.map_err(io::Error::other)
}

async fn join(request: Request<Incoming>, peer: Arc<PathBuf>) -> Result<Response<Empty<Bytes>>, Infallible> {
    let answer = |status| {
        let mut response = Response::new(Empty::new());
        *response.status_mut() = status;
        Ok(response)
    };
    if request.method() != Method::CONNECT {
        return answer(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Ok(mut socket) = local::connect(&peer).await else { return answer(StatusCode::BAD_GATEWAY) };
    spawn(async move {
        if let Ok(stream) = upgrade::on(request).await {
            let _ = copy_bidirectional_with_sizes(&mut TokioIo::new(stream), &mut socket, BUFFER, BUFFER).await;
        }
    });
    answer(StatusCode::OK)
}

/// Why no [`Bridge`] came of a stream.
#[derive(Debug)]
pub enum BridgeError {
    /// It ended without a word from `tender bridge`.
    Silent,
    /// The far end greeted, and said why it does not serve.
    Refused(String),
    Io(io::Error),
}

impl From<io::Error> for BridgeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reads up to the far end's greeting, past anything its shell printed first.
async fn greeted(stream: &mut (impl AsyncBufRead + Unpin)) -> Result<(), BridgeError> {
    let mut preamble = stream.take(MAX_PREAMBLE);
    loop {
        let mut line = Vec::new();
        if preamble.read_until(b'\n', &mut line).await? == 0 || line.last() != Some(&b'\n') {
            return Err(BridgeError::Silent);
        }
        let line = String::from_utf8_lossy(&line);
        // What the shell printed may not have ended its line.
        if let Some((_, rest)) = line.split_once(GREETING) {
            return match rest.trim() {
                "" => Ok(()),
                refusal => Err(BridgeError::Refused(refusal.to_owned())),
            };
        }
    }
}

/// The dialling end: each dial is one stream to the far instance's peer
/// socket, whichever instance is named. Dropping it closes the byte stream
/// under it, and every stream it carries.
pub struct Bridge {
    streams: client::SendRequest<Empty<Bytes>>,
    tasks: Tasks,
}

/// Where hyper runs the connection and each stream. One of these tasks owns
/// the byte stream for as long as any stream is held, so closing it means
/// ending them all.
#[derive(Clone, Default)]
struct Tasks(Arc<Mutex<JoinSet<()>>>);

impl<F: Future<Output: Send> + Send + 'static> Executor<F> for Tasks {
    fn execute(&self, task: F) {
        let mut tasks = self.0.lock().expect("tasks lock");
        while tasks.try_join_next().is_some() {}
        tasks.spawn(async move {
            task.await;
        });
    }
}

impl Bridge {
    /// Waits for the far end's greeting, as long as `stream` stays open. It
    /// borrows the stream so that the caller can ask one that failed why.
    pub(crate) async fn greeted(stream: &mut (impl AsyncBufRead + Unpin)) -> Result<(), BridgeError> {
        greeted(stream).await
    }

    /// Takes over a stream whose far end has greeted.
    pub(crate) async fn over(stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) -> io::Result<Self> {
        let tasks = Tasks::default();
        let mut http = client::Builder::new(tasks.clone());
        http.initial_stream_window_size(STREAM_WINDOW)
            .initial_connection_window_size(STREAM_WINDOW * MAX_STREAMS)
            .max_send_buf_size(BUFFER)
            .max_local_error_reset_streams(None);
        let (streams, connection) = http.handshake(TokioIo::new(stream)).await.map_err(io::Error::other)?;
        tasks.execute(async move {
            if let Err(error) = connection.await {
                tracing::debug!(%error, "Tender bridge ended");
            }
        });
        Ok(Self { streams, tasks })
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.tasks.0.lock().expect("tasks lock").abort_all();
    }
}

#[async_trait]
impl Dial for Bridge {
    async fn dial(&self, _: &Fingerprint) -> io::Result<ByteStream> {
        // The authority is only HTTP/2's form; the far end has one place to join.
        let request = Request::builder().method(Method::CONNECT).uri("tender:0").body(Empty::new()).map_err(io::Error::other)?;
        let response = self.streams.clone().send_request(request).await.map_err(io::Error::other)?;
        if response.status() != StatusCode::OK {
            return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "the far Tender daemon does not answer"));
        }
        Ok(Box::new(TokioIo::new(upgrade::on(response).await.map_err(io::Error::other)?)))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};

    use hegel::{TestCase, generators as gs};
    use tempfile::TempDir;
    use tokio::{
        io::{BufReader, DuplexStream, duplex},
        net::{UnixListener, UnixStream},
        runtime::Runtime,
        sync::oneshot,
        task::{JoinHandle, yield_now},
        time::timeout,
    };

    use super::*;

    const DEADLINE: Duration = Duration::from_secs(10);

    fn peer() -> (TempDir, PathBuf, UnixListener) {
        let root = tempfile::Builder::new().permissions(Permissions::from_mode(0o700)).tempdir().expect("directory");
        let path = root.path().join("peer");
        let listener = UnixListener::bind(&path).expect("peer");
        (root, path, listener)
    }

    /// A bridge to `path`, and its far end's task.
    async fn bridge(path: PathBuf) -> (Bridge, JoinHandle<io::Result<()>>) {
        let (near, far) = duplex(BUFFER);
        let far = spawn(serve(far, path));
        let mut near = BufReader::new(near);
        Bridge::greeted(&mut near).await.expect("greeting");
        (Bridge::over(near).await.expect("bridge"), far)
    }

    async fn dial(bridge: &Bridge) -> ByteStream {
        timeout(DEADLINE, bridge.dial(&Fingerprint(String::new()))).await.expect("dial deadline").expect("dial")
    }

    /// The daemon's end of the check that it listens, then its streams.
    async fn accept(listener: &UnixListener) -> UnixStream {
        timeout(DEADLINE, listener.accept()).await.expect("accept deadline").expect("accept").0
    }

    // Whatever each stream carries and however they interleave, each arrives
    // whole at its own connection, and the end of a request still leaves room
    // for its answer.
    #[hegel::test]
    fn streams_keep_their_bytes_and_half_close(tc: TestCase) {
        let payloads: Vec<Vec<u8>> = tc.draw(gs::vecs(gs::vecs(gs::integers::<u8>()).max_size(300)).min_size(1).max_size(24));
        let repeat = tc.draw(gs::integers::<usize>().min_value(1).max_value(400));
        Runtime::new().expect("runtime").block_on(async {
            let (_root, path, listener) = peer();
            let (bridge, _far) = bridge(path).await;
            let service = spawn(async move {
                loop {
                    let mut stream = accept(&listener).await;
                    spawn(async move {
                        let mut request = Vec::new();
                        let _ = stream.read_to_end(&mut request).await;
                        request.reverse();
                        let _ = stream.write_all(&request).await;
                    });
                }
            });
            let mut calls = Vec::new();
            for payload in payloads {
                let request = payload.repeat(repeat);
                let mut stream = dial(&bridge).await;
                calls.push(spawn(async move {
                    stream.write_all(&request).await.expect("request");
                    stream.shutdown().await.expect("half-close");
                    let mut answer = Vec::new();
                    timeout(DEADLINE, stream.read_to_end(&mut answer)).await.expect("answer deadline").expect("answer");
                    answer.reverse();
                    assert!(answer == request, "{} bytes came back for {}", answer.len(), request.len());
                }));
            }
            for call in calls {
                call.await.expect("call");
            }
            service.abort();
        });
    }

    // As many streams as the daemon admits may stop reading, each with a full
    // window behind it, and a keystroke on another still goes through.
    #[tokio::test]
    async fn stalled_streams_do_not_hold_up_another() {
        let (_root, path, listener) = peer();
        let (bridge, _far) = bridge(path).await;
        drop(accept(&listener).await);
        let mut held = Vec::new();
        for _ in 0..32 {
            let stream = dial(&bridge).await;
            let mut service = accept(&listener).await;
            let (full, filled) = oneshot::channel();
            spawn(async move {
                // A whole window goes out with nobody reading it.
                service.write_all(&vec![7; STREAM_WINDOW as usize]).await.expect("window");
                let _ = full.send(());
                let _ = service.write_all(&vec![7; STREAM_WINDOW as usize]).await;
            });
            held.push((stream, filled));
        }
        for (_, filled) in &mut held {
            timeout(DEADLINE, filled).await.expect("stall deadline").expect("stalled");
        }
        let mut stream = dial(&bridge).await;
        let mut service = accept(&listener).await;
        stream.write_all(b"k").await.expect("key");
        assert_eq!(timeout(DEADLINE, service.read_u8()).await.expect("key deadline").expect("key"), b'k');
        service.write_all(b"K").await.expect("echo");
        assert_eq!(timeout(DEADLINE, stream.read_u8()).await.expect("echo deadline").expect("echo"), b'K');
    }

    // A viewer that has finished its request and then goes away must not leave
    // the service writing to nobody.
    #[tokio::test]
    async fn dropping_a_half_closed_stream_ends_the_far_connection() {
        let (_root, path, listener) = peer();
        let (bridge, _far) = bridge(path).await;
        drop(accept(&listener).await);
        let mut stream = dial(&bridge).await;
        let mut service = accept(&listener).await;
        stream.shutdown().await.expect("half-close");
        assert_eq!(service.read(&mut [0]).await.expect("request EOF"), 0);
        service.write_all(b"first").await.expect("answer begins");
        stream.read_u8().await.expect("answer begins");
        drop(stream);
        timeout(DEADLINE, async { while service.write_all(&[7; BUFFER]).await.is_ok() {} }).await.expect("the service learns nobody reads");
    }

    // Dropping many streams at once is ordinary here, as when a viewer closes,
    // and never ends the bridge, even when the far end was too busy to have
    // seen any of them open.
    #[tokio::test]
    async fn many_streams_dropped_at_once_leave_the_bridge_up() {
        let (_root, path, listener) = peer();
        // The far end reads nothing until every stream has come and gone.
        let (near, far) = duplex(BUFFER);
        let bridge = Bridge::over(near).await.expect("bridge");
        let mut opening = JoinSet::new();
        for _ in 0..90 {
            let mut streams = bridge.streams.clone();
            let request = Request::builder().method(Method::CONNECT).uri("tender:0").body(Empty::new()).expect("request");
            opening.spawn(async move { streams.send_request(request).await.map(|_| ()) });
        }
        // On one thread, each turn lets every task run until it waits.
        for _ in 0..32 {
            yield_now().await;
        }
        opening.shutdown().await;
        for _ in 0..32 {
            yield_now().await;
        }
        let far = spawn(serve_streams(far, path));
        let mut stream = dial(&bridge).await;
        let service = async {
            // Whatever was accepted before it was dropped comes first.
            loop {
                let mut service = accept(&listener).await;
                if service.read_u8().await.is_ok_and(|byte| byte == b'k') {
                    break;
                }
            }
        };
        let (sent, ()) = tokio::join!(stream.write_all(b"k"), service);
        sent.expect("key");
        assert!(!far.is_finished());
    }

    // Losing either end ends both: the far command leaves, and the near
    // streams close.
    #[tokio::test]
    async fn each_end_ends_with_the_other() {
        let (_root, path, listener) = peer();
        let (near, far) = bridge(path.clone()).await;
        let _held = (dial(&near).await, accept(&listener).await);
        drop(near);
        let _ = timeout(DEADLINE, far).await.expect("the far end leaves").expect("far task");

        let (near, far) = bridge(path).await;
        let mut stream = dial(&near).await;
        far.abort();
        let read = timeout(DEADLINE, stream.read(&mut [0])).await.expect("the near stream closes");
        assert!(!matches!(read, Ok(1..)), "no byte is invented");
    }

    // A network that goes without a word leaves the far command nothing to
    // read, not even an end: it leaves once its probe goes unanswered.
    #[tokio::test(start_paused = true)]
    async fn the_far_end_leaves_a_silent_connection() {
        let (_root, path, _listener) = peer();
        let (mut near, far): (DuplexStream, _) = duplex(BUFFER);
        let far = spawn(serve(far, path));
        // Greets HTTP/2 with its preface and empty settings, then says nothing.
        near.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0").await.expect("preface");
        let ended = timeout(PROBE_INTERVAL + PROBE_TIMEOUT + Duration::from_secs(5), far).await.expect("the far end leaves");
        assert!(ended.expect("far task").is_err());
    }

    // No daemon is said in the greeting's own line, so the dialling end can
    // tell it from a far side that has no bridge.
    #[tokio::test]
    async fn a_missing_daemon_is_said() {
        let (near, far) = duplex(BUFFER);
        let served = serve(far, "/nonexistent/peer".into()).await;
        assert!(served.is_err());
        let greeted = Bridge::greeted(&mut BufReader::new(near)).await;
        assert!(matches!(&greeted, Err(BridgeError::Refused(reason)) if reason.contains("/nonexistent/peer")), "{greeted:?}");
    }

    // Anything a login shell prints first is passed over, whether or not it
    // ends its line; without a greeting nothing is taken for one.
    #[hegel::test]
    fn greeting_is_found_after_shell_noise(tc: TestCase) {
        let noise = tc.draw(gs::text().max_size(200));
        let greets = tc.draw(gs::booleans());
        let text = if greets { format!("{noise}{GREETING}\nafter") } else { noise };
        Runtime::new().expect("runtime").block_on(async {
            let mut stream = BufReader::new(text.as_bytes());
            let greeted = Bridge::greeted(&mut stream).await;
            if greets {
                greeted.expect("greeting");
                let mut rest = String::new();
                stream.read_to_string(&mut rest).await.expect("rest");
                assert_eq!(rest, "after", "nothing past the greeting is lost");
            } else {
                assert!(matches!(greeted, Err(BridgeError::Silent)), "{greeted:?}");
            }
        });
    }
}
