//! OpenSSH transport for Tender control and independent raw stream channels.
//!
//! The remote server publishes ordinary endpoints, without owning their
//! processes. SSH authenticates the account; the signed handshake independently
//! authenticates both Tender instances. ProxyJump and account selection remain
//! in the operator's SSH configuration. The client reaches its first instance
//! through a [`Dial`], so an SSH route is one among others, and
//! authenticated relays carry a caller onward to hosts it cannot dial.

#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    fmt::{self, Display, Formatter},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use muster::Unsigned;
use rand_core::{OsRng, RngCore};
#[cfg(unix)]
use rigging_ssh::UnixForward;
use rigging_ssh::{OpenSsh, RemoteCommand, SshSession, Target, validate_host_key};
use rigging_stream::local::{self, LocalListener};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{Mutex as AsyncMutex, Semaphore, mpsc, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};

#[cfg(unix)]
use crate::paths::MAX_SOCKET_PATH;
use crate::{
    Binding, BindingState, ByteStream, Dial, Error, Fingerprint, Incoming, Lease, PublicKey, Publication, PublicationId, PublishRequest,
    Published, Router, Session, Tender, UnavailableReason, Watch,
    api::{PeerRoute, PinnedSsh},
    bridge::{Bridge, BridgeError},
    links::{Arrival, Links},
    memory::MemoryTender,
    protection::{Carried, HostKey},
    runtime::{Clock, FileStore},
    until,
};

pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONTROL: usize = 64 * 1024;
const MAX_CHANNELS: usize = 256;
/// How the far side's shell runs Tender when a route does not say. A command
/// over SSH does not get a login shell's PATH, so this adds where
/// `fleet-install` puts `tender`.
pub(crate) const FAR_TENDER: &str = r#"env PATH="$PATH:$HOME/.local/bin" tender"#;
/// `ssh`'s own exit status when it failed, rather than the command.
const SSH_FAILED: i32 = 255;
/// Bounds a relay chain, so a routing loop between relays fails promptly.
pub(crate) const MAX_RELAY_HOPS: u8 = 8;
/// A Binding listener's name, its number in hex.
#[cfg(unix)]
const MAX_BINDING_NAME: usize = 16;
/// A lost watch, or a publisher whose host refused an accept, first retries
/// after this, doubling to [`RETRY_LONGEST`].
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_LONGEST: Duration = Duration::from_secs(8);

/// Persist this key independently of SSH keys, account names, and routes.
#[derive(Clone)]
pub struct Identity(SigningKey);

impl Identity {
    pub fn from_secret(bytes: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&bytes))
    }

    pub fn generate() -> Self {
        Self(SigningKey::generate(&mut OsRng))
    }

    /// Create once, with user-only permissions. Never replace an unreadable or
    /// malformed key: replacement would silently change the instance identity.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        let identity = Self::generate();
        match Self::install_key(path, |file| std::io::Write::write_all(file, &identity.0.to_bytes())) {
            Ok(()) => Ok(identity),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let metadata = std::fs::symlink_metadata(path)?;
                if !metadata.is_file() {
                    return Err(io::Error::other("Tender key must be a regular file"));
                }
                #[cfg(unix)]
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::other("Tender key must be a user-only regular file"));
                }
                let bytes: [u8; 32] = std::fs::read(path)?.try_into().map_err(|_| io::Error::other("invalid Tender instance key"))?;
                Ok(Self(SigningKey::from_bytes(&bytes)))
            }
            Err(error) => Err(error),
        }
    }

    // Install only after a complete, synced write; injected writer models filesystem failure.
    fn install_key(path: &Path, write: impl FnOnce(&mut std::fs::File) -> io::Result<()>) -> io::Result<()> {
        let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        write(temporary.as_file_mut())?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path).map_err(|error| error.error)?;
        // Windows cannot open a directory to sync it.
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub fn fingerprint(&self) -> Fingerprint {
        fingerprint(&self.0.verifying_key().to_bytes())
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey::from_bytes(&self.0.verifying_key().to_bytes())
    }

    /// Signs what [`Unsigned::of_device`] read. A DSSE message starts with `DSSEv1`, which none of
    /// Tender's own do, so this signature stands for nothing between Tenders.
    pub(crate) fn sign_device(&self, draft: &Unsigned) -> [u8; 64] {
        self.0.sign(&draft.message()).to_bytes()
    }
}

fn fingerprint(key: &[u8; 32]) -> Fingerprint {
    Fingerprint(Sha256::digest(key).iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) async fn write_control<T: Serialize>(stream: &mut (impl AsyncWrite + Unpin), value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > MAX_CONTROL {
        return Err(io::Error::other("control frame too large"));
    }
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await
}

pub(crate) async fn read_control<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let length = stream.read_u32().await? as usize;
    if length > MAX_CONTROL {
        return Err(io::Error::other("control frame too large"));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

#[derive(Serialize, Deserialize)]
struct Challenge {
    key: [u8; 32],
    nonce: [u8; 32],
    signature: Vec<u8>,
}

fn nonce() -> [u8; 32] {
    #[cfg(test)]
    if let Some(nonce) = tests::FIXED_NONCES.with_borrow_mut(|fixed| fixed.pop_front()) {
        return nonce;
    }
    let mut nonce = [0; 32];
    OsRng.fill_bytes(&mut nonce);
    nonce
}

fn transcript(client_nonce: &[u8; 32], server_nonce: &[u8; 32], server_key: &[u8; 32]) -> Vec<u8> {
    [b"tender-ssh-v1".as_slice(), client_nonce, server_nonce, server_key].concat()
}

pub(crate) async fn client_handshake(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    identity: &Identity,
    pin: &Fingerprint,
) -> Result<(), Error> {
    let nonce = nonce();
    write_control(stream, &nonce).await.map_err(|_| Error::Unavailable)?;
    let challenge: Challenge = read_control(stream).await.map_err(|_| Error::Unavailable)?;
    if &fingerprint(&challenge.key) != pin {
        return Err(Error::IdentityMismatch);
    }
    let proof = transcript(&nonce, &challenge.nonce, &challenge.key);
    let key = VerifyingKey::from_bytes(&challenge.key).map_err(|_| Error::IdentityMismatch)?;
    let signature = Signature::from_slice(&challenge.signature).map_err(|_| Error::IdentityMismatch)?;
    key.verify(&proof, &signature).map_err(|_| Error::IdentityMismatch)?;
    let reply = Challenge {
        key: identity.0.verifying_key().to_bytes(),
        nonce,
        signature: identity.0.sign(&[b"caller".as_slice(), &proof].concat()).to_bytes().to_vec(),
    };
    write_control(stream, &reply).await.map_err(|_| Error::Unavailable)
}

async fn server_handshake(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), identity: &Identity) -> io::Result<Session> {
    let client_nonce = read_control(stream).await?;
    let nonce = nonce();
    let key = identity.0.verifying_key().to_bytes();
    let proof = transcript(&client_nonce, &nonce, &key);
    write_control(stream, &Challenge { key, nonce, signature: identity.0.sign(&proof).to_bytes().to_vec() }).await?;
    let reply: Challenge = read_control(stream).await?;
    let caller = VerifyingKey::from_bytes(&reply.key).map_err(io::Error::other)?;
    let signature = Signature::from_slice(&reply.signature).map_err(io::Error::other)?;
    caller.verify(&[b"caller".as_slice(), &proof].concat(), &signature).map_err(io::Error::other)?;
    Ok(Session { caller: fingerprint(&reply.key), pinned_host: identity.fingerprint(), via: None })
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Publish(PublishRequest),
    Accept(Lease),
    Browse,
    Watch,
    Connect(PublicationId),
    Bind(PublicationId),
    Disconnect(Lease),
    Withdraw(Lease),
    /// Carry the stream to `host`. The requester authenticated as itself; once
    /// the stream opens, the original caller authenticates end to end.
    Relay {
        host: Fingerprint,
        hops: u8,
    },
    /// Hold this stream as a link (`crate::links`): after `Open` both ends
    /// write link frames on it.
    Link,
    /// The stream the end that accepted a link asked its dialer for with this
    /// token. After `Open` the requester serves it, and the end that asked
    /// is the client.
    Adopt(u64),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Response {
    Lease(Lease),
    Publications(Vec<Publication>),
    Binding(Binding),
    Open,
    /// An `Accept` opened: the caller and its relay, as the host
    /// authenticated them. Raw bytes follow, as after `Open`.
    Accepted {
        caller: Fingerprint,
        via: Option<Fingerprint>,
    },
    Done,
    Error(Error),
}

type Registrations = Arc<Mutex<BTreeMap<(PublicationId, u64), Arc<Registration>>>>;

struct Registration {
    lease: Lease,
    incoming: AsyncMutex<mpsc::UnboundedReceiver<Incoming>>,
}

/// A host-side listener. Its policy controls are the slice-1 host authority;
/// incoming callers are constructed from verified keys, never wire assertions.
pub struct Server {
    pub policy: MemoryTender,
    identity: Identity,
    task: JoinHandle<()>,
    /// The socket this server removes when it stops; a pipe goes by itself.
    #[cfg(unix)]
    path: Option<PathBuf>,
    router: Relays,
    links: Links,
    incoming: mpsc::UnboundedSender<Arrival>,
    /// Closes once nothing holds the authority's store any more; none when
    /// the authority was supplied.
    store: Option<watch::Receiver<()>>,
}

type Relays = Arc<Mutex<Option<Arc<dyn Router>>>>;

/// Buffers each direction of an in-process stream, as a socket buffer would.
const IN_PROCESS_BUFFER: usize = 64 * 1024;

/// Dials a server within this process, whichever instance is named: each
/// stream is one end of an in-memory pipe whose other end the server accepts.
struct InProcess(mpsc::UnboundedSender<Arrival>);

#[async_trait]
impl Dial for InProcess {
    async fn dial(&self, _: &Fingerprint) -> io::Result<ByteStream> {
        let (near, far) = tokio::io::duplex(IN_PROCESS_BUFFER);
        self.0.send((Box::new(far), None)).map_err(|_| io::Error::from(io::ErrorKind::ConnectionRefused))?;
        Ok(Box::new(near))
    }
}

/// The listener's next connection, or none ever without a listener.
async fn accept(listener: Option<&mut LocalListener>) -> io::Result<ByteStream> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}

impl Server {
    /// Host a durable Tender authority. The private state directory owns both
    /// the independently persisted instance key and versioned policy store.
    pub fn open(path: PathBuf, directory: &Path, clock: Arc<dyn Clock>) -> io::Result<Self> {
        let identity = Identity::load_or_create(&directory.join("identity"))?;
        let store = Arc::new(FileStore::new(directory.join("authority.json"))?);
        let held = store.held();
        let policy = MemoryTender::hosted(identity.fingerprint(), clock, store)?;
        // The exclusive policy-store lock is held before stale socket recovery.
        // A live listener or any non-socket path is never removed. A pipe goes
        // with its process, so on Windows nothing is left to recover.
        #[cfg(unix)]
        {
            let parent = path.parent().ok_or_else(|| io::Error::other("listener needs a private parent directory"))?;
            if std::fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("Tender listener parent directory must be user-only"));
            }
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_socket() => match std::os::unix::net::UnixStream::connect(&path) {
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => std::fs::remove_file(&path)?,
                    _ => return Err(io::Error::other("Tender control socket is already in use")),
                },
                Ok(_) => return Err(io::Error::other("Tender control path is not a socket")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let mut server = Self::bind(path, identity, policy)?;
        server.store = Some(held);
        Ok(server)
    }

    /// Bind an explicitly supplied authority, primarily for adapter rigs. This
    /// does not upgrade a manual-clock policy; use [`Self::open`] for deployment.
    pub fn bind(path: PathBuf, identity: Identity, policy: MemoryTender) -> io::Result<Self> {
        if identity.fingerprint() != policy.host() {
            return Err(io::Error::other("policy host does not match instance key"));
        }
        #[cfg(unix)]
        {
            let parent = path.parent().ok_or_else(|| io::Error::other("listener needs a private parent directory"))?;
            if std::fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("Tender listener parent directory must be user-only"));
            }
        }
        let listener = LocalListener::bind(&path)?;
        Ok(Self::start(identity, policy, Some(listener), Some(path)))
    }

    /// Serve an authority with no listener, reached only through
    /// [`Self::dialer`] and its links: the in-memory byte transport.
    pub fn in_process(identity: Identity, policy: MemoryTender) -> io::Result<Self> {
        if identity.fingerprint() != policy.host() {
            return Err(io::Error::other("policy host does not match instance key"));
        }
        Ok(Self::start(identity, policy, None, None))
    }

    fn start(identity: Identity, policy: MemoryTender, listener: Option<LocalListener>, path: Option<PathBuf>) -> Self {
        let registrations: Registrations = Arc::new(Mutex::new(BTreeMap::new()));
        let authority = policy.clone();
        let own = identity.clone();
        let router: Relays = Arc::new(Mutex::new(None));
        let relays = router.clone();
        let (incoming, mut streams) = mpsc::unbounded_channel::<Arrival>();
        let links = Links::new(identity.clone(), incoming.clone());
        let held = links.clone();
        let task = tokio::spawn(async move {
            // A local, so that it goes before the authority: who may open the
            // store may bind the listener.
            let mut listener = listener;
            let permits = Arc::new(Semaphore::new(MAX_CHANNELS));
            // Registrations end with their leases: on a lease change, and at the
            // earliest expiry, whose read of the authority also retires the
            // expired publication and tells its watchers.
            let mut lease_changes = authority.lease_changes();
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let expiry = authority.until_expiry(None);
                let (stream, carried): Arrival = tokio::select! {
                    accepted = accept(listener.as_mut()) => {
                        let Ok(stream) = accepted else { break };
                        (stream, None)
                    }
                    // In-process streams, and those this instance opened back
                    // over a link for the end that accepted it.
                    stream = streams.recv() => {
                        let Some(stream) = stream else { break };
                        stream
                    }
                    _ = connections.join_next(), if !connections.is_empty() => continue,
                    _ = lease_changes.changed() => {
                        registrations.lock().expect("registrations lock").retain(|_, registration| authority.lease_active(&registration.lease));
                        continue
                    }
                    () = until(expiry) => {
                        registrations.lock().expect("registrations lock").retain(|_, registration| authority.lease_active(&registration.lease));
                        continue
                    }
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    tracing::debug!(max_channels = MAX_CHANNELS, "Tender channel admission limit reached");
                    continue;
                };
                let links = held.clone();
                let policy = authority.clone();
                let identity = identity.clone();
                let registrations = registrations.clone();
                let router = relays.lock().expect("router lock").clone();
                connections.spawn(async move {
                    let _permit = permit;
                    let _ = serve(stream, carried, identity, policy, registrations, router, links).await;
                });
            }
        });
        #[cfg(not(unix))]
        let _ = path;
        Self {
            policy,
            identity: own,
            task,
            #[cfg(unix)]
            path,
            router,
            links,
            incoming,
            store: None,
        }
    }

    /// Closes once the store this server opened is let go, by the server and
    /// by every task it leaves unwinding.
    pub(crate) fn store(&self) -> Option<watch::Receiver<()>> {
        self.store.clone()
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Opens streams to this server from within the process, whatever
    /// instance is named, as its listener would accept them.
    pub fn dialer(&self) -> Arc<dyn Dial> {
        Arc::new(InProcess(self.incoming.clone()))
    }

    /// This instance's links and the routes learned over them. Relays follow
    /// these routes unless [`Self::route_relays`] supplies others.
    pub fn links(&self) -> &Links {
        &self.links
    }

    /// Forward relay requests for other hosts along the hosting application's
    /// routes instead of the learned ones. Established relayed streams keep
    /// the route they opened on.
    pub fn route_relays(&self, router: Arc<dyn Router>) {
        *self.router.lock().expect("router lock") = Some(router);
    }

    /// Publish an already-running ordinary Local Endpoint. Neither publication
    /// nor forwarding starts, cleans, or otherwise manages that service.
    pub async fn publish_endpoint(&self, session: &Session, request: PublishRequest, endpoint: PathBuf) -> Result<Lease, Error> {
        let mut published = self.policy.publish(session, request).await?;
        let lease = published.lease.clone();
        let authority = self.policy.clone();
        let session = session.clone();
        tokio::spawn(async move {
            while let Some(Incoming { mut stream, .. }) = published.incoming.recv().await {
                let endpoint = endpoint.clone();
                let authority = authority.clone();
                let session = session.clone();
                let lease = published.lease.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(mut service)) = timeout(OPEN_TIMEOUT, local::connect(&endpoint)).await {
                        let _ = tokio::io::copy_bidirectional(&mut stream, &mut service).await;
                    } else {
                        // A forward listener alone is not endpoint health. Keep
                        // the identity reserved, close streams, and report loss.
                        let _ = authority.disconnect(&session, &lease).await;
                    }
                });
            }
        });
        Ok(lease)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
        self.links.retain(|_| false);
        let _ = self.policy.restart();
        #[cfg(unix)]
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

async fn serve(
    mut stream: ByteStream,
    carried: Option<Carried>,
    identity: Identity,
    policy: MemoryTender,
    registrations: Registrations,
    router: Option<Arc<dyn Router>>,
    links: Links,
) -> io::Result<()> {
    let (session, request) = timeout(OPEN_TIMEOUT, async {
        let session = server_handshake(&mut stream, &identity).await?;
        let request = read_control(&mut stream).await?;
        Ok::<_, io::Error>((session, request))
    })
    .await
    .map_err(io::Error::other)??;
    let (session, request) = match request {
        Request::Relay { host, .. } if host == identity.fingerprint() => {
            if let Err(error) = policy.check_intermediary(&session) {
                return write_control(&mut stream, &Response::Error(error)).await;
            }
            write_control(&mut stream, &Response::Open).await?;
            // The relay is recorded from its own handshake; the caller cannot
            // assert it, and cannot nest another relay inside this one.
            let (caller, request) = timeout(OPEN_TIMEOUT, async {
                let caller = server_handshake(&mut stream, &identity).await?;
                let request = read_control(&mut stream).await?;
                Ok::<_, io::Error>((caller, request))
            })
            .await
            .map_err(io::Error::other)??;
            if matches!(request, Request::Relay { .. }) {
                return write_control(&mut stream, &Response::Error(Error::UntrustedIntermediary)).await;
            }
            (Session { via: Some(session.caller), ..caller }, request)
        }
        Request::Relay { host, hops } => {
            let router = router.unwrap_or_else(|| Arc::new(links.clone()));
            return forward(stream, &identity, &policy, router, &session, host, hops).await;
        }
        request => (session, request),
    };
    let response = match request {
        Request::Publish(request) => match policy.publish(&session, request).await {
            Ok(published) => {
                let lease = published.lease;
                registrations.lock().expect("registrations lock").insert(
                    (lease.id.clone(), lease.generation),
                    Arc::new(Registration { lease: lease.clone(), incoming: AsyncMutex::new(published.incoming) }),
                );
                // Cleanup also runs when the client cancels before receiving
                // its lease response: a failed acknowledgement cannot orphan it.
                let control = async {
                    write_control(&mut stream, &Response::Lease(lease.clone())).await?;
                    let mut byte = [0];
                    // The lease ends on a change of the authority's leases or at its expiry.
                    let mut lease_changes = policy.lease_changes();
                    while policy.lease_active(&lease) {
                        let expiry = policy.until_expiry(Some(&lease));
                        tokio::select! {
                            result = stream.read(&mut byte) => { result?; break }
                            _ = lease_changes.changed() => {}
                            () = until(expiry) => {}
                        }
                    }
                    Ok::<_, io::Error>(())
                }
                .await;
                let _ = policy.disconnect(&session, &lease).await;
                registrations.lock().expect("registrations lock").remove(&(lease.id.clone(), lease.generation));
                return control;
            }
            Err(error) => Response::Error(error),
        },
        Request::Browse => match policy.browse(&session).await {
            Ok(publications) => Response::Publications(publications),
            Err(error) => Response::Error(error),
        },
        Request::Watch => match policy.watch(&session).await {
            Ok(mut watch) => {
                let mut byte = [0];
                loop {
                    tokio::select! {
                        publications = watch.recv() => {
                            let Some(publications) = publications else { break };
                            write_control(&mut stream, &Response::Publications(publications)).await?;
                        }
                        _ = stream.read(&mut byte) => break,
                    }
                }
                return Ok(());
            }
            Err(error) => Response::Error(error),
        },
        Request::Bind(id) => match policy.bind(&session, &id).await {
            Ok(binding) => Response::Binding(binding),
            Err(error) => Response::Error(error),
        },
        Request::Connect(id) => match policy.connect_over(&session, &id, carried).await {
            Ok(mut service) => {
                write_control(&mut stream, &Response::Open).await?;
                tokio::io::copy_bidirectional(&mut stream, &mut service).await?;
                return Ok(());
            }
            Err(error) => Response::Error(error),
        },
        Request::Accept(lease) => {
            let registration = registrations.lock().expect("registrations lock").get(&(lease.id.clone(), lease.generation)).cloned();
            match registration {
                Some(registration) if registration.lease == lease && lease.publisher == session.caller => {
                    let mut byte = [0];
                    // A duplicate accept must observe its own cancellation
                    // while waiting for the incumbent's receiver lock.
                    let mut incoming = tokio::select! {
                        incoming = registration.incoming.lock() => incoming,
                        _ = stream.read(&mut byte) => return Ok(()),
                    };
                    // The held Publish control channel owns publisher lifetime.
                    tokio::select! {
                        service = incoming.recv() => {
                            match service {
                                Some(Incoming { caller, via, stream: mut service, .. }) => {
                                    drop(incoming);
                                    write_control(&mut stream, &Response::Accepted { caller, via }).await?;
                                    tokio::io::copy_bidirectional(&mut stream, &mut service).await?;
                                    return Ok(());
                                }
                                None => Response::Error(Error::Unavailable),
                            }
                        }
                        _ = stream.read(&mut byte) => {
                        let _ = policy.disconnect(&session, &lease).await;
                        registrations.lock().expect("registrations lock").remove(&(lease.id.clone(), lease.generation));
                        return Ok(());
                    },
                    }
                }
                _ => Response::Error(Error::Denied),
            }
        }
        Request::Disconnect(lease) => match policy.disconnect(&session, &lease).await {
            Ok(()) => {
                registrations.lock().expect("registrations lock").remove(&(lease.id.clone(), lease.generation));
                Response::Done
            }
            Err(error) => Response::Error(error),
        },
        Request::Withdraw(lease) => match policy.withdraw(&session, &lease).await {
            Ok(()) => {
                registrations.lock().expect("registrations lock").remove(&(lease.id.clone(), lease.generation));
                Response::Done
            }
            Err(error) => Response::Error(error),
        },
        Request::Relay { .. } => Response::Error(Error::UntrustedIntermediary),
        // A link joins two instances directly: neither request may arrive through a relay.
        Request::Link | Request::Adopt(_) if session.via.is_some() => Response::Error(Error::Denied),
        // Admitted as a relay admits its upstream: the caller may connect here.
        Request::Link => match policy.check_forward(&session) {
            Ok(()) => {
                write_control(&mut stream, &Response::Open).await?;
                links.accept(session.caller, stream);
                return Ok(());
            }
            Err(error) => Response::Error(error),
        },
        Request::Adopt(token) => match links.adopt(&session.caller, token) {
            Some(waiting) => {
                write_control(&mut stream, &Response::Open).await?;
                let _ = waiting.send(stream);
                return Ok(());
            }
            None => Response::Error(Error::Denied),
        },
    };
    write_control(&mut stream, &response).await
}

/// Relay one stream toward `host`, authenticating to the next instance as this
/// one. After `Open` the stream is a byte splice: the caller's handshake and
/// every later byte pass through unread. Like a direct connect, an open splice
/// has no idle bound and holds one channel permit until either side closes;
/// idle policy belongs to the hosting application. Refusals reach the caller
/// unchanged, but a hop that stalls surfaces as the caller's own `Deadline`.
async fn forward(
    mut upstream: impl AsyncRead + AsyncWrite + Unpin,
    identity: &Identity,
    policy: &MemoryTender,
    router: Arc<dyn Router>,
    session: &Session,
    host: Fingerprint,
    hops: u8,
) -> io::Result<()> {
    let opened = async {
        policy.check_forward(session)?;
        let remaining = hops.checked_sub(1).ok_or(Error::Unavailable)?;
        let hop = router.next_hop(&host).ok_or(Error::Unavailable)?;
        if hop == identity.fingerprint() {
            return Err(Error::Unavailable);
        }
        timeout(OPEN_TIMEOUT, async {
            let mut downstream = router.dial(&hop).await.map_err(|_| Error::Unavailable)?;
            client_handshake(&mut downstream, identity, &hop).await?;
            write_control(&mut downstream, &Request::Relay { host, hops: remaining }).await.map_err(|_| Error::Unavailable)?;
            match read_control(&mut downstream).await.map_err(|_| Error::Unavailable)? {
                Response::Open => Ok(downstream),
                Response::Error(error) => Err(error),
                _ => Err(Error::Unavailable),
            }
        })
        .await
        .map_err(|_| Error::Deadline)?
    }
    .await;
    // A failed open drops the downstream stream, with any partial handshake,
    // and reports only the classified error upstream. Once spliced, a transport
    // error ends this connection's task and closes both sides; there is no
    // channel left on which to report it.
    match opened {
        Ok(mut downstream) => {
            write_control(&mut upstream, &Response::Open).await?;
            tokio::io::copy_bidirectional(&mut upstream, &mut downstream).await?;
            Ok(())
        }
        Err(error) => write_control(&mut upstream, &Response::Error(error)).await,
    }
}

/// Whether a route can be dialed at all, before anything keeps it.
pub fn check_route(route: &PeerRoute) -> Result<(), String> {
    match (&route.ssh, &route.pinned, &route.socket) {
        (Some(destination), pinned, _) => {
            if let Some(pinned) = pinned {
                validate_host_key(&pinned.host_key).map_err(|error| error.to_string())?;
                // The daemon would read it against its own directory.
                if pinned.identity_file.is_relative() {
                    return Err("the route's SSH key must be an absolute path".into());
                }
            }
            target(destination, pinned.as_ref()).map(|_| ())
        }
        (None, None, Some(_)) => Ok(()),
        (None, Some(_), _) => Err("a route's SSH key needs an SSH destination".into()),
        (None, None, None) => Err("a route names a socket or an SSH destination".into()),
    }
}

/// What a route's SSH destination means: with a key of its own, a
/// `user@host[:port]` that depends on nothing in the person's ssh_config;
/// without, a destination that ssh_config may define.
pub fn target(destination: &str, pinned: Option<&PinnedSsh>) -> Result<Target, String> {
    let Some(PinnedSsh { identity_file, host_key }) = pinned else {
        return Ok(Target::Ambient { destination: destination.to_owned() });
    };
    let invalid = || format!("{destination:?}: a route with its own key names its destination as user@host or user@host:port");
    let (user, address) = destination.split_once('@').ok_or_else(invalid)?;
    let (host, port) = match address.strip_prefix('[').and_then(|address| address.split_once(']')) {
        Some((host, "")) => (host, "22"),
        Some((host, port)) => (host, port.strip_prefix(':').ok_or_else(invalid)?),
        // A bare IPv6 address is all host.
        None if address.matches(':').count() > 1 => (address, "22"),
        None => address.split_once(':').unwrap_or((address, "22")),
    };
    let port = port.parse().ok().filter(|port| *port != 0).ok_or_else(invalid)?;
    if user.is_empty() || host.is_empty() {
        return Err(invalid());
    }
    Ok(Target::Pinned {
        host: host.to_owned(),
        port,
        user: user.to_owned(),
        host_key: host_key.clone(),
        identity_file: identity_file.clone(),
    })
}

/// SSH to `target`, and how it accepts the machine there.
fn carried(target: &Target) -> Carried {
    Carried::ssh(match target {
        Target::Ambient { .. } => HostKey::SshConfig,
        Target::Pinned { .. } => HostKey::Pinned,
    })
}

/// Dials the Tender instance on an SSH destination's machine: one `ssh`
/// running `tender bridge` there carries every stream. An ordinary login runs
/// the command; a restricted key forces its own, whatever is asked for. Losing
/// SSH ends the streams it carries, which is how a link over it learns of the
/// loss, and dropping this ends SSH.
pub struct SshDial {
    bridge: Bridge,
    carried: Carried,
}

/// Why [`SshDial::start`] failed.
#[derive(Debug)]
pub enum SshDialError {
    /// SSH reached the machine, and the command there was no `tender bridge`:
    /// it is missing, or older than the bridge.
    NoBridge(String),
    Failed(String),
}

impl Display for SshDialError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBridge(reason) => write!(f, "`tender bridge` did not run there: {reason}"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl SshDial {
    /// The target and `tender`, how the far side's shell runs it, are trusted
    /// operator configuration, not publisher input. `None` is `tender` on the
    /// far account's PATH, or where the fleet's installer puts it.
    pub async fn start(target: Target, tender: Option<&str>) -> Result<Self, SshDialError> {
        let failed = |error: io::Error| SshDialError::Failed(error.to_string());
        let carried = carried(&target);
        let command = format!("{} bridge", tender.unwrap_or(FAR_TENDER));
        let command = RemoteCommand::start(target, &command, OPEN_TIMEOUT).await.map_err(failed)?;
        let mut command = BufReader::new(command);
        // ssh bounds its own connecting; this also bounds a far side that
        // accepts and then says nothing.
        match timeout(OPEN_TIMEOUT * 2, Bridge::greeted(&mut command)).await {
            Err(_) => Err(SshDialError::Failed("the far side did not answer in time".into())),
            Ok(Ok(())) => Bridge::over(command).await.map(|bridge| Self { bridge, carried }).map_err(failed),
            Ok(Err(BridgeError::Refused(reason))) => Err(SshDialError::Failed(reason)),
            Ok(Err(BridgeError::Io(error))) => Err(failed(error)),
            Ok(Err(BridgeError::Silent)) => match timeout(OPEN_TIMEOUT, command.get_mut().ended()).await {
                Ok(Ok((status, stderr))) if status.code().is_some_and(|code| code != SSH_FAILED) => {
                    Err(SshDialError::NoBridge(if stderr.is_empty() { status.to_string() } else { stderr }))
                }
                Ok(Ok((status, stderr))) => Err(SshDialError::Failed(if stderr.is_empty() { status.to_string() } else { stderr })),
                Ok(Err(error)) => Err(failed(error)),
                Err(_) => Err(SshDialError::Failed("the far side closed its output and did not end".into())),
            },
        }
    }
}

#[async_trait]
impl Dial for SshDial {
    async fn dial(&self, instance: &Fingerprint) -> io::Result<ByteStream> {
        self.bridge.dial(instance).await
    }

    fn carried(&self) -> Option<Carried> {
        Some(self.carried.clone())
    }
}

/// SHIM: how instances older than `tender bridge` are reached, for the roll
/// that brings it: a stream-local forward to the far peer socket, or on
/// Windows, whose OpenSSH holds no master to forward through, an `ssh -W` for
/// each stream. Its removal is
/// flotilla-org/flotilla#5377.
pub struct ForwardDial {
    // Fields drop in order: cancel the forward before its session closes.
    #[cfg(unix)]
    forward: Box<dyn UnixForward>,
    #[cfg(windows)]
    remote: PathBuf,
    #[cfg_attr(unix, allow(dead_code))]
    session: OpenSsh,
    carried: Carried,
}

impl ForwardDial {
    /// The target is trusted operator configuration, not publisher input.
    pub async fn start(target: Target, remote: &Path) -> io::Result<Self> {
        let carried = carried(&target);
        let session = OpenSsh::connect(target, OPEN_TIMEOUT).await?;
        #[cfg(unix)]
        return Ok(Self { forward: session.forward_unix(remote).await?, session, carried });
        #[cfg(windows)]
        return Ok(Self { remote: remote.to_owned(), session, carried });
    }
}

#[async_trait]
impl Dial for ForwardDial {
    async fn dial(&self, _: &Fingerprint) -> io::Result<ByteStream> {
        #[cfg(unix)]
        return local::connect(self.forward.local_path()).await;
        #[cfg(windows)]
        return self.session.open_unix(&self.remote).await;
    }

    fn carried(&self) -> Option<Carried> {
        Some(self.carried.clone())
    }
}

type BindingMap = BTreeMap<(Fingerprint, PublicationId), Arc<LocalBinding>>;
type Bindings = Arc<Mutex<BindingMap>>;

/// Dials one Local Endpoint whichever instance is named, such as a host's own
/// Tender listener. A single path cannot
/// reach a distinct relay: a session naming one in `via` fails as
/// `IdentityMismatch` when the host answers instead.
pub struct LocalDial(pub PathBuf);

#[async_trait]
impl Dial for LocalDial {
    async fn dial(&self, _: &Fingerprint) -> io::Result<ByteStream> {
        local::connect(&self.0).await
    }

    fn carried(&self) -> Option<Carried> {
        Some(Carried::local())
    }
}

/// Remote Tender operations over an established route. Credentials are
/// explicit; accepting an arbitrary Session never lets a caller forge a key.
#[derive(Clone)]
pub struct SshTender {
    route: Arc<Mutex<Arc<dyn Dial>>>,
    /// Told when the route is replaced, so a lost watch retries on it at once.
    route_changes: Arc<watch::Sender<()>>,
    credentials: Arc<BTreeMap<Fingerprint, Identity>>,
    pin: Fingerprint,
    bindings: Bindings,
    names: Arc<BindingNames>,
    snapshots: Arc<Mutex<BTreeMap<Fingerprint, Vec<Publication>>>>,
}

/// A Binding's listener is authorised as the caller that bound it, so each
/// caller identity has its own; every local client of that caller shares it.
/// It lives as long as its adapter: an unavailable, withdrawn or revoked
/// publication keeps its Local Endpoint, which closes each fresh connection
/// promptly.
struct LocalBinding {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl Drop for LocalBinding {
    fn drop(&mut self) {
        self.task.abort();
        // A pipe ends with the listener's handles; a socket's file stays.
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Names this adapter's Binding listeners, one number after another: in a
/// private directory on Unix, and below a random pipe-name prefix of its own
/// on Windows.
struct BindingNames {
    #[cfg(unix)]
    directory: tempfile::TempDir,
    #[cfg(windows)]
    prefix: String,
    next: AtomicU64,
}

impl BindingNames {
    fn new() -> io::Result<Self> {
        #[cfg(unix)]
        let names = Self { directory: binding_directory(&std::env::temp_dir())?, next: AtomicU64::new(0) };
        #[cfg(windows)]
        let names = {
            let mut random = [0; 8];
            OsRng.fill_bytes(&mut random);
            let random: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            Self { prefix: format!(r"\\.\pipe\tender-bind-{random}"), next: AtomicU64::new(0) }
        };
        Ok(names)
    }

    fn next(&self) -> PathBuf {
        let name = format!("{:x}", self.next.fetch_add(1, Ordering::Relaxed));
        #[cfg(unix)]
        return self.directory.path().join(name);
        #[cfg(windows)]
        return PathBuf::from(format!(r"{}\{name}", self.prefix));
    }
}

/// A private directory whose Binding listeners all fit in a socket path. A
/// temporary directory too deep for that, as macOS's can be, gives way to `/tmp`.
#[cfg(unix)]
fn binding_directory(temporary: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("tender-").permissions(std::fs::Permissions::from_mode(0o700));
    // `<base>/tender-XXXXXX/<name>`
    let fits = |base: &Path| base.as_os_str().len() + "/tender-XXXXXX/".len() + MAX_BINDING_NAME <= MAX_SOCKET_PATH;
    builder.tempdir_in(if fits(temporary) { temporary } else { Path::new("/tmp") })
}

impl SshTender {
    /// Dial one Local Endpoint. It reaches only the pinned host, never a relay
    /// a session names in `via`; use [`Self::with_dial`] for relayed sessions.
    pub fn new(route: PathBuf, pin: Fingerprint, identities: Vec<Identity>) -> io::Result<Self> {
        Self::with_dial(Arc::new(LocalDial(route)), pin, identities)
    }

    /// Each operation dials a fresh stream to its first instance: the pinned
    /// host, or the relay a session names in `via`.
    pub fn with_dial(dial: Arc<dyn Dial>, pin: Fingerprint, identities: Vec<Identity>) -> io::Result<Self> {
        Ok(Self {
            snapshots: Arc::new(Mutex::new(BTreeMap::new())),
            route: Arc::new(Mutex::new(dial)),
            route_changes: Arc::new(watch::channel(()).0),
            credentials: Arc::new(identities.into_iter().map(|identity| (identity.fingerprint(), identity)).collect()),
            pin,
            bindings: Arc::new(Mutex::new(BTreeMap::new())),
            names: Arc::new(BindingNames::new()?),
        })
    }

    /// Recovery affects only fresh connections. Existing sockets are never
    /// transferred to this route and no buffered application bytes are replayed.
    pub fn replace_route(&self, route: PathBuf) {
        self.replace_dial(Arc::new(LocalDial(route)));
    }

    /// As [`Self::replace_route`], for any dialer.
    pub fn replace_dial(&self, dial: Arc<dyn Dial>) {
        *self.route.lock().expect("route lock") = dial;
        self.route_changes.send_replace(());
    }

    async fn request(&self, session: &Session, request: Request) -> Result<ByteStream, Error> {
        if session.pinned_host != self.pin {
            return Err(Error::IdentityMismatch);
        }
        let identity = self.credentials.get(&session.caller).ok_or(Error::Denied)?;
        let dial = self.route.lock().expect("route lock").clone();
        timeout(OPEN_TIMEOUT, async {
            let mut stream = dial.dial(session.via.as_ref().unwrap_or(&self.pin)).await.map_err(|_| Error::Unavailable)?;
            if let Some(relay) = &session.via {
                // The caller pins its chosen relay before trusting it with the
                // stream; the host independently decides whether to accept it.
                client_handshake(&mut stream, identity, relay).await?;
                write_control(&mut stream, &Request::Relay { host: self.pin.clone(), hops: MAX_RELAY_HOPS })
                    .await
                    .map_err(|_| Error::Unavailable)?;
                match read_control(&mut stream).await.map_err(|_| Error::Unavailable)? {
                    Response::Open => {}
                    Response::Error(error) => return Err(error),
                    _ => return Err(Error::Unavailable),
                }
            }
            client_handshake(&mut stream, identity, &self.pin).await?;
            write_control(&mut stream, &request).await.map_err(|_| Error::Unavailable)?;
            Ok(stream)
        })
        .await
        .map_err(|_| Error::Deadline)?
    }

    /// Like [`Tender::watch`], but the receiver closes when the control stream
    /// does, instead of reconnecting: the caller learns the route failed and
    /// restores it, perhaps through a new forward, before subscribing again.
    pub async fn subscribe(&self, session: &Session) -> Result<Watch, Error> {
        let mut stream = self.request(session, Request::Watch).await?;
        let first = timeout(OPEN_TIMEOUT, read_control(&mut stream)).await.map_err(|_| Error::Deadline)?.map_err(|_| Error::Unavailable)?;
        let first = match first {
            Response::Publications(publications) => publications,
            Response::Error(error) => return Err(error),
            _ => return Err(Error::Unavailable),
        };
        let (sender, receiver) = mpsc::unbounded_channel();
        sender.send(first).expect("new watch receiver");
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = sender.closed() => break,
                    response = read_control(&mut stream) => match response {
                        Ok(Response::Publications(publications)) => if sender.send(publications).is_err() { break },
                        _ => break,
                    },
                }
            }
        });
        Ok(receiver)
    }

    async fn reply(&self, session: &Session, request: Request) -> Result<Response, Error> {
        let mut stream = self.request(session, request).await?;
        let response =
            timeout(OPEN_TIMEOUT, read_control(&mut stream)).await.map_err(|_| Error::Deadline)?.map_err(|_| Error::Unavailable)?;
        match response {
            Response::Error(error) => Err(error),
            response => Ok(response),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum RetryPause {
    Elapsed,
    Cancelled,
}

async fn pause_publisher_retry(
    sender: &mpsc::UnboundedSender<Incoming>,
    registration: &mut (impl AsyncRead + Unpin),
    delay: Duration,
) -> RetryPause {
    let mut byte = [0];
    tokio::select! {
        _ = sender.closed() => RetryPause::Cancelled,
        _ = registration.read(&mut byte) => RetryPause::Cancelled,
        _ = sleep(delay) => RetryPause::Elapsed,
    }
}

#[async_trait]
impl Tender for SshTender {
    async fn publish(&self, session: &Session, request: PublishRequest) -> Result<Published, Error> {
        let mut registration_stream = self.request(session, Request::Publish(request)).await?;
        let response = timeout(OPEN_TIMEOUT, read_control(&mut registration_stream))
            .await
            .map_err(|_| Error::Deadline)?
            .map_err(|_| Error::Unavailable)?;
        let lease = match response {
            Response::Lease(lease) => lease,
            Response::Error(error) => return Err(error),
            _ => return Err(Error::Unavailable),
        };
        let (sender, incoming) = mpsc::unbounded_channel();
        let adapter = self.clone();
        let session = session.clone();
        let held_lease = lease.clone();
        tokio::spawn(async move {
            let mut byte = [0];
            let mut retry_delay = RETRY_FIRST;
            'publisher: loop {
                let accept = async {
                    let mut stream = adapter.request(&session, Request::Accept(held_lease.clone())).await?;
                    match read_control(&mut stream).await.map_err(|_| Error::Unavailable)? {
                        Response::Accepted { caller, via } => Ok(Incoming { caller, via, carried: None, stream }),
                        Response::Error(error) => Err(error),
                        _ => Err(Error::Unavailable),
                    }
                };
                tokio::select! {
                    _ = sender.closed() => break,
                    _ = registration_stream.read(&mut byte) => break,
                    stream = accept => {
                        match stream {
                            Ok(stream) => {
                                retry_delay = RETRY_FIRST;
                                if sender.send(stream).is_err() { break }
                            }
                            Err(Error::Unavailable | Error::Deadline) => {
                                // Backoff cannot delay lease loss or owner cancellation.
                                if pause_publisher_retry(&sender, &mut registration_stream, retry_delay).await == RetryPause::Cancelled {
                                    break 'publisher;
                                }
                                retry_delay = (retry_delay * 2).min(RETRY_LONGEST);
                            },
                            Err(_) => break,
                        }
                    }
                }
            }
            drop(registration_stream);
            let _ = adapter.disconnect(&session, &held_lease).await;
        });
        Ok(Published { lease, incoming })
    }

    async fn browse(&self, session: &Session) -> Result<Vec<Publication>, Error> {
        match self.reply(session, Request::Browse).await {
            Ok(Response::Publications(publications)) => {
                self.snapshots.lock().expect("snapshots lock").insert(session.caller.clone(), publications.clone());
                Ok(publications)
            }
            Err(Error::Unavailable) => {
                let snapshots = self.snapshots.lock().expect("snapshots lock");
                let mut remembered = snapshots.get(&session.caller).cloned().ok_or(Error::Unavailable)?;
                for publication in &mut remembered {
                    if publication.availability == crate::Availability::Available {
                        publication.availability = crate::Availability::Unavailable;
                    }
                }
                Ok(remembered)
            }
            Err(error) => Err(error),
            _ => Err(Error::Unavailable),
        }
    }

    async fn watch(&self, session: &Session) -> Result<Watch, Error> {
        let mut stream = self.request(session, Request::Watch).await?;
        let first = timeout(OPEN_TIMEOUT, read_control(&mut stream)).await.map_err(|_| Error::Deadline)?.map_err(|_| Error::Unavailable)?;
        let Response::Publications(first) = first else {
            return match first {
                Response::Error(error) => Err(error),
                _ => Err(Error::Unavailable),
            };
        };
        self.snapshots.lock().expect("snapshots lock").insert(session.caller.clone(), first.clone());
        let (sender, receiver) = mpsc::unbounded_channel();
        sender.send(first.clone()).expect("new watch receiver");
        let adapter = self.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let mut remembered = first;
            let mut routes = adapter.route_changes.subscribe();
            loop {
                tokio::select! {
                    _ = sender.closed() => break,
                    response = read_control(&mut stream) => {
                        match response {
                            Ok(Response::Publications(publications)) => {
                                adapter.snapshots.lock().expect("snapshots lock").insert(session.caller.clone(), publications.clone());
                                remembered = publications.clone();
                                if sender.send(publications).is_err() { break }
                            }
                            _ => {
                                for publication in &mut remembered {
                                    if publication.availability == crate::Availability::Available {
                                        publication.availability = crate::Availability::Unavailable;
                                    }
                                }
                                if sender.send(remembered.clone()).is_err() { break }
                                // The host cannot tell this client it is back, so
                                // the route is probed with backoff, and at once when
                                // it is replaced.
                                let mut delay = RETRY_FIRST;
                                loop {
                                    tokio::select! {
                                        _ = sender.closed() => return,
                                        _ = routes.changed() => {}
                                        _ = sleep(delay) => {}
                                    }
                                    // Marks the current route seen, so only a replacement
                                    // during this attempt wakes the next one early.
                                    routes.borrow_and_update();
                                    delay = (delay * 2).min(RETRY_LONGEST);
                                    match adapter.request(&session, Request::Watch).await {
                                        Ok(reconnected) => { stream = reconnected; break }
                                        Err(Error::IdentityMismatch | Error::Denied | Error::UntrustedIntermediary) => return,
                                        Err(_) => {}
                                    }
                                }
                            },
                        }
                    }
                }
            }
        });
        Ok(receiver)
    }

    async fn connect(&self, session: &Session, id: &PublicationId) -> Result<ByteStream, Error> {
        let mut stream = self.request(session, Request::Connect(id.clone())).await?;
        match timeout(OPEN_TIMEOUT, read_control(&mut stream)).await.map_err(|_| Error::Deadline)?.map_err(|_| Error::Unavailable)? {
            Response::Open => Ok(stream),
            Response::Error(error) => Err(error),
            _ => Err(Error::Unavailable),
        }
    }

    async fn bind(&self, session: &Session, id: &PublicationId) -> Result<Binding, Error> {
        let key = (session.caller.clone(), id.clone());
        let existing = self.bindings.lock().expect("bindings lock").get(&key).map(|binding| binding.path.clone());
        let state = match self.reply(session, Request::Bind(id.clone())).await {
            Ok(Response::Binding(binding)) => binding.state,
            Ok(_) => return Err(Error::Unavailable),
            Err(Error::Unavailable | Error::Deadline) if existing.is_some() => {
                BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, route: None }
            }
            // The host forgets who bound what when it restarts; this adapter
            // still holds the Binding, so losing admission is a revocation.
            Err(Error::Denied) if existing.is_some() => BindingState::Revoked,
            Err(error) => return Err(error),
        };
        let path = match existing {
            Some(path) => path,
            None => {
                let path = self.names.next();
                let mut listener = LocalListener::bind(&path).map_err(|_| Error::Unavailable)?;
                // Avoid a reference cycle between the adapter and its owned task.
                let adapter = Self { bindings: Arc::new(Mutex::new(BTreeMap::new())), ..self.clone() };
                let session = session.clone();
                let bound = id.clone();
                let task = tokio::spawn(async move {
                    let mut streams = tokio::task::JoinSet::new();
                    loop {
                        tokio::select! {
                            accepted = listener.accept() => {
                                let Ok(mut local) = accepted else { break };
                                let adapter = adapter.clone();
                                let session = session.clone();
                                let id = bound.clone();
                                streams.spawn(async move {
                                    if let Ok(mut remote) = adapter.connect(&session, &id).await {
                                        let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                                    }
                                });
                            }
                            _ = streams.join_next(), if !streams.is_empty() => {}
                        }
                    }
                });
                self.bindings.lock().expect("bindings lock").insert(key, Arc::new(LocalBinding { path: path.clone(), task }));
                path
            }
        };
        Ok(Binding { publication: id.clone(), local_endpoint: path.to_string_lossy().into_owned(), state })
    }

    async fn open_binding(&self, session: &Session, binding: &Binding) -> Result<ByteStream, Error> {
        // The explicit interface preserves classified errors; ordinary socket
        // clients instead observe close, without injected diagnostic bytes.
        self.connect(session, &binding.publication).await
    }

    async fn disconnect(&self, session: &Session, lease: &Lease) -> Result<(), Error> {
        match self.reply(session, Request::Disconnect(lease.clone())).await? {
            Response::Done => Ok(()),
            _ => Err(Error::Unavailable),
        }
    }

    async fn withdraw(&self, session: &Session, lease: &Lease) -> Result<(), Error> {
        match self.reply(session, Request::Withdraw(lease.clone())).await? {
            Response::Done => Ok(()),
            _ => Err(Error::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::fs;
    use std::{
        cell::RefCell,
        collections::{BTreeSet, VecDeque},
        io::Write,
    };

    use tempfile::{TempDir, tempdir};
    use tokio::{io::duplex, spawn, time::Instant};

    use super::*;
    use crate::{Availability, Grant, Label, Route, Scope, Unnamed};

    thread_local! {
        /// What [`nonce`] gives before it turns to random ones.
        pub(super) static FIXED_NONCES: RefCell<VecDeque<[u8; 32]>> = const { RefCell::new(VecDeque::new()) };
    }

    /// What Tender sends for each message: its name, its length in hex, and its JSON.
    const RECORDED: &str = include_str!("../tests/fixtures/peer-protocol.txt");

    /// Reads whole frames until `stream` ends, and passes them on to `to`.
    async fn recorded(mut stream: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) -> Vec<String> {
        let mut frames = Vec::new();
        while let Ok(length) = stream.read_u32().await {
            let mut body = vec![0; length as usize];
            stream.read_exact(&mut body).await.expect("a whole frame");
            to.write_u32(length).await.expect("pass on");
            to.write_all(&body).await.expect("pass on");
            frames.push(format!("{length:08x} {}", String::from_utf8(body).expect("JSON")));
        }
        frames
    }

    async fn frame(value: &impl Serialize) -> String {
        let (mut near, far) = duplex(64 * 1024);
        write_control(&mut near, value).await.expect("written");
        drop(near);
        recorded(far, tokio::io::sink()).await.remove(0)
    }

    // The bytes two Tenders exchange, with fixed keys and nonces, are those recorded before the
    // protocol had a crate of its own: daemons of any age must go on reading each other.
    #[tokio::test]
    async fn what_is_sent_is_what_was_recorded() {
        let (host, caller) = (Identity::from_secret([1; 32]), Identity::from_secret([2; 32]));
        let (mut client, near) = duplex(64 * 1024);
        let (mut server, far) = duplex(64 * 1024);
        FIXED_NONCES.with_borrow_mut(|fixed| fixed.extend([[3; 32], [4; 32]]));
        let ((near_read, near_write), (far_read, far_write)) = (tokio::io::split(near), tokio::io::split(far));
        let pin = host.fingerprint();
        let (asked, answered, session, client) = tokio::join!(
            recorded(near_read, far_write),
            recorded(far_read, near_write),
            async {
                let session = server_handshake(&mut server, &host).await;
                drop(server);
                session
            },
            async {
                let client_side = client_handshake(&mut client, &caller, &pin).await;
                client.shutdown().await.expect("shut down");
                client_side
            },
        );
        client.expect("the host's key");
        assert_eq!(session.expect("the caller's key").caller, caller.fingerprint());
        let mut lines =
            vec![format!("client-nonce {}", asked[0]), format!("host-proof {}", answered[0]), format!("caller-proof {}", asked[1])];

        let (own, relay) = (Fingerprint("aa".into()), Fingerprint("bb".into()));
        let id = || PublicationId::new("vessel/7", "http");
        let lease = || Lease { id: id(), generation: 5, publisher: own.clone() };
        let publish =
            |audience| Request::Publish(PublishRequest { id: id(), label: Label("http".into()), display: "Web \u{e9}".into(), audience });
        for (name, request) in [
            ("publish", publish(Some(BTreeSet::from([own.clone(), relay.clone()])))),
            ("publish-to-group", publish(None)),
            ("accept", Request::Accept(lease())),
            ("browse", Request::Browse),
            ("watch", Request::Watch),
            ("connect", Request::Connect(id())),
            ("bind", Request::Bind(id())),
            ("disconnect", Request::Disconnect(lease())),
            ("withdraw", Request::Withdraw(lease())),
            ("relay", Request::Relay { host: own.clone(), hops: MAX_RELAY_HOPS }),
            ("link", Request::Link),
            ("adopt", Request::Adopt(u64::MAX)),
        ] {
            lines.push(format!("request/{name} {}", frame(&request).await));
        }

        let publication = |availability, unnamed| Publication {
            id: id(),
            label: Label("http".into()),
            display: "Web".into(),
            publisher: own.clone(),
            audience: BTreeSet::from([relay.clone()]),
            generation: 5,
            availability,
            unnamed,
        };
        let binding = |state| Response::Binding(Binding { publication: id(), local_endpoint: "/b/0".into(), state });
        let route = |via| Route { instance: own.clone(), via };
        let unavailable = |reason, route| binding(BindingState::Unavailable { reason, route });
        for (name, response) in [
            ("lease", Response::Lease(lease())),
            ("publications/none", Response::Publications(Vec::new())),
            (
                "publications",
                Response::Publications(vec![
                    publication(Availability::Available, None),
                    publication(Availability::Withdrawn, None),
                    publication(Availability::Unavailable, Some(Unnamed::NoRoom)),
                    publication(Availability::Unavailable, Some(Unnamed::Platform)),
                ]),
            ),
            ("binding/available", binding(BindingState::Available { route: route(None) })),
            ("binding/available-by-relay", binding(BindingState::Available { route: route(Some(relay.clone())) })),
            ("binding/no-publisher", unavailable(UnavailableReason::PublisherUnavailable, Some(route(None)))),
            ("binding/withdrawn", unavailable(UnavailableReason::Withdrawn, Some(route(None)))),
            ("binding/no-route", unavailable(UnavailableReason::RouteUnavailable, None)),
            ("binding/revoked", binding(BindingState::Revoked)),
            ("open", Response::Open),
            ("accepted", Response::Accepted { caller: own.clone(), via: None }),
            ("accepted-by-relay", Response::Accepted { caller: own.clone(), via: Some(relay.clone()) }),
            ("done", Response::Done),
        ] {
            lines.push(format!("response/{name} {}", frame(&response).await));
        }
        for error in [
            Error::IdentityMismatch,
            Error::UntrustedIntermediary,
            Error::Denied,
            Error::GrantExpired,
            Error::UnknownPublication,
            Error::Unavailable,
            Error::Withdrawn,
            Error::LivePublisher,
            Error::StaleGeneration,
            Error::Deadline,
            Error::Storage,
        ] {
            lines.push(format!("response/error/{error} {}", frame(&Response::Error(error.clone())).await));
        }
        let sent = lines.join("\n") + "\n";
        assert_eq!(sent, RECORDED);
    }

    // A route with its own key names everything itself, and never falls back
    // to what ssh_config might add.
    #[test]
    fn pinned_destinations() {
        let pinned = PinnedSsh { identity_file: "/k".into(), host_key: "ssh-ed25519 AAAA".into() };
        let parsed = |destination: &str| match target(destination, Some(&pinned)) {
            Ok(Target::Pinned { host, port, user, .. }) => Some((user, host, port)),
            _ => None,
        };
        for (destination, host, port) in [
            ("f@b0.example", "b0.example", 22),
            ("f@b0.example:2222", "b0.example", 2222),
            ("f@2001:db8::1", "2001:db8::1", 22),
            ("f@[2001:db8::1]", "2001:db8::1", 22),
            ("f@[2001:db8::1]:2222", "2001:db8::1", 2222),
        ] {
            assert_eq!(parsed(destination), Some(("f".into(), host.into(), port)), "{destination}");
        }
        for destination in ["b0", "@b0", "f@", "f@b0:", "f@b0:0", "f@b0:x", "f@b0:70000", "f@[::1]2222"] {
            assert_eq!(parsed(destination), None, "{destination}");
        }
        assert!(matches!(target("b0", None), Ok(Target::Ambient { destination }) if destination == "b0"));
    }

    // What could never be dialed is refused before the daemon keeps it.
    #[cfg(unix)]
    #[test]
    fn routes_that_lead_nowhere_are_refused() {
        let pinned = |identity: &str, host_key: &str| Some(PinnedSsh { identity_file: identity.into(), host_key: host_key.into() });
        let ssh = |pinned| PeerRoute { pinned, ..PeerRoute::ssh("f@b0".into()) };
        assert!(check_route(&PeerRoute::local("/peer".into())).is_ok());
        assert!(check_route(&ssh(None)).is_ok());
        assert!(check_route(&ssh(pinned("/k", "ssh-ed25519 AAAA"))).is_ok());
        assert!(check_route(&PeerRoute::default()).is_err());
        assert!(check_route(&PeerRoute { ssh: None, ..ssh(pinned("/k", "ssh-ed25519 AAAA")) }).is_err());
        assert!(check_route(&ssh(pinned("k", "ssh-ed25519 AAAA"))).is_err(), "relative to the daemon");
        assert!(check_route(&ssh(pinned("/k", "b0 ssh-ed25519 AAAA"))).is_err(), "a known_hosts line");
    }

    /// A test's own Local Endpoint: a socket in a private directory, or a pipe
    /// named after the directory, which no other test shares.
    fn endpoint(directory: &TempDir, name: &str) -> PathBuf {
        #[cfg(unix)]
        return directory.path().join(name);
        #[cfg(windows)]
        return PathBuf::from(format!(r"\\.\pipe\tender-test-{}-{name}", directory.path().file_name().expect("name").to_string_lossy()));
    }

    fn private_directory() -> TempDir {
        #[cfg(unix)]
        return tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700)).tempdir().expect("directory");
        #[cfg(windows)]
        return tempdir().expect("directory");
    }

    // Every Binding listener fits in a socket path, however deep the
    // temporary directory: a macOS-length one stays, a deeper one gives way.
    #[cfg(unix)]
    #[test]
    fn binding_listeners_fit_a_socket_path() {
        let longest = |directory: &TempDir| directory.path().join("f".repeat(MAX_BINDING_NAME)).as_os_str().len();
        let base = tempdir().expect("base");
        let mut macos = base.path().to_path_buf();
        while macos.as_os_str().len() < 49 {
            macos.push("d");
        }
        fs::create_dir_all(&macos).expect("deep base");
        let shallow = binding_directory(&macos).expect("directory");
        assert!(shallow.path().starts_with(&macos) && longest(&shallow) <= MAX_SOCKET_PATH);
        let deep = binding_directory(&macos.join("d".repeat(40))).expect("directory");
        assert!(deep.path().starts_with("/tmp") && longest(&deep) <= MAX_SOCKET_PATH);
    }

    // A failed partial write must not install an invalid permanent key file.
    #[test]
    fn failed_key_write_leaves_no_destination() {
        let directory = tempdir().expect("directory");
        let path = directory.path().join("key");
        let result = Identity::install_key(&path, |file| {
            Write::write_all(file, b"partial")?;
            Err(io::Error::other("injected filesystem write failure"))
        });
        assert!(result.is_err());
        assert!(!path.exists());
        assert!(Identity::load_or_create(&path).is_ok());
    }

    // A duplicate pending accept observes EOF even while another accept holds
    // the receiver; cancelling the duplicate must not disconnect the incumbent.
    #[tokio::test]
    async fn duplicate_accept_can_cancel_while_receiver_is_locked() {
        let host = Identity::generate();
        let publisher = Identity::generate();
        let policy = MemoryTender::new(host.fingerprint());
        let caller = publisher.fingerprint();
        policy.allow_browse(caller.clone()).expect("host policy");
        policy
            .grant(Grant {
                grantee: caller.clone(),
                scope: Scope("n".into()),
                audience_ceiling: BTreeSet::from([caller.clone()]),
                expires_at: 100,
            })
            .expect("host policy");
        let session = Session { caller: caller.clone(), pinned_host: host.fingerprint(), via: None };
        let published = policy
            .publish(
                &session,
                PublishRequest {
                    id: PublicationId::new("n", "service"),
                    label: Label("echo".into()),
                    display: "Service".into(),
                    audience: Some(BTreeSet::from([caller])),
                },
            )
            .await
            .expect("publish");
        let lease = published.lease;
        let registration = Arc::new(Registration { lease: lease.clone(), incoming: AsyncMutex::new(published.incoming) });
        let incumbent = registration.incoming.lock().await;
        let registrations = Arc::new(Mutex::new(BTreeMap::from([((lease.id.clone(), lease.generation), registration.clone())])));
        let (mut client, server) = duplex(64 * 1024);
        let authority = policy.clone();
        let server_identity = host.clone();
        let links = Links::new(server_identity.clone(), mpsc::unbounded_channel().0);
        let pending = spawn(async move { serve(Box::new(server), None, server_identity, authority, registrations, None, links).await });
        client_handshake(&mut client, &publisher, &host.fingerprint()).await.expect("authenticate publisher");
        write_control(&mut client, &Request::Accept(lease)).await.expect("duplicate accept request");
        drop(client);
        timeout(Duration::from_secs(1), pending)
            .await
            .expect("duplicate cancelled without releasing incumbent lock")
            .expect("server task")
            .expect("cancellation");
        assert_eq!(policy.browse(&session).await.expect("host metadata")[0].availability, Availability::Available);
        drop(incumbent);
    }

    // The host refuses an untrusted relay at its own handshake, before any
    // relayed caller can authenticate or send a request through it; a trusted
    // relay is answered with Open.
    #[tokio::test]
    async fn host_admits_only_trusted_relays_before_the_caller() {
        let host = Identity::generate();
        let policy = MemoryTender::new(host.fingerprint());
        let trusted = Identity::generate();
        policy.trust_intermediary(trusted.fingerprint()).expect("host policy");
        for (relay, admitted) in [(trusted, true), (Identity::generate(), false)] {
            let (mut client, server) = duplex(64 * 1024);
            let links = Links::new(host.clone(), mpsc::unbounded_channel().0);
            let pending =
                spawn(serve(Box::new(server), None, host.clone(), policy.clone(), Arc::new(Mutex::new(BTreeMap::new())), None, links));
            client_handshake(&mut client, &relay, &host.fingerprint()).await.expect("authenticate relay");
            write_control(&mut client, &Request::Relay { host: host.fingerprint(), hops: 1 }).await.expect("relay request");
            match read_control(&mut client).await.expect("admission") {
                Response::Open => assert!(admitted, "untrusted relay opened"),
                Response::Error(error) => assert!(!admitted && error == Error::UntrustedIntermediary, "{error:?}"),
                _ => panic!("unexpected admission response"),
            }
            drop(client);
            let _ = timeout(Duration::from_secs(1), pending).await.expect("host closes");
        }
    }

    // A watch whose route is lost retries with backoff, and at once when the
    // route is replaced, without waiting out the longest backoff.
    #[tokio::test(start_paused = true)]
    async fn lost_watch_retries_at_once_on_a_replaced_route() {
        let directory = private_directory();
        let host = Identity::from_secret([1; 32]);
        let caller = Identity::from_secret([2; 32]);
        let session = Session { caller: caller.fingerprint(), pinned_host: host.fingerprint(), via: None };
        let policy = MemoryTender::new(host.fingerprint());
        policy.allow_browse(caller.fingerprint()).expect("host policy");
        let first = endpoint(&directory, "first");
        let server = Server::bind(first.clone(), host.clone(), policy.clone()).expect("first listener");
        let client = SshTender::new(first, host.fingerprint(), vec![caller]).expect("client");
        let mut watch = client.watch(&session).await.expect("watch");
        assert!(watch.recv().await.expect("first snapshot").is_empty());

        drop(server);
        assert!(watch.recv().await.expect("route lost").is_empty());
        // Failed retries back the watch off to its longest delay.
        sleep(RETRY_LONGEST * 4).await;
        let second = endpoint(&directory, "second");
        let _server = Server::bind(second.clone(), host, policy).expect("second listener");
        client.replace_route(second);
        let replaced = Instant::now();
        timeout(RETRY_LONGEST / 2, watch.recv()).await.expect("retried on the new route").expect("watch open");
        assert!(replaced.elapsed() < RETRY_FIRST, "retried at once, after {:?}", replaced.elapsed());
    }

    // Both cancellation sources interrupt even the maximum outage backoff;
    // an in-memory pair models the registration channel, not application data.
    #[tokio::test]
    async fn maximum_publisher_backoff_remains_cancellable() {
        for cause in ["owner", "registration"] {
            let (sender, receiver) = mpsc::unbounded_channel();
            let (mut registration, remote) = duplex(64 * 1024);
            let paused = spawn(async move { pause_publisher_retry(&sender, &mut registration, Duration::from_secs(8)).await });
            match cause {
                "owner" => drop(receiver),
                "registration" => drop(remote),
                _ => unreachable!("generator covers the two cancellation sources"),
            }
            assert_eq!(
                timeout(Duration::from_secs(1), paused).await.expect("prompt backoff cancellation").expect("retry task"),
                RetryPause::Cancelled
            );
        }
    }
}
