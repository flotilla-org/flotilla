use crate::{
    frames::Frame,
    query::{
        AttachQuery, DigestQuery, DirQuery, LinkQuery, ReadQuery, RemoveQuery, WithBlob, encode as query, encode_path, encode_segment,
    },
    *,
};
use bytes::Bytes;
use drydock_transport::http::{self as link, BYTE_STREAM};
use http_body_util::{BodyExt, Empty, Full, StreamBody, combinators::UnsyncBoxBody};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{io::AsyncRead, task::JoinSet};

mod executable;
mod frozen;

use executable::Build;
pub use executable::Executable;

/// SIGKILL in the guest, whose signal numbers Linux and macOS share.
const SIGKILL: i32 = 9;
/// How long [`Client::connect_current`] lets an agent drain its running
/// processes before it re-execs as the new build.
pub const UPGRADE_DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Clone, PartialEq, Eq, Hash)]
enum EndpointKey {
    #[cfg(unix)]
    Unix(u64, u64),
    #[cfg(unix)]
    UnixPath(PathBuf),
    Tcp(u16),
}
/// Each claimed host endpoint, with the [`Targets`] that claimed it.
fn claims() -> &'static Mutex<HashMap<EndpointKey, u64>> {
    static CLAIMS: OnceLock<Mutex<HashMap<EndpointKey, u64>>> = OnceLock::new();
    CLAIMS.get_or_init(Mutex::default)
}
struct Claim {
    endpoint: Endpoint,
    owner: u64,
    keys: Vec<EndpointKey>,
    // Keep an unlinked socket inode alive until the last stream claim closes.
    #[cfg(target_os = "linux")]
    _inode: Option<std::fs::File>,
}
impl Drop for Claim {
    fn drop(&mut self) {
        let mut claims = claims().lock().unwrap();
        // A retired client's endpoints may be another client's by now.
        for key in &self.keys {
            if claims.get(key) == Some(&self.owner) {
                claims.remove(key);
            }
        }
    }
}
fn canonical(endpoint: Endpoint) -> io::Result<Endpoint> {
    Ok(match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => Endpoint::Unix(resolved(path)?),
        #[cfg(not(unix))]
        Endpoint::Unix(path) => return Err(no_unix_sockets(&path)),
        other => other,
    })
}
/// `path` with its directory resolved and symlinks followed, ending in the
/// name the socket has there. A canonicalized hard link to a socket can end
/// in the original file's name instead, as it does on macOS.
#[cfg(unix)]
fn resolved(mut path: PathBuf) -> io::Result<PathBuf> {
    // The same bound as Linux's on symlinks followed in one lookup.
    for _ in 0..40 {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return std::fs::canonicalize(path) };
        let parent = std::fs::canonicalize(if parent.as_os_str().is_empty() { Path::new(".") } else { parent })?;
        let path_in_parent = parent.join(name);
        match std::fs::read_link(&path_in_parent) {
            Ok(target) => path = parent.join(target),
            // EINVAL: not a symlink.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => return Ok(path_in_parent),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from_raw_os_error(libc::ELOOP))
}
fn claim(endpoint: Endpoint, owner: u64) -> io::Result<Claim> {
    let endpoint = canonical(endpoint)?;
    #[cfg(target_os = "linux")]
    let inode = if let Endpoint::Unix(path) = &endpoint {
        use std::os::unix::fs::OpenOptionsExt;
        Some(std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?)
    } else {
        None
    };
    let keys = match &endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            #[cfg(target_os = "linux")]
            let metadata = inode.as_ref().unwrap().metadata()?;
            #[cfg(not(target_os = "linux"))]
            let metadata = std::fs::metadata(path)?;
            if !metadata.file_type().is_socket() {
                return Err(invalid("host endpoint must be a Unix socket"));
            }
            vec![EndpointKey::Unix(metadata.dev(), metadata.ino()), EndpointKey::UnixPath(path.clone())]
        }
        #[cfg(not(unix))]
        Endpoint::Unix(_) => unreachable!("canonical refuses a Unix socket on this host"),
        Endpoint::Tcp(address) => {
            if !address.ip().is_loopback() || address.port() == 0 {
                return Err(invalid("host TCP endpoint must be a dedicated loopback port"));
            }
            // Conservatively reserve the port across all loopback aliases, so
            // wildcard listeners cannot be shared through different addresses.
            vec![EndpointKey::Tcp(address.port())]
        }
    };
    let mut claims = claims().lock().unwrap();
    if keys.iter().any(|key| claims.contains_key(key)) {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, "host endpoint already serves a vessel"));
    }
    claims.extend(keys.iter().map(|key| (key.clone(), owner)));
    Ok(Claim {
        endpoint,
        owner,
        keys,
        #[cfg(target_os = "linux")]
        _inode: inode,
    })
}
/// A destination the caller named explicitly, which several vessels may share.
fn unclaimed(endpoint: Endpoint) -> Claim {
    Claim {
        endpoint,
        owner: 0,
        keys: vec![],
        #[cfg(target_os = "linux")]
        _inode: None,
    }
}
/// The host endpoints registered on one client, by forward ID.
struct Targets {
    /// Names this client among the claims of the process.
    owner: u64,
    registered: Mutex<Registered>,
}
#[derive(Default)]
struct Registered {
    /// Set for good by [`Client::retire`].
    retired: bool,
    by_id: HashMap<String, Arc<Claim>>,
}
impl Targets {
    fn new() -> Arc<Self> {
        static OWNERS: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self { owner: OWNERS.fetch_add(1, Ordering::Relaxed), registered: Mutex::default() })
    }
    fn get(&self, id: &str) -> Option<Arc<Claim>> {
        self.registered.lock().unwrap().by_id.get(id).cloned()
    }
    /// The registrations, for a change to them; a retired client takes none.
    fn live(&self) -> io::Result<std::sync::MutexGuard<'_, Registered>> {
        let registered = self.registered.lock().unwrap();
        if registered.retired {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "this agent connection was replaced and registers no host endpoints"));
        }
        Ok(registered)
    }
    fn claim(&self, endpoint: Endpoint) -> io::Result<Arc<Claim>> {
        // Held across the claim, so a retirement cannot miss it.
        let _live = self.live()?;
        claim(endpoint, self.owner).map(Arc::new)
    }
    fn retire(&self) {
        let mut registered = self.registered.lock().unwrap();
        registered.retired = true;
        claims().lock().unwrap().retain(|_, owner| *owner != self.owner);
        // Dropped once the claims are unlocked: a claim's drop takes that lock.
        registered.by_id.clear();
    }
}
type RequestBody = UnsyncBoxBody<Bytes, io::Error>;

/// A transport failure on the control link, keeping the underlying error.
#[derive(Debug, thiserror::Error)]
#[error("{context}: {source}")]
struct LinkError {
    context: String,
    source: Box<dyn std::error::Error + Send + Sync>,
}
fn link_error(context: impl Into<String>, source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, LinkError { context: context.into(), source: source.into() })
}
fn empty() -> RequestBody {
    Empty::new().map_err(|never| match never {}).boxed_unsync()
}
fn full(bytes: impl Into<Bytes>) -> RequestBody {
    Full::new(bytes.into()).map_err(|never| match never {}).boxed_unsync()
}
fn json_body(value: &impl Serialize) -> io::Result<RequestBody> {
    Ok(full(serde_json::to_vec(value).map_err(invalid)?))
}
/// Stream a reader as a request body, 256 KiB at a time.
fn streamed(reader: impl AsyncRead + Send + 'static) -> RequestBody {
    use futures_util::TryStreamExt;
    let stream = tokio_util::io::ReaderStream::with_capacity(reader, 256 * 1024).map_ok(http_body::Frame::data);
    BodyExt::boxed_unsync(StreamBody::new(stream))
}
fn route(prefix: &str, path: &Path) -> io::Result<String> {
    if !path.is_absolute() {
        return Err(crate::error::context("request", path.display(), invalid("path must be absolute")));
    }
    Ok(format!("{prefix}{}", encode_path(path)))
}

/// The HTTP/2 connection to the agent, shared by a client and its process handles.
#[derive(Clone)]
struct Control {
    sender: link::Client<RequestBody>,
    compatible: bool,
}
impl Control {
    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, String)],
        body: RequestBody,
    ) -> io::Result<http::Response<axum::body::Body>> {
        // Hello, upgrade and the upload protocol that carries an upgrade image
        // are the routes every generation keeps.
        let path = uri.split('?').next().unwrap_or(uri);
        let stable =
            matches!(path, "/hello" | "/upgrade" | "/upgrade/confirm") || path.starts_with("/blobs/") || path.starts_with("/uploads/");
        if !self.compatible && !stable {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "agent fingerprint mismatch: only hello and upgrade are permitted"));
        }
        let mut request = http::Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let request = request.body(body).map_err(invalid)?;
        let response = self.sender.clone().send_request(request).await.map_err(|e| link_error(format!("{method} {uri}"), e))?;
        let status = response.status();
        let (parts, body) = response.into_parts();
        let body = axum::body::Body::new(body);
        if !status.is_success() {
            return Err(refusal(method, uri, status, body).await);
        }
        Ok(http::Response::from_parts(parts, body))
    }
    /// A byte stream: an extended CONNECT to `uri`, raw bytes once it is 200.
    async fn stream(&self, uri: &str) -> io::Result<ByteStream> {
        if !self.compatible {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "agent fingerprint mismatch: only hello and upgrade are permitted"));
        }
        // An extended CONNECT names its target with a scheme and path.
        let mut request = http::Request::connect(format!("http://agent{uri}")).body(empty()).map_err(invalid)?;
        request.extensions_mut().insert(hyper::ext::Protocol::from_static(BYTE_STREAM));
        let mut response = self.sender.clone().send_request(request).await.map_err(|e| link_error(format!("CONNECT {uri}"), e))?;
        let status = response.status();
        if !status.is_success() {
            return Err(refusal("CONNECT", uri, status, axum::body::Body::new(response.into_body())).await);
        }
        link::upgraded(hyper::upgrade::on(&mut response)).await.map_err(|e| link_error(format!("CONNECT {uri}"), e))
    }
    async fn json<T: serde::de::DeserializeOwned>(&self, method: &str, uri: &str, body: RequestBody) -> io::Result<T> {
        decode(self.send(method, uri, &[("content-type", "application/json".into())], body).await?, method, uri).await
    }
    async fn empty(&self, method: &str, uri: &str, body: RequestBody) -> io::Result<http::Response<axum::body::Body>> {
        let response = self.send(method, uri, &[("content-type", "application/json".into())], body).await?;
        let (parts, body) = response.into_parts();
        body.collect().await.map_err(|e| link_error(format!("{method} {uri}"), e))?;
        Ok(http::Response::from_parts(parts, axum::body::Body::empty()))
    }
}
/// The structured error of a refused request, or one made from its status.
async fn refusal(method: &str, uri: &str, status: http::StatusCode, body: axum::body::Body) -> io::Error {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap_or_default();
    match serde_json::from_slice::<AgentError>(&bytes) {
        Ok(error) => error.into_io(),
        Err(_) => {
            let text = String::from_utf8_lossy(&bytes);
            let message = if text.is_empty() { status.canonical_reason().unwrap_or("refused").to_owned() } else { text.into_owned() };
            AgentError::new("request", format!("{method} {uri}"), ErrorKind::from_status(status.as_u16()), message)
                .with_status(status.as_u16())
                .into_io()
        }
    }
}
/// A reply's JSON body.
async fn decode<T: serde::de::DeserializeOwned>(response: http::Response<axum::body::Body>, method: &str, uri: &str) -> io::Result<T> {
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024).await.map_err(|e| link_error(format!("{method} {uri}"), e))?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{method} {uri}: malformed reply: {e}")))
}
/// A request that sends a blob, or the part of it from `offset` on.
struct Upload {
    method: &'static str,
    uri: String,
    headers: Vec<(&'static str, String)>,
    offset: u64,
}
impl Upload {
    fn creation(sha256: &str, length: Option<u64>, complete: bool) -> io::Result<Self> {
        let mut headers = upload_headers(complete, "application/octet-stream");
        headers.extend(length.map(|length| ("upload-length", length.to_string())));
        Ok(Self { method: "PUT", uri: format!("/blobs/{}", digest(sha256)?), headers, offset: 0 })
    }
    fn append(sha256: &str, offset: u64, complete: bool) -> io::Result<Self> {
        let mut headers = upload_headers(complete, "application/partial-upload");
        headers.push(("upload-offset", offset.to_string()));
        Ok(Self { method: "PATCH", uri: format!("/uploads/{}", digest(sha256)?), headers, offset })
    }
    /// What completes the blob of `length` bytes, given how much of it the agent holds and whether
    /// that is all; None when it is.
    fn rest(sha256: &str, length: u64, held: Option<(u64, bool)>) -> io::Result<Option<Self>> {
        match held {
            Some((_, true)) => Ok(None),
            Some((offset, false)) => Self::append(sha256, offset, true).map(Some),
            None => Self::creation(sha256, Some(length), true).map(Some),
        }
    }
}
/// A sha256 checked before it goes into a URL.
fn digest(sha256: &str) -> io::Result<&str> {
    check_sha256(sha256).map_err(|e| crate::error::context("request", sha256, e))?;
    Ok(sha256)
}
/// The draft version this client implements, and the upload request headers.
const INTEROP_VERSION: &str = "9";
fn upload_headers(complete: bool, content_type: &str) -> Vec<(&'static str, String)> {
    vec![
        ("upload-draft-interop-version", INTEROP_VERSION.to_owned()),
        ("upload-complete", if complete { "?1" } else { "?0" }.to_owned()),
        ("content-type", content_type.to_owned()),
    ]
}
/// An upload's offset and completeness from its headers.
fn progress(response: &http::Response<axum::body::Body>) -> (u64, bool) {
    upload_progress(response.headers())
}
fn upload_progress(headers: &http::HeaderMap) -> (u64, bool) {
    let value = |name| headers.get(name).and_then(|v: &http::HeaderValue| v.to_str().ok());
    (value("upload-offset").and_then(|v| v.parse().ok()).unwrap_or_default(), value("upload-complete") == Some("?1"))
}
fn header(response: &http::Response<axum::body::Body>, name: &str) -> Option<String> {
    response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

/// One vessel per client, on one HTTP/2 connection. A host endpoint stays
/// exclusively claimed until all streams using it close, or until
/// [`Client::retire`]. Controllers in
/// separate processes must allocate separate endpoints; direct
/// multi-controller connections are out of scope.
pub struct Client {
    link: Control,
    hello: Hello,
    expected: String,
    targets: Arc<Targets>,
    driver: tokio::task::AbortHandle,
    /// Becomes true once the connection to the agent has ended.
    closed: tokio::sync::watch::Receiver<bool>,
    /// Counts the [`disk_crossings`](Self::disk_crossings) told.
    crossings: tokio::sync::watch::Sender<u64>,
    /// Follows `/events` and claims outward connections, from the first
    /// host endpoint registered on.
    follower: OnceLock<tokio::task::AbortHandle>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.retire();
        self.driver.abort();
    }
}
/// What [`Client::connect_current`] has seen of the agent, for the error of a
/// deadline that passes. A failed reconnect does not hide which build last
/// answered: an agent rolled back to its old build is unreachable while it
/// restarts, and then still is not the wanted one.
#[derive(Default)]
struct Observed {
    /// The fingerprint in the last hello.
    fingerprint: Option<String>,
    /// How the last attempt since that hello failed.
    failure: Option<String>,
}
impl Observed {
    fn hello(&mut self, hello: &Hello) {
        *self = Self { fingerprint: Some(hello.fingerprint.clone()), failure: None };
    }
}
impl std::fmt::Display for Observed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.fingerprint {
            Some(fingerprint) => write!(f, "last hello fingerprint {fingerprint}")?,
            None => f.write_str("no hello received")?,
        }
        self.failure.iter().try_for_each(|failure| write!(f, "; {failure}"))
    }
}
impl Client {
    /// Connect to a vessel's agent of any release since the upgrade path was
    /// frozen, and bring it to `executable`. Over plain HTTP/1.1 this reads
    /// hello and compares the fingerprint; on a mismatch it uploads and
    /// activates `executable` (the agent drains for up to [`UPGRADE_DRAIN`]
    /// and re-execs), reads hello again on a fresh connection and confirms
    /// the candidate. Then the connection carries on over the current wire.
    /// The factory must open a new connection to the agent on every
    /// invocation. `platform` is the platform the vessel was prepared for and
    /// `executable` the current agent build for it; the caller chose both
    /// from the prepared form, never from the guest. Returns only a
    /// compatible, confirmed client; callers push configuration afterwards.
    /// `executable` may be a packed program (`rigging-packed`): the agent
    /// activates it under its own digest, and the hello awaited is that of the
    /// agent it puts in its place.
    /// Initial transport/hello errors return immediately; only post-upgrade
    /// reconnects retry. The caller must arrange initial provider readiness.
    ///
    /// A hello that reports a platform is checked against `platform`. A
    /// different one fails with [`io::ErrorKind::Unsupported`], pushing
    /// nothing. Agents older than platform reporting send none, so the check
    /// is skipped and the build is pushed.
    pub async fn connect_current<F, Fut>(
        mut open: F,
        platform: &Platform,
        executable: impl Into<Executable<'_>>,
        timeout: std::time::Duration,
    ) -> io::Result<Self>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = io::Result<ByteStream>>,
    {
        let executable = executable.into();
        let build = executable.build().await?;
        if build.length == 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("agent build for platform {platform} is empty")));
        }
        let mut observed = Observed::default();
        let result = tokio::time::timeout(timeout, async {
            let mut path = frozen::UpgradePath::connect(open().await?).await?;
            observed.hello(&path.hello);
            path.check_platform(platform)?;
            let expected = &build.fingerprint;
            // Only the build this host wants is confirmed. Another candidate
            // on probation is replaced below by activating the wanted one,
            // and was never installed.
            if path.hello.fingerprint == *expected {
                if path.hello.probation {
                    path.confirm().await?;
                }
                return path.into_client(expected).await;
            }
            path.put(executable, &build).await?;
            // Activation acknowledgement is advisory: re-exec can close the
            // stream before the response arrives. Only the next hello decides.
            match path.activate(&build.sha256, UPGRADE_DRAIN.min(timeout / 2)).await {
                Ok(activated) if !activated.running.is_empty() => {
                    let running: Vec<_> = activated.running.iter().map(|p| format!("{} ({})", p.id, p.program)).collect();
                    tracing::warn!(running = %running.join(", "), "agent processes outlived the upgrade drain and lost their handles");
                }
                Ok(_) => {}
                // A refusal (no such blob, a digest mismatch) means no re-exec
                // follows; a broken link may be the re-exec itself.
                Err(error) if AgentError::of(&error).is_some() => tracing::warn!(%error, "the agent refused the upgrade activation"),
                Err(error) => tracing::debug!(%error, "no reply to the upgrade activation"),
            }
            drop(path);
            loop {
                match open().await {
                    Ok(stream) => match frozen::UpgradePath::connect(stream).await {
                        Ok(mut path) if path.hello.fingerprint == *expected => {
                            if path.hello.probation {
                                path.confirm().await?;
                            }
                            return path.into_client(expected).await;
                        }
                        Ok(path) => observed.hello(&path.hello),
                        Err(error) => observed.failure = Some(format!("last hello error: {error}")),
                    },
                    Err(error) => observed.failure = Some(format!("last transport error: {error}")),
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await;
        result.map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, format!("agent did not report the current fingerprint after hello/upgrade; {observed}"))
        })?
    }

    /// Connect to the agent a vessel already runs, whichever build it is, for
    /// a host that leaves the choice of agent to another. It never uploads,
    /// activates or confirms a build. An agent for another platform, or one
    /// that speaks no version in [`VERSIONS`], fails with
    /// [`io::ErrorKind::Unsupported`]. `stream` is a fresh connection to the
    /// agent's socket.
    pub async fn connect_running(stream: ByteStream, platform: &Platform) -> io::Result<Self> {
        let path = frozen::UpgradePath::connect(stream).await?;
        path.check_platform(platform)?;
        let spoken = path.hello.spoken();
        if !spoken.is_some_and(|theirs| VERSIONS.overlaps(theirs)) {
            let theirs = spoken.map_or("states no version".into(), |theirs| format!("speaks versions {theirs}"));
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("vessel agent {} {theirs}, and this host speaks {VERSIONS}", path.hello.fingerprint),
            ));
        }
        let running = path.hello.fingerprint.clone();
        path.into_client(&running).await
    }

    /// Low-level connection for explicit hello/upgrade tooling. The host that
    /// decides which agent a vessel runs should use connect_current, so an
    /// older tools pin upgrades automatically; any other, connect_running.
    /// `stream` is a fresh connection to the agent's socket.
    pub async fn connect(stream: ByteStream, expected: impl Into<String>) -> io::Result<Self> {
        let (sender, driver) = link::connect::<RequestBody>(stream).await?;
        let (ended, closed) = tokio::sync::watch::channel(false);
        let abort = driver.abort_handle();
        tokio::spawn(async move {
            let _ = driver.await;
            ended.send_replace(true);
        });
        let mut client = Self {
            link: Control { sender, compatible: false },
            hello: Hello {
                fingerprint: String::new(),
                features: vec![],
                platform: None,
                boot_id: String::new(),
                probation: false,
                versions: None,
            },
            expected: String::new(),
            targets: Targets::new(),
            driver: abort,
            closed,
            crossings: tokio::sync::watch::channel(0).0,
            follower: OnceLock::new(),
        };
        client.hello = client.link.json("GET", "/hello", empty()).await?;
        client.set_expected(expected.into());
        Ok(client)
    }
    /// Claim outward connections from now on. Guest-supplied forward IDs
    /// resolve only in THIS vessel's registry; no path, host or port supplied
    /// by the guest is dialled.
    fn follow(&self) {
        let (link, targets, closed) = (self.link.clone(), self.targets.clone(), self.closed.clone());
        let crossings = self.crossings.clone();
        self.follower.get_or_init(|| tokio::spawn(follow(link, targets, crossings, closed)).abort_handle());
    }
    fn set_expected(&mut self, expected: String) {
        self.link.compatible = self.hello.fingerprint == expected;
        self.expected = expected;
    }
    pub fn hello(&self) -> &Hello {
        &self.hello
    }
    /// Resolves once the connection to the agent has ended, as it does when
    /// the agent process exits or re-execs. A new connection's hello then
    /// tells whether it is another agent process (a new boot ID).
    pub async fn closed(&self) {
        let _ = self.closed.clone().wait_for(|closed| *closed).await;
    }
    pub fn is_compatible(&self) -> bool {
        self.link.compatible
    }
    /// Read hello again; a changed boot ID means the agent restarted.
    pub async fn refresh_hello(&mut self) -> io::Result<&Hello> {
        self.hello = self.link.json("GET", "/hello", empty()).await?;
        self.link.compatible = self.hello.fingerprint == self.expected;
        Ok(&self.hello)
    }

    /// Replace the configuration; returns its new entity tag.
    pub async fn configure(&self, config: Configuration) -> io::Result<String> {
        self.put_configuration(config, None).await
    }
    /// Replace the configuration only if it still has `etag`; a different
    /// tag is refused with 412 (the agent restarted or another host changed it).
    pub async fn configure_if(&self, config: Configuration, etag: &str) -> io::Result<String> {
        self.put_configuration(config, Some(etag)).await
    }
    async fn put_configuration(&self, config: Configuration, etag: Option<&str>) -> io::Result<String> {
        self.check_egress(config.egress.as_ref())?;
        self.put_tagged("/configuration", json_body(&config)?, etag).await
    }
    /// Replace the environment alone; capture is left as it is.
    pub async fn configure_environment(&self, environment: &BTreeMap<String, String>) -> io::Result<String> {
        self.put_tagged("/configuration/environment", json_body(environment)?, None).await
    }
    /// Replace the environment only if it still has `etag`.
    pub async fn configure_environment_if(&self, environment: &BTreeMap<String, String>, etag: &str) -> io::Result<String> {
        self.put_tagged("/configuration/environment", json_body(environment)?, Some(etag)).await
    }
    pub async fn environment(&self) -> io::Result<Tagged<BTreeMap<String, String>>> {
        let response = self.link.send("GET", "/configuration/environment", &[], empty()).await?;
        let etag = header(&response, "etag").unwrap_or_default();
        Ok(Tagged { value: decode(response, "GET", "/configuration/environment").await?, etag })
    }
    /// Replace capture and its trust bundle alone; the environment is kept.
    pub async fn configure_egress(&self, part: &crate::EgressConfiguration) -> io::Result<()> {
        self.check_egress(part.egress.as_ref())?;
        let headers = [("content-type", "application/json".to_owned())];
        self.link.send("PUT", "/configuration/egress", &headers, json_body(part)?).await.map(drop)
    }
    /// Only this client follows captured connections, so it captures only to
    /// an upstream registered on it.
    fn check_egress(&self, egress: Option<&crate::Egress>) -> io::Result<()> {
        if let Some(egress) = egress {
            check_id(&egress.upstream)?;
            if self.targets.get(&egress.upstream).is_none() {
                return Err(crate::error::context(
                    "configuration",
                    &egress.upstream,
                    invalid("egress upstream host endpoint was never registered"),
                ));
            }
        }
        Ok(())
    }
    async fn put_tagged(&self, path: &str, body: RequestBody, etag: Option<&str>) -> io::Result<String> {
        let mut headers = vec![("content-type", "application/json".to_owned())];
        if let Some(etag) = etag {
            headers.push(("if-match", etag.to_owned()));
        }
        let response = self.link.send("PUT", path, &headers, body).await?;
        header(&response, "etag").ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{path} reply lacks an ETag")))
    }
    pub async fn configuration(&self) -> io::Result<Tagged<Configuration>> {
        let response = self.link.send("GET", "/configuration", &[], empty()).await?;
        let etag = header(&response, "etag").unwrap_or_default();
        Ok(Tagged { value: decode(response, "GET", "/configuration").await?, etag })
    }

    /// Start a process and return its handle. Attach to read its output.
    pub async fn spawn(&self, request: Exec) -> io::Result<Process> {
        let info: ProcessInfo = self.link.json("POST", "/processes", json_body(&request)?).await?;
        Ok(Process { link: self.link.clone(), info })
    }
    /// Start a process and read its output from the beginning.
    pub async fn exec(&self, request: Exec) -> io::Result<ExecOutput> {
        self.spawn(request).await?.output().await
    }
    /// Run a process to completion, collecting at most `limit` bytes of each
    /// stream, then forget its handle so the agent holds nothing for it.
    pub async fn run(&self, request: Exec, limit: usize) -> io::Result<(Vec<u8>, Vec<u8>, ExitStatus)> {
        let process = self.spawn(request).await?;
        let collected = process.output().await?.collect(limit).await;
        // Removing kills it when collection stopped early; an exited
        // handle is only forgotten.
        let removed = process.remove().await;
        let collected = collected?;
        removed?;
        Ok(collected)
    }
    /// A process started earlier on this agent, by ID.
    pub async fn process(&self, id: &str) -> io::Result<Process> {
        let info = self.link.json("GET", &format!("/processes/{}", encode_segment(id)), empty()).await?;
        Ok(Process { link: self.link.clone(), info })
    }
    pub async fn processes(&self) -> io::Result<Vec<ProcessInfo>> {
        self.link.json("GET", "/processes", empty()).await
    }
    /// The agent's latest sample of process activity in the vessel.
    pub async fn activity(&self) -> io::Result<crate::Activity> {
        self.link.json("GET", "/activity", empty()).await
    }
    /// The room on the vessel's filesystems, as last read.
    pub async fn disk(&self) -> io::Result<crate::DiskReport> {
        self.link.json("GET", "/disk", empty()).await
    }
    /// Say what to watch and when it is low, until the agent process ends;
    /// the filesystems are read anew for the answer.
    pub async fn watch_disk(&self, watch: &crate::DiskWatch) -> io::Result<crate::DiskReport> {
        self.link.json("PUT", "/disk/watch", json_body(watch)?).await
    }
    /// Changes each time the agent says a filesystem became low on space or
    /// stopped being so; [`disk`](Self::disk) then says which.
    pub fn disk_crossings(&self) -> tokio::sync::watch::Receiver<u64> {
        self.follow();
        self.crossings.subscribe()
    }
    /// The graphics cards the vessel sees, as it sees them now.
    pub async fn devices(&self) -> io::Result<Vec<crate::Device>> {
        self.link.json("GET", "/devices", empty()).await
    }
    /// Start a service under `name` unless it already runs from the same
    /// request; one running from another request is refused.
    pub async fn put_service(&self, name: &str, service: &crate::Service) -> io::Result<crate::ServiceInfo> {
        self.link.json("PUT", &format!("/services/{}", encode_segment(name)), json_body(service)?).await
    }
    /// As [`Self::put_service`], and whether this call started it.
    pub async fn start_service(&self, name: &str, service: &crate::Service) -> io::Result<(bool, crate::ServiceInfo)> {
        let uri = format!("/services/{}", encode_segment(name));
        let response = self.link.send("PUT", &uri, &[("content-type", "application/json".into())], json_body(service)?).await?;
        let started = response.status() == http::StatusCode::CREATED;
        Ok((started, decode(response, "PUT", &uri).await?))
    }
    pub async fn service(&self, name: &str) -> io::Result<crate::ServiceInfo> {
        self.link.json("GET", &format!("/services/{}", encode_segment(name)), empty()).await
    }
    pub async fn services(&self) -> io::Result<Vec<crate::ServiceInfo>> {
        self.link.json("GET", "/services", empty()).await
    }
    /// Stop a service, SIGKILL following SIGTERM after `grace` (at most 60
    /// seconds; the agent's default without one), and forget it.
    pub async fn remove_service(&self, name: &str, grace: Option<std::time::Duration>) -> io::Result<crate::ServiceInfo> {
        let query =
            crate::query::encode(&crate::query::StopQuery { grace_ms: grace.map(|g| u64::try_from(g.as_millis()).unwrap_or(u64::MAX)) })?;
        self.link.json("DELETE", &format!("/services/{}{query}", encode_segment(name)), empty()).await
    }

    /// Stream `content` to `path`, replacing it atomically.
    pub async fn write(&self, path: &Path, content: impl AsyncRead + Send + 'static, options: &FileOptions) -> io::Result<Written> {
        self.write_body(path, streamed(content), options, None).await
    }
    pub async fn write_bytes(&self, path: &Path, content: impl Into<Bytes>, options: &FileOptions) -> io::Result<Written> {
        self.write_body(path, full(content), options, None).await
    }
    /// Stream `content` to `path` only if the file still has `etag` (412
    /// otherwise, also when it is absent); `*` requires only that it exists.
    pub async fn write_if(
        &self,
        path: &Path,
        content: impl AsyncRead + Send + 'static,
        options: &FileOptions,
        etag: &str,
    ) -> io::Result<Written> {
        self.write_body(path, streamed(content), options, Some(etag)).await
    }
    async fn write_body(&self, path: &Path, body: RequestBody, options: &FileOptions, etag: Option<&str>) -> io::Result<Written> {
        let uri = format!("{}{}", route("/files", path)?, WithBlob { options, blob: None }.encode()?);
        let mut headers = vec![("content-type", "application/octet-stream".to_owned())];
        headers.extend(etag.map(|etag| ("if-match", etag.to_owned())));
        decode(self.link.send("PUT", &uri, &headers, body).await?, "PUT", &uri).await
    }
    /// Stream a whole file.
    pub async fn read(&self, path: &Path) -> io::Result<Download> {
        self.download(path, None, None, false).await
    }
    /// Stream `length` bytes from `start`, or to the end without a length.
    /// With `etag`, the read is refused (412) if the file has changed since.
    pub async fn read_range(&self, path: &Path, start: u64, length: Option<u64>, etag: Option<&str>) -> io::Result<Download> {
        let range = match length {
            Some(0) => return Err(invalid("a range must select at least one byte")),
            Some(length) => headers::Range::bytes(start..start + length),
            None => headers::Range::bytes(start..),
        };
        self.download(path, Some(range.map_err(invalid)?), etag, false).await
    }
    /// Stream a file from `start`, then each append as it lands. The download
    /// ends once the path names another file or the file shrinks below what
    /// was sent; a broken connection is an error instead.
    pub async fn follow_file(&self, path: &Path, start: u64, etag: Option<&str>) -> io::Result<Download> {
        self.download(path, Some(headers::Range::bytes(start..).map_err(invalid)?), etag, true).await
    }
    async fn download(&self, path: &Path, range: Option<headers::Range>, etag: Option<&str>, follow: bool) -> io::Result<Download> {
        use headers::HeaderMapExt;
        let uri = format!("{}{}", route("/files", path)?, query(&ReadQuery { follow })?);
        let mut headers = Vec::new();
        if let Some(range) = range {
            let mut map = http::HeaderMap::new();
            map.typed_insert(range);
            headers.extend(map.get(http::header::RANGE).and_then(|v| v.to_str().ok()).map(|v| ("range", v.to_owned())));
        }
        if let Some(etag) = etag {
            headers.push(("if-match", etag.to_owned()));
        }
        let response = self.link.send("GET", &uri, &headers, empty()).await?;
        let length = header(&response, "content-length").and_then(|v| v.parse().ok()).unwrap_or_default();
        let etag = header(&response, "etag").unwrap_or_default();
        let range = response.headers().typed_get::<headers::ContentRange>().and_then(|r| Some((r.bytes_range()?, r.bytes_len()?)));
        let range = range.map(|((start, end), size)| (start, end, size));
        Ok(Download { length, etag, range, body: response.into_body(), received: 0 })
    }
    /// A whole file in memory, refused if it is longer than `limit`.
    pub async fn read_bytes(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        let download = self.read(path).await?;
        if download.length > limit {
            return Err(crate::error::context(
                "file.read",
                path.display(),
                io::Error::new(io::ErrorKind::FileTooLarge, format!("file has {} bytes, more than {limit}", download.length)),
            ));
        }
        download.bytes().await
    }
    /// A file's size and entity tag, without its bytes.
    pub async fn head(&self, path: &Path) -> io::Result<(u64, String)> {
        let uri = route("/files", path)?;
        let response = self.link.send("HEAD", &uri, &[], empty()).await.map_err(|e| head_error(e, "file.read", path))?;
        let length = header(&response, "content-length").and_then(|v| v.parse().ok()).unwrap_or_default();
        Ok((length, header(&response, "etag").unwrap_or_default()))
    }
    pub async fn stat(&self, path: &Path) -> io::Result<Entry> {
        self.link.json("GET", &route("/entries", path)?, empty()).await
    }
    pub async fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
        self.link.json("GET", &route("/dirs", path)?, empty()).await
    }
    /// Remove a file, link or empty directory; `recursive` removes a tree.
    pub async fn remove(&self, path: &Path, recursive: bool) -> io::Result<()> {
        let uri = format!("{}{}", route("/entries", path)?, query(&RemoveQuery { recursive })?);
        self.link.empty("DELETE", &uri, empty()).await.map(drop)
    }
    pub async fn set_attributes(&self, path: &Path, attributes: &Attributes) -> io::Result<Entry> {
        self.link.json("PATCH", &route("/entries", path)?, json_body(attributes)?).await
    }
    /// Create a directory. An existing one is accepted unless `exclusive`.
    pub async fn create_dir(&self, path: &Path, options: &FileOptions) -> io::Result<Entry> {
        self.link.json("PUT", &format!("{}{}", route("/dirs", path)?, query(&DirQuery::from(options))?), empty()).await
    }
    /// Create a symlink at `path` pointing at `target`, atomically replacing
    /// any non-directory there unless `exclusive`.
    pub async fn symlink(&self, path: &Path, target: &Path, options: &FileOptions) -> io::Result<()> {
        let uri = format!("{}{}", route("/links", path)?, query(&LinkQuery::from(options))?);
        self.link.empty("PUT", &uri, json_body(&Link { target: target.into() })?).await.map(drop)
    }
    pub async fn rename(&self, rename: &Rename) -> io::Result<()> {
        self.link.empty("POST", "/renames", json_body(rename)?).await.map(drop)
    }
    /// Stream a tar archive into a new directory at `path`.
    pub async fn unpack(&self, path: &Path, archive: impl AsyncRead + Send + 'static, options: &TreeOptions) -> io::Result<Written> {
        digest(&options.sha256)?;
        let uri = format!("{}{}", route("/trees", path)?, WithBlob { options, blob: None }.encode()?);
        let response = self.link.send("PUT", &uri, &[("content-type", "application/x-tar".into())], streamed(archive)).await?;
        decode(response, "PUT", &uri).await
    }
    /// Unpack a completed upload, named by `options.sha256`, into `path`.
    pub async fn unpack_blob(&self, path: &Path, options: &TreeOptions) -> io::Result<Written> {
        digest(&options.sha256)?;
        let uri = format!("{}{}", route("/trees", path)?, WithBlob { options, blob: Some(options.sha256.clone()) }.encode()?);
        self.link.json("PUT", &uri, empty()).await
    }

    /// Upload `content`, all `length` bytes of the blob named by `sha256`, in
    /// one request. If it is interrupted, [`Client::resume_upload`] continues
    /// from what the agent kept.
    pub async fn upload(&self, sha256: &str, length: u64, content: impl AsyncRead + Send + 'static) -> io::Result<Written> {
        let (size, _) = self.create_upload(sha256, Some(length), content, true).await?;
        Ok(Written { sha256: sha256.into(), size })
    }
    /// Upload creation: start the upload of the blob named by `sha256` with
    /// `content`, declaring its `length` if known. With `complete`, `content`
    /// is the whole blob. Returns the offset reached and whether the upload
    /// is complete (its digest then checked).
    pub async fn create_upload(
        &self,
        sha256: &str,
        length: Option<u64>,
        content: impl AsyncRead + Send + 'static,
        complete: bool,
    ) -> io::Result<(u64, bool)> {
        self.send_upload(&Upload::creation(sha256, length, complete)?, streamed(content)).await
    }
    /// Upload append: continue the upload at exactly `offset` with `content`,
    /// which with `complete` is the rest of the blob.
    pub async fn append_upload(
        &self,
        sha256: &str,
        offset: u64,
        content: impl AsyncRead + Send + 'static,
        complete: bool,
    ) -> io::Result<(u64, bool)> {
        self.send_upload(&Upload::append(sha256, offset, complete)?, streamed(content)).await
    }
    async fn send_upload(&self, upload: &Upload, body: RequestBody) -> io::Result<(u64, bool)> {
        Ok(progress(&self.link.send(upload.method, &upload.uri, &upload.headers, body).await?))
    }
    /// How many bytes of the upload named by `sha256` the agent holds, and
    /// whether it is complete; (0, false) when there is no such upload.
    /// Asking ends any request still appending to it.
    pub async fn upload_offset(&self, sha256: &str) -> io::Result<(u64, bool)> {
        Ok(self.upload_state(sha256).await?.unwrap_or_default())
    }
    async fn upload_state(&self, sha256: &str) -> io::Result<Option<(u64, bool)>> {
        let uri = format!("/uploads/{}", digest(sha256)?);
        match self.link.send("HEAD", &uri, &upload_headers(false, "")[..1], empty()).await {
            Ok(response) => Ok(Some(progress(&response))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(head_error(error, "upload.stat", Path::new(sha256))),
        }
    }
    /// Upload or resume the blob named by `sha256` from a seekable source of
    /// `length` bytes: ask how far the agent got, then send the rest.
    pub async fn resume_upload<R>(&self, sha256: &str, length: u64, mut source: R) -> io::Result<(u64, bool)>
    where
        R: AsyncRead + tokio::io::AsyncSeek + Send + Unpin + 'static,
    {
        use tokio::io::AsyncSeekExt;
        let state = self.upload_state(sha256).await?;
        let Some(upload) = Upload::rest(sha256, length, state)? else { return Ok(state.unwrap_or_default()) };
        source.seek(io::SeekFrom::Start(upload.offset)).await?;
        self.send_upload(&upload, streamed(source)).await
    }
    /// Upload cancellation: discard an incomplete upload.
    pub async fn remove_upload(&self, sha256: &str) -> io::Result<()> {
        self.link.empty("DELETE", &format!("/uploads/{}", digest(sha256)?), empty()).await.map(drop)
    }
    /// Install a completed upload at `path`, as a write of its bytes would.
    pub async fn install_blob(&self, path: &Path, sha256: &str, options: &FileOptions) -> io::Result<Written> {
        let uri = format!("{}{}", route("/files", path)?, WithBlob { options, blob: Some(digest(sha256)?.to_owned()) }.encode()?);
        self.link.json("PUT", &uri, empty()).await
    }
    pub async fn blob_size(&self, sha256: &str) -> io::Result<Option<u64>> {
        match self.link.send("HEAD", &format!("/blobs/{}", digest(sha256)?), &[], empty()).await {
            Ok(response) => Ok(header(&response, "content-length").and_then(|v| v.parse().ok())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(head_error(error, "blob.stat", Path::new(sha256))),
        }
    }
    pub async fn remove_blob(&self, sha256: &str) -> io::Result<()> {
        self.link.empty("DELETE", &format!("/blobs/{}", digest(sha256)?), empty()).await.map(drop)
    }

    /// Fetch the artifact named by `sha256` into the agent's store, from the
    /// first of `fetch.sources` that yields bytes with that digest. A repeat
    /// fetch is answered from the agent's index ([`Origin::Index`]).
    pub async fn fetch_artifact(&self, sha256: &str, fetch: &Fetch) -> io::Result<Fetched> {
        self.link.json("PUT", &format!("/artifacts/{}", digest(sha256)?), json_body(fetch)?).await
    }
    /// As [`Client::fetch_artifact`], pushing `length` bytes from `content`
    /// when the fetch reaches an [`ArtifactSource::Push`] source: the push
    /// resumes whatever is already staged for the digest, and the fetch is
    /// then asked again.
    pub async fn fetch_artifact_or_push<R>(&self, sha256: &str, fetch: &Fetch, length: u64, content: R) -> io::Result<Fetched>
    where
        R: AsyncRead + tokio::io::AsyncSeek + Send + Unpin + 'static,
    {
        match self.fetch_artifact(sha256, fetch).await {
            Err(error) if AgentError::of(&error).is_some_and(|e| e.operation == "artifact.push") => {
                self.resume_upload(sha256, length, content).await?;
                self.fetch_artifact(sha256, fetch).await
            }
            result => result,
        }
    }
    /// The complete store entry for `sha256`.
    pub async fn artifact(&self, sha256: &str) -> io::Result<Artifact> {
        self.link.json("GET", &format!("/artifacts/{}", digest(sha256)?), empty()).await
    }
    pub async fn artifacts(&self) -> io::Result<Vec<Artifact>> {
        self.link.json("GET", "/artifacts", empty()).await
    }
    /// Remove a store entry; refused (409) while a link placed through
    /// [`Client::link_artifact`] still points into it.
    pub async fn remove_artifact(&self, sha256: &str) -> io::Result<()> {
        self.link.empty("DELETE", &format!("/artifacts/{}", digest(sha256)?), empty()).await.map(drop)
    }
    /// Point a symlink at `path` to the store entry for `sha256`, or to
    /// `member` inside it, replacing what is there atomically unless
    /// `exclusive`. The link counts as a use of the entry.
    pub async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path, options: &FileOptions) -> io::Result<()> {
        let uri = format!("{}{}", route(&format!("/artifacts/{}/links", digest(sha256)?), path)?, query(&LinkQuery::from(options))?);
        self.link.empty("PUT", &uri, json_body(&ArtifactLink { member: member.into() })?).await.map(drop)
    }

    /// Try each target from inside the vessel, as the user the agent runs as.
    pub async fn try_destinations(&self, attempt: &crate::Attempt) -> io::Result<crate::Attempts> {
        self.link.json("POST", "/destinations/attempts", json_body(attempt)?).await
    }

    /// Upload then activate. Reconnect afterwards and verify the new hello
    /// fingerprint, then confirm, before using any generation-specific routes.
    pub async fn upgrade(&self, executable: impl Into<Executable<'_>>) -> io::Result<()> {
        let digest = self.put_upgrade(executable.into()).await?;
        self.activate_upgrade(&digest).await
    }
    /// Put the image where activation finds it: a blob, uploaded resumably
    /// and digest-checked, unless the agent already holds it. Agents from
    /// before the blob store (hello without `uploads`, such as those baked
    /// into published tools images) take it whole through `PUT /upgrade`.
    /// That legacy path can go once no published tools image bakes such an
    /// agent.
    async fn put_upgrade(&self, executable: Executable<'_>) -> io::Result<String> {
        let Build { sha256, length, .. } = executable.build().await?;
        if !self.hello.features.iter().any(|feature| feature == "uploads") {
            let headers = [("content-type", "application/octet-stream".to_owned())];
            let response = executable.send_from(0, true, |body| self.link.send("PUT", "/upgrade", &headers, body)).await?;
            response.into_body().collect().await.map_err(|e| link_error("PUT /upgrade", e))?;
        } else if self.blob_size(&sha256).await?.is_none() {
            // An earlier attempt may have left an incomplete upload of this
            // digest, which a fresh upload would be refused over (409 Conflict, "resume it").
            if let Some(upload) = Upload::rest(&sha256, length, self.upload_state(&sha256).await?)? {
                executable.send_from(upload.offset.min(length), false, |body| self.send_upload(&upload, body)).await?;
            }
        }
        Ok(sha256)
    }
    /// Activate the completed upload named by `sha256` as the next agent,
    /// without waiting for running processes.
    pub async fn activate_upgrade(&self, sha256: &str) -> io::Result<()> {
        self.activate_upgrade_draining(sha256, std::time::Duration::ZERO).await.map(drop)
    }
    /// Activate the completed upload named by `sha256` as the next agent. The
    /// agent starts no more processes and waits up to `drain` for its running
    /// ones to exit before it re-execs; the reply names those still running.
    pub async fn activate_upgrade_draining(&self, sha256: &str, drain: std::time::Duration) -> io::Result<Activated> {
        let uri = format!("/upgrade{}", query(&DigestQuery { sha256: digest(sha256)?.to_owned() })?);
        let body = json_body(&Activation { drain_ms: drain.as_millis().try_into().unwrap_or(u64::MAX) })?;
        self.link.json("POST", &uri, body).await
    }
    /// Make the running candidate the installed agent. Until then, the next
    /// ordinary start rolls back to the previous executable.
    pub async fn confirm_upgrade(&self) -> io::Result<()> {
        self.link.empty("POST", "/upgrade/confirm", empty()).await.map(drop)
    }

    /// Reserve a host endpoint for guest connections arriving under `id`.
    /// Registering the same endpoint again is accepted.
    pub fn register_host_endpoint(&self, id: String, endpoint: Endpoint) -> io::Result<()> {
        self.require_compatible()?;
        check_id(&id)?;
        {
            let mut targets = self.targets.live()?;
            if let Some(existing) = targets.by_id.get(&id) {
                if canonical(endpoint)? == existing.endpoint {
                    return Ok(());
                }
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("forward ID {id} already names another host endpoint")));
            }
            targets.by_id.insert(id, Arc::new(claim(endpoint, self.targets.owner)?));
        }
        self.follow();
        Ok(())
    }
    /// As [`Self::register_host_endpoint`], for an endpoint the caller chose
    /// that is not drydock's own: it is not claimed, so other vessels may
    /// reach it too, and a TCP endpoint need not be loopback. It is dialled
    /// as given for each guest connection. Registering it again replaces it.
    pub fn register_shared_host_endpoint(&self, id: String, endpoint: Endpoint) -> io::Result<()> {
        self.require_compatible()?;
        check_id(&id)?;
        if matches!(&endpoint, Endpoint::Tcp(address) if address.port() == 0) {
            return Err(invalid("host endpoint TCP port must be nonzero"));
        }
        self.targets.live()?.by_id.insert(id, Arc::new(unclaimed(endpoint)));
        self.follow();
        Ok(())
    }
    /// Release a host endpoint; live streams keep their claim until they close.
    pub fn release_host_endpoint(&self, id: &str) {
        self.targets.registered.lock().unwrap().by_id.remove(id);
    }
    /// Give up this client's host endpoints for the connection that replaces
    /// it. The endpoints can be claimed again as soon as this returns, whatever
    /// calls still hold this client and however long they take. Its outward
    /// connections end, it claims no more of them, and it registers no more
    /// endpoints. Calls in flight go on.
    pub fn retire(&self) {
        self.targets.retire();
        if let Some(follower) = self.follower.get() {
            follower.abort();
        }
    }
    fn require_compatible(&self) -> io::Result<()> {
        if !self.is_compatible() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "agent fingerprint mismatch: only hello and upgrade are permitted"));
        }
        Ok(())
    }
    /// Create or update a vessel listener whose connections reach `endpoint`.
    /// An identical forward is left as it is, live streams included.
    pub async fn put_outward_forward(&self, forward: OutwardForward, endpoint: Endpoint) -> io::Result<()> {
        self.require_compatible()?;
        check_id(&forward.id)?;
        let registered = self.targets.get(&forward.id);
        // The same endpoint, already registered under this ID, is kept.
        let fresh = match registered {
            Some(existing) if canonical(endpoint.clone())? == existing.endpoint => None,
            _ => Some(self.targets.claim(endpoint)?),
        };
        self.follow();
        let uri = format!("/forwards/outward/{}", encode_segment(&forward.id));
        self.link.empty("PUT", &uri, json_body(&forward)?).await?;
        if let Some(fresh) = fresh {
            self.targets.live()?.by_id.insert(forward.id, fresh);
        }
        Ok(())
    }
    /// As [`Self::put_outward_forward`], to a destination the caller chose
    /// explicitly: it is not claimed, so other vessels may reach it too, and a
    /// TCP destination need not be loopback. The destination is dialled as
    /// given for each vessel connection; it need not exist yet.
    pub async fn put_shared_outward_forward(&self, forward: OutwardForward, destination: Endpoint) -> io::Result<()> {
        self.require_compatible()?;
        check_id(&forward.id)?;
        if matches!(&destination, Endpoint::Tcp(address) if address.port() == 0) {
            return Err(invalid("destination TCP port must be nonzero"));
        }
        self.follow();
        let uri = format!("/forwards/outward/{}", encode_segment(&forward.id));
        self.link.empty("PUT", &uri, json_body(&forward)?).await?;
        self.targets.live()?.by_id.insert(forward.id, Arc::new(unclaimed(destination)));
        Ok(())
    }
    pub async fn outward_forward(&self, id: &str) -> io::Result<OutwardForward> {
        self.link.json("GET", &format!("/forwards/outward/{}", encode_segment(id)), empty()).await
    }
    pub async fn outward_forwards(&self) -> io::Result<Vec<OutwardForward>> {
        self.link.json("GET", "/forwards/outward", empty()).await
    }
    pub async fn remove_outward_forward(&self, id: &str) -> io::Result<()> {
        let original = self.targets.get(id);
        self.link.empty("DELETE", &format!("/forwards/outward/{}", encode_segment(id)), empty()).await?;
        let mut targets = self.targets.registered.lock().unwrap();
        if let Some(original) = original
            && targets.by_id.get(id).is_some_and(|current| Arc::ptr_eq(current, &original))
        {
            targets.by_id.remove(id);
        }
        Ok(())
    }
    /// Create or update a target in the vessel the host can open streams to.
    /// An unchanged target keeps its live streams.
    pub async fn put_inward_forward(&self, forward: InwardForward) -> io::Result<()> {
        let uri = format!("/forwards/inward/{}", encode_segment(&forward.id));
        self.link.empty("PUT", &uri, json_body(&forward)?).await.map(drop)
    }
    pub async fn inward_forward(&self, id: &str) -> io::Result<InwardForward> {
        self.link.json("GET", &format!("/forwards/inward/{}", encode_segment(id)), empty()).await
    }
    pub async fn inward_forwards(&self) -> io::Result<Vec<InwardForward>> {
        self.link.json("GET", "/forwards/inward", empty()).await
    }
    pub async fn remove_inward_forward(&self, id: &str) -> io::Result<()> {
        self.link.empty("DELETE", &format!("/forwards/inward/{}", encode_segment(id)), empty()).await.map(drop)
    }
    /// One byte stream to the inward forward's target. It returns once the
    /// agent has reached the target, or with the agent's reason it could not.
    pub async fn open_inward(&self, id: &str) -> io::Result<ByteStream> {
        self.link.stream(&format!("/forwards/inward/{}/stream", encode_segment(id))).await
    }
}

/// Follow the agent's events until the connection to it ends, claiming each
/// outward connection whose forward has a registered host endpoint. A
/// connection with none is left for the agent to close at its deadline. An
/// ended connection never comes back: whoever still holds its client, nothing
/// more is asked of the agent.
async fn follow(
    link: Control,
    targets: Arc<Targets>,
    crossings: tokio::sync::watch::Sender<u64>,
    mut closed: tokio::sync::watch::Receiver<bool>,
) {
    use tokio::io::AsyncBufReadExt;
    let mut cursor: Option<String> = None;
    let mut streams = JoinSet::new();
    loop {
        let uri = match &cursor {
            Some(cursor) => format!("/events{}", query(&crate::events::Since { since: Some(cursor.clone()) }).unwrap_or_default()),
            None => "/events".to_owned(),
        };
        match link.send("GET", &uri, &[], empty()).await {
            Ok(response) => {
                use futures_util::TryStreamExt;
                let body = TryStreamExt::map_err(response.into_body().into_data_stream(), io::Error::other);
                let mut lines = tokio_util::io::StreamReader::new(body).lines();
                loop {
                    tokio::select! {
                        Some(_) = streams.join_next(), if !streams.is_empty() => {}
                        line = lines.next_line() => {
                            let line = match line {
                                Ok(Some(line)) => line,
                                Ok(None) => break,
                                Err(error) => {
                                    tracing::warn!(%error, "agent events ended");
                                    break;
                                }
                            };
                            let record: crate::events::Record = match serde_json::from_str(&line) {
                                Ok(record) => record,
                                Err(error) => {
                                    tracing::warn!(%error, "unreadable agent event");
                                    continue;
                                }
                            };
                            cursor = Some(record.cursor);
                            if let crate::events::Event::ForwardFailed { forward, reason } = &record.event {
                                tracing::warn!(forward = %forward, %reason, "agent reports a forward failed");
                            }
                            if let crate::events::Event::DiskSpace { .. } = &record.event {
                                crossings.send_modify(|told| *told += 1);
                            }
                            if let crate::events::Event::OutwardConnection { forward, connection } = record.event {
                                let target = targets.get(&forward);
                                let Some(target) = target else {
                                    // Left for the agent to close at its claim deadline.
                                    tracing::debug!(forward = %forward, connection, "no host endpoint registered for this outward connection");
                                    continue;
                                };
                                let link = link.clone();
                                streams.spawn(async move {
                                    let uri = format!("/forwards/outward/{}/connections/{connection}", encode_segment(&forward));
                                    let result = match link.stream(&uri).await {
                                        Ok(stream) => splice(stream, &target).await,
                                        // A replayed announcement of a connection already claimed or closed.
                                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                            tracing::debug!(%error, forward = %forward, connection, "outward connection already gone");
                                            return;
                                        }
                                        Err(error) => Err(error),
                                    };
                                    if let Err(error) = result {
                                        tracing::warn!(%error, forward = %forward, connection, "outward connection failed");
                                    }
                                });
                            }
                        }
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "agent events unavailable"),
        }
        tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => break,
            () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
        }
    }
    // The outward connections pass on what had already arrived for them.
    while streams.join_next().await.is_some() {}
}
/// Splice a claimed outward connection to the forward's host endpoint. A
/// destination that cannot be reached closes the connection at once rather
/// than leaving it to the deadline.
async fn splice(mut stream: ByteStream, target: &Claim) -> io::Result<()> {
    let mut destination = target.endpoint.connect_marked(false).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut destination).await?;
    Ok(())
}
/// HEAD replies carry no body, so a refusal has only its status.
fn head_error(error: io::Error, operation: &str, subject: &Path) -> io::Error {
    match AgentError::of(&error) {
        Some(agent) if agent.operation == "request" => {
            let mut agent = agent.clone();
            agent.operation = operation.into();
            agent.subject = subject.display().to_string();
            agent.into_io()
        }
        _ => error,
    }
}

/// A streamed file read.
pub struct Download {
    /// Bytes in this reply: the whole file, or the requested range; 0 when
    /// following.
    pub length: u64,
    pub etag: String,
    /// For a ranged read: first and last byte, and the file's size.
    pub range: Option<(u64, u64, u64)>,
    body: axum::body::Body,
    received: u64,
}
impl Download {
    /// The next chunk, or None at the end. A reply shorter than its length is
    /// an UnexpectedEof error.
    pub async fn chunk(&mut self) -> io::Result<Option<Bytes>> {
        loop {
            match self.body.frame().await {
                Some(Ok(frame)) => {
                    // Any body may carry an empty frame; one without a length ends with one.
                    if let Ok(data) = frame.into_data()
                        && !data.is_empty()
                    {
                        self.received += data.len() as u64;
                        return Ok(Some(data));
                    }
                }
                Some(Err(error)) => return Err(link_error("file download", error)),
                None if self.received < self.length => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("download ended after {} of {} bytes", self.received, self.length),
                    ));
                }
                None => return Ok(None),
            }
        }
    }
    pub async fn bytes(mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.length.min(64 * 1024 * 1024) as usize);
        while let Some(chunk) = self.chunk().await? {
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
    /// Copy the download to a writer, holding one chunk at a time.
    pub async fn copy_to(mut self, writer: &mut (impl tokio::io::AsyncWrite + Unpin)) -> io::Result<u64> {
        use tokio::io::AsyncWriteExt;
        let mut total = 0;
        while let Some(chunk) = self.chunk().await? {
            writer.write_all(&chunk).await?;
            total += chunk.len() as u64;
        }
        writer.flush().await?;
        Ok(total)
    }
}

/// A process on the agent. Dropping the handle leaves the process running.
pub struct Process {
    link: Control,
    info: ProcessInfo,
}
impl Process {
    pub fn id(&self) -> &str {
        &self.info.id
    }
    pub fn pid(&self) -> u32 {
        self.info.pid
    }
    fn uri(&self, tail: &str) -> String {
        format!("/processes/{}{tail}", encode_segment(&self.info.id))
    }
    pub async fn info(&self) -> io::Result<ProcessInfo> {
        self.link.json("GET", &self.uri(""), empty()).await
    }
    /// Read output from the beginning of what the agent still holds.
    pub async fn output(&self) -> io::Result<ExecOutput> {
        self.attach(0, 0).await
    }
    /// Become the process's reader, skipping bytes already received. A later
    /// attach takes over; this reader then ends with UnexpectedEof.
    pub async fn attach(&self, stdout: u64, stderr: u64) -> io::Result<ExecOutput> {
        let response =
            self.link.send("GET", &self.uri(&format!("/output{}", query(&AttachQuery { stdout, stderr })?)), &[], empty()).await?;
        Ok(ExecOutput::new(self.info.id.clone(), response.into_body(), [stdout, stderr]))
    }
    /// Stream `input` to stdin and close it. The process must have been
    /// started with `stdin: true`.
    pub async fn write_stdin(&self, input: impl AsyncRead + Send + 'static) -> io::Result<()> {
        self.link.send("PUT", &self.uri("/stdin"), &[("content-type", "application/octet-stream".into())], streamed(input)).await.map(drop)
    }
    pub async fn write_stdin_bytes(&self, input: impl Into<Bytes>) -> io::Result<()> {
        self.link.send("PUT", &self.uri("/stdin"), &[("content-type", "application/octet-stream".into())], full(input)).await.map(drop)
    }
    /// Send a signal to the process group.
    pub async fn signal(&self, signal: i32) -> io::Result<()> {
        self.link.empty("POST", &self.uri("/signals"), json_body(&crate::Signal { signal })?).await.map(drop)
    }
    pub async fn kill(&self) -> io::Result<()> {
        self.signal(SIGKILL).await
    }
    /// Kill the process group if it is running and forget the handle.
    pub async fn remove(self) -> io::Result<()> {
        self.link.empty("DELETE", &self.uri(""), empty()).await.map(drop)
    }
}

/// A process's framed output: stdout and stderr chunks in the order the agent
/// read them, then the exit status.
pub struct ExecOutput {
    id: String,
    frames: tokio_util::codec::FramedRead<
        tokio_util::io::StreamReader<futures_util::stream::BoxStream<'static, io::Result<Bytes>>, Bytes>,
        tokio_util::codec::LengthDelimitedCodec,
    >,
    offsets: [u64; 2],
    seen_exit: bool,
}
impl ExecOutput {
    fn new(id: String, body: axum::body::Body, offsets: [u64; 2]) -> Self {
        use futures_util::{StreamExt, TryStreamExt};
        let context = format!("process {id} output");
        let bytes = TryStreamExt::map_err(body.into_data_stream(), move |e| link_error(context.clone(), e)).boxed();
        let frames = tokio_util::codec::FramedRead::new(tokio_util::io::StreamReader::new(bytes), crate::frames::codec());
        Self { id, frames, offsets, seen_exit: false }
    }
    pub fn process_id(&self) -> &str {
        &self.id
    }
    /// Bytes received so far on stdout and stderr, including any the agent
    /// reported skipping; pass them to [`Process::attach`] to resume.
    pub fn offsets(&self) -> (u64, u64) {
        (self.offsets[0], self.offsets[1])
    }
    pub async fn next(&mut self) -> io::Result<Option<ExecEvent>> {
        if self.seen_exit {
            return Ok(None);
        }
        use futures_util::StreamExt;
        let frame = match self.frames.next().await {
            Some(Ok(frame)) => Frame::decode(frame.freeze())?,
            // The codec's report of a stream that ended inside a frame; the
            // truncation test (`exec_requires_exit_at_truncation_boundaries`)
            // fails if tokio-util ever words it differently.
            Some(Err(error)) if error.kind() == io::ErrorKind::Other && error.to_string() == "bytes remaining on stream" => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("process {} output ended mid-frame", self.id)));
            }
            Some(Err(error)) => return Err(error),
            None => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("process {} output ended without an exit", self.id))),
        };
        Ok(Some(match frame {
            Frame::Output { stderr, offset, bytes } => {
                self.offsets[stderr as usize] = offset + bytes.len() as u64;
                if stderr { ExecEvent::Stderr(bytes) } else { ExecEvent::Stdout(bytes) }
            }
            Frame::Exit(status) => {
                self.seen_exit = true;
                ExecEvent::Exit(status)
            }
        }))
    }
    /// Collect everything to the exit status, refusing more than `limit`
    /// bytes on either stream.
    pub async fn collect(mut self, limit: usize) -> io::Result<(Vec<u8>, Vec<u8>, ExitStatus)> {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        while let Some(event) = self.next().await? {
            let (buffer, bytes) = match event {
                ExecEvent::Stdout(bytes) => (&mut stdout, bytes),
                ExecEvent::Stderr(bytes) => (&mut stderr, bytes),
                ExecEvent::Exit(status) => return Ok((stdout, stderr, status)),
            };
            if buffer.len() + bytes.len() > limit {
                return Err(io::Error::new(io::ErrorKind::FileTooLarge, format!("process {} output exceeds {limit} bytes", self.id)));
            }
            buffer.extend_from_slice(&bytes);
        }
        unreachable!("next returns the exit before None")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A vessel's agent is gone while a call elsewhere still holds its client. Its
    // events are asked for no more: the ended connection answers nothing again.
    #[tokio::test(start_paused = true)]
    async fn an_ended_connection_is_followed_no_more_however_long_its_client_is_held() {
        use axum::routing::get;
        let asked = Arc::new(tokio::sync::Notify::new());
        let events = asked.clone();
        let hello = Hello {
            fingerprint: "test".into(),
            features: vec![],
            platform: None,
            boot_id: "boot".into(),
            probation: false,
            versions: None,
        };
        let router = axum::Router::new().route("/hello", get(|| async move { axum::Json(hello) })).route(
            "/events",
            get(|| async move {
                events.notify_one();
                axum::body::Body::from_stream(futures_util::stream::pending::<io::Result<Bytes>>())
            }),
        );
        let (near, far) = tokio::io::duplex(64 * 1024);
        let agent = tokio::spawn(link::serve(Box::new(far), router));
        let client = Client::connect(Box::new(near), "test").await.unwrap();
        client.register_shared_host_endpoint("api".into(), Endpoint::Tcp(([127, 0, 0, 1], 9).into())).unwrap();
        asked.notified().await;
        assert!(!client.follower.get().unwrap().is_finished());

        agent.abort();
        client.closed().await;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        assert!(client.follower.get().unwrap().is_finished(), "a gone agent is still asked for its events");
    }

    // HTTP-body boundary fake: truncate a valid stream at every drawn byte.
    // Only a stream containing a complete exit frame may end successfully.
    #[hegel::test]
    fn exec_requires_exit_at_truncation_boundaries(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let frames = [
            Frame::Output { stderr: false, offset: 0, bytes: Bytes::from_static(&[0, 128, 255]) },
            Frame::Output { stderr: true, offset: 0, bytes: Bytes::from_static(b"err") },
            Frame::Exit(ExitStatus { code: Some(0), signal: None, timed_out: false }),
        ];
        let events = [
            ExecEvent::Stdout(Bytes::from_static(&[0, 128, 255])),
            ExecEvent::Stderr(Bytes::from_static(b"err")),
            ExecEvent::Exit(ExitStatus { code: Some(0), signal: None, timed_out: false }),
        ];
        let encoded: Vec<Vec<u8>> = frames.iter().map(|f| f.encode().to_vec()).collect();
        let bytes: Vec<u8> = encoded.concat();
        let cut = tc.draw(gs::integers::<usize>().min_value(0).max_value(bytes.len()));
        let mut ends = 0;
        let expected_events = encoded
            .iter()
            .take_while(|frame| {
                ends += frame.len();
                ends <= cut
            })
            .count();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut output = ExecOutput::new("1".into(), axum::body::Body::from(bytes[..cut].to_vec()), [0, 0]);
            let mut received = Vec::new();
            let failed = loop {
                match output.next().await {
                    Ok(Some(event)) => received.push(event),
                    Ok(None) => break false,
                    Err(error) => {
                        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
                        break true;
                    }
                }
            };
            assert_eq!(received, events[..expected_events]);
            assert_eq!(failed, cut < bytes.len(), "EOF before Exit must be an error");
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod claim_tests {
    use super::*;
    // A removed Unix pathname no longer names a listening endpoint. Retaining
    // its claim must not make a different, newly created socket look shared
    // when the filesystem recycles an inode while old stream claims still live.
    #[test]
    fn removed_unix_sockets_do_not_claim_recycled_inodes() {
        let dir = tempfile::tempdir().unwrap();
        let mut retained = Vec::new();
        for index in 0..256 {
            let path = dir.path().join(format!("endpoint-{index}"));
            let socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
            retained.push(claim(Endpoint::Unix(path.clone()), 1).unwrap());
            drop(socket);
            std::fs::remove_file(path).unwrap();
        }
    }
}
