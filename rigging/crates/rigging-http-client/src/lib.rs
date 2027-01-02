//! Injectable HTTP execution over reqwest requests and standard HTTP responses.

use async_trait::async_trait;
pub use rigging_process::{
    ChannelLabel, ChannelLabeler, ChannelRequest, DefaultLabeler, REPLAY_LABELS_ENABLED, TaskId, http_channel_label,
    http_channel_label_with,
};
use rigging_stream::{Open, local::LocalEndpoint};
use std::{path::Path, sync::Arc};

mod opened;
pub use opened::SendError;
use opened::{Opened, OpenedBody};

#[cfg(feature = "tls")]
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Execute an HTTP request with an automatically derived channel label.
#[macro_export]
macro_rules! http_execute {
    ($http:expr, $request:expr, $labeler:expr $(,)?) => {{
        let __request = $request;
        let __label = $crate::http_channel_label_with::<{ $crate::REPLAY_LABELS_ENABLED }, _>(
            __request.method().as_str(),
            __request.url().as_str(),
            &$labeler,
        );
        $http.execute(__request, &__label).await
    }};
    ($http:expr, $request:expr $(,)?) => {{
        let __request = $request;
        let __label = $crate::http_channel_label(__request.method().as_str(), __request.url().as_str());
        $http.execute(__request, &__label).await
    }};
}

/// Trait abstracting HTTP request execution so providers can be tested
/// without making real network calls.
///
/// Uses reqwest::Request as input (callers build with the reqwest builder API)
/// and returns http::Response<bytes::Bytes> (the standard Rust HTTP type that
/// reqwest is built on, trivially constructable in tests).
///
/// Transport and I/O failures use the inherited `String` error port so extracted
/// runners, HTTP clients and replay adapters retain their existing signatures.
/// Status codes are returned in successful results, including non-2xx responses;
/// callers decide which statuses their service accepts.
#[async_trait]
pub trait HttpClient: Send + Sync {
    /// Buffer the entire response body without a size limit, preserving status
    /// and headers even for non-2xx responses. For large or untrusted bodies use
    /// [`Self::execute_to_file`] and apply an appropriate disk quota.
    async fn execute(&self, request: reqwest::Request, label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String>;

    /// Stream a response body to a file. Test clients may use the buffered
    /// `execute` implementation; production overrides this to bound memory.
    /// Non-2xx responses return their status without changing the destination.
    /// Successful responses truncate the destination; stream or file-write errors
    /// may leave a partial file. Callers needing atomic publication should pass a
    /// temporary path, remove it on failure, and rename it only after success.
    async fn execute_to_file(&self, request: reqwest::Request, label: &ChannelLabel, path: &Path) -> Result<http::StatusCode, String> {
        let response = self.execute(request, label).await?;
        let status = response.status();
        if status.is_success() {
            tokio::fs::write(path, response.body()).await.map_err(|error| error.to_string())?;
        }
        Ok(status)
    }

    /// Send a request and return as soon as the response head arrives, its body read
    /// chunk by chunk, for responses that run long or never end (a watch stream). Test
    /// clients may use the buffered `execute`, whose body comes as one chunk. A client's
    /// request timeout covers reading the body too, so a stream with no end needs one
    /// without: [`ReqwestHttpClient::over`]'s or `local`'s, not `new`'s or `restricted`'s.
    async fn execute_streaming(&self, request: reqwest::Request, label: &ChannelLabel) -> Result<http::Response<StreamingBody>, String> {
        Ok(self.execute(request, label).await?.map(StreamingBody::from))
    }
}

/// A response body read as it arrives.
#[derive(Debug)]
pub struct StreamingBody(Source);

#[derive(Debug)]
enum Source {
    #[cfg(feature = "tls")]
    Live(reqwest::Response),
    Opened(OpenedBody),
    Buffered(Option<bytes::Bytes>),
}

impl StreamingBody {
    /// The next chunk, or `None` once the body has ended.
    pub async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, String> {
        match &mut self.0 {
            #[cfg(feature = "tls")]
            Source::Live(response) => response.chunk().await.map_err(|error| error.to_string()),
            Source::Opened(body) => body.chunk().await,
            Source::Buffered(body) => Ok(body.take().filter(|body| !body.is_empty())),
        }
    }

    /// All that is left of it, however large.
    pub async fn whole(self) -> Result<bytes::Bytes, String> {
        match self.0 {
            #[cfg(feature = "tls")]
            Source::Live(response) => response.bytes().await.map_err(|error| error.to_string()),
            Source::Opened(body) => body.whole().await,
            Source::Buffered(body) => Ok(body.unwrap_or_default()),
        }
    }
}

impl From<bytes::Bytes> for StreamingBody {
    fn from(body: bytes::Bytes) -> Self {
        Self(Source::Buffered(Some(body)))
    }
}

/// Production implementation: `reqwest::Client`, or HTTP/1.1 over streams that an [`Open`] opens.
pub struct ReqwestHttpClient {
    client: Client,
}

enum Client {
    /// A request without a deadline of its own gets [`REQUEST_TIMEOUT`].
    #[cfg(feature = "tls")]
    Reqwest(reqwest::Client),
    Opened(Box<Opened>),
}

impl ReqwestHttpClient {
    /// Explicit transport policy: no ambient proxies, redirects or retries, and a
    /// 30-second request deadline. Accepts an explicit proxy and additional PEM CA
    /// roots; built-in trust roots remain enabled. Authorization stays with callers.
    /// Construction errors redact configuration values. Execution errors retain the
    /// HttpClient String port and can contain request URLs; callers must sanitize them.
    #[cfg(feature = "tls")]
    pub fn restricted(proxy_url: Option<&str>, ca_pem: Option<&[u8]>) -> Result<Self, String> {
        let mut builder = rigging_tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if let Some(proxy) = proxy_url {
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| "invalid proxy URL")?);
        }
        if let Some(pem) = ca_pem {
            let certificates = reqwest::Certificate::from_pem_bundle(pem).map_err(|_| "invalid CA")?;
            if certificates.is_empty() {
                return Err("CA contains no certificates".into());
            }
            for certificate in certificates {
                builder = builder.add_root_certificate(certificate);
            }
        }
        Ok(Self { client: Client::Reqwest(builder.build().map_err(|_| "cannot construct HTTP client")?) })
    }

    /// A client whose connections `open` opens: every request goes there, whatever its URL's
    /// host. It opens as many as it has requests in flight, and keeps an idle one for the next.
    /// It has no proxy, redirects or retries, and no request deadline, so streams can run for as
    /// long as they last; bound a request with `RequestBuilder::timeout` where one is wanted.
    pub fn over(open: Arc<dyn Open>) -> Self {
        Self { client: Client::Opened(Box::new(Opened::new(open))) }
    }

    /// [`Self::over`] one Local Endpoint: the Unix socket or, on Windows, the named pipe of this
    /// account's at `endpoint`.
    pub fn local(endpoint: &Path) -> Result<Self, String> {
        Ok(Self::over(Arc::new(LocalEndpoint(endpoint.to_owned()))))
    }

    /// [`HttpClient::execute_streaming`], telling a request that was never sent from one that
    /// got no answer. A client that isn't [`Self::over`] an opener reports only the second.
    pub async fn send(&self, #[cfg_attr(not(feature = "tls"), allow(unused_mut))] mut request: reqwest::Request) -> Result<http::Response<StreamingBody>, SendError> {
        match &self.client {
            Client::Opened(client) => Ok(client.send(request).await?.map(|body| StreamingBody(Source::Opened(body)))),
            #[cfg(feature = "tls")]
            Client::Reqwest(client) => {
                request.timeout_mut().get_or_insert(REQUEST_TIMEOUT);
                let mut response = client.execute(request).await.map_err(|error| SendError::NoAnswer(error.to_string()))?;
                let mut head = http::Response::new(());
                *head.status_mut() = response.status();
                *head.headers_mut() = std::mem::take(response.headers_mut());
                Ok(head.map(|()| StreamingBody(Source::Live(response))))
            }
        }
    }

    /// [`Self::send`], its error naming the request as reqwest's own do: an opener's may be no
    /// more than "No such file or directory".
    async fn send_named(&self, request: reqwest::Request) -> Result<http::Response<StreamingBody>, String> {
        let url = request.url().clone();
        self.send(request).await.map_err(|error| match self.client {
            Client::Opened(_) => format!("{url}: {error}"),
            #[cfg(feature = "tls")]
            Client::Reqwest(_) => error.to_string(),
        })
    }

    /// The process's [shared client](rigging_tls::client), its requests given 30 seconds where they
    /// name no deadline of their own. Another of these costs nothing: it holds no TLS roots or
    /// connections beyond those.
    ///
    /// # Panics
    /// Panics if TLS provider initialization or reqwest client construction fails.
    /// See [`rigging_tls::install_default_provider`] for the process-wide provider
    /// initialization requirements.
    #[cfg(feature = "tls")]
    pub fn new() -> Self {
        Self { client: Client::Reqwest(rigging_tls::client()) }
    }
}

#[cfg(feature = "tls")]
impl Default for ReqwestHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let (head, body) = self.send_named(request).await?.into_parts();
        Ok(http::Response::from_parts(head, body.whole().await?))
    }

    async fn execute_to_file(&self, request: reqwest::Request, _label: &ChannelLabel, path: &Path) -> Result<http::StatusCode, String> {
        use tokio::io::AsyncWriteExt;
        let (head, mut body) = self.send_named(request).await?.into_parts();
        if head.status.is_success() {
            let mut file = tokio::fs::File::create(path).await.map_err(|error| error.to_string())?;
            while let Some(chunk) = body.chunk().await? {
                file.write_all(&chunk).await.map_err(|error| error.to_string())?;
            }
            file.flush().await.map_err(|error| error.to_string())?;
        }
        Ok(head.status)
    }

    async fn execute_streaming(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<StreamingBody>, String> {
        self.send_named(request).await
    }
}
