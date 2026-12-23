//! This install's bucket on flotilla.work, as an [`ObjectStore`].
//!
//! The relay serves each install's own R2 bucket at `/i/<install>/objects`, speaking the part of
//! the S3 API `object_store` uses. The client is therefore `object_store`'s S3 client, with one
//! difference: a request carries the install's consumer token as a bearer credential in place of
//! an S3 signature. The token is read from its file for each request, a retry included, so a
//! rotation needs no restart.

use std::{io, sync::Arc};

use async_trait::async_trait;
use flotilla_config::RelayConfig;
use http::{header::AUTHORIZATION, HeaderValue, Method};
use object_store::{
    aws::AmazonS3Builder,
    client::{
        HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse, HttpResponseBody, HttpService, ReqwestConnector,
    },
    ClientOptions, ObjectStore, RetryConfig,
};
use url::Url;

/// How large a write to the bucket is in one request; a larger object is uploaded in parts of this
/// size. Cloudflare refuses a request body over 100 MB, R2 a part under 5 MiB, and the client
/// allows each request 30 seconds, which this fits at 2.3 Mbit/s.
pub const PART_BYTES: usize = 8 * 1024 * 1024;

/// The header the relay names a refusal in when it answers `HEAD`, whose answer has no body.
const REFUSAL_HEADER: &str = "x-relay-refusal";

/// Whether `endpoint` is this host, where plain HTTP shows a credential to no one else.
pub fn is_loopback(endpoint: &Url) -> bool {
    match endpoint.host() {
        Some(url::Host::Domain(host)) => host == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// Where the install's bucket is: the URL its objects are under.
pub fn location(relay: &RelayConfig) -> String {
    format!("{}/i/{}/objects", relay.endpoint.trim_end_matches('/'), relay.install_id)
}

/// The bucket of the install `relay` names.
pub fn connect(relay: &RelayConfig) -> Result<Arc<dyn ObjectStore>, String> {
    connect_with(relay, ReqwestConnector::default(), RetryConfig::default())
}

/// [`connect`] over `http`, retrying as `retry` says.
pub fn connect_with(relay: &RelayConfig, http: impl HttpConnector, retry: RetryConfig) -> Result<Arc<dyn ObjectStore>, String> {
    let endpoint = Url::parse(&relay.endpoint).map_err(|error| format!("invalid relay endpoint: {error}"))?;
    let loopback = is_loopback(&endpoint);
    if endpoint.scheme() != "https" && !(endpoint.scheme() == "http" && loopback) {
        return Err(format!(
            "relay endpoint {} must be HTTPS to store blobs there: the consumer token goes with each request",
            relay.endpoint
        ));
    }
    if endpoint.query().is_some() || endpoint.fragment().is_some() {
        return Err("relay endpoint must be a URL without query or fragment".into());
    }
    let install = &relay.install_id;
    if install.is_empty() || !install.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) {
        return Err(format!("invalid relay install id {install:?}"));
    }
    rigging_tls::install_default_provider();
    let store = AmazonS3Builder::new()
        .with_endpoint(format!("{}/i/{install}", relay.endpoint.trim_end_matches('/')))
        .with_bucket_name("objects")
        .with_skip_signature(true)
        .with_allow_http(loopback)
        .with_virtual_hosted_style_request(false)
        .with_http_connector(Connector { relay: relay.clone(), http })
        .with_retry(retry)
        .build()
        .map_err(|error| format!("relay store {}: {error}", location(relay)))?;
    Ok(Arc::new(store))
}

#[derive(Debug)]
struct Connector<C> {
    relay: RelayConfig,
    http: C,
}

impl<C: HttpConnector> HttpConnector for Connector<C> {
    fn connect(&self, options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(Authorized { relay: self.relay.clone(), http: self.http.connect(options)? }))
    }
}

#[derive(Debug)]
struct Authorized {
    relay: RelayConfig,
    http: HttpClient,
}

#[async_trait]
impl HttpService for Authorized {
    async fn call(&self, mut request: HttpRequest) -> Result<HttpResponse, HttpError> {
        // Not retried by the client: the caller's own retry reads the file again.
        let unusable = |error: String| HttpError::new(HttpErrorKind::Unknown, io::Error::other(error));
        let token = self.relay.consumer_token().await.map_err(unusable)?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| unusable(format!("relay consumer token file `{}` holds no token", self.relay.consumer_token_file.display())))?;
        bearer.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, bearer);
        let head = request.method() == Method::HEAD;
        let mut response = self.http.execute(request).await?;
        if head {
            if let Some(refusal) = response.headers().get(REFUSAL_HEADER).and_then(|value| value.to_str().ok()).map(str::to_owned) {
                *response.body_mut() = HttpResponseBody::from(refusal);
            }
        }
        Ok(response)
    }
}
