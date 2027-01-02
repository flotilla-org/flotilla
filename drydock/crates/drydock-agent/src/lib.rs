//! Drydock's vessel control API and host client. The agent's socket is the
//! trust boundary: only drydock may reach it; outward forwards carry opaque IDs.
mod activity;
pub use activity::{ACTIVITY_PERIOD, Activity, ProcessTree};
#[cfg(unix)]
mod artifacts;
#[cfg(unix)]
mod caller;
mod client;
mod devices;
#[cfg(unix)]
mod disk;
#[cfg(unix)]
pub use disk::{DISK_PERIOD, StandInDisk, reserve};
#[cfg(unix)]
mod durable;
#[cfg(unix)]
mod egress;
mod error;
pub mod events;
#[cfg(unix)]
mod fetch;
#[cfg(unix)]
mod files;
mod frames;
#[cfg(unix)]
mod process;
mod query;
mod reach;
#[cfg(unix)]
pub use reach::attempt;
pub use reach::{Attempt, Attempted, Attempts, DEFAULT_TIMEOUT_MS, Identity, MAX_TIMEOUT_MS, Outcome, Target};
#[cfg(unix)]
mod rest;
pub use error::{AgentError, ErrorKind};
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod service;
#[cfg(unix)]
pub mod socket;
#[cfg(unix)]
pub mod stand_in;
#[cfg(unix)]
mod store;
#[cfg(unix)]
mod streams;
#[cfg(unix)]
pub mod tcp;
#[cfg(unix)]
pub mod upgrade;
mod watch;
#[cfg(unix)]
pub use artifacts::{Collected, collect};
pub use client::{Client, Download, ExecOutput, Executable, Process};
pub use devices::Device;
pub use drydock_protocol::service::{ExitStatus, Service, ServiceInfo, ServiceOutput, ServiceState};
pub use drydock_protocol::{DiskReport, DiskWatch, Filesystem, Holding, ReservedSpace};
use drydock_transport::ByteStream;
#[cfg(unix)]
pub use egress::{CapturePorts, ClaimedPorts};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
pub use server::Agent;
use std::{collections::BTreeMap, io, net::SocketAddr, path::PathBuf};

pub const FEATURES: &[&str] = &[
    "configuration",
    "processes",
    "files",
    "uploads",
    "trees",
    "forwards",
    "egress",
    "upgrade",
    "artifacts",
    "destinations",
    "services",
    "activity",
    "devices",
    "disk",
];
/// How long an outward connection waits to be claimed before it is closed.
pub const CLAIM_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);
/// How long an inward stream may take to reach its target.
pub const CONNECT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
pub const CA_PATH: &str = "/opt/drydock/ca.pem";
/// Where the controller puts the upstream's client credential: in the agent's
/// own socket directory, which only the agent's user can enter.
pub const AUTHORIZATION_PATH: &str = "/run/drydock/proxy-authorization";
/// The agent's own directory in the vessel's reserved space, which no other
/// user can enter. Its clients put files there that only the agent is to read.
pub const RESERVED_AGENT_DIRECTORY: &str = "agent";
pub const PROXY_PORT: u16 = 15002;
/// Fingerprint of the actual executable, including its linked implementation.
pub fn fingerprint() -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    std::io::copy(&mut std::fs::File::open(std::env::current_exe()?)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}
/// The `Upgrade` token of `GET /control`, which turns an HTTP/1.1
/// connection of the frozen upgrade path into the current wire.
pub const CONTROL: &str = "drydock-control";
/// The versions of the current wire one side speaks, `oldest` to `current`
/// inclusive.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionRange {
    pub oldest: u32,
    pub current: u32,
}
/// The versions this build speaks, as agent and as client. Raise `current`
/// with any change the other side must know of, including a request field an
/// older agent would ignore; raise `oldest` to stop speaking a version.
pub const VERSIONS: VersionRange = VersionRange { oldest: 1, current: 1 };
impl VersionRange {
    /// Whether some version is in both ranges.
    pub fn overlaps(self, other: Self) -> bool {
        self.oldest.max(other.oldest) <= self.current.min(other.current)
    }
}
impl std::fmt::Display for VersionRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.oldest, self.current)
    }
}
/// The reply to `GET /hello`. It belongs to the frozen upgrade path: every
/// agent generation sends it over plain HTTP/1.1, and these fields keep their
/// names and meanings. Fields can be added; none is removed or redefined, and
/// a reader ignores fields it does not know.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub fingerprint: String,
    pub features: Vec<String>,
    /// The platform this agent's executable was built for. Absent from agents
    /// that predate platform reporting; hosts then rely on the prepared form.
    #[serde(default)]
    pub platform: Option<Platform>,
    /// A fresh random ID for each agent process. A different boot ID means the
    /// agent restarted and lost its configuration, forwards and processes.
    /// Empty from agents that predate boot IDs.
    #[serde(default)]
    pub boot_id: String,
    /// This process is an upgrade candidate that nobody has confirmed yet.
    /// Confirm it with [`Client::confirm_upgrade`]; until then the next
    /// ordinary start rolls back to the previous executable.
    #[serde(default)]
    pub probation: bool,
    /// The versions of the current wire this agent speaks. Absent from agents
    /// that predate it; [`Hello::spoken`] reads those.
    #[serde(default)]
    pub versions: Option<VersionRange>,
}
impl Hello {
    /// The versions this agent speaks, if that is known.
    ///
    /// Shim `agent-hello-without-versions`: "activity" was the last change to
    /// the wire before agents stated versions, so a silent agent that lists it
    /// speaks version 1. An older one could ignore the user a process is to
    /// run as.
    pub fn spoken(&self) -> Option<VersionRange> {
        let silent = || self.features.iter().any(|feature| feature == "activity").then_some(VersionRange { oldest: 1, current: 1 });
        self.versions.or_else(silent)
    }
}
/// The optional JSON body of `POST /upgrade?sha256=`. Part of the frozen
/// upgrade path: fields can be added, none removed or redefined, and the
/// agent ignores fields it does not know. Options go here, not in the query,
/// which keeps exactly `sha256`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Activation {
    /// How long, in milliseconds, the agent waits for its running processes
    /// to exit before it re-execs. It starts no new ones meanwhile. Absent
    /// or zero: it does not wait. The agent waits at most 60 seconds.
    #[serde(default)]
    pub drain_ms: u64,
}
/// The reply to an activation, sent once the drain is over and just before
/// the re-exec. Advisory: the re-exec can close the connection first.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Activated {
    /// The digest activated as the candidate.
    pub sha256: String,
    /// Processes still running when the drain's limit passed. They keep
    /// running across the re-exec, but lose their handles and output reader.
    #[serde(default)]
    pub running: Vec<RunningProcess>,
}
/// A process that outlived an upgrade's drain.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunningProcess {
    pub id: String,
    pub pid: u32,
    pub program: String,
}
/// The OCI platform type shared with the provider API; an agent reports the
/// platform its own executable was built for.
pub use drydock_protocol::Platform;
/// Desired state replaces the previous configuration. Capture forwards traffic;
/// the kind and the upstream own enforcement. Forwards are separate resources.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub egress: Option<Egress>,
    pub ca: String,
    pub features: Vec<String>,
    pub environment: BTreeMap<String, String>,
}
/// The part of [`Configuration`] that capture owns, written at
/// `/configuration/egress` without touching the environment.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EgressConfiguration {
    pub egress: Option<Egress>,
    pub ca: String,
}
/// One vessel-scoped host forward. No destination policy lives in this table.
/// Explicit clients use http://127.0.0.1:15002 as HTTPS_PROXY.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Egress {
    pub upstream: String,
    /// A file holding the upstream's client credential as `user:secret`. The
    /// agent reads it for every upstream CONNECT and sends it as Basic
    /// `Proxy-Authorization`, replacing an explicit-proxy client's own; a
    /// file it cannot read fails the connection. Keep it readable by the
    /// agent's user alone, such as at [`AUTHORIZATION_PATH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<std::path::PathBuf>,
}

/// A configuration together with the entity tag the agent gave it. The tag
/// changes whenever the configuration does and whenever the agent restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged<T> {
    pub value: T,
    pub etag: String,
}
/// A listener in the vessel whose connections drydockd claims, reaching the
/// host endpoint registered under the same ID.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OutwardForward {
    pub id: String,
    pub unix: PathBuf,
    /// Concrete loopback bind address; wildcard and non-loopback binds are refused.
    pub tcp: Option<SocketAddr>,
    /// Who may connect to `unix`, `uid:gid`, besides root; absent, only the
    /// agent's user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<drydock_protocol::User>,
}
/// A target in the vessel the host may open byte streams to under this ID.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InwardForward {
    pub id: String,
    pub endpoint: Endpoint,
}
/// TCP addresses are numeric, so host ownership cannot change through DNS.
/// On the wire: `{"unix": "/path"}` or `{"tcp": "127.0.0.1:80"}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    Unix(PathBuf),
    Tcp(SocketAddr),
}
impl Endpoint {
    pub(crate) async fn connect_marked(&self, marked: bool) -> io::Result<ByteStream> {
        match self {
            #[cfg(unix)]
            Self::Unix(path) => Ok(Box::new(tokio::net::UnixStream::connect(path).await?)),
            #[cfg(not(unix))]
            Self::Unix(path) => Err(no_unix_sockets(path)),
            Self::Tcp(addr) => {
                if marked {
                    let socket = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
                    #[cfg(target_os = "linux")]
                    socket2::SockRef::from(&socket).set_mark(egress::SOCKET_MARK)?;
                    Ok(Box::new(socket.connect(*addr).await?))
                } else {
                    Ok(Box::new(tokio::net::TcpStream::connect(addr).await?))
                }
            }
        }
    }
}
/// A process to start. It leads its own process group, with no terminal.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Added to the configured environment, overriding it per variable.
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    /// Give the process a stdin pipe, written through [`Process::write_stdin`].
    /// Without it, stdin is `/dev/null`.
    #[serde(default)]
    pub stdin: bool,
    /// Kill the process group this many milliseconds after start.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Who the process runs as, `uid:gid`; absent, as the agent runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<drydock_protocol::User>,
}
impl Exec {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { program: program.into(), args: args.into_iter().map(Into::into).collect(), ..Self::default() }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ProcessState {
    Running,
    Exited(ExitStatus),
}
/// A process handle's status.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcessInfo {
    pub id: String,
    pub pid: u32,
    pub program: String,
    #[serde(flatten)]
    pub state: ProcessState,
    /// Output bytes held by the agent and not yet sent to a reader. The agent
    /// holds at most a fixed amount, sent bytes kept for a reattach included;
    /// beyond it the process blocks on its pipe.
    pub buffered: u64,
    /// The offsets on stdout and stderr the current reader has reached. A
    /// reattach at lower offsets moves them back.
    pub stdout: u64,
    pub stderr: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecEvent {
    Stdout(bytes::Bytes),
    Stderr(bytes::Bytes),
    Exit(ExitStatus),
}
/// Options for creating a file, directory, link or unpacked tree.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileOptions {
    /// Permission bits. A new file defaults to 0600 and a new directory to
    /// 0700; a replaced file keeps its existing mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// Owner for the new entry and any parents it creates. A replaced file
    /// keeps its existing owner when permitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
    /// Create missing parent directories (mode 0755, the given owner).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parents: bool,
    /// Refuse with 409 when the destination already exists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    /// Lowercase hex sha256 the content must have. The agent hashes while
    /// writing and refuses, leaving nothing behind, on a mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}
/// The digest and size of what the agent wrote.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Written {
    pub sha256: String,
    pub size: u64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}
/// One directory entry or stat result. Symlinks are not followed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Modification time in nanoseconds since the Unix epoch.
    pub modified_ns: i128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PathBuf>,
}
/// Changes to an existing entry's mode and owner.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attributes {
    #[serde(default)]
    pub mode: Option<u32>,
    #[serde(default)]
    pub uid: Option<u32>,
    #[serde(default)]
    pub gid: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    pub from: PathBuf,
    pub to: PathBuf,
    /// Refuse with 409 when `to` exists, instead of replacing it.
    #[serde(default)]
    pub exclusive: bool,
    #[serde(default)]
    pub parents: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub target: PathBuf,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Compression {
    #[default]
    None,
    Gzip,
}
/// Unpack a tar archive into a new directory. The archive's digest is
/// checked before the directory appears; a refusal leaves the target as it was.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TreeOptions {
    /// Lowercase hex sha256 of the archive bytes as sent.
    pub sha256: String,
    #[serde(default)]
    pub compression: Compression,
    /// Owner of every unpacked entry. Without one, entries belong to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
    /// Mode of the target directory itself; default 0755.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parents: bool,
    /// Replace an existing target directory atomically. Without it, an
    /// existing target is a 409.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
}
/// Fetch an artifact by digest into the agent's store, from the first of
/// `sources` that yields bytes with that digest, and unpack it there.
/// Without sources it is only a lookup of the index and of completed uploads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Fetch {
    /// Tried in order; the order is the caller's policy.
    #[serde(default)]
    pub sources: Vec<ArtifactSource>,
    pub unpack: Unpack,
}
/// One place an artifact's bytes may come from. Every source meets the same
/// final check: the bytes hash to the expected digest, or nothing is stored.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArtifactSource {
    /// An `http` or `https` URL, such as a release download.
    Upstream { url: String },
    /// A blob in an OCI registry, fetched through the distribution API by
    /// the artifact's digest. `registry` is a host (HTTPS) or a base URL.
    Oci {
        registry: String,
        repository: String,
        /// Used for this call only; the agent never stores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential: Option<RegistryCredential>,
    },
    /// The caller pushes the bytes with the resumable upload protocol
    /// (`/blobs/{sha256}`), then asks again. Reaching this source without a
    /// completed upload is refused as `artifact.push`, naming the offset.
    Push,
}
/// Registry authentication for one fetch.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RegistryCredential {
    /// Answers a Basic challenge, or authenticates a Bearer token request.
    Basic { username: String, password: String },
    /// Sent as `Authorization: Bearer`.
    Bearer { token: String },
}
impl std::fmt::Debug for RegistryCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Basic { username, .. } => write!(f, "Basic({username}, <redacted>)"),
            Self::Bearer { .. } => f.write_str("Bearer(<redacted>)"),
        }
    }
}
/// How fetched bytes become a store entry.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Unpack {
    /// The bytes are one file with these permission bits; write bits and
    /// setuid/setgid are always cleared.
    #[serde(rename = "file")]
    File {
        #[serde(default = "Unpack::default_mode")]
        mode: u32,
    },
    /// A tar archive unpacked into a directory.
    #[serde(rename = "tar")]
    Tar,
    /// A gzip-compressed tar archive, such as a release `.tar.gz` or an OCI
    /// `tar+gzip` layer.
    #[serde(rename = "tar.gz")]
    TarGz,
}
impl Unpack {
    fn default_mode() -> u32 {
        0o555
    }
}
/// A complete, verified store entry. It is read-only.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub sha256: String,
    /// Bytes fetched, before any unpacking.
    pub size: u64,
    pub unpack: Unpack,
    /// The entry: the file itself, or the unpacked directory.
    pub path: PathBuf,
    /// Links placed through the agent that still point into the entry.
    #[serde(default)]
    pub links: Vec<PathBuf>,
}
/// Where a fetch found an artifact's bytes.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The index already held the entry: nothing was read or hashed.
    Index,
    /// A completed upload of the digest, such as a push.
    Blob,
    /// The source at this position in the request.
    Source(usize),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fetched {
    pub artifact: Artifact,
    pub origin: Origin,
}
/// A link to a store entry, or to `member` inside an unpacked one.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArtifactLink {
    #[serde(default)]
    pub member: PathBuf,
}
/// The body of `POST /processes/{id}/signals`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Signal {
    pub signal: i32,
}
/// The refusal of a Unix-socket endpoint on a host without Unix sockets.
#[cfg(not(unix))]
pub(crate) fn no_unix_sockets(path: &std::path::Path) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, format!("{} is a Unix socket, which this Windows host does not offer", path.display()))
}
pub(crate) fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
}
pub(crate) fn check_id(id: &str) -> io::Result<()> {
    if id.is_empty() || id.len() > 1024 || id.chars().any(char::is_control) {
        return Err(invalid("forward ID must be 1..=1024 bytes without controls"));
    }
    Ok(())
}
pub(crate) fn check_sha256(digest: &str) -> io::Result<()> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(invalid(format!("sha256 must be 64 lowercase hex digits, not {digest:?}")));
    }
    Ok(())
}
