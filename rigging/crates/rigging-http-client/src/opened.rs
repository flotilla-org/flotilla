//! HTTP over streams somebody else opens. reqwest takes a socket path but no
//! connection of a caller's own (`connector_layer` must answer with a type
//! only reqwest makes), so this drives the client reqwest itself is built on.

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use bytes::Bytes;
use http::{
    HeaderValue, Uri,
    header::{ACCEPT, USER_AGENT},
};
use http_body_util::BodyExt;
use hyper::{
    body::Incoming,
    rt::{Read, ReadBufCursor, Write},
};
use hyper_util::{
    client::legacy::{
        self,
        connect::{Connected, Connection},
    },
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use rigging_stream::{ByteStream, Open};
use tokio::time::{Instant, timeout_at};
use tower::Service;

/// Why a request over an [`Open`] got no answer.
#[derive(Clone, Debug)]
pub enum SendError {
    /// No connection was opened, so nothing was sent.
    NotOpened(Arc<io::Error>),
    /// It was sent, or may have been, and no answer came: the server may have
    /// acted on it.
    NoAnswer(String),
}

impl Display for SendError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOpened(error) => write!(f, "could not open a connection: {error}"),
            Self::NoAnswer(error) => write!(f, "no answer came: {error}"),
        }
    }
}

impl Error for SendError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotOpened(error) => Some(&**error),
            Self::NoAnswer(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Opened(legacy::Client<Connector, reqwest::Body>);

impl Opened {
    pub(crate) fn new(open: Arc<dyn Open>) -> Self {
        let mut builder = legacy::Client::builder(TokioExecutor::new());
        Self(builder.pool_timer(TokioTimer::new()).build(Connector(open)))
    }

    /// The answer's head, as it arrives. The request's own timeout, if it has
    /// one, bounds reading the body too.
    pub(crate) async fn send(&self, request: reqwest::Request) -> Result<http::Response<OpenedBody>, SendError> {
        // Building the request fails before anything is opened.
        let invalid = |error: reqwest::Error| SendError::NotOpened(Arc::new(io::Error::new(io::ErrorKind::InvalidInput, error)));
        let deadline = request.timeout().and_then(|timeout| Instant::now().checked_add(*timeout));
        let mut request: http::Request<reqwest::Body> = request.try_into().map_err(invalid)?;
        let headers = request.headers_mut();
        headers.entry(ACCEPT).or_insert(HeaderValue::from_static("*/*"));
        headers.entry(USER_AGENT).or_insert(HeaderValue::from_static(concat!("rigging/", env!("CARGO_PKG_VERSION"))));
        let response = within(deadline, self.0.request(request)).await.map_err(SendError::NoAnswer)?.map_err(|error| {
            match error.source().and_then(|source| source.downcast_ref::<NotOpened>()) {
                Some(NotOpened(error)) => SendError::NotOpened(error.clone()),
                None => SendError::NoAnswer(chain(&error)),
            }
        })?;
        Ok(response.map(|body| OpenedBody { body, deadline }))
    }
}

async fn within<T>(deadline: Option<Instant>, future: impl Future<Output = T>) -> Result<T, String> {
    match deadline {
        Some(deadline) => timeout_at(deadline, future).await.map_err(|_| "the request timed out".to_owned()),
        None => Ok(future.await),
    }
}

/// An error and its sources, outermost first: hyper's own say little alone.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        text.push_str(&format!(": {error}"));
        source = error.source();
    }
    text
}

#[derive(Debug)]
pub(crate) struct OpenedBody {
    body: Incoming,
    deadline: Option<Instant>,
}

impl OpenedBody {
    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, String> {
        loop {
            let Some(frame) = within(self.deadline, self.body.frame()).await? else { return Ok(None) };
            // Trailers are no part of the body.
            if let Ok(data) = frame.map_err(|error| chain(&error))?.into_data() {
                return Ok(Some(data));
            }
        }
    }

    pub(crate) async fn whole(self) -> Result<Bytes, String> {
        let collected = within(self.deadline, self.body.collect()).await?.map_err(|error| chain(&error))?;
        Ok(collected.to_bytes())
    }
}

/// The opener's own error, told apart from every other as hyper wraps it.
#[derive(Debug)]
struct NotOpened(Arc<io::Error>);

impl Display for NotOpened {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Error for NotOpened {}

#[derive(Clone)]
struct Connector(Arc<dyn Open>);

impl Service<Uri> for Connector {
    type Response = Stream;
    type Error = NotOpened;
    type Future = Pin<Box<dyn Future<Output = Result<Stream, NotOpened>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), NotOpened>> {
        Poll::Ready(Ok(()))
    }

    /// Whatever the URL's host: the opener has one place to go.
    fn call(&mut self, _: Uri) -> Self::Future {
        let open = self.0.clone();
        Box::pin(async move { open.open().await.map(|stream| Stream(TokioIo::new(stream))).map_err(|error| NotOpened(Arc::new(error))) })
    }
}

struct Stream(TokioIo<ByteStream>);

impl Connection for Stream {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}

impl Read for Stream {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: ReadBufCursor<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(context, buffer)
    }
}

impl Write for Stream {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(context, buffer)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(context)
    }
}
