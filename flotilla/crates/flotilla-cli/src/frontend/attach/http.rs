//! HTTP/1.1 over a local endpoint (a Unix socket, or a named pipe on Windows) or a remote
//! daemon's socket through ssh, a response's body read a line at a time as it streams. No
//! request is timed out or retried: a refusal or a broken stream is the caller's to act on, and
//! each says which it is.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use flotilla_client::endpoint::SshEndpoint;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rigging_stream::ByteStream;

use crate::frontend::daemon_http::refusal_message;

/// Why a request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Its endpoint could not be reached, or the stream to it broke: reaching it again may serve it.
    Unreachable(String),
    /// It was answered with a refusal, or with what cannot be read: asking again will not help.
    Refused(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Unreachable(why) | Failure::Refused(why) => f.write_str(why),
        }
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> String {
        failure.to_string()
    }
}

/// Where a daemon's HTTP router is reached.
#[derive(Clone, Debug)]
pub enum Daemon {
    /// This host's daemon, at its main socket.
    Local(PathBuf),
    /// Another host's, through ssh.
    Remote(SshEndpoint),
}

impl std::fmt::Display for Daemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Daemon::Local(socket) => write!(f, "{}", socket.display()),
            Daemon::Remote(endpoint) => write!(f, "{endpoint}"),
        }
    }
}

impl Daemon {
    /// `GET target` from the daemon, accepting NDJSON; a refusal is an error naming its message.
    pub async fn get(&self, target: &str) -> Result<Lines, Failure> {
        let stream: ByteStream = match self {
            Daemon::Local(socket) => connect(socket).await?,
            Daemon::Remote(endpoint) => Box::new(endpoint.bridge().map_err(Failure::Unreachable)?),
        };
        get(stream, "flotilla.local", target, "application/x-ndjson").await.map_err(|failure| match failure {
            Failure::Unreachable(why) => Failure::Unreachable(format!("{self}: {why}")),
            Failure::Refused(why) => Failure::Refused(format!("{self}: {why}")),
        })
    }
}

/// A stream to the local endpoint at `path`.
pub async fn connect(path: &Path) -> Result<ByteStream, Failure> {
    rigging_stream::local::connect(path).await.map_err(|error| Failure::Unreachable(format!("could not reach {}: {error}", path.display())))
}

/// `GET target` over `stream` as `host`, accepting `accept`: the body as it streams, or the refusal.
pub async fn get(stream: ByteStream, host: &str, target: &str, accept: &str) -> Result<Lines, Failure> {
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| Failure::Unreachable(format!("open HTTP: {error}")))?;
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = hyper::Request::get(target)
        .header(hyper::header::HOST, host)
        .header(hyper::header::ACCEPT, accept)
        .body(Empty::<Bytes>::new())
        .map_err(|error| Failure::Refused(format!("request {target}: {error}")))?;
    let response = sender.send_request(request).await.map_err(|error| Failure::Unreachable(format!("request {target}: {error}")))?;
    let status = response.status();
    let mut lines = Lines { body: response.into_body(), buffer: Vec::new(), _driver: AbortOnDrop(driver) };
    if status.is_success() {
        return Ok(lines);
    }
    let body = lines.rest().await;
    Err(Failure::Refused(format!("{target} refused ({status}): {}", refusal_message(&body))))
}

/// Aborts the connection's task when the body it serves is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A response body read a line at a time as it streams.
pub struct Lines {
    body: Incoming,
    buffer: Vec<u8>,
    _driver: AbortOnDrop,
}

impl Lines {
    /// The next non-empty line, none at the body's end; `Err` when the stream broke.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).take(end).collect();
                if !line.is_empty() {
                    return Ok(Some(line));
                }
                continue;
            }
            match self.body.frame().await {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        self.buffer.extend_from_slice(&data);
                    }
                }
                Some(Err(error)) => return Err(format!("the stream broke: {error}")),
                None if self.buffer.is_empty() => return Ok(None),
                None => return Ok(Some(std::mem::take(&mut self.buffer))),
            }
        }
    }

    /// The rest of the body, as far as it reads.
    async fn rest(&mut self) -> Vec<u8> {
        let mut body = std::mem::take(&mut self.buffer);
        while let Some(Ok(frame)) = self.body.frame().await {
            if let Ok(data) = frame.into_data() {
                body.extend_from_slice(&data);
            }
        }
        body
    }
}
