//! A fleet blob store: a `[[blob_stores]]` entry reached through `object_store`'s S3 client, as a
//! bucket of the operator's own or as this install's on flotilla.work.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_config::{BlobStoreConfig, DaemonConfig, RelayConfig, S3StoreConfig};
use futures::TryStreamExt;
use object_store::{
    aws::AmazonS3Builder, path::Path as ObjectPath, prefix::PrefixStore, Attribute, Attributes, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use url::Url;

use super::{digest_file, BlobDigest, BlobStore};

/// The credential file a `[[blob_stores]]` entry names. It stays on the host.
#[derive(Deserialize)]
pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(default)]
    pub session_token: Option<String>,
}

/// One fleet object store under its configured prefix: content-addressed blobs keyed by their
/// digest, and named objects beside them (the archive's bundles).
pub struct FleetStore {
    objects: Arc<dyn ObjectStore>,
    location: String,
    id: String,
    /// Objects larger than this are uploaded in parts of this size; none where the store takes
    /// any object in one request.
    part_bytes: Option<usize>,
}

impl FleetStore {
    /// Every store `config` names, in its order.
    pub fn connect_all(config: &DaemonConfig) -> Result<Vec<Arc<Self>>, String> {
        let connect = |store: &BlobStoreConfig| match (store, &config.relay) {
            (BlobStoreConfig::S3(store), _) => Self::connect_s3(store),
            (BlobStoreConfig::FlotillaWork(store), Some(relay)) => {
                if let Some(base) = &store.view_base_url {
                    let url = view_base("flotilla-work", base)?;
                    // Another install's path would give links its readers are refused.
                    if url.path().trim_matches('/') != relay.install_id {
                        return Err(format!(
                            "view_base_url for store flotilla-work must be install {}'s path, not {base}",
                            relay.install_id
                        ));
                    }
                }
                Ok(Self::on_relay(flotilla_relay_store::connect(relay)?, relay))
            }
            (BlobStoreConfig::FlotillaWork(_), None) => {
                Err("a flotilla-work blob store needs [relay], which this host does not have".into())
            }
        };
        config.blob_stores.iter().map(|store| connect(store).map(Arc::new)).collect()
    }

    /// `store`, the bucket of the install `relay` names.
    pub fn on_relay(store: Arc<dyn ObjectStore>, relay: &RelayConfig) -> Self {
        let location = flotilla_relay_store::location(relay);
        let id = format!("{:x}", Sha256::digest(format!("flotilla-work\n{location}")));
        Self { objects: store, location, id, part_bytes: Some(flotilla_relay_store::PART_BYTES) }
    }

    fn connect_s3(config: &S3StoreConfig) -> Result<Self, String> {
        let credentials: S3Credentials = serde_json::from_slice(
            &std::fs::read(&config.credential_file)
                .map_err(|error| format!("read S3 credential reference {}: {error}", config.credential_file.display()))?,
        )
        .map_err(|error| format!("parse S3 credential reference: {error}"))?;
        let store = s3_builder(config, &credentials)?.build().map_err(|error| format!("S3 store {}: {error}", config.bucket))?;
        Ok(Self::new(Arc::new(store), config))
    }

    /// `store` (the bucket's root) as the fleet store `config` names.
    pub fn new(store: Arc<dyn ObjectStore>, config: &S3StoreConfig) -> Self {
        let prefix = config.prefix.trim_matches('/');
        let objects: Arc<dyn ObjectStore> =
            if prefix.is_empty() { store } else { Arc::new(PrefixStore::new(store, ObjectPath::from_iter(prefix.split('/')))) };
        let identity = format!("{}\n{}\n{}\n{}", config.endpoint, config.bucket, config.prefix, config.region);
        Self {
            objects,
            location: format!("{}/{}/{}", config.endpoint.trim_end_matches('/'), config.bucket, prefix),
            id: format!("{:x}", Sha256::digest(identity.as_bytes())),
            part_bytes: None,
        }
    }

    /// `store` as it is, known as `location`.
    pub fn at(location: String, store: Arc<dyn ObjectStore>) -> Self {
        let id = format!("{:x}", Sha256::digest(location.as_bytes()));
        Self { objects: store, location, id, part_bytes: None }
    }

    /// Names the store among this host's: its sync markers are kept under it.
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// Where the store's objects live, for errors and alerts: endpoint, bucket and prefix.
    pub fn location(&self) -> String {
        self.location.clone()
    }

    /// The store under its prefix, for other writers such as the session-log shipper.
    pub fn objects(&self) -> Arc<dyn ObjectStore> {
        Arc::clone(&self.objects)
    }

    /// Stores `bytes` under a named key beside the content-addressed blobs: the archive's bundles
    /// (#3939), named by the identity they hold. `key` is percent-encoded; the object is named
    /// by its decoded form, as an S3 request path names it.
    pub async fn put_named(&self, key: &str, bytes: &[u8], media_type: &str) -> Result<(), String> {
        self.put_key(&named_key(key)?, bytes, Some(media_type)).await
    }

    /// The object stored under a named key, if any.
    pub async fn get_named(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.get_key(&named_key(key)?).await
    }

    async fn put_key(&self, key: &ObjectPath, bytes: &[u8], media_type: Option<&str>) -> Result<(), String> {
        let mut attributes = Attributes::new();
        if let Some(media_type) = media_type {
            attributes.insert(Attribute::ContentType, media_type.to_owned().into());
        }
        if let Some(part_bytes) = self.part_bytes.filter(|part_bytes| bytes.len() > *part_bytes) {
            return self.put_parts(key, bytes, attributes, part_bytes).await.map_err(|error| self.failed(&error));
        }
        let options = PutOptions { attributes, ..PutOptions::default() };
        self.objects.put_opts(key, PutPayload::from(bytes.to_vec()), options).await.map(|_| ()).map_err(|error| self.failed(&error))
    }

    async fn put_parts(&self, key: &ObjectPath, bytes: &[u8], attributes: Attributes, part_bytes: usize) -> object_store::Result<()> {
        let options = PutMultipartOptions { attributes, ..PutMultipartOptions::default() };
        let mut upload = self.objects.put_multipart_opts(key, options).await?;
        let result = async {
            for part in bytes.chunks(part_bytes) {
                upload.put_part(PutPayload::from(part.to_vec())).await?;
            }
            upload.complete().await.map(|_| ())
        }
        .await;
        if result.is_err() {
            // The store drops an upload left unfinished in time, so a failure here is not another.
            let _ = upload.abort().await;
        }
        result
    }

    async fn get_key(&self, key: &ObjectPath) -> Result<Option<Vec<u8>>, String> {
        match self.objects.get(key).await {
            Ok(result) => Ok(Some(result.bytes().await.map_err(|error| self.failed(&error))?.to_vec())),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(self.failed(&error)),
        }
    }

    fn failed(&self, error: &object_store::Error) -> String {
        format!("blob store {}: {error}", self.location)
    }
}

/// The S3 client for `config`, path-style, with `credentials`.
pub(crate) fn s3_builder(config: &S3StoreConfig, credentials: &S3Credentials) -> Result<AmazonS3Builder, String> {
    let insecure = validate_config_transport(config)?;
    if config.bucket.is_empty() || !config.bucket.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.') {
        return Err("invalid S3 bucket".into());
    }
    if !config.prefix.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'/')) {
        return Err("S3 prefix contains unsupported characters".into());
    }
    if config.region.is_empty() || !config.region.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err("invalid S3 signing region".into());
    }
    if credentials.access_key_id.is_empty() || credentials.secret_access_key.is_empty() {
        return Err("S3 credentials are empty".into());
    }
    rigging_tls::install_default_provider();
    let mut builder = AmazonS3Builder::new()
        .with_endpoint(config.endpoint.trim_end_matches('/'))
        .with_bucket_name(&config.bucket)
        .with_region(&config.region)
        .with_access_key_id(&credentials.access_key_id)
        .with_secret_access_key(&credentials.secret_access_key)
        .with_allow_http(insecure)
        .with_virtual_hosted_style_request(false);
    if let Some(token) = &credentials.session_token {
        builder = builder.with_token(token);
    }
    Ok(builder)
}

/// The root of `store`'s links.
fn view_base(store: &str, base: &str) -> Result<Url, String> {
    let url = Url::parse(base).map_err(|error| format!("invalid view_base_url for store {store}: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.query().is_some() || url.fragment().is_some() {
        return Err(format!("view_base_url for store {store} must be an HTTP URL without query or fragment"));
    }
    Ok(url)
}

/// Refuses a plain-HTTP endpoint off this host unless the entry opts in, and returns whether the
/// endpoint is plain HTTP.
fn validate_config_transport(config: &S3StoreConfig) -> Result<bool, String> {
    if let Some(base) = &config.view_base_url {
        view_base(&config.bucket, base)?;
    }
    let endpoint = Url::parse(&config.endpoint).map_err(|error| format!("invalid S3 endpoint for store {}: {error}", config.bucket))?;
    if !matches!(endpoint.scheme(), "http" | "https") || endpoint.query().is_some() || endpoint.fragment().is_some() {
        return Err("S3 endpoint must be an HTTP URL without query or fragment".into());
    }
    if endpoint.scheme() != "http" {
        return Ok(false);
    }
    if !flotilla_relay_store::is_loopback(&endpoint) && !config.allow_insecure_http {
        return Err(format!(
            "blob store {} uses non-loopback HTTP endpoint {}; set allow_insecure_http = true to opt in",
            config.bucket, config.endpoint
        ));
    }
    tracing::warn!(store = %config.bucket, endpoint = %config.endpoint, "blob store uses insecure HTTP transport");
    Ok(true)
}

/// A named key's object path: each `/`-separated segment percent-decoded.
fn named_key(key: &str) -> Result<ObjectPath, String> {
    let canonical = !key.is_empty()
        && !key.starts_with('/')
        && !key.contains("//")
        && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b'%'));
    let decoded = percent_encoding::percent_decode_str(key).decode_utf8().ok().filter(|_| canonical);
    decoded.and_then(|decoded| ObjectPath::parse(decoded).ok()).ok_or_else(|| format!("object key {key:?} is not a canonical path"))
}

fn digest_key(digest: &BlobDigest) -> ObjectPath {
    ObjectPath::from(digest.as_str())
}

#[async_trait]
impl BlobStore for FleetStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.put_key(&digest_key(&digest), bytes, None).await?;
        Ok(digest)
    }
    async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.put_key(&digest_key(&digest), bytes, Some(media_type)).await?;
        Ok(digest)
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let bytes = self.get_key(&digest_key(digest)).await?;
        if let Some(bytes) = &bytes {
            digest.verify(bytes)?;
        }
        Ok(bytes)
    }
    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        let result = match self.objects.get(&digest_key(digest)).await {
            Ok(result) => result,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(self.failed(&error)),
        };
        let written = async {
            let mut file = tokio::fs::File::create(path).await.map_err(|error| error.to_string())?;
            let mut body = result.into_stream();
            while let Some(bytes) = body.try_next().await.map_err(|error| self.failed(&error))? {
                file.write_all(&bytes).await.map_err(|error| error.to_string())?;
            }
            file.flush().await.map_err(|error| error.to_string())?;
            let (actual, size) = digest_file(path).await?;
            if actual != *digest {
                return Err(format!("blob digest mismatch for {}", digest.as_str()));
            }
            Ok(size)
        }
        .await;
        if written.is_err() {
            let _ = tokio::fs::remove_file(path).await;
        }
        written.map(Some)
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        match self.objects.head(&digest_key(digest)).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(self.failed(&error)),
        }
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        match self.objects.delete(&digest_key(digest)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(self.failed(&error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    // A plain-HTTP endpoint is taken only on this host or when the entry opts in, and a viewer
    // URL must be a plain HTTP URL.
    #[test]
    fn configured_http_requires_loopback_or_explicit_opt_in() {
        let config = |endpoint: &str, allow_insecure_http| S3StoreConfig {
            endpoint: endpoint.into(),
            bucket: "test-bucket".into(),
            region: "us-east-1".into(),
            prefix: String::new(),
            credential_file: PathBuf::from("missing-credentials.json"),
            allow_insecure_http,
            view_base_url: None,
        };
        let credentials = S3Credentials { access_key_id: "access".into(), secret_access_key: "secret".into(), session_token: None };
        for endpoint in ["http://localhost:9000", "http://127.25.1.2:9000", "http://[::1]:9000"] {
            assert!(s3_builder(&config(endpoint, false), &credentials).is_ok(), "{endpoint}");
        }
        assert!(s3_builder(&config("https://storage.example.com", false), &credentials).is_ok());
        assert!(s3_builder(&config("http://storage.example.com", true), &credentials).is_ok());
        for endpoint in ["http://storage.example.com", "http://192.168.1.2", "http://[::2]"] {
            assert!(s3_builder(&config(endpoint, false), &credentials).expect_err(endpoint).contains("allow_insecure_http"));
        }
        let mut invalid_view = config("https://storage.example.com", false);
        invalid_view.view_base_url = Some("https://artifacts.example.test/fleet?token=secret".into());
        assert!(s3_builder(&invalid_view, &credentials).expect_err("reject viewer query").contains("view_base_url"));
    }

    // An archive key names the object by its decoded form, as an S3 request path does, so
    // bundles written by the old client are found again.
    #[test]
    fn a_named_key_is_its_decoded_path() {
        assert_eq!(
            named_key("archive/alpha/ms/project%3Afleet%2Frole%3Ainfra").unwrap().as_ref(),
            "archive/alpha/ms/project:fleet/role:infra"
        );
        for refused in ["", "/archive", "archive//x", "archive/x?y", "archive/%2E%2E"] {
            assert!(named_key(refused).is_err(), "{refused:?}");
        }
    }
}
