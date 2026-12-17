//! An S3 stand-in behind `object_store`'s HTTP seam, holding objects in memory. It stands in for
//! the S3 endpoint a `[[blob_stores]]` entry names, and refuses what the real store would: a
//! request not signed with AWS Signature Version 4 by the test credential for this region and
//! service, a payload whose hash is not the signed `x-amz-content-sha256`, and a path outside
//! the bucket and prefix.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use flotilla_config::BlobStoreConfig;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use object_store::{
    client::{HttpClient, HttpConnector, HttpError, HttpRequest, HttpResponse, HttpResponseBody, HttpService},
    ClientOptions, RetryConfig,
};
use sha2::{Digest, Sha256};

use super::{fleet::s3_builder, FleetStore, S3Credentials};

pub(crate) const ENDPOINT: &str = "https://artifacts.example.test";
pub(crate) const BUCKET: &str = "flotilla-artifacts";
pub(crate) const PREFIX: &str = "fleet";
pub(crate) const REGION: &str = "garage";
pub(crate) const ACCESS_KEY: &str = "GKtestaccess";
pub(crate) const SECRET_KEY: &str = "test-secret-for-the-stand-in-only";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Behaviour {
    Healthy,
    /// Every PUT is refused with 503.
    RefusePuts,
    /// PUTs answer 200 but keep nothing, so a read-back finds nothing.
    LosePuts,
}

#[derive(Debug)]
struct Object {
    body: Vec<u8>,
    media_type: Option<String>,
}

#[derive(Debug)]
pub(crate) struct S3StandIn {
    objects: Mutex<BTreeMap<String, Object>>,
    pub(crate) puts: AtomicUsize,
    behaviour: Mutex<Behaviour>,
}

impl S3StandIn {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { objects: Mutex::default(), puts: AtomicUsize::default(), behaviour: Mutex::new(Behaviour::Healthy) })
    }

    pub(crate) fn set(&self, behaviour: Behaviour) {
        *self.behaviour.lock().unwrap() = behaviour;
    }

    /// The keys held under the prefix, as S3 names them (percent-decoded).
    pub(crate) fn keys(&self) -> Vec<String> {
        self.objects.lock().unwrap().keys().cloned().collect()
    }

    pub(crate) fn media_type(&self, key: &str) -> Option<String> {
        self.objects.lock().unwrap().get(key).and_then(|object| object.media_type.clone())
    }

    pub(crate) fn puts(&self) -> usize {
        self.puts.load(Ordering::SeqCst)
    }

    pub(crate) fn config() -> BlobStoreConfig {
        BlobStoreConfig {
            endpoint: ENDPOINT.into(),
            bucket: BUCKET.into(),
            region: REGION.into(),
            prefix: PREFIX.into(),
            credential_file: "unused.json".into(),
            allow_insecure_http: false,
            view_base_url: None,
        }
    }

    /// A fleet store talking to this stand-in, signing with `secret`. It does not retry, so each
    /// call is one request.
    pub(crate) fn store(self: &Arc<Self>, secret: &str) -> FleetStore {
        let config = Self::config();
        let credentials = S3Credentials { access_key_id: ACCESS_KEY.into(), secret_access_key: secret.into(), session_token: None };
        let store = s3_builder(&config, &credentials)
            .expect("an S3 client")
            .with_http_connector(Connector(Arc::clone(self)))
            .with_retry(RetryConfig { max_retries: 0, ..RetryConfig::default() })
            .build()
            .expect("an S3 client");
        FleetStore::new(Arc::new(store), &config)
    }

    fn verify(request: &http::Request<Vec<u8>>) -> Result<String, String> {
        let header = |name: &str| {
            let values: Vec<&str> = request.headers().get_all(name).iter().filter_map(|value| value.to_str().ok()).collect();
            if values.is_empty() {
                Err(format!("missing {name}"))
            } else {
                Ok(values.join(","))
            }
        };
        let payload = format!("{:x}", Sha256::digest(request.body()));
        if header("x-amz-content-sha256")? != payload {
            return Err("x-amz-content-sha256 is not the payload's hash".into());
        }
        let stamp = header("x-amz-date")?;
        chrono::NaiveDateTime::parse_from_str(&stamp, "%Y%m%dT%H%M%SZ").map_err(|_| "x-amz-date is not ISO 8601 basic".to_owned())?;
        let authorization = header("authorization")?;
        let fields = authorization.strip_prefix("AWS4-HMAC-SHA256 ").ok_or("not AWS4-HMAC-SHA256")?;
        let field = |name: &str| {
            fields.split(", ").find_map(|field| field.strip_prefix(&format!("{name}="))).ok_or(format!("authorization lacks {name}"))
        };
        let scope = format!("{}/{REGION}/s3/aws4_request", &stamp[..8]);
        if field("Credential")? != format!("{ACCESS_KEY}/{scope}") {
            return Err("credential is not the test key for this date, region and service".into());
        }
        let signed = field("SignedHeaders")?;
        for required in ["host", "x-amz-content-sha256", "x-amz-date"] {
            if !signed.split(';').any(|name| name == required) {
                return Err(format!("{required} is not signed"));
            }
        }
        let mut canonical_headers = String::new();
        for name in signed.split(';') {
            canonical_headers.push_str(&format!("{name}:{}\n", header(name)?.trim()));
        }
        let mut query: Vec<&str> = request.uri().query().unwrap_or("").split('&').filter(|pair| !pair.is_empty()).collect();
        query.sort_unstable();
        let path = request.uri().path();
        let canonical = format!("{}\n{path}\n{}\n{canonical_headers}\n{signed}\n{payload}", request.method(), query.join("&"));
        let to_sign = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{:x}", Sha256::digest(canonical.as_bytes()));
        let mac = |key: &[u8], data: &[u8]| {
            let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        };
        let mut key = mac(format!("AWS4{SECRET_KEY}").as_bytes(), &stamp.as_bytes()[..8]);
        for part in [REGION, "s3", "aws4_request"] {
            key = mac(&key, part.as_bytes());
        }
        let expected: String = mac(&key, to_sign.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
        if field("Signature")? != expected {
            return Err("signature does not verify".into());
        }
        let key = path.strip_prefix(&format!("/{BUCKET}/{PREFIX}/")).ok_or("path is outside the bucket and prefix")?;
        let key = percent_encoding::percent_decode_str(key).decode_utf8().map_err(|_| "an object key that is not UTF-8")?;
        if key.is_empty() {
            return Err("an empty object key".into());
        }
        Ok(key.into_owned())
    }

    fn answer(&self, request: http::Request<Vec<u8>>) -> HttpResponse {
        let key = match Self::verify(&request) {
            Ok(key) => key,
            Err(error) => return respond(http::StatusCode::FORBIDDEN, error.into_bytes()),
        };
        let behaviour = *self.behaviour.lock().unwrap();
        let mut objects = self.objects.lock().unwrap();
        match request.method().as_str() {
            "PUT" => {
                self.puts.fetch_add(1, Ordering::SeqCst);
                match behaviour {
                    Behaviour::RefusePuts => respond(http::StatusCode::SERVICE_UNAVAILABLE, b"SlowDown".to_vec()),
                    Behaviour::LosePuts => stored(),
                    Behaviour::Healthy => {
                        let media_type =
                            request.headers().get(http::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_owned);
                        objects.insert(key, Object { body: request.body().clone(), media_type });
                        stored()
                    }
                }
            }
            "GET" | "HEAD" => match objects.get(&key) {
                Some(object) => {
                    let body = if request.method() == http::Method::GET { object.body.clone() } else { Vec::new() };
                    let mut response = respond(http::StatusCode::OK, body);
                    let headers = response.headers_mut();
                    headers.insert(http::header::CONTENT_LENGTH, object.body.len().into());
                    headers.insert(http::header::ETAG, http::HeaderValue::from_static("\"stand-in\""));
                    headers.insert(http::header::LAST_MODIFIED, http::HeaderValue::from_static("Tue, 01 Dec 2026 00:00:00 GMT"));
                    response
                }
                None => respond(http::StatusCode::NOT_FOUND, b"NoSuchKey".to_vec()),
            },
            "DELETE" => {
                objects.remove(&key);
                respond(http::StatusCode::NO_CONTENT, Vec::new())
            }
            _ => respond(http::StatusCode::METHOD_NOT_ALLOWED, Vec::new()),
        }
    }
}

/// What S3 answers a PUT it took.
fn stored() -> HttpResponse {
    let mut response = respond(http::StatusCode::OK, Vec::new());
    response.headers_mut().insert(http::header::ETAG, http::HeaderValue::from_static("\"stand-in\""));
    response
}

fn respond(status: http::StatusCode, body: Vec<u8>) -> HttpResponse {
    let mut response = HttpResponse::new(HttpResponseBody::from(body));
    *response.status_mut() = status;
    response
}

#[derive(Debug)]
struct Connector(Arc<S3StandIn>);

impl HttpConnector for Connector {
    fn connect(&self, _options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(Service(Arc::clone(&self.0))))
    }
}

#[derive(Debug)]
struct Service(Arc<S3StandIn>);

#[async_trait]
impl HttpService for Service {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let (parts, body) = request.into_parts();
        let body = body.collect().await?.to_bytes().to_vec();
        Ok(self.0.answer(http::Request::from_parts(parts, body)))
    }
}
