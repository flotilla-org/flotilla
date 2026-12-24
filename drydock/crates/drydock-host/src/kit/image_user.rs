//! The user an image declares (its config's `User`), for vendors that do not
//! state it: read from the image's own config in its registry by [`ImageUsers`],
//! and kept with the environment as a tag ([`tag`]), so a later row states it
//! without another read. A user that cannot be read is not known: nothing is
//! recorded or reported, and nothing fails for it.
use drydock_oci::{ImageRef, Registry};
use drydock_protocol::*;
use rigging_http_client::HttpClient;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// The tag an environment keeps its image's declared user under. Lowercase
/// letters, `.` and `-` only, which every vendor's tag names take.
pub const TAG: &str = "drydock.image-user";
/// The tag's value for an image that declares no user, which not every vendor
/// can hold as an empty one. No user encodes to it.
const NONE: &str = "_";
/// The longest one read may hold up a prepare or a provision.
const LIMIT: Duration = Duration::from_secs(15);

/// The users images declare, each read from its registry once.
pub struct ImageUsers {
    http: Arc<dyn HttpClient>,
    /// By pinned reference and platform: content that cannot change.
    known: Mutex<BTreeMap<(String, String), String>>,
}
impl ImageUsers {
    pub fn new(http: Arc<dyn HttpClient>) -> Self {
        Self { http, known: Mutex::default() }
    }
    /// Whether [`Self::read`] would answer without a read.
    pub fn knows(&self, reference: &str, platform: &Platform) -> bool {
        self.known.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&(reference.to_owned(), platform.to_string()))
    }
    /// The user the image `reference` declares for `platform`, as it writes
    /// it, empty when it declares none; none when its config cannot be read.
    /// Only a prepare is given `pull`, the login to a private image's
    /// registry; the provision after it finds what it read.
    pub async fn read(&self, reference: &str, platform: &Platform, pull: Option<&RegistryCredential>) -> Option<String> {
        let key = (reference.to_owned(), platform.to_string());
        if let Some(user) = self.known.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return Some(user.clone());
        }
        let read = tokio::time::timeout(LIMIT, self.config_user(reference, platform, pull.cloned())).await;
        match read.unwrap_or_else(|_| Err(ProtocolError::unavailable(format!("no answer within {LIMIT:?}"), None))) {
            Ok(user) => {
                self.known.lock().unwrap_or_else(PoisonError::into_inner).insert(key, user.clone());
                Some(user)
            }
            Err(error) => {
                tracing::warn!(image = %reference, %platform, %error, "cannot read the user the image declares; it is not reported");
                None
            }
        }
    }
    async fn config_user(&self, reference: &str, platform: &Platform, pull: Option<RegistryCredential>) -> drydock_oci::Result<String> {
        let image = ImageRef::parse(reference)?;
        let registry = Registry::new(self.http.clone(), &image.registry, pull, None)?;
        let manifest = registry.platform_manifest(&image, platform).await?;
        let config = registry.config(&image.repository, &manifest).await?;
        declared(&config).ok_or_else(|| ProtocolError::Internal {
            reason: format!("the config of {reference} is malformed"),
            provider_error: "its User is not text".into(),
        })
    }
}

/// The `User` of an image config, empty when it has none; none when the
/// config is not one.
fn declared(config: &[u8]) -> Option<String> {
    let config: serde_json::Value = serde_json::from_slice(config).ok().filter(serde_json::Value::is_object)?;
    match &config["config"]["User"] {
        serde_json::Value::Null => Some(String::new()),
        user => user.as_str().map(str::to_owned),
    }
}

/// `user` as a tag value, in the characters of [`super::labels`]; none when it
/// is not known, or takes more than the vendor's `limit` bytes.
pub fn tag(user: Option<&str>, limit: usize) -> Option<String> {
    let value = match user? {
        "" => NONE.to_owned(),
        user => super::labels::encode(user),
    };
    (value.len() <= limit).then_some(value)
}

/// The user [`tag`] made `value` of; none for a value it never makes.
pub fn untag(value: &str) -> Option<String> {
    if value == NONE { Some(String::new()) } else { super::labels::decode(value) }
}

/// The user an environment's tags record.
pub fn tagged(tags: Option<&BTreeMap<String, String>>) -> Option<String> {
    untag(tags?.get(TAG)?)
}

/// A registry for tests that read an image's config.
#[cfg(test)]
pub mod testing {
    use async_trait::async_trait;
    use bytes::Bytes;
    use rigging_http_client::HttpClient;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, sync::Mutex};

    /// `bot`'s login with the password `pull`.
    const PULL: &str = "Basic Ym90OnB1bGw=";

    /// Stands in for the network boundary to a registry: content by digest,
    /// to anyone or, when `private`, to `bot` alone.
    #[derive(Default)]
    pub struct Content {
        pub private: bool,
        pub by_digest: BTreeMap<String, String>,
        pub requests: Mutex<usize>,
    }
    impl Content {
        fn add(&mut self, body: Value) -> Value {
            let body = body.to_string();
            let digest = drydock_oci::sha256(body.as_bytes());
            let descriptor = json!({"mediaType": "application/vnd.oci.image.config.v1+json", "digest": digest, "size": body.len()});
            self.by_digest.insert(digest, body);
            descriptor
        }
        /// An index of an image for each architecture and its config, and its reference.
        pub fn index(&mut self, images: &[(&str, Value)]) -> String {
            let manifests: Vec<Value> = images
                .iter()
                .map(|(architecture, config)| {
                    let config = self.add(config.clone());
                    let mut entry =
                        self.add(json!({"schemaVersion": 2, "mediaType": drydock_oci::OCI_MANIFEST, "config": config, "layers": []}));
                    entry["platform"] = json!({"os": "linux", "architecture": architecture});
                    entry
                })
                .collect();
            let index = self.add(json!({"schemaVersion": 2, "mediaType": drydock_oci::OCI_INDEX, "manifests": manifests}));
            format!("registry.test/crew@{}", index["digest"].as_str().unwrap())
        }
    }
    #[async_trait]
    impl HttpClient for Content {
        async fn execute(&self, request: reqwest::Request, _: &rigging_http_client::ChannelLabel) -> Result<http::Response<Bytes>, String> {
            *self.requests.lock().unwrap() += 1;
            let reply = http::Response::builder();
            let signed_in = request.headers().get("authorization").is_some_and(|sent| sent == PULL);
            if self.private && !signed_in {
                return Ok(reply.status(401).header("www-authenticate", "Basic realm=\"registry\"").body(Bytes::new()).unwrap());
            }
            let digest = request.url().path().rsplit('/').next().unwrap();
            Ok(match self.by_digest.get(digest) {
                Some(body) => reply.status(200).body(Bytes::from(body.clone())).unwrap(),
                None => reply.status(404).body(Bytes::new()).unwrap(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;
    use serde_json::json;
    use testing::Content;

    fn linux(architecture: &str) -> Platform {
        Platform::new("linux", architecture)
    }

    // The user is the prepared platform's image's own, exactly as its config writes it, and empty
    // where the config declares none, however it says so. An image is read once.
    #[tokio::test]
    async fn the_user_is_what_the_platforms_image_declares() {
        for (config, user) in [
            (json!({"config": {"User": "crew"}}), "crew"),
            (json!({"config": {"User": "1000:100"}}), "1000:100"),
            (json!({"config": {"User": ""}}), ""),
            (json!({"config": {"User": null}}), ""),
            (json!({"config": {}}), ""),
            (json!({"config": null}), ""),
            (json!({}), ""),
        ] {
            let mut content = Content::default();
            let image = content.index(&[("arm64", json!({"config": {"User": "other"}})), ("amd64", config)]);
            let content = Arc::new(content);
            let users = ImageUsers::new(content.clone());
            assert_eq!(users.read(&image, &linux("amd64"), None).await.as_deref(), Some(user));
            assert_eq!(users.read(&image, &linux("arm64"), None).await.as_deref(), Some("other"));
            let requests = *content.requests.lock().unwrap();
            assert_eq!(users.read(&image, &linux("amd64"), None).await.as_deref(), Some(user));
            assert_eq!(*content.requests.lock().unwrap(), requests);
        }
    }

    // What cannot be read is not known, never "declares none": an image that is not there, one not
    // built for the platform, and a config that is not one. It is asked for again.
    #[tokio::test]
    async fn an_unreadable_user_is_not_known() {
        let mut content = Content::default();
        let malformed = [json!({"config": {"User": 7}}), json!([]), json!("config")].map(|config| content.index(&[("amd64", config)]));
        let arm = content.index(&[("arm64", json!({}))]);
        let missing = format!("registry.test/crew@sha256:{}", "0".repeat(64));
        let users = ImageUsers::new(Arc::new(content));
        for image in malformed.iter().chain([&arm, &missing]) {
            assert_eq!(users.read(image, &linux("amd64"), None).await, None, "{image}");
        }
        assert!(users.known.lock().unwrap().is_empty());
    }

    // A private image's user is read with the login its prepare brings, and the provision after
    // it, which brings none, finds it.
    #[tokio::test]
    async fn a_private_images_user_is_read_at_its_prepare() {
        let mut content = Content { private: true, ..Content::default() };
        let image = content.index(&[("amd64", json!({"config": {"User": "crew"}}))]);
        let users = ImageUsers::new(Arc::new(content));
        assert_eq!(users.read(&image, &linux("amd64"), None).await, None);
        let pull = RegistryCredential { username: "bot".into(), secret: Secret::new("pull") };
        assert_eq!(users.read(&image, &linux("amd64"), Some(&pull)).await.as_deref(), Some("crew"));
        assert_eq!(users.read(&image, &linux("amd64"), None).await.as_deref(), Some("crew"));
    }

    // A tag reads back as the user it was made of, "declares none" included, in characters every
    // vendor's tags take, and is left out when it does not fit rather than cut. Generator: any text,
    // the empty one and `_` included, against limits on both sides of its length.
    #[hegel::test]
    fn a_tag_reads_back_as_the_user(tc: hegel::TestCase) {
        let user = tc.draw(gs::sampled_from(vec!["".to_owned(), "_".into(), "root".into(), "1000:1000".into(), tc.draw(gs::text())]));
        let limit = tc.draw(gs::integers::<usize>().max_value(80));
        let value = tag(Some(&user), usize::MAX).unwrap();
        assert!(!value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)));
        assert_eq!(tag(Some(&user), limit), (value.len() <= limit).then(|| value.clone()));
        assert_eq!(untag(&value), Some(user));
        assert_eq!(tag(None, limit), None);
    }
}
