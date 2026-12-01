//! Content-addressed blob storage. Fleet stores are caches of the durable local
//! write path; no caller needs fleet credentials or network availability.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_config::BlobStoreConfig;
use flotilla_protocol::BlobSyncStatus;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::HttpClient;
use flotilla_provider_runtime::ReqwestHttpClient;
use flotilla_resources::artifact::{blob_digest_of, is_blob_digest, BLOB_DIGEST_RULE};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, Mutex, Notify};
use url::Url;

/// Failed fleet sync passes retried on a backoff before only a queued blob retries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlobDigest(String);

impl BlobDigest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(blob_digest_of(bytes))
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        if !is_blob_digest(value) {
            return Err(format!("blob digest must be {BLOB_DIGEST_RULE}"));
        }
        Ok(Self(value.to_string()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if Self::of(bytes) == *self {
            Ok(())
        } else {
            Err(format!("blob digest mismatch for {}", self.0))
        }
    }
}

#[async_trait]
pub trait BlobStore: Send + Sync {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String>;
    /// Stores without HTTP metadata (local and in-memory stores) may use the
    /// default. Fleet stores that serve blobs must override it.
    async fn put_with_media_type(&self, bytes: &[u8], _media_type: &str) -> Result<BlobDigest, String> {
        self.put(bytes).await
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String>;
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String>;
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String>;

    async fn put_file(&self, path: &Path) -> Result<(BlobDigest, u64), String> {
        let bytes = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
        let digest = self.put(&bytes).await?;
        Ok((digest, bytes.len() as u64))
    }
    async fn put_file_with_media_type(&self, path: &Path, media_type: &str) -> Result<(BlobDigest, u64), String> {
        let bytes = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
        let digest = self.put_with_media_type(&bytes, media_type).await?;
        Ok((digest, bytes.len() as u64))
    }

    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        let Some(bytes) = self.get(digest).await? else { return Ok(None) };
        tokio::fs::write(path, &bytes).await.map_err(|error| error.to_string())?;
        Ok(Some(bytes.len() as u64))
    }

    /// `digest` was put for an artifact whose write then failed, so nothing may reference it. A
    /// store whose blobs artifact retention collects tells it; others need do nothing.
    fn unwritten(&self, _digest: &BlobDigest) {}
}

#[derive(Default)]
pub struct MemoryBlobStore {
    blobs: Mutex<HashMap<BlobDigest, Vec<u8>>>,
}

#[async_trait]
impl BlobStore for MemoryBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.blobs.lock().await.insert(digest.clone(), bytes.to_vec());
        Ok(digest)
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let bytes = self.blobs.lock().await.get(digest).cloned();
        if let Some(bytes) = &bytes {
            digest.verify(bytes)?;
        }
        Ok(bytes)
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        Ok(self.blobs.lock().await.contains_key(digest))
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        self.blobs.lock().await.remove(digest);
        Ok(())
    }
}

pub struct LocalBlobStore {
    root: PathBuf,
}

impl LocalBlobStore {
    pub fn new(state_dir: &Path) -> Self {
        Self { root: state_dir.join("blobs/sha256") }
    }
    fn path(&self, digest: &BlobDigest) -> PathBuf {
        self.root.join(&digest.0[..2]).join(&digest.0[2..])
    }
    async fn write_digest(&self, digest: &BlobDigest, bytes: &[u8]) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        let path = self.path(digest);
        let parent = path.parent().expect("blob path has parent");
        tokio::fs::create_dir_all(parent).await.map_err(|error| format!("create blob directory: {error}"))?;
        // Re-read an existing blob so a repeated put can repair corruption.
        // The read costs O(blob size), but a plain stat would preserve a bad copy.
        // A copy that cannot be marked written now is written again instead.
        if self.get(digest).await.ok().flatten().is_some() && touch(&path).await.is_ok() {
            return Ok(());
        }
        let temp = parent.join(format!(".{}-{}.tmp", digest.0, uuid::Uuid::new_v4()));
        let result = async {
            let mut file =
                tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp).await.map_err(|error| error.to_string())?;
            file.write_all(bytes).await.map_err(|error| error.to_string())?;
            file.sync_all().await.map_err(|error| error.to_string())?;
            tokio::fs::rename(&temp, &path).await.map_err(|error| error.to_string())?;
            Ok::<(), String>(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&temp).await;
        }
        result
    }

    async fn verified_file_size(&self, digest: &BlobDigest) -> Result<Option<u64>, String> {
        use tokio::io::AsyncReadExt;
        let mut file = match tokio::fs::File::open(self.path(digest)).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut hash = Sha256::new();
        let mut size = 0_u64;
        // This buffer lives across reads; keep it off the async poll stack.
        let mut chunk = vec![0_u8; 65536];
        loop {
            let read = file.read(&mut chunk).await.map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            hash.update(&chunk[..read]);
            size += read as u64;
        }
        if format!("{:x}", hash.finalize()) == digest.as_str() {
            Ok(Some(size))
        } else {
            Err(format!("blob digest mismatch for {}", digest.as_str()))
        }
    }

    async fn write_file(&self, digest: &BlobDigest, source: &Path) -> Result<(), String> {
        let path = self.path(digest);
        let parent = path.parent().expect("blob path has parent");
        tokio::fs::create_dir_all(parent).await.map_err(|error| error.to_string())?;
        if self.verified_file_size(digest).await.ok().flatten().is_some() && touch(&path).await.is_ok() {
            return Ok(());
        }
        let temp = parent.join(format!(".{}-{}.tmp", digest.as_str(), uuid::Uuid::new_v4()));
        let result = async {
            tokio::fs::copy(source, &temp).await.map_err(|error| error.to_string())?;
            tokio::fs::File::open(&temp).await.map_err(|error| error.to_string())?.sync_all().await.map_err(|error| error.to_string())?;
            tokio::fs::rename(&temp, &path).await.map_err(|error| error.to_string())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&temp).await;
        }
        result
    }
    pub async fn digests(&self) -> Result<Vec<BlobDigest>, String> {
        let mut result = Vec::new();
        let mut prefixes = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(format!("read blob directory: {error}")),
        };
        while let Some(prefix) = prefixes.next_entry().await.map_err(|error| error.to_string())? {
            if !prefix.file_type().await.map_err(|error| error.to_string())?.is_dir() {
                continue;
            }
            let Some(head) = prefix.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let mut entries = tokio::fs::read_dir(prefix.path()).await.map_err(|error| error.to_string())?;
            while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
                if !entry.file_type().await.map_err(|error| error.to_string())?.is_file() {
                    continue;
                }
                let Some(tail) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if let Ok(digest) = BlobDigest::parse(&format!("{head}{tail}")) {
                    result.push(digest);
                }
            }
        }
        result.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }
}

#[async_trait]
impl BlobStore for LocalBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.write_digest(&digest, bytes).await?;
        Ok(digest)
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        match tokio::fs::read(self.path(digest)).await {
            Ok(bytes) => {
                digest.verify(&bytes)?;
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("read local blob {}: {error}", digest.0)),
        }
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        Ok(tokio::fs::try_exists(self.path(digest)).await.map_err(|error| error.to_string())?)
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        match tokio::fs::remove_file(self.path(digest)).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[derive(Deserialize)]
pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(default)]
    pub session_token: Option<String>,
}

pub struct S3BlobStore {
    endpoint: Url,
    bucket: String,
    prefix: String,
    region: String,
    credentials: S3Credentials,
    client: reqwest::Client,
    http: Arc<dyn HttpClient>,
    signing_time: Option<DateTime<Utc>>,
}

impl S3BlobStore {
    pub fn from_config(config: &BlobStoreConfig) -> Result<Self, String> {
        validate_config_transport(config)?;
        let credentials: S3Credentials = serde_json::from_slice(
            &std::fs::read(&config.credential_file)
                .map_err(|error| format!("read S3 credential reference {}: {error}", config.credential_file.display()))?,
        )
        .map_err(|error| format!("parse S3 credential reference: {error}"))?;
        Self::new_with_region(
            config.endpoint.as_str(),
            &config.bucket,
            &config.prefix,
            &config.region,
            credentials,
            Arc::new(ReqwestHttpClient::new()),
        )
    }
    pub fn new(endpoint: &str, bucket: &str, prefix: &str, credentials: S3Credentials, http: Arc<dyn HttpClient>) -> Result<Self, String> {
        Self::new_with_region(endpoint, bucket, prefix, "us-east-1", credentials, http)
    }
    pub fn new_with_region(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: &str,
        credentials: S3Credentials,
        http: Arc<dyn HttpClient>,
    ) -> Result<Self, String> {
        let endpoint = Url::parse(endpoint).map_err(|error| format!("invalid S3 endpoint: {error}"))?;
        if !matches!(endpoint.scheme(), "http" | "https") || endpoint.query().is_some() || endpoint.fragment().is_some() {
            return Err("S3 endpoint must be an HTTP URL without query or fragment".into());
        }
        if bucket.is_empty() || !bucket.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.') {
            return Err("invalid S3 bucket".into());
        }
        if !prefix.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'/')) {
            return Err("S3 prefix contains unsupported characters".into());
        }
        if region.is_empty() || !region.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err("invalid S3 signing region".into());
        }
        if credentials.access_key_id.is_empty() || credentials.secret_access_key.is_empty() {
            return Err("S3 credentials are empty".into());
        }
        let client = rigging_tls::client_builder().build().map_err(|error| format!("build S3 request client: {error}"))?;
        Ok(Self {
            endpoint,
            bucket: bucket.into(),
            prefix: prefix.trim_matches('/').into(),
            region: region.into(),
            credentials,
            client,
            http,
            signing_time: None,
        })
    }
    /// Where the store's objects live, for errors and alerts: endpoint, bucket and prefix.
    pub fn location(&self) -> String {
        format!("{}{}/{}", self.endpoint, self.bucket, self.prefix)
    }
    #[cfg(test)]
    pub(crate) fn with_signing_time(mut self, time: DateTime<Utc>) -> Self {
        self.signing_time = Some(time);
        self
    }
    /// The URL of `key` under the store's prefix. A key is its own canonical path: blob digests
    /// are hex, and named keys are percent-encoded by their owner ([`S3BlobStore::put_named`]).
    fn object_url(&self, key: &str) -> Result<Url, String> {
        let mut url = self.endpoint.clone();
        let path = format!(
            "{}/{}/{}{}",
            self.endpoint.path().trim_end_matches('/'),
            self.bucket,
            if self.prefix.is_empty() { String::new() } else { format!("{}/", self.prefix) },
            key
        );
        url.set_path(&path);
        Ok(url)
    }
    fn signed_request(&self, method: reqwest::Method, key: &str, body: Option<&[u8]>) -> Result<reqwest::Request, String> {
        let url = self.object_url(key)?;
        let payload_hash = format!("{:x}", Sha256::digest(body.unwrap_or_default()));
        let now = self.signing_time.unwrap_or_else(flotilla_resources::clock::now);
        let date = now.format("%Y%m%d").to_string();
        let timestamp = now.format("%Y%m%dT%H%M%SZ").to_string();
        let host = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().expect("URL has host")),
            None => url.host_str().expect("URL has host").to_string(),
        };
        let mut headers = format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{timestamp}\n");
        let mut signed = "host;x-amz-content-sha256;x-amz-date".to_string();
        if let Some(token) = &self.credentials.session_token {
            headers.push_str(&format!("x-amz-security-token:{token}\n"));
            signed.push_str(";x-amz-security-token");
        }
        let canonical = format!("{}\n{}\n\n{}\n{}\n{}", method.as_str(), url.path(), headers, signed, payload_hash);
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let to_sign = format!("AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{:x}", Sha256::digest(canonical.as_bytes()));
        let key = sign(format!("AWS4{}", self.credentials.secret_access_key).as_bytes(), date.as_bytes())?;
        let key = sign(&key, self.region.as_bytes())?;
        let key = sign(&key, b"s3")?;
        let key = sign(&key, b"aws4_request")?;
        let signature = hex_lower(&sign(&key, to_sign.as_bytes())?);
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            self.credentials.access_key_id
        );
        let mut builder = self
            .client
            .request(method, url.clone())
            .header("x-amz-content-sha256", payload_hash)
            .header("x-amz-date", timestamp)
            .header("authorization", authorization);
        if let Some(token) = &self.credentials.session_token {
            builder = builder.header("x-amz-security-token", token);
        }
        if let Some(body) = body {
            builder = builder.body(body.to_vec());
        }
        builder.build().map_err(|error| error.to_string())
    }
    async fn request(
        &self,
        method: reqwest::Method,
        digest: &BlobDigest,
        body: Option<&[u8]>,
    ) -> Result<http::Response<bytes::Bytes>, String> {
        let request = self.signed_request(method, digest.as_str(), body)?;
        self.http.execute(request, &ChannelLabel::Http("blob-store".into())).await
    }
    fn check(status: http::StatusCode, expected: &[http::StatusCode]) -> Result<(), String> {
        if expected.contains(&status) {
            Ok(())
        } else {
            Err(format!("S3 returned HTTP {status}"))
        }
    }
    async fn put_object(&self, bytes: &[u8], media_type: Option<&str>) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.put_key(digest.as_str(), bytes, media_type).await?;
        Ok(digest)
    }
    async fn put_key(&self, key: &str, bytes: &[u8], media_type: Option<&str>) -> Result<(), String> {
        let mut request = self.signed_request(reqwest::Method::PUT, key, Some(bytes))?;
        if let Some(media_type) = media_type {
            request
                .headers_mut()
                .insert(reqwest::header::CONTENT_TYPE, media_type.parse().map_err(|error| format!("invalid media type: {error}"))?);
        }
        let response = self.http.execute(request, &ChannelLabel::Http("blob-store".into())).await?;
        Self::check(response.status(), &[http::StatusCode::OK, http::StatusCode::CREATED])
    }
    fn named_key(key: &str) -> Result<&str, String> {
        let valid = !key.is_empty()
            && !key.starts_with('/')
            && !key.contains("//")
            && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b'%'));
        if valid {
            Ok(key)
        } else {
            Err(format!("object key {key:?} is not a canonical path"))
        }
    }
    /// Stores `bytes` under a named key beside the content-addressed blobs: the archive's bundles
    /// (#3939), named by the identity they hold. `key` must already be percent-encoded.
    pub async fn put_named(&self, key: &str, bytes: &[u8], media_type: &str) -> Result<(), String> {
        self.put_key(Self::named_key(key)?, bytes, Some(media_type)).await
    }
    /// The object stored under a named key, if any.
    pub async fn get_named(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let request = self.signed_request(reqwest::Method::GET, Self::named_key(key)?, None)?;
        let response = self.http.execute(request, &ChannelLabel::Http("blob-store".into())).await?;
        if response.status() == http::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::check(response.status(), &[http::StatusCode::OK])?;
        Ok(Some(response.into_body().to_vec()))
    }
}

fn validate_config_transport(config: &BlobStoreConfig) -> Result<(), String> {
    if let Some(base) = &config.view_base_url {
        let url = Url::parse(base).map_err(|error| format!("invalid view_base_url for store {}: {error}", config.bucket))?;
        if !matches!(url.scheme(), "http" | "https") || url.query().is_some() || url.fragment().is_some() {
            return Err(format!("view_base_url for store {} must be an HTTP URL without query or fragment", config.bucket));
        }
    }
    let endpoint = Url::parse(&config.endpoint).map_err(|error| format!("invalid S3 endpoint for store {}: {error}", config.bucket))?;
    if endpoint.scheme() != "http" {
        return Ok(());
    }
    let loopback = match endpoint.host() {
        Some(url::Host::Domain(host)) => host == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    if !loopback && !config.allow_insecure_http {
        return Err(format!(
            "blob store {} uses non-loopback HTTP endpoint {}; set allow_insecure_http = true to opt in",
            config.bucket, config.endpoint
        ));
    }
    tracing::warn!(store = %config.bucket, endpoint = %config.endpoint, "blob store uses insecure HTTP transport");
    Ok(())
}

fn sign(key: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|error| error.to_string())?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[async_trait]
impl BlobStore for S3BlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        self.put_object(bytes, None).await
    }
    async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
        self.put_object(bytes, Some(media_type)).await
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let response = self.request(reqwest::Method::GET, digest, None).await?;
        if response.status() == http::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::check(response.status(), &[http::StatusCode::OK])?;
        let bytes = response.into_body().to_vec();
        digest.verify(&bytes)?;
        Ok(Some(bytes))
    }
    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        let request = self.signed_request(reqwest::Method::GET, digest.as_str(), None)?;
        let status = self.http.execute_to_file(request, &ChannelLabel::Http("blob-store".into()), path).await?;
        if status == http::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::check(status, &[http::StatusCode::OK])?;
        let (actual, size) = digest_file(path).await?;
        if actual != *digest {
            let _ = tokio::fs::remove_file(path).await;
            return Err(format!("blob digest mismatch for {}", digest.as_str()));
        }
        Ok(Some(size))
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        let response = self.request(reqwest::Method::HEAD, digest, None).await?;
        if response.status() == http::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        Self::check(response.status(), &[http::StatusCode::OK])?;
        Ok(true)
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        let response = self.request(reqwest::Method::DELETE, digest, None).await?;
        Self::check(response.status(), &[http::StatusCode::NO_CONTENT, http::StatusCode::OK])
    }
}

/// A local write returns as soon as the atomic local put succeeds. Markers are
/// per fleet target, so a restart can continue uploading only missing copies.
pub struct TieredBlobStore {
    local: Arc<LocalBlobStore>,
    fleet: Vec<FleetTarget>,
    markers: PathBuf,
    media_types: PathBuf,
    wake: Notify,
    inventory: Mutex<SyncInventory>,
    sync_lock: Mutex<()>,
    /// A put's write of a blob and a collection's judgement and deletion of it, one at a time:
    /// a collection judging a copy past its grace never deletes it after a put has written it
    /// again. Striped by the digest's first hex digit.
    writing: [Mutex<()>; 16],
    /// The blobs put for artifacts whose write then failed, told to artifact retention.
    unwritten: broadcast::Sender<BlobDigest>,
    /// The blobs each fleet target now holds, told to the artifacts that name them.
    uploaded: broadcast::Sender<BlobDigest>,
}

/// How many unwritten blobs retention may fall behind by before it sweeps the stores instead.
const UNWRITTEN: usize = 256;

#[derive(Default)]
struct SyncInventory {
    initialized: bool,
    known: HashSet<BlobDigest>,
    pending: HashMap<BlobDigest, HashSet<String>>,
    last_error: Option<String>,
}

impl SyncInventory {
    fn status(&self) -> BlobSyncStatus {
        BlobSyncStatus { pending_count: self.pending.values().map(HashSet::len).sum(), last_error: self.last_error.clone() }
    }

    /// Records how the last pass ended. The error text is unbounded, so it is logged when it
    /// changes rather than carried by a metric.
    fn set_last_error(&mut self, error: Option<String>) {
        if error != self.last_error {
            match &error {
                Some(error) => tracing::warn!(%error, "blob fleet sync failing"),
                None => tracing::info!("blob fleet sync recovered"),
            }
        }
        self.last_error = error;
    }
}

#[async_trait]
impl flotilla_core::in_process::local_host::BlobSyncReading for TieredBlobStore {
    async fn blob_sync(&self) -> BlobSyncStatus {
        self.status().await
    }
}

struct FleetTarget {
    id: String,
    store: Arc<dyn BlobStore>,
}

impl TieredBlobStore {
    pub fn new(state_dir: &Path, fleet: Vec<(String, Arc<dyn BlobStore>)>) -> Self {
        let fleet = fleet.into_iter().map(|(id, store)| FleetTarget { id, store }).collect();
        Self::with_targets(state_dir, fleet)
    }
    fn with_targets(state_dir: &Path, fleet: Vec<FleetTarget>) -> Self {
        Self {
            local: Arc::new(LocalBlobStore::new(state_dir)),
            fleet,
            markers: state_dir.join("blob-sync"),
            media_types: state_dir.join("blob-media-types"),
            wake: Notify::new(),
            inventory: Mutex::new(SyncInventory::default()),
            sync_lock: Mutex::new(()),
            writing: std::array::from_fn(|_| Mutex::new(())),
            unwritten: broadcast::channel(UNWRITTEN).0,
            uploaded: broadcast::channel(UNWRITTEN).0,
        }
    }
    async fn writing(&self, digest: &BlobDigest) -> tokio::sync::MutexGuard<'_, ()> {
        let stripe = u8::from_str_radix(&digest.as_str()[..1], 16).expect("a digest is hex");
        self.writing[usize::from(stripe)].lock().await
    }
    /// Marks each fleet copy already synced written now, as the put's local copy is.
    async fn touch_markers(&self, digest: &BlobDigest) -> Result<(), String> {
        for target in &self.fleet {
            let marker = self.marker(&target.id, digest);
            if tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                touch(&marker).await?;
            }
        }
        Ok(())
    }
    /// The blobs put for artifacts whose write failed from now on.
    pub fn follow_unwritten(&self) -> broadcast::Receiver<BlobDigest> {
        self.unwritten.subscribe()
    }
    /// The blobs whose upload to every fleet target lands from now on.
    pub fn follow_uploaded(&self) -> broadcast::Receiver<BlobDigest> {
        self.uploaded.subscribe()
    }
    /// Whether `digest`, put here, is held by every fleet target: none is left to upload it to.
    pub async fn uploaded(&self, digest: &BlobDigest) -> bool {
        let inventory = self.inventory.lock().await;
        inventory.known.contains(digest) && !inventory.pending.contains_key(digest)
    }
    pub fn from_config(state_dir: &Path, fleet: &[BlobStoreConfig]) -> Result<Self, String> {
        let stores = fleet
            .iter()
            .map(|config| {
                let identity = format!("{}\n{}\n{}\n{}", config.endpoint, config.bucket, config.prefix, config.region);
                let id = format!("{:x}", Sha256::digest(identity.as_bytes()));
                S3BlobStore::from_config(config).map(|store| FleetTarget { id, store: Arc::new(store) })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::with_targets(state_dir, stores))
    }
    fn marker(&self, id: &str, digest: &BlobDigest) -> PathBuf {
        self.markers.join(id).join(digest.as_str())
    }
    async fn record_media_type(&self, digest: &BlobDigest, media_type: &str) -> Result<(), String> {
        tokio::fs::create_dir_all(&self.media_types).await.map_err(|error| error.to_string())?;
        let path = self.media_types.join(digest.as_str());
        if tokio::fs::try_exists(&path).await.map_err(|error| error.to_string())? {
            return Ok(());
        }
        let temp = self.media_types.join(format!(".{}-{}.tmp", digest.as_str(), uuid::Uuid::new_v4()));
        let result = async {
            use tokio::io::AsyncWriteExt;
            let mut file =
                tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp).await.map_err(|error| error.to_string())?;
            file.write_all(media_type.as_bytes()).await.map_err(|error| error.to_string())?;
            file.sync_all().await.map_err(|error| error.to_string())?;
            match tokio::fs::hard_link(&temp, &path).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        }
        .await;
        let _ = tokio::fs::remove_file(temp).await;
        result
    }
    pub async fn status(&self) -> BlobSyncStatus {
        self.inventory.lock().await.status()
    }
    async fn recover_inventory(&self) -> Result<(), String> {
        let mut inventory = self.inventory.lock().await;
        if inventory.initialized {
            return Ok(());
        }
        for digest in self.local.digests().await? {
            let mut missing = HashSet::new();
            for target in &self.fleet {
                if !tokio::fs::try_exists(self.marker(&target.id, &digest)).await.map_err(|error| error.to_string())? {
                    missing.insert(target.id.clone());
                }
            }
            inventory.known.insert(digest.clone());
            if missing.is_empty() {
                inventory.pending.remove(&digest);
            } else {
                inventory.pending.insert(digest, missing);
            }
        }
        inventory.initialized = true;
        Ok(())
    }
    async fn queue_new(&self, digest: &BlobDigest, completed_target: Option<&str>) {
        let mut inventory = self.inventory.lock().await;
        // A prior typed put may have failed after its local write and before
        // queueing. Its retry must still schedule fleet sync.
        if inventory.known.insert(digest.clone()) {
            let missing: HashSet<_> =
                self.fleet.iter().filter(|target| Some(target.id.as_str()) != completed_target).map(|target| target.id.clone()).collect();
            if !missing.is_empty() {
                inventory.pending.insert(digest.clone(), missing);
                self.wake.notify_one();
            }
        }
    }

    /// Reap each tier independently, using local files and sync markers as
    /// that tier's inventory, deleting copies no artifact references once
    /// `grace` has passed since they were written. Failed fleet deletions
    /// retain their marker and are retried on the next sweep. Returns how long
    /// until the next unreferenced copy passes its grace.
    pub async fn gc_unreferenced(&self, referenced: &HashSet<BlobDigest>, grace: Duration) -> Result<Option<Duration>, String> {
        let mut failures = Vec::new();
        let mut next = None;
        for digest in self.local.digests().await? {
            if referenced.contains(&digest) {
                continue;
            }
            let _writing = self.writing(&digest).await;
            if let Some(left) = grace_left(&self.local.path(&digest), grace).await? {
                next = next.min(Some(left)).or(Some(left));
                continue;
            }
            if let Err(error) = self.local.delete(&digest).await {
                failures.push(format!("local {}: {error}", digest.as_str()));
            } else {
                let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
                let mut inventory = self.inventory.lock().await;
                inventory.known.remove(&digest);
                inventory.pending.remove(&digest);
            }
        }
        for target in &self.fleet {
            let directory = self.markers.join(&target.id);
            let mut entries = match tokio::fs::read_dir(&directory).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("read blob sync inventory: {error}")),
            };
            while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                let Ok(digest) = BlobDigest::parse(&name) else { continue };
                if referenced.contains(&digest) {
                    continue;
                }
                let _writing = self.writing(&digest).await;
                if let Some(left) = grace_left(&entry.path(), grace).await? {
                    next = next.min(Some(left)).or(Some(left));
                    continue;
                }
                match target.store.delete(&digest).await {
                    Ok(()) => {
                        if let Err(error) = tokio::fs::remove_file(entry.path()).await {
                            failures.push(format!("{} marker {}: {error}", target.id, digest.as_str()));
                        }
                    }
                    Err(error) => failures.push(format!("{} {}: {error}", target.id, digest.as_str())),
                }
            }
        }
        if failures.is_empty() {
            Ok(next)
        } else {
            Err(failures.join("; "))
        }
    }

    /// Deletes `digest`'s copy from each tier that holds one once `grace` has passed since it was
    /// written there: the blob no artifact references any more. Returns how long until a copy
    /// still inside its grace passes it. A failed fleet deletion keeps its marker, for the next.
    pub async fn collect(&self, digest: &BlobDigest, grace: Duration) -> Result<Option<Duration>, String> {
        let mut failures = Vec::new();
        let mut next = None;
        let _writing = self.writing(digest).await;
        let local = self.local.path(digest);
        if tokio::fs::try_exists(&local).await.map_err(|error| error.to_string())? {
            match grace_left(&local, grace).await? {
                Some(left) => next = Some(left),
                None => match self.local.delete(digest).await {
                    Ok(()) => {
                        let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
                        let mut inventory = self.inventory.lock().await;
                        inventory.known.remove(digest);
                        inventory.pending.remove(digest);
                    }
                    Err(error) => failures.push(format!("local {}: {error}", digest.as_str())),
                },
            }
        }
        for target in &self.fleet {
            let marker = self.marker(&target.id, digest);
            if !tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                continue;
            }
            if let Some(left) = grace_left(&marker, grace).await? {
                next = next.min(Some(left)).or(Some(left));
                continue;
            }
            match target.store.delete(digest).await {
                Ok(()) => {
                    if let Err(error) = tokio::fs::remove_file(&marker).await {
                        failures.push(format!("{} marker {}: {error}", target.id, digest.as_str()));
                    }
                }
                Err(error) => failures.push(format!("{} {}: {error}", target.id, digest.as_str())),
            }
        }
        if failures.is_empty() {
            Ok(next)
        } else {
            Err(failures.join("; "))
        }
    }

    pub async fn sync_once(&self) -> Result<BlobSyncStatus, String> {
        let _sync = self.sync_lock.lock().await;
        self.recover_inventory().await?;
        let mut digests: Vec<_> = self.inventory.lock().await.pending.keys().cloned().collect();
        digests.sort_by(|a, b| a.0.cmp(&b.0));
        let mut last_error = None;
        let mut unavailable = HashSet::new();
        for digest in digests {
            for target in &self.fleet {
                if !self.inventory.lock().await.pending.get(&digest).is_some_and(|ids| ids.contains(&target.id)) {
                    continue;
                }
                if unavailable.contains(&target.id) {
                    continue;
                }
                let marker = self.marker(&target.id, &digest);
                if tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                    self.mark_synced(&digest, &target.id).await;
                    continue;
                }
                let result = async {
                    let bytes = self.local.get(&digest).await?.ok_or_else(|| format!("local blob {} disappeared", digest.0))?;
                    if !target.store.has(&digest).await? {
                        let media_type = match tokio::fs::read_to_string(self.media_types.join(digest.as_str())).await {
                            Ok(media_type) => Some(media_type),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                            Err(error) => return Err(format!("read blob media type: {error}")),
                        };
                        let remote_digest = match media_type.as_deref() {
                            Some(media_type) if !media_type.is_empty() => target.store.put_with_media_type(&bytes, media_type).await?,
                            _ => target.store.put(&bytes).await?,
                        };
                        if remote_digest != digest {
                            return Err("fleet store returned wrong digest".into());
                        }
                    }
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(&marker, b"").await.map_err(|error| error.to_string())
                }
                .await;
                if let Err(error) = result {
                    last_error = Some(error);
                    unavailable.insert(&target.id);
                } else {
                    self.mark_synced(&digest, &target.id).await;
                }
            }
        }
        let mut inventory = self.inventory.lock().await;
        inventory.set_last_error(last_error);
        Ok(inventory.status())
    }
    async fn mark_synced(&self, digest: &BlobDigest, target: &str) {
        let mut inventory = self.inventory.lock().await;
        if let Some(missing) = inventory.pending.get_mut(digest) {
            missing.remove(target);
            if missing.is_empty() {
                inventory.pending.remove(digest);
                // No receiver is no one to tell.
                drop(self.uploaded.send(digest.clone()));
            }
        }
    }
    /// Copies queued blobs to the fleet at once and whenever a blob is queued. Nothing here waits
    /// on time: a failed pass is retried with a backoff of 2 s to 5 min, ten times in a row, and
    /// after that only a newly queued blob tries again.
    pub async fn run_sync(self: Arc<Self>) {
        let mut failures = 0_u32;
        loop {
            let failed = match self.sync_once().await {
                Ok(status) if status.last_error.is_none() => false,
                Ok(_) => true,
                Err(error) => {
                    self.inventory.lock().await.set_last_error(Some(error));
                    true
                }
            };
            failures = if failed { failures + 1 } else { 0 };
            if failed && failures <= flotilla_resources::LOCAL_RETRY_LIMIT {
                let delay = flotilla_resources::LOCAL_RETRY_BACKOFF.delay(failures);
                tokio::select! { () = self.wake.notified() => {}, () = tokio::time::sleep(delay) => {} }
            } else {
                if failed {
                    tracing::warn!(failures, "blob fleet sync keeps failing; retrying when a blob is queued");
                }
                self.wake.notified().await;
            }
        }
    }
}

/// Marks `path` written now: a blob put again has its grace from that put. File times are the
/// filesystem's, so the real clock's.
async fn touch(path: &Path) -> Result<(), String> {
    let file = tokio::fs::File::open(path).await.map_err(|error| error.to_string())?.into_std().await;
    tokio::task::spawn_blocking(move || file.set_modified(std::time::SystemTime::now()))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("touch {}: {error}", path.display()))
}

/// How much of `grace` is left since `path` was written; `None` once it has passed.
async fn grace_left(path: &Path, grace: Duration) -> Result<Option<Duration>, String> {
    let modified = tokio::fs::metadata(path).await.map_err(|error| error.to_string())?.modified().map_err(|error| error.to_string())?;
    let age = std::time::SystemTime::now().duration_since(modified).unwrap_or_default();
    Ok(grace.checked_sub(age).filter(|left| !left.is_zero()))
}

async fn digest_file(path: &Path) -> Result<(BlobDigest, u64), String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await.map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    // This buffer lives across reads; keep it off the async poll stack.
    let mut chunk = vec![0_u8; 65536];
    loop {
        let read = file.read(&mut chunk).await.map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hash.update(&chunk[..read]);
        size += read as u64;
    }
    Ok((BlobDigest(format!("{:x}", hash.finalize())), size))
}

#[async_trait]
impl BlobStore for TieredBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        let _writing = self.writing(&digest).await;
        self.local.write_digest(&digest, bytes).await?;
        self.touch_markers(&digest).await?;
        self.queue_new(&digest, None).await;
        Ok(digest)
    }

    async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        let _writing = self.writing(&digest).await;
        self.local.write_digest(&digest, bytes).await?;
        self.touch_markers(&digest).await?;
        // The first successful metadata write fixes the type for subsequent
        // deduplicated artifacts, whose declared media types may differ.
        self.record_media_type(&digest, media_type).await?;
        self.queue_new(&digest, None).await;
        Ok(digest)
    }

    async fn put_file(&self, path: &Path) -> Result<(BlobDigest, u64), String> {
        let (digest, size) = digest_file(path).await?;
        let _writing = self.writing(&digest).await;
        self.local.write_file(&digest, path).await?;
        self.touch_markers(&digest).await?;
        self.queue_new(&digest, None).await;
        Ok((digest, size))
    }

    async fn put_file_with_media_type(&self, path: &Path, media_type: &str) -> Result<(BlobDigest, u64), String> {
        let (digest, size) = digest_file(path).await?;
        let _writing = self.writing(&digest).await;
        self.local.write_file(&digest, path).await?;
        self.touch_markers(&digest).await?;
        self.record_media_type(&digest, media_type).await?;
        self.queue_new(&digest, None).await;
        Ok((digest, size))
    }

    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        if let Ok(Some(size)) = self.local.verified_file_size(digest).await {
            tokio::fs::copy(self.local.path(digest), path).await.map_err(|error| error.to_string())?;
            return Ok(Some(size));
        }
        let mut error = self.local.verified_file_size(digest).await.err();
        for target in &self.fleet {
            match target.store.get_file(digest, path).await {
                Ok(Some(size)) => {
                    let (actual, _) = digest_file(path).await?;
                    if actual != *digest {
                        error = Some(format!("blob digest mismatch for {}", digest.as_str()));
                        continue;
                    }
                    self.local.write_file(digest, path).await?;
                    let marker = self.marker(&target.id, digest);
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(marker, b"").await.map_err(|error| error.to_string())?;
                    self.queue_new(digest, Some(&target.id)).await;
                    return Ok(Some(size));
                }
                Ok(None) => {}
                Err(failure) => error = Some(failure),
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let mut error = match self.local.get(digest).await {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        for target in &self.fleet {
            match target.store.get(digest).await {
                Ok(Some(bytes)) => {
                    if let Err(failure) = digest.verify(&bytes) {
                        error = Some(failure);
                        continue;
                    }
                    self.local.write_digest(digest, &bytes).await?;
                    let marker = self.marker(&target.id, digest);
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(marker, b"").await.map_err(|error| error.to_string())?;
                    self.queue_new(digest, Some(&target.id)).await;
                    return Ok(Some(bytes));
                }
                Ok(None) => {}
                Err(failure) => error = Some(failure),
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        if self.local.has(digest).await? {
            return Ok(true);
        }
        for target in &self.fleet {
            if target.store.has(digest).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        let _writing = self.writing(digest).await;
        self.local.delete(digest).await?;
        let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
        {
            let mut inventory = self.inventory.lock().await;
            inventory.known.remove(digest);
            inventory.pending.remove(digest);
        }
        for target in &self.fleet {
            target.store.delete(digest).await?;
            let _ = tokio::fs::remove_file(self.marker(&target.id, digest)).await;
        }
        Ok(())
    }

    fn unwritten(&self, digest: &BlobDigest) {
        // No retention follows the store: its start sweeps the stores.
        drop(self.unwritten.send(digest.clone()));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use flotilla_replay_testkit::{self as replay, Masks};

    use super::*;

    #[test]
    fn configured_http_requires_loopback_or_explicit_opt_in() {
        let config = |endpoint: &str, allow_insecure_http| BlobStoreConfig {
            endpoint: endpoint.into(),
            bucket: "test-bucket".into(),
            region: "us-east-1".into(),
            prefix: String::new(),
            credential_file: PathBuf::from("missing-credentials.json"),
            allow_insecure_http,
            view_base_url: None,
        };
        for endpoint in ["http://localhost:9000", "http://127.25.1.2:9000", "http://[::1]:9000"] {
            assert!(validate_config_transport(&config(endpoint, false)).is_ok(), "{endpoint}");
        }
        assert!(validate_config_transport(&config("https://storage.example.com", false)).is_ok());
        assert!(validate_config_transport(&config("http://storage.example.com", true)).is_ok());
        for endpoint in ["http://storage.example.com", "http://192.168.1.2", "http://[::2]"] {
            assert!(validate_config_transport(&config(endpoint, false)).expect_err(endpoint).contains("allow_insecure_http"));
            assert!(S3BlobStore::from_config(&config(endpoint, false)).err().expect(endpoint).contains("allow_insecure_http"));
        }
        let mut invalid_view = config("https://storage.example.com", false);
        invalid_view.view_base_url = Some("https://artifacts.example.test/fleet?token=secret".into());
        assert!(validate_config_transport(&invalid_view).expect_err("reject viewer query").contains("view_base_url"));
    }

    #[tokio::test]
    async fn concurrent_duplicate_puts_count_one_pending_copy() {
        let state = tempfile::tempdir().expect("state dir");
        let tiered = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), Arc::new(MemoryBlobStore::default()))]));
        let puts: Vec<_> = (0..32)
            .map(|_| {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move { tiered.put(b"concurrent duplicate").await.expect("put") })
            })
            .collect();
        for put in puts {
            put.await.expect("join put");
        }
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        tiered.put(b"concurrent duplicate").await.expect("repeat put");
        assert_eq!(tiered.status().await.pending_count, 0);
    }

    struct TypedFleet {
        inner: MemoryBlobStore,
        media_types: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl BlobStore for TypedFleet {
        async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
            self.inner.put(bytes).await
        }
        async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
            self.media_types.lock().await.push(media_type.to_string());
            self.inner.put(bytes).await
        }
        async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            self.inner.get(digest).await
        }
        async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
            self.inner.has(digest).await
        }
        async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
            self.inner.delete(digest).await
        }
    }

    #[tokio::test]
    async fn tiered_store_preserves_first_media_type_across_restart() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(TypedFleet { inner: MemoryBlobStore::default(), media_types: Mutex::new(Vec::new()) });
        let first = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = first.put_with_media_type(b"# Explainer", "text/markdown").await.expect("put");
        first.put_with_media_type(b"# Explainer", "text/plain").await.expect("deduplicated put");
        drop(first);
        let restarted = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        restarted.sync_once().await.expect("sync");
        assert!(fleet.has(&digest).await.expect("fleet copy"));
        assert_eq!(*fleet.media_types.lock().await, vec!["text/markdown"]);
    }

    #[tokio::test]
    async fn restart_recovers_unsynced_blobs_and_later_passes_use_pending_inventory() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let first = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = first.put(b"restart recovery").await.expect("put");
        drop(first);
        let restarted = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        assert_eq!(restarted.sync_once().await.expect("recover and sync").pending_count, 0);
        assert!(fleet.has(&digest).await.expect("fleet copy"));
        tokio::fs::rename(&restarted.local.root, state.path().join("hidden-blobs")).await.expect("hide local directory");
        assert_eq!(restarted.sync_once().await.expect("empty pending pass needs no directory scan").pending_count, 0);
    }

    #[tokio::test]
    async fn fleet_cache_fill_queues_other_targets() {
        let state = tempfile::tempdir().expect("state dir");
        let source = Arc::new(MemoryBlobStore::default());
        let mirror = Arc::new(MemoryBlobStore::default());
        let digest = source.put(b"cached from source").await.expect("source put");
        let tiered = TieredBlobStore::new(state.path(), vec![("source".into(), source), ("mirror".into(), mirror.clone())]);
        assert_eq!(tiered.get(&digest).await.expect("fleet read"), Some(b"cached from source".to_vec()));
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync mirror").pending_count, 0);
        assert!(mirror.has(&digest).await.expect("mirror copy"));
    }

    async fn contract(store: &dyn BlobStore) {
        let missing = BlobDigest::of(b"missing blob");
        assert!(!store.has(&missing).await.expect("has missing"));
        assert_eq!(store.get(&missing).await.expect("get missing"), None);
        store.delete(&missing).await.expect("delete missing is idempotent");
        for bytes in [b"".as_slice(), b"blob contract payload".as_slice()] {
            let digest = BlobDigest::of(bytes);
            assert_eq!(store.put(bytes).await.expect("put"), digest);
            assert_eq!(store.put(bytes).await.expect("duplicate put"), digest);
            assert!(store.has(&digest).await.expect("has present"));
            assert_eq!(store.get(&digest).await.expect("get present"), Some(bytes.to_vec()));
            store.delete(&digest).await.expect("delete present");
            assert!(!store.has(&digest).await.expect("has deleted"));
            assert_eq!(store.get(&digest).await.expect("get deleted"), None);
        }
    }

    #[tokio::test]
    async fn memory_contract() {
        contract(&MemoryBlobStore::default()).await;
    }

    #[tokio::test]
    async fn local_contract() {
        let state = tempfile::tempdir().expect("state dir");
        contract(&LocalBlobStore::new(state.path())).await;
    }

    #[tokio::test]
    async fn local_read_verifies_digest_and_ignores_partial_writes() {
        let state = tempfile::tempdir().expect("state dir");
        let local = LocalBlobStore::new(state.path());
        let digest = local.put(b"complete").await.expect("put");
        let path = local.path(&digest);
        tokio::fs::write(path.parent().expect("parent").join(format!(".{}-partial.tmp", digest.as_str())), b"partial")
            .await
            .expect("write partial");
        assert_eq!(local.digests().await.expect("inventory"), vec![digest.clone()]);
        tokio::fs::write(path, b"corrupted").await.expect("corrupt local blob");
        assert!(local.get(&digest).await.expect_err("verify digest").contains("digest mismatch"));
        local.put(b"complete").await.expect("repair corrupt local blob");
        assert_eq!(local.get(&digest).await.expect("read repair"), Some(b"complete".to_vec()));
    }

    #[tokio::test]
    async fn s3_contract() {
        let fixture = format!("{}/src/fixtures/s3_blob_contract.yaml", env!("CARGO_MANIFEST_DIR"));
        let endpoint = std::env::var("BLOB_S3_ENDPOINT").unwrap_or_else(|_| "http://127.0.0.1:9000".into());
        let bucket = "flotilla-blob-contract";
        let credentials = S3Credentials {
            access_key_id: "TESTACCESSKEY".into(),
            secret_access_key: "TestSecretKeyForLocalReplayOnly".into(),
            session_token: None,
        };
        let mut masks = Masks::new();
        masks.add(&endpoint, "{s3_endpoint}");
        masks.add(bucket, "{s3_bucket}");
        masks.add(&credentials.access_key_id, "{s3_access_key}");
        masks.add(&credentials.secret_access_key, "{s3_secret_key}");
        let signing_time = if replay::is_live() {
            // A live S3 service checks the signature against its own real clock.
            Utc::now()
        } else {
            let yaml: serde_yml::Value =
                serde_yml::from_slice(&std::fs::read(&fixture).expect("read S3 fixture")).expect("parse S3 fixture");
            let timestamp = yaml["rounds"][0]["interactions"]
                .as_sequence()
                .expect("fixture interactions")
                .iter()
                .find_map(|interaction| interaction["request_headers"]["x-amz-date"].as_str())
                .expect("recorded signing date");
            chrono::NaiveDateTime::parse_from_str(timestamp, "%Y%m%dT%H%M%SZ").expect("signing date").and_utc()
        };
        let session = replay::test_session(&fixture, masks);
        let store = S3BlobStore::new(&endpoint, bucket, "contracts", credentials, replay::test_http_client(&session))
            .expect("S3 store")
            .with_signing_time(signing_time);
        contract(&store).await;
        session.finish();
    }

    struct FixedBodyHttp(Vec<u8>);

    struct AssertContentTypeHttp;

    #[async_trait]
    impl HttpClient for AssertContentTypeHttp {
        async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            assert_eq!(request.method(), reqwest::Method::PUT);
            assert_eq!(request.headers().get(reqwest::header::CONTENT_TYPE).expect("content type"), "text/markdown");
            http::Response::builder().status(http::StatusCode::OK).body(bytes::Bytes::new()).map_err(|error| error.to_string())
        }
    }

    #[tokio::test]
    async fn s3_put_uses_artifact_media_type() {
        let credentials = S3Credentials { access_key_id: "access".into(), secret_access_key: "secret".into(), session_token: None };
        let store =
            S3BlobStore::new("https://example.test", "artifacts", "fleet", credentials, Arc::new(AssertContentTypeHttp)).expect("S3 store");
        assert_eq!(store.put_with_media_type(b"# Explainer", "text/markdown").await.expect("put"), BlobDigest::of(b"# Explainer"));
    }

    #[async_trait]
    impl HttpClient for FixedBodyHttp {
        async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            assert_eq!(request.method(), reqwest::Method::GET);
            http::Response::builder()
                .status(http::StatusCode::OK)
                .body(bytes::Bytes::copy_from_slice(&self.0))
                .map_err(|error| error.to_string())
        }
    }

    #[tokio::test]
    async fn s3_file_read_verifies_streamed_body() {
        let state = tempfile::tempdir().expect("state dir");
        let body = vec![0, 1, 127, 128, 255];
        let digest = BlobDigest::of(&body);
        let credentials = S3Credentials { access_key_id: "access".into(), secret_access_key: "secret".into(), session_token: None };
        let store = S3BlobStore::new("https://example.test", "artifacts", "", credentials, Arc::new(FixedBodyHttp(body.clone())))
            .expect("S3 store");
        let destination = state.path().join("body");

        assert_eq!(store.get_file(&digest, &destination).await.expect("get file"), Some(body.len() as u64));
        assert_eq!(tokio::fs::read(&destination).await.expect("read file"), body);
        let wrong = BlobDigest::of(b"different");
        assert!(store.get_file(&wrong, &destination).await.expect_err("reject corrupt body").contains("digest mismatch"));
        assert!(!destination.exists(), "corrupt file must be removed");
    }

    struct SwitchableFleet {
        available: AtomicBool,
        inner: MemoryBlobStore,
    }
    impl SwitchableFleet {
        fn new() -> Self {
            Self { available: AtomicBool::new(false), inner: MemoryBlobStore::default() }
        }
    }
    #[async_trait]
    impl BlobStore for SwitchableFleet {
        async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.put(bytes).await
        }
        async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.get(digest).await
        }
        async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.has(digest).await
        }
        async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.delete(digest).await
        }
    }

    #[tokio::test]
    async fn local_first_sync_recovers_and_remote_read_caches() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(SwitchableFleet::new());
        let tiered = TieredBlobStore::new(state.path(), vec![("test-fleet".into(), fleet.clone())]);
        let digest = tiered.put(b"offline write").await.expect("local-first put");
        assert_eq!(tiered.get(&digest).await.expect("local read"), Some(b"offline write".to_vec()));
        let failed = tiered.sync_once().await.expect("sync inventory");
        assert_eq!(failed.pending_count, 1);
        assert!(failed.last_error.expect("sync error").contains("unavailable"));
        fleet.available.store(true, Ordering::SeqCst);
        let recovered = tiered.sync_once().await.expect("retry sync");
        assert_eq!(recovered, BlobSyncStatus::default());
        assert!(fleet.has(&digest).await.expect("remote has blob"));
        tokio::fs::write(tiered.local.path(&digest), b"corrupt local copy").await.expect("corrupt local copy");
        assert_eq!(tiered.get(&digest).await.expect("repair local from fleet"), Some(b"offline write".to_vec()));
        tiered.local.delete(&digest).await.expect("drop local copy");
        assert_eq!(tiered.get(&digest).await.expect("fleet fallback"), Some(b"offline write".to_vec()));
        fleet.available.store(false, Ordering::SeqCst);
        assert_eq!(tiered.get(&digest).await.expect("cached read"), Some(b"offline write".to_vec()));
    }

    struct FileOnlyFleet {
        bytes: Vec<u8>,
    }

    #[async_trait]
    impl BlobStore for FileOnlyFleet {
        async fn put(&self, _bytes: &[u8]) -> Result<BlobDigest, String> {
            Err("unused put".into())
        }
        async fn get(&self, _digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            Err("buffered get must not run".into())
        }
        async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
            if *digest != BlobDigest::of(&self.bytes) {
                return Ok(None);
            }
            tokio::fs::write(path, &self.bytes).await.map_err(|error| error.to_string())?;
            Ok(Some(self.bytes.len() as u64))
        }
        async fn has(&self, _digest: &BlobDigest) -> Result<bool, String> {
            Ok(false)
        }
        async fn delete(&self, _digest: &BlobDigest) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn tiered_file_read_uses_fleet_file_stream_and_caches_locally() {
        let state = tempfile::tempdir().expect("state dir");
        let bytes = vec![0, 1, 127, 128, 255];
        let digest = BlobDigest::of(&bytes);
        let fleet = Arc::new(FileOnlyFleet { bytes: bytes.clone() });
        let mirror = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("streaming".into(), fleet), ("mirror".into(), mirror.clone())]);
        let destination = state.path().join("materialized");

        assert_eq!(tiered.get_file(&digest, &destination).await.expect("stream fleet file"), Some(bytes.len() as u64));
        assert_eq!(tokio::fs::read(&destination).await.expect("materialized body"), bytes);
        assert_eq!(tiered.local.get(&digest).await.expect("cached body"), Some(bytes));
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync mirror").pending_count, 0);
        assert!(mirror.has(&digest).await.expect("mirror copy"));
    }

    #[tokio::test]
    async fn tiered_file_put_queues_fleet_sync() {
        let state = tempfile::tempdir().expect("state dir");
        let source = state.path().join("source");
        let bytes = [0, 1, 127, 128, 255];
        tokio::fs::write(&source, bytes).await.expect("source file");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);

        let (digest, size) = tiered.put_file(&source).await.expect("put file");
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync file").pending_count, 0);
        assert_eq!(fleet.get(&digest).await.expect("fleet read"), Some(bytes.to_vec()));
    }

    #[tokio::test]
    async fn sync_markers_follow_store_identity_across_reorder() {
        let state = tempfile::tempdir().expect("state dir");
        let first = Arc::new(MemoryBlobStore::default());
        let second = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("first".into(), first.clone()), ("second".into(), second.clone())]);
        let digest = tiered.put(b"persisted inventory").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        let reordered = TieredBlobStore::new(state.path(), vec![("second".into(), second.clone()), ("first".into(), first.clone())]);
        assert_eq!(reordered.sync_once().await.expect("sync after reorder").pending_count, 0);
        assert!(first.has(&digest).await.expect("first copy"));
        assert!(second.has(&digest).await.expect("second copy"));
    }

    #[tokio::test]
    async fn corrupt_fleet_blob_is_rejected() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let digest = fleet.put(b"valid bytes").await.expect("put fleet blob");
        fleet.blobs.lock().await.insert(digest.clone(), b"wrong bytes".to_vec());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet)]);
        assert!(tiered.get(&digest).await.expect_err("reject corrupt fleet blob").contains("digest mismatch"));
        assert!(!tiered.local.has(&digest).await.expect("no corrupt cache"));
    }

    #[tokio::test]
    async fn corrupt_fleet_mirror_falls_back_to_healthy_mirror() {
        let state = tempfile::tempdir().expect("state dir");
        let corrupt = Arc::new(MemoryBlobStore::default());
        let healthy = Arc::new(MemoryBlobStore::default());
        let digest = corrupt.put(b"valid bytes").await.expect("put corrupt mirror blob");
        healthy.put(b"valid bytes").await.expect("put healthy mirror blob");
        corrupt.blobs.lock().await.insert(digest.clone(), b"wrong bytes".to_vec());
        let tiered = TieredBlobStore::new(state.path(), vec![("corrupt".into(), corrupt), ("healthy".into(), healthy)]);

        assert_eq!(tiered.get(&digest).await.expect("read healthy mirror"), Some(b"valid bytes".to_vec()));
        assert_eq!(tiered.local.get(&digest).await.expect("cache valid blob"), Some(b"valid bytes".to_vec()));
    }

    #[tokio::test]
    async fn gc_reaps_unreferenced_copies_per_backend_and_retries_unavailable_fleet() {
        let state = tempfile::tempdir().expect("state dir");
        let unavailable = Arc::new(SwitchableFleet::new());
        unavailable.available.store(true, Ordering::SeqCst);
        let healthy = Arc::new(MemoryBlobStore::default());
        let tiered =
            TieredBlobStore::new(state.path(), vec![("unavailable".into(), unavailable.clone()), ("healthy".into(), healthy.clone())]);
        let stale = tiered.put(b"stale").await.expect("put stale");
        let keep = tiered.put(b"keep").await.expect("put referenced");
        tiered.sync_once().await.expect("sync both tiers");
        unavailable.available.store(false, Ordering::SeqCst);
        let referenced = HashSet::from([keep.clone()]);
        assert!(tiered.gc_unreferenced(&referenced, Duration::ZERO).await.is_err());
        assert!(!tiered.local.has(&stale).await.expect("local stale removed"));
        assert!(!healthy.has(&stale).await.expect("healthy stale removed"));
        assert!(healthy.has(&keep).await.expect("referenced copy kept"));
        unavailable.available.store(true, Ordering::SeqCst);
        tiered.gc_unreferenced(&referenced, Duration::ZERO).await.expect("retry unavailable backend");
        assert!(!unavailable.has(&stale).await.expect("stale copy removed on retry"));
    }

    #[tokio::test]
    async fn gc_reaped_digest_can_be_put_and_synced_again() {
        let state = tempfile::tempdir().expect("state dir");
        let source = state.path().join("source");
        tokio::fs::write(&source, b"repeatable output").await.expect("source file");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);

        let (digest, _) = tiered.put_file(&source).await.expect("initial put");
        assert_eq!(tiered.sync_once().await.expect("initial sync").pending_count, 0);
        tiered.gc_unreferenced(&HashSet::new(), Duration::ZERO).await.expect("reap");
        assert!(!fleet.has(&digest).await.expect("fleet copy reaped"));

        assert_eq!(tiered.put_file(&source).await.expect("repeat put").0, digest);
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("repeat sync").pending_count, 0);
        assert!(fleet.has(&digest).await.expect("fleet copy restored"));
    }

    // Behaviour (#3108): collecting one blob deletes each tier's copy once its grace has passed,
    // and before then says how long is left; another blob is left alone.
    #[tokio::test]
    async fn collect_deletes_one_blobs_copies_after_its_grace() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let gone = tiered.put(b"unreferenced").await.expect("put");
        let kept = tiered.put(b"another").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);

        let left = tiered.collect(&gone, Duration::from_secs(3600)).await.expect("collect within grace");
        assert!(left.is_some_and(|left| left > Duration::ZERO), "{left:?}");
        assert!(tiered.local.has(&gone).await.expect("local copy kept within its grace"));
        assert!(fleet.has(&gone).await.expect("fleet copy kept within its grace"));

        assert_eq!(tiered.collect(&gone, Duration::ZERO).await.expect("collect"), None);
        assert!(!tiered.local.has(&gone).await.expect("local copy collected"));
        assert!(!fleet.has(&gone).await.expect("fleet copy collected"));
        assert!(tiered.has(&kept).await.expect("another blob kept") && fleet.has(&kept).await.expect("its fleet copy kept"));
    }

    const GRACE: Duration = Duration::from_secs(24 * 3600);

    /// Backdates a copy's write past the grace, as a blob unreferenced for days. A copy's age is
    /// its file's modification time, which the filesystem stamps from the real clock.
    fn age(path: &Path) {
        let written = std::time::SystemTime::now() - 2 * GRACE;
        std::fs::File::open(path).expect("open copy").set_modified(written).expect("backdate copy");
    }

    // Behaviour (#3108): a blob put again is written afresh by that put, here and in the fleet. An
    // artifact referencing it is written after the put, so a sweep or a collection judged from
    // references read before then must leave it its grace.
    #[tokio::test]
    async fn a_blob_put_again_has_its_grace_from_that_put() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = tiered.put(b"repeated output").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        age(&tiered.local.path(&digest));
        age(&tiered.marker("fleet", &digest));

        assert_eq!(tiered.put(b"repeated output").await.expect("put again"), digest);
        let left = tiered.collect(&digest, GRACE).await.expect("collect");
        assert!(left.is_some_and(|left| left > GRACE - Duration::from_secs(60)), "{left:?}");
        assert!(tiered.local.has(&digest).await.expect("local copy"), "collected the local copy of a blob just put");
        assert!(fleet.has(&digest).await.expect("fleet copy"), "collected the fleet copy of a blob just put");
        tiered.gc_unreferenced(&HashSet::new(), GRACE).await.expect("sweep");
        assert!(tiered.local.has(&digest).await.expect("local copy"), "swept the local copy of a blob just put");
        assert!(fleet.has(&digest).await.expect("fleet copy"), "swept the fleet copy of a blob just put");
    }

    // Behaviour (#3108): a sweep racing puts of blobs past their grace never deletes a copy whose
    // put has returned; one deleted before its put is written again and synced again. The race is
    // between real threads on real files, with no deadline to virtualise.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_sweep_racing_puts_leaves_every_blob_put() {
        const BLOBS: usize = 256;
        for round in 0..20 {
            let state = tempfile::tempdir().expect("state dir");
            let fleet = Arc::new(MemoryBlobStore::default());
            let tiered = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]));
            let mut blobs: Vec<_> = (0..BLOBS).map(|index| format!("output {index}").into_bytes()).collect();
            // In the sweep's order, so the puts keep pace with it.
            blobs.sort_by_key(|blob| BlobDigest::of(blob).0);
            let mut digests = Vec::new();
            for blob in &blobs {
                digests.push(tiered.put(blob).await.expect("put"));
            }
            assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
            for digest in &digests {
                age(&tiered.local.path(digest));
                age(&tiered.marker("fleet", digest));
            }

            let sweep = {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move { tiered.gc_unreferenced(&HashSet::new(), GRACE).await })
            };
            let puts = {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move {
                    for blob in &blobs {
                        tiered.put(blob).await.expect("put again");
                    }
                })
            };
            puts.await.expect("join puts");
            sweep.await.expect("join sweep").expect("sweep");
            assert_eq!(tiered.sync_once().await.expect("sync again").last_error, None, "round {round}");
            for (index, digest) in digests.iter().enumerate() {
                assert!(tiered.local.has(digest).await.expect("local copy"), "round {round}: blob {index} put, then swept");
                assert!(fleet.has(digest).await.expect("fleet copy"), "round {round}: blob {index}'s fleet copy swept");
            }
        }
    }
}
