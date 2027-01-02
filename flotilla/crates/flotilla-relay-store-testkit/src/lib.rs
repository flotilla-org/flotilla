//! A relay to hold a store contract against. [`Relay::stand_in`] keeps an install's bucket in
//! memory behind `object_store`'s HTTP seam and answers as flotilla.work's relay does
//! (`relay/src/storage.rs` in flotilla-org/flotilla.work, whose own tests drive it with the same
//! S3 client). With `FLOTILLA_TEST_RELAY`, `FLOTILLA_TEST_RELAY_INSTALL` and
//! `FLOTILLA_TEST_RELAY_TOKEN_FILE` set, [`store`] reaches that running relay instead, under a
//! prefix of its own, so the same tests run against `wrangler dev`.

use std::{
    collections::BTreeMap,
    env, fs, io,
    ops::{Bound, Range},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_config::RelayConfig;
use http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use http_body_util::BodyExt;
use object_store::{
    client::{HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse, HttpResponseBody, HttpService},
    path::Path,
    prefix::PrefixStore,
    ClientOptions, ObjectStore, RetryConfig,
};

pub const INSTALL: &str = "rehearsal";
/// Small, so a listing of a few objects pages.
const PAGE_KEYS: usize = 3;
/// How much a stand-in keeps, far over what a test writes: a load run of hours ships logs all along.
const KEPT_BYTES: usize = 1_000_000_000;

/// The running relay the environment names, which answers at a network's pace.
pub fn running() -> Option<String> {
    env::var("FLOTILLA_TEST_RELAY").ok()
}

/// A fresh store on a relay: a stand-in's, or the [`running`] one's.
pub fn store() -> Arc<dyn ObjectStore> {
    let Some(endpoint) = running() else { return Relay::stand_in().store() };
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("FLOTILLA_TEST_RELAY needs {name}"));
    let relay = RelayConfig {
        endpoint,
        install_id: var("FLOTILLA_TEST_RELAY_INSTALL"),
        consumer_token_file: var("FLOTILLA_TEST_RELAY_TOKEN_FILE").into(),
    };
    let store = flotilla_relay_store::connect(&relay).expect("the running relay's store");
    Arc::new(PrefixStore::new(store, Path::from(format!("test-{}", uuid::Uuid::new_v4()))))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Object {
    body: Vec<u8>,
    media_type: Option<String>,
}

/// The bucket's objects by key, the oldest written dropped to keep within `limit` bytes.
#[derive(Debug)]
struct Objects {
    limit: usize,
    held: usize,
    written: u64,
    /// Each with which write it was.
    by_key: BTreeMap<String, (u64, Object)>,
    by_age: BTreeMap<u64, String>,
}

impl Default for Objects {
    fn default() -> Self {
        Self { limit: KEPT_BYTES, held: 0, written: 0, by_key: BTreeMap::new(), by_age: BTreeMap::new() }
    }
}

impl Objects {
    fn get(&self, key: &str) -> Option<&Object> {
        self.by_key.get(key).map(|(_, object)| object)
    }

    fn insert(&mut self, key: String, object: Object) {
        self.remove(&key);
        self.held += object.body.len();
        self.written += 1;
        self.by_age.insert(self.written, key.clone());
        self.by_key.insert(key, (self.written, object));
        while self.held > self.limit {
            let Some((_, oldest)) = self.by_age.first_key_value() else { break };
            let oldest = oldest.clone();
            self.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some((write, object)) = self.by_key.remove(key) {
            self.by_age.remove(&write);
            self.held -= object.body.len();
        }
    }
}

/// A multipart upload under way, its parts by number.
#[derive(Debug, Default)]
struct Upload {
    media_type: Option<String>,
    parts: BTreeMap<usize, Vec<u8>>,
}

#[derive(Debug, Default)]
struct State {
    token: String,
    down: bool,
    failing_part: Option<usize>,
    refusal: Option<(StatusCode, String)>,
    objects: Objects,
    uploads: BTreeMap<String, Upload>,
    /// How many uploads have begun, which names each.
    uploads_begun: usize,
    /// The size of each body written, a part's included.
    writes: Vec<usize>,
}

/// The stand-in, and the host's token file for it. Clones are the same relay.
#[derive(Debug, Clone)]
pub struct Relay {
    state: Arc<Mutex<State>>,
    directory: Arc<tempfile::TempDir>,
}

impl Relay {
    pub fn stand_in() -> Self {
        let relay = Self { state: Arc::default(), directory: Arc::new(tempfile::tempdir().expect("a token directory")) };
        relay.accept("first-token");
        relay.write_token("first-token");
        relay
    }

    fn token_file(&self) -> PathBuf {
        self.directory.path().join("consumer-token")
    }

    /// The `[relay]` section a host of the install has.
    pub fn config(&self) -> RelayConfig {
        RelayConfig { endpoint: "https://relay.example.test".into(), install_id: INSTALL.into(), consumer_token_file: self.token_file() }
    }

    /// Makes `token` the one the relay accepts, revoking the last.
    pub fn accept(&self, token: &str) {
        self.state.lock().unwrap().token = token.to_owned();
    }

    /// Writes `token` to the host's token file.
    pub fn write_token(&self, token: &str) {
        fs::write(self.token_file(), format!("{token}\n")).expect("write the token file");
    }

    /// Whether requests fail to reach the relay.
    pub fn set_down(&self, down: bool) {
        self.state.lock().unwrap().down = down;
    }

    /// Fails the upload of the part numbered so; none again.
    pub fn fail_part(&self, part: Option<usize>) {
        self.state.lock().unwrap().failing_part = part;
    }

    /// Refuses every authenticated request so.
    pub fn refuse(&self, status: StatusCode, message: &str) {
        self.state.lock().unwrap().refusal = Some((status, message.to_owned()));
    }

    /// The install's bucket through the client a daemon uses, each call one request.
    pub fn store(&self) -> Arc<dyn ObjectStore> {
        let retry = RetryConfig { max_retries: 0, ..RetryConfig::default() };
        flotilla_relay_store::connect_with(&self.config(), self.clone(), retry).expect("the stand-in's store")
    }

    pub fn media_type(&self, key: &str) -> Option<String> {
        self.state.lock().unwrap().objects.get(key).and_then(|object| object.media_type.clone())
    }

    pub fn writes(&self) -> Vec<usize> {
        self.state.lock().unwrap().writes.clone()
    }

    pub fn uploads_under_way(&self) -> usize {
        self.state.lock().unwrap().uploads.len()
    }
}

impl HttpConnector for Relay {
    fn connect(&self, _options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(self.clone()))
    }
}

#[async_trait]
impl HttpService for Relay {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let (parts, body) = request.into_parts();
        let body = body.collect().await?.to_bytes().to_vec();
        let mut state = self.state.lock().unwrap();
        if state.down {
            return Err(HttpError::new(HttpErrorKind::Connect, io::Error::other("the relay is down")));
        }
        let head = parts.method == Method::HEAD;
        let mut response = state.answer(&parts, body);
        if head {
            *response.body_mut() = HttpResponseBody::from(Vec::new());
        }
        Ok(response)
    }
}

fn respond(status: StatusCode, body: impl Into<Vec<u8>>) -> HttpResponse {
    let mut response = HttpResponse::new(HttpResponseBody::from(body.into()));
    *response.status_mut() = status;
    response
}

fn refused(status: StatusCode, message: &str) -> HttpResponse {
    let mut response = respond(status, message);
    response.headers_mut().insert("x-relay-refusal", message.parse().expect("a refusal is a header value"));
    response
}

/// What the relay answers a write it took.
fn stored() -> HttpResponse {
    let mut response = respond(StatusCode::OK, "");
    response.headers_mut().insert(header::ETAG, HeaderValue::from_static("\"stand-in\""));
    response
}

fn media_type(headers: &HeaderMap) -> Option<String> {
    headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_owned)
}

/// The bytes of an object of `len` that `Range: bytes=<first>-[<last>]` or `bytes=-<count>` asks for, as far as
/// it holds them.
fn asked(range: &HeaderValue, len: usize) -> Option<Range<usize>> {
    let (first, last) = range.to_str().ok()?.strip_prefix("bytes=")?.split_once('-')?;
    if first.is_empty() {
        return Some(len.saturating_sub(last.parse().ok()?)..len);
    }
    let end = if last.is_empty() { len } else { last.parse::<usize>().ok()?.saturating_add(1).min(len) };
    Some(first.parse().ok()?..end)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

impl State {
    fn answer(&mut self, request: &http::request::Parts, body: Vec<u8>) -> HttpResponse {
        let bearer = request.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        if bearer != Some(&format!("Bearer {}", self.token)) {
            return refused(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        if let Some((status, message)) = &self.refusal {
            return refused(*status, message);
        }
        let query: BTreeMap<String, String> =
            url::form_urlencoded::parse(request.uri.query().unwrap_or_default().as_bytes()).into_owned().collect();
        let Some(key) = request.uri.path().strip_prefix(&format!("/i/{INSTALL}/objects")) else {
            return refused(StatusCode::NOT_FOUND, "not found");
        };
        if key.is_empty() {
            return self.list(&query);
        }
        let key = percent_encoding::percent_decode_str(&key[1..]).decode_utf8().expect("a UTF-8 key").into_owned();
        let create = request.headers.get(header::IF_NONE_MATCH).is_some_and(|value| value == "*");
        match (request.method.as_str(), query.get("uploadId")) {
            ("PUT", Some(upload)) => {
                let part: usize = query["partNumber"].parse().expect("a part number");
                if self.failing_part == Some(part) {
                    return refused(StatusCode::INTERNAL_SERVER_ERROR, "the bucket failed");
                }
                self.writes.push(body.len());
                self.uploads.get_mut(upload).expect("an upload under way").parts.insert(part, body);
                stored()
            }
            ("PUT", None) if create && self.objects.get(&key).is_some() => refused(StatusCode::PRECONDITION_FAILED, "the object exists"),
            ("PUT", None) => {
                self.writes.push(body.len());
                self.objects.insert(key, Object { body, media_type: media_type(&request.headers) });
                stored()
            }
            ("POST", None) => {
                let id = format!("upload-{}", self.uploads_begun);
                self.uploads_begun += 1;
                self.uploads.insert(id.clone(), Upload { media_type: media_type(&request.headers), ..Upload::default() });
                respond(StatusCode::OK, format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"))
            }
            ("POST", Some(upload)) => {
                let Upload { media_type, parts } = self.uploads.remove(upload).expect("an upload under way");
                self.objects.insert(key, Object { body: parts.into_values().flatten().collect(), media_type });
                let result = "<CompleteMultipartUploadResult><ETag>\"stand-in\"</ETag></CompleteMultipartUploadResult>";
                respond(StatusCode::OK, result)
            }
            ("DELETE", Some(upload)) => {
                self.uploads.remove(upload);
                respond(StatusCode::NO_CONTENT, "")
            }
            ("DELETE", None) => {
                self.objects.remove(&key);
                respond(StatusCode::NO_CONTENT, "")
            }
            ("GET" | "HEAD", None) => {
                let Some(object) = self.objects.get(&key) else { return refused(StatusCode::NOT_FOUND, "no such object") };
                let len = object.body.len();
                let mut response = match request.headers.get(header::RANGE).and_then(|range| asked(range, len)) {
                    None => respond(StatusCode::OK, object.body.clone()),
                    Some(range) if range.start >= len => return refused(StatusCode::RANGE_NOT_SATISFIABLE, "the range is past the object"),
                    Some(range) => {
                        let mut response = respond(StatusCode::PARTIAL_CONTENT, &object.body[range.clone()]);
                        let held = format!("bytes {}-{}/{len}", range.start, range.end - 1);
                        response.headers_mut().insert(header::CONTENT_RANGE, held.parse().expect("a range is a header value"));
                        response
                    }
                };
                let sent = response.body().size_hint().exact().expect("a body in memory");
                let headers = response.headers_mut();
                headers.insert(header::CONTENT_LENGTH, sent.into());
                headers.insert(header::ETAG, HeaderValue::from_static("\"stand-in\""));
                headers.insert(header::LAST_MODIFIED, HeaderValue::from_static("Tue, 01 Dec 2026 00:00:00 GMT"));
                response
            }
            _ => refused(StatusCode::BAD_REQUEST, "unsupported"),
        }
    }

    fn list(&self, query: &BTreeMap<String, String>) -> HttpResponse {
        let empty = String::new();
        let prefix = query.get("prefix").unwrap_or(&empty);
        let from = query.get("continuation-token").map_or(Bound::Unbounded, |token| Bound::Excluded(token.clone()));
        let (mut entries, mut last, mut next) = (String::new(), None::<String>, None);
        let mut count = 0;
        for (key, (_, object)) in self.objects.by_key.range((from, Bound::Unbounded)).filter(|(key, _)| key.starts_with(prefix.as_str())) {
            let group = query.get("delimiter").and_then(|delimiter| key[prefix.len()..].find(delimiter.as_str()));
            // `~` sorts after every character of a key, so a group's cursor passes all of it.
            let cursor = group.map_or_else(|| key.clone(), |at| format!("{}~", &key[..prefix.len() + at + 1]));
            if last.as_ref() == Some(&cursor) {
                continue;
            }
            if count == PAGE_KEYS {
                next = last;
                break;
            }
            count += 1;
            entries.push_str(&match group {
                Some(at) => format!("<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>", escape(&key[..prefix.len() + at + 1])),
                None => format!(
                    "<Contents><Key>{}</Key><LastModified>2026-12-01T00:00:00.000Z</LastModified><ETag>\"stand-in\"</ETag><Size>{}</Size></Contents>",
                    escape(key),
                    object.body.len()
                ),
            });
            last = Some(cursor);
        }
        let next = next.map(|token| format!("<NextContinuationToken>{}</NextContinuationToken>", escape(&token))).unwrap_or_default();
        respond(StatusCode::OK, format!("<ListBucketResult>{next}{entries}</ListBucketResult>"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::{GetOptions, GetRange, MultipartUpload, ObjectStoreExt};

    #[test]
    fn the_oldest_written_go_past_the_limit() {
        let mut objects = Objects { limit: 10, ..Objects::default() };
        let mut write = |key: &str, size| {
            objects.insert(key.to_owned(), Object { body: vec![0; size], media_type: None });
            (objects.by_key.keys().cloned().collect::<Vec<_>>().join(" "), objects.held)
        };
        assert_eq!(write("a", 4), ("a".to_owned(), 4));
        assert_eq!(write("b", 4), ("a b".to_owned(), 8));
        assert_eq!(write("a", 6), ("a b".to_owned(), 10), "written again, `a` counts once");
        assert_eq!(write("c", 1), ("a c".to_owned(), 7), "and is newer than `b`");
        assert_eq!(objects.by_age.len(), 2);
    }

    #[tokio::test]
    async fn part_of_an_object_is_read() {
        let (store, key) = (store(), Path::from("object"));
        store.put(&key, "0123456789".into()).await.expect("a write");
        for (range, held) in [(0..4, "0123"), (7..10, "789"), (7..40, "789")] {
            assert_eq!(store.get_range(&key, range).await.expect("a part of it"), held.as_bytes());
        }
        let options = GetOptions { range: Some(GetRange::Suffix(3)), ..GetOptions::default() };
        let end = store.get_opts(&key, options).await.expect("its end");
        assert_eq!((end.range.clone(), end.meta.size), (7..10, 10));
        assert_eq!(end.bytes().await.expect("its bytes"), "789".as_bytes());
        store.get_range(&key, 10..12).await.expect_err("it ends there");
    }

    #[tokio::test]
    async fn an_upload_begun_after_another_ends_is_its_own() {
        let store = Relay::stand_in().store();
        let begin = |key: &'static str| {
            let store = Arc::clone(&store);
            async move { store.put_multipart(&Path::from(key)).await.expect("an upload") }
        };
        let (mut a, mut b) = (begin("a").await, begin("b").await);
        a.put_part("of a".into()).await.expect("a part");
        a.complete().await.expect("a");
        b.put_part("of b".into()).await.expect("a part");
        let mut c = begin("c").await;
        c.put_part("of c".into()).await.expect("a part");
        b.complete().await.expect("b");
        c.complete().await.expect("c");
        for (key, body) in [("a", "of a"), ("b", "of b"), ("c", "of c")] {
            let read = store.get(&Path::from(key)).await.expect("the object").bytes().await.expect("its body");
            assert_eq!(read, body.as_bytes());
        }
    }
}
