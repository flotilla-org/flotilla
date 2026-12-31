//! What a provider reaches its vendor through, however the provider runs:
//! `drydock-host` gives a compiled-in one its own clients, and carries a
//! loaded one's requests and WebSockets to them.
use crate::ByteStream;
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Sink, Stream};
use http::{HeaderMap, Method, Response};
use std::{fmt, io, pin::Pin, time::Duration};
use url::Url;

/// A request with its whole body. Its accessors are `reqwest::Request`'s.
/// Mark a header that holds a secret sensitive, so that no text shows it.
#[derive(Clone, Debug)]
pub struct Request {
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Bytes>,
    timeout: Option<Duration>,
}
impl Request {
    pub fn new(method: Method, url: Url) -> Self {
        Self { method, url, headers: HeaderMap::new(), body: None, timeout: None }
    }
    pub fn method(&self) -> &Method {
        &self.method
    }
    pub fn url(&self) -> &Url {
        &self.url
    }
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.headers
    }
    pub fn body(&self) -> Option<&Bytes> {
        self.body.as_ref()
    }
    pub fn body_mut(&mut self) -> &mut Option<Bytes> {
        &mut self.body
    }
    /// How long the whole exchange may take; the client's own deadline when none.
    pub fn timeout(&self) -> Option<&Duration> {
        self.timeout.as_ref()
    }
    pub fn timeout_mut(&mut self) -> &mut Option<Duration> {
        &mut self.timeout
    }
}

/// HTTPS and WebSockets. It follows no redirect and retries nothing, and a
/// status is an answer, never an error.
#[async_trait]
pub trait Network: Send + Sync {
    /// The whole answer.
    async fn fetch(&self, request: Request) -> Result<Response<Bytes>, String>;
    /// The answer as soon as its head arrives, its body read as it comes.
    async fn open(&self, request: Request) -> Result<Response<ByteStream>, String> {
        Ok(self.fetch(request).await?.map(|body| Box::new(io::Cursor::new(Vec::from(body))) as ByteStream))
    }
    /// `headers` join the upgrade request.
    async fn websocket(&self, _url: &Url, _headers: HeaderMap) -> Result<WebSocket, DialError> {
        Err(DialError::Io("no WebSockets here".into()))
    }
}

/// A WebSocket's messages. Pings are answered below it.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Bytes),
    /// The far end's close, or ours.
    Close,
}
pub trait Messages: Stream<Item = io::Result<Message>> + Sink<Message, Error = io::Error> + Send {}
impl<T: Stream<Item = io::Result<Message>> + Sink<Message, Error = io::Error> + Send> Messages for T {}
pub type WebSocket = Pin<Box<dyn Messages>>;

/// Why a WebSocket did not open.
#[derive(Clone, Debug, PartialEq)]
pub enum DialError {
    /// The server answered the upgrade request with `status`, not 101; `body`
    /// is the start of its answer, as text.
    Refused { status: u16, body: String },
    /// The connection, TLS or the handshake failed.
    Io(String),
}
impl fmt::Display for DialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { status, .. } => write!(f, "upgrade refused with HTTP {status}"),
            Self::Io(error) => f.write_str(error),
        }
    }
}
