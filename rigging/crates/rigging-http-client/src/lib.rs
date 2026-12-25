//! Injectable HTTP execution over reqwest requests and standard HTTP responses.

use async_trait::async_trait;
pub use rigging_process::{
    ChannelLabel, ChannelLabeler, ChannelRequest, DefaultLabeler, REPLAY_LABELS_ENABLED, TaskId, http_channel_label,
    http_channel_label_with,
};
use std::path::Path;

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
    /// without: [`ReqwestHttpClient::local`]'s, not `new`'s or `restricted`'s.
    async fn execute_streaming(&self, request: reqwest::Request, label: &ChannelLabel) -> Result<http::Response<StreamingBody>, String> {
        Ok(self.execute(request, label).await?.map(StreamingBody::from))
    }
}

/// A response body read as it arrives.
#[derive(Debug)]
pub struct StreamingBody(Source);

#[derive(Debug)]
enum Source {
    Live(reqwest::Response),
    Buffered(Option<bytes::Bytes>),
}

impl StreamingBody {
    /// The next chunk, or `None` once the body has ended.
    pub async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, String> {
        match &mut self.0 {
            Source::Live(response) => response.chunk().await.map_err(|error| error.to_string()),
            Source::Buffered(body) => Ok(body.take().filter(|body| !body.is_empty())),
        }
    }
}

impl From<bytes::Bytes> for StreamingBody {
    fn from(body: bytes::Bytes) -> Self {
        Self(Source::Buffered(Some(body)))
    }
}

/// Production implementation that delegates to `reqwest::Client`.
pub struct ReqwestHttpClient {
    client: reqwest::Client,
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
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT);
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
        Ok(Self { client: builder.build().map_err(|_| "cannot construct HTTP client")? })
    }

    /// A client for one Local Endpoint: every request goes to the Unix socket or, on Windows,
    /// the named pipe at `endpoint`, whatever its URL's host. It has no proxy, redirects,
    /// retries or trust roots (its URLs are `http`), and no request deadline, so streams can run
    /// for as long as they last; bound a request with `RequestBuilder::timeout` where one is
    /// wanted. On Windows it opens the pipe without checking which account owns it.
    pub fn local(endpoint: &Path) -> Result<Self, String> {
        let builder = client_builder().no_proxy().redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never());
        // A Local Endpoint speaks plain HTTP. Without this the client reads and parses every trust
        // root the host has, which costs more than all else a short call does.
        #[cfg(feature = "tls")]
        let builder = builder.tls_certs_only([]);
        #[cfg(unix)]
        let builder = builder.unix_socket(endpoint);
        #[cfg(windows)]
        let builder = builder.windows_named_pipe(endpoint.as_os_str());
        Ok(Self { client: builder.build().map_err(|_| "cannot construct HTTP client")? })
    }

    /// Construct a client with the selected TLS provider and a 30-second timeout.
    ///
    /// # Panics
    /// Panics if TLS provider initialization or reqwest client construction fails.
    /// See [`rigging_tls::install_default_provider`] for the process-wide provider
    /// initialization requirements.
    #[cfg(feature = "tls")]
    pub fn new() -> Self {
        let client = rigging_tls::client_builder().timeout(REQUEST_TIMEOUT).build().expect("build HTTP client");
        Self { client }
    }
}

#[cfg(feature = "tls")]
impl Default for ReqwestHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "tls")]
fn client_builder() -> reqwest::ClientBuilder {
    rigging_tls::client_builder()
}

// Matches rigging-tls's User-Agent so a Local Endpoint sees the same client either way.
#[cfg(not(feature = "tls"))]
fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().user_agent(concat!("rigging/", env!("CARGO_PKG_VERSION")))
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let resp = self.client.execute(request).await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.bytes().await.map_err(|e| e.to_string())?;
        let mut builder = http::Response::builder().status(status);
        for (name, value) in headers.iter() {
            builder = builder.header(name, value);
        }
        builder.body(body).map_err(|e| e.to_string())
    }

    async fn execute_to_file(&self, request: reqwest::Request, _label: &ChannelLabel, path: &Path) -> Result<http::StatusCode, String> {
        use tokio::io::AsyncWriteExt;
        let mut response = self.client.execute(request).await.map_err(|error| error.to_string())?;
        let status = response.status();
        if status.is_success() {
            let mut file = tokio::fs::File::create(path).await.map_err(|error| error.to_string())?;
            while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
                file.write_all(&chunk).await.map_err(|error| error.to_string())?;
            }
            file.flush().await.map_err(|error| error.to_string())?;
        }
        Ok(status)
    }

    async fn execute_streaming(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<StreamingBody>, String> {
        let response = self.client.execute(request).await.map_err(|error| error.to_string())?;
        let mut builder = http::Response::builder().status(response.status());
        for (name, value) in response.headers() {
            builder = builder.header(name, value);
        }
        builder.body(StreamingBody(Source::Live(response))).map_err(|error| error.to_string())
    }
}
