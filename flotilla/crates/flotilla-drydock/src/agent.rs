//! Drydock's vessel agent client behind flotilla's [`AgentClient`], and the
//! [`AgentLink`] that connects it.
use std::{
    io,
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};

use async_trait::async_trait;
use drydock_agent::Executable;
use flotilla_environment::environment::{
    agent::client::{self as flotilla, AgentClient, AgentLink, ByteStream, Open, Output},
    DirEntry, EntryKind, FileFollow, VesselError,
};
use flotilla_environment::guest_tools::GuestTools;
use rigging_alloc::held::{Claim, Figure};
use rigging_pinned_file::PinnedFile;

/// Drydock's own link to vessel agents.
pub struct DrydockLink;

/// The link the composition root hands to every environment provider.
pub fn link() -> Arc<dyn AgentLink> {
    Arc::new(DrydockLink)
}

#[async_trait]
impl AgentLink for DrydockLink {
    async fn connect<'a>(
        &self,
        open: &mut Open<'a>,
        platform: &flotilla::Platform,
        executable: &PinnedFile,
        timeout: Duration,
    ) -> io::Result<Arc<dyn AgentClient>> {
        let client = connect_current(transports(open), &platform_of(platform), executable, timeout).await?;
        Ok(Arc::new(DrydockClient::new(client)))
    }
    async fn connect_running<'a>(
        &self,
        open: &mut Open<'a>,
        platform: &flotilla::Platform,
        timeout: Duration,
    ) -> io::Result<Arc<dyn AgentClient>> {
        let client = connect_until(transports(open), &platform_of(platform), None, timeout).await?;
        Ok(Arc::new(DrydockClient::new(client)))
    }
    fn tools_image(&self) -> Result<String, String> {
        let compiled = || drydock::launch::build_tools_digest().map(str::to_owned).map_err(|error| error.to_string());
        match GuestTools::installed_tools_image() {
            Ok(Some(image)) => Ok(image),
            // The address compiled into drydock, whose agent the first hello replaces.
            Ok(None) => compiled(),
            Err(reason) => {
                // The installed release is checked once per process, so the reason never changes.
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| {
                    tracing::warn!(%reason, "cannot read this release's drydock tools image; using the one compiled in");
                });
                compiled()
            }
        }
    }
}

pub(crate) fn platform_of(platform: &flotilla::Platform) -> drydock_protocol::Platform {
    drydock_protocol::Platform::new(platform.os.clone(), platform.architecture.clone())
}

/// First pause between connect attempts, doubled up to [`MAX_BACKOFF`].
const INITIAL_BACKOFF: Duration = Duration::from_millis(50);
const MAX_BACKOFF: Duration = Duration::from_secs(2);

/// Whether trying again could succeed. A socket that is not listening yet or
/// a hello that has not arrived are transient; a refusal from the agent that
/// states the request itself cannot be accepted (an upload already in
/// progress, too large, no space) is the same on every attempt.
fn is_transient(error: &io::Error) -> bool {
    use drydock_agent::{AgentError, ErrorKind};
    if let Some(refusal) = AgentError::of(error) {
        // No wildcard: a kind drydock adds fails to compile here at the repin, so someone
        // decides whether retrying it can help instead of it defaulting to "retry".
        return match refusal.kind {
            ErrorKind::Conflict
            | ErrorKind::AlreadyExists
            | ErrorKind::FileTooLarge
            | ErrorKind::PayloadTooLarge
            | ErrorKind::StorageFull
            | ErrorKind::QuotaExceeded
            | ErrorKind::PermissionDenied
            | ErrorKind::InvalidData
            | ErrorKind::InvalidInput
            | ErrorKind::Unsupported => false,
            // Unchanged from the former hand list: kinds that may in fact be permanent refusals
            // (InvalidFilename, DigestMismatch, ReadOnlyFilesystem, ...) still retry; see #4257.
            ErrorKind::NotFound
            | ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected
            | ErrorKind::AddrInUse
            | ErrorKind::AddrNotAvailable
            | ErrorKind::NetworkDown
            | ErrorKind::BrokenPipe
            | ErrorKind::WouldBlock
            | ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::DirectoryNotEmpty
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::TimedOut
            | ErrorKind::WriteZero
            | ErrorKind::NotSeekable
            | ErrorKind::ResourceBusy
            | ErrorKind::ExecutableFileBusy
            | ErrorKind::Deadlock
            | ErrorKind::CrossesDevices
            | ErrorKind::TooManyLinks
            | ErrorKind::InvalidFilename
            | ErrorKind::ArgumentListTooLong
            | ErrorKind::Interrupted
            | ErrorKind::UnexpectedEof
            | ErrorKind::OutOfMemory
            | ErrorKind::DigestMismatch
            | ErrorKind::PreconditionFailed
            | ErrorKind::RangeNotSatisfiable
            | ErrorKind::UnsupportedMediaType
            | ErrorKind::MethodNotAllowed
            | ErrorKind::Other => true,
        };
    }
    // A plain PermissionDenied is not listed: an ssh-level denial can clear
    // while the host is still being provisioned. The agent's own refusal is final.
    !matches!(
        error.kind(),
        io::ErrorKind::InvalidData
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::Unsupported
            | io::ErrorKind::AlreadyExists
            | io::ErrorKind::FileTooLarge
            | io::ErrorKind::StorageFull
            | io::ErrorKind::QuotaExceeded
    )
}

/// `error`, holding [`VesselError::Unanswered`] where it is no answer of the agent's: a request
/// drydock's client could not have sent, or an answer it could not read, fails the same on every try.
fn told(error: io::Error) -> io::Error {
    let failed = error.get_ref().is_some_and(|source| source.is::<VesselError>());
    if failed || drydock_agent::AgentError::of(&error).is_some() || !is_transient(&error) {
        return error;
    }
    io::Error::new(error.kind(), VesselError::Unanswered(error.to_string()))
}

/// The reason a vessel's artifact cannot land because its content store is
/// full (#4087). Drydock's refusal names the store's path and free bytes.
pub const CONTENT_STORE_FULL: &str = "ContentStoreFull";

/// Name a full content store's refusal, which no retry can change.
fn store_full(error: io::Error) -> io::Error {
    match drydock_agent::AgentError::of(&error) {
        Some(refusal) if matches!(refusal.kind, drydock_agent::ErrorKind::StorageFull | drydock_agent::ErrorKind::QuotaExceeded) => {
            io::Error::new(error.kind(), format!("{CONTENT_STORE_FULL}: {refusal}"))
        }
        _ => error,
    }
}

/// Initial socket/hello failures are normal while a provider starts the
/// detached supervisor. Drydock itself handles mismatches and post-upgrade
/// reconnects. `platform` is the one the vessel's `executable` was built for.
///
/// Transient failures are retried with exponential backoff until `timeout`;
/// a failure that cannot change (see [`is_transient`]) is returned at once.
/// When the deadline passes, the error is the last one an attempt reported,
/// not the timeout that cut the final attempt short. Each attempt opens the
/// transports drydock needs: a transport is consumed by its hello and an
/// upgrade restarts the agent, so none can be shared between attempts.
pub async fn connect_current<F, Fut>(
    open: F,
    platform: &drydock_protocol::Platform,
    executable: impl Into<Executable<'_>>,
    timeout: Duration,
) -> io::Result<drydock_agent::Client>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = io::Result<drydock_transport::ByteStream>>,
{
    connect_until(open, platform, Some(executable.into()), timeout).await
}

/// [`connect_current`] to `executable`, or without one to the agent the vessel
/// already runs.
async fn connect_until<F, Fut>(
    mut open: F,
    platform: &drydock_protocol::Platform,
    executable: Option<Executable<'_>>,
    timeout: Duration,
) -> io::Result<drydock_agent::Client>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = io::Result<drydock_transport::ByteStream>>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last: Option<io::Error> = None;
    let mut backoff = INITIAL_BACKOFF;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(deadline_error(last));
        }
        let attempt = match executable {
            Some(executable) => drydock_agent::Client::connect_current(&mut open, platform, executable, remaining).await,
            None => {
                let running = async { drydock_agent::Client::connect_running(open().await?, platform).await };
                tokio::time::timeout(remaining, running).await.unwrap_or_else(|elapsed| Err(elapsed.into()))
            }
        };
        match attempt {
            Ok(client) => return Ok(client),
            Err(error) if !is_transient(&error) => return Err(error),
            Err(error) => {
                // The client's own timeout, once the deadline has passed, is
                // the deadline cutting the attempt short; it says less than
                // what failed before. A transport timeout earlier is real.
                let cut = error.kind() == io::ErrorKind::TimedOut
                    && drydock_agent::AgentError::of(&error).is_none()
                    && tokio::time::Instant::now() >= deadline;
                if !cut || last.is_none() {
                    last = Some(error);
                }
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::sleep(backoff.min(remaining)).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// `open` as the transport factory drydock's client takes.
fn transports<'o, 'a>(
    open: &'o mut Open<'a>,
) -> impl FnMut() -> futures::future::BoxFuture<'a, io::Result<drydock_transport::ByteStream>> + 'o {
    move || {
        let opened = open();
        Box::pin(async move { opened.await.map(|stream| Box::new(stream) as drydock_transport::ByteStream) })
    }
}

fn deadline_error(last: Option<io::Error>) -> io::Error {
    let failure = last.map_or_else(|| VesselError::Unanswered("no hello".into()), |error| told(error).into());
    io::Error::new(io::ErrorKind::TimedOut, failure.within("agent hello"))
}

/// The answer of an agent that found no program to spawn, as a shell gives it: exit code 127. Any
/// other failure says nothing about the program.
fn no_such_program(error: &io::Error) -> Option<Output> {
    let refusal = drydock_agent::AgentError::of(error)?;
    (refusal.operation == "process.spawn" && refusal.kind == drydock_agent::ErrorKind::NotFound)
        .then(|| (Vec::new(), refusal.to_string().into_bytes(), flotilla::ExitStatus { code: Some(127) }))
}

/// What a connection to an agent holds when nothing is under way: the HTTP/2 connection's read and
/// write buffers (8 and 16 KiB), its tables, and the tasks that drive it. Most of it is hyper's and
/// h2's, which cannot be asked; `tests/upgrading_agents.rs` holds this to what is measured. h2 also
/// keeps room for the most frames that ever waited to be read, which this leaves out.
pub const CONNECTION_BYTES: usize = 48 << 10;

/// One connection to a vessel's drydock agent.
pub struct DrydockClient {
    agent: drydock_agent::Client,
    _held: Claim,
}

impl DrydockClient {
    pub fn new(client: drydock_agent::Client) -> Self {
        static HELD: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("vessel agent connections"));
        Self { agent: client, _held: HELD.claim(CONNECTION_BYTES, 1) }
    }
}

fn exec(exec: flotilla::Exec) -> drydock_agent::Exec {
    let user = exec.user.map(|user| drydock_protocol::User { uid: user.uid, gid: user.gid });
    drydock_agent::Exec { cwd: exec.cwd, user, ..drydock_agent::Exec::new(exec.program, exec.args) }
}
fn status(status: drydock_agent::ExitStatus) -> flotilla::ExitStatus {
    flotilla::ExitStatus { code: status.code }
}
fn options(options: &flotilla::FileOptions) -> drydock_agent::FileOptions {
    drydock_agent::FileOptions {
        mode: options.mode,
        parents: options.parents,
        exclusive: options.exclusive,
        uid: options.owner.map(|owner| owner.uid),
        gid: options.owner.map(|owner| owner.gid),
        ..Default::default()
    }
}
fn fetch(fetch: &flotilla::Fetch) -> drydock_agent::Fetch {
    drydock_agent::Fetch {
        sources: fetch
            .sources
            .iter()
            .map(|source| match source {
                flotilla::ArtifactSource::Upstream { url } => drydock_agent::ArtifactSource::Upstream { url: url.clone() },
                flotilla::ArtifactSource::Push => drydock_agent::ArtifactSource::Push,
            })
            .collect(),
        unpack: match fetch.unpack {
            flotilla::Unpack::File { mode } => drydock_agent::Unpack::File { mode },
            flotilla::Unpack::TarGz => drydock_agent::Unpack::TarGz,
        },
    }
}
fn endpoint(endpoint: flotilla::Endpoint) -> drydock_agent::Endpoint {
    match endpoint {
        flotilla::Endpoint::Unix(path) => drydock_agent::Endpoint::Unix(path),
        flotilla::Endpoint::Tcp(address) => drydock_agent::Endpoint::Tcp(address),
    }
}
fn entry_kind(kind: drydock_agent::EntryKind) -> EntryKind {
    match kind {
        drydock_agent::EntryKind::File => EntryKind::File,
        drydock_agent::EntryKind::Directory => EntryKind::Directory,
        drydock_agent::EntryKind::Symlink => EntryKind::Symlink,
        drydock_agent::EntryKind::Other => EntryKind::Other,
    }
}
fn dir_entry(entry: drydock_agent::Entry) -> DirEntry {
    DirEntry { name: entry.name, kind: entry_kind(entry.kind), size: entry.size, modified_ns: entry.modified_ns }
}
fn collected((stdout, stderr, exit): (Vec<u8>, Vec<u8>, drydock_agent::ExitStatus)) -> Output {
    (stdout, stderr, status(exit))
}

#[async_trait]
impl AgentClient for DrydockClient {
    async fn closed(&self) {
        self.agent.closed().await;
    }
    fn platform(&self) -> Option<flotilla::Platform> {
        self.agent.hello().platform.as_ref().map(|platform| flotilla::Platform::new(&platform.os, &platform.architecture))
    }
    // flotilla owns only the environment; drydockd writes egress capture and its CA apart.
    async fn configure(&self, configuration: flotilla::Configuration) -> io::Result<String> {
        self.agent.configure_environment(&configuration.environment).await.map_err(told)
    }
    async fn configuration(&self) -> io::Result<(flotilla::Configuration, String)> {
        let current = self.agent.environment().await.map_err(told)?;
        Ok((flotilla::Configuration { environment: current.value }, current.etag))
    }
    async fn run(&self, request: flotilla::Exec, limit: usize) -> io::Result<Output> {
        match self.agent.run(exec(request), limit).await {
            Ok(output) => Ok(collected(output)),
            Err(error) => no_such_program(&error).ok_or_else(|| told(error)),
        }
    }
    async fn run_with_input(
        &self,
        request: flotilla::Exec,
        input: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        limit: usize,
    ) -> io::Result<Output> {
        let process = self.agent.spawn(drydock_agent::Exec { stdin: true, ..exec(request) }).await.map_err(told)?;
        let (written, collected) = tokio::join!(process.write_stdin(input), async { process.output().await?.collect(limit).await });
        // Forget the handle, so the agent holds no output for it.
        let removed = process.remove().await;
        // A process may exit without reading all of its input, as with a
        // redirect: the broken pipe that leaves is not a failure.
        match written {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(told(error)),
            _ => collected.and_then(|collected| removed.map(|()| self::collected(collected))).map_err(told),
        }
    }
    async fn exec(&self, request: flotilla::Exec) -> io::Result<flotilla::ExecEvents> {
        let output = self.agent.exec(exec(request)).await.map_err(told)?;
        Ok(Box::pin(futures::stream::unfold(Some(output), |output| async move {
            let mut output = output?;
            let event = match output.next().await {
                Ok(None) => return None,
                Ok(Some(drydock_agent::ExecEvent::Stdout(bytes))) => Ok(flotilla::ExecEvent::Stdout(bytes.to_vec())),
                Ok(Some(drydock_agent::ExecEvent::Stderr(bytes))) => Ok(flotilla::ExecEvent::Stderr(bytes.to_vec())),
                Ok(Some(drydock_agent::ExecEvent::Exit(exit))) => Ok(flotilla::ExecEvent::Exit(status(exit))),
                Err(error) => return Some((Err(told(error)), None)),
            };
            Some((event, Some(output)))
        })))
    }
    async fn stat(&self, path: &Path) -> io::Result<DirEntry> {
        self.agent.stat(path).await.map(dir_entry).map_err(told)
    }
    async fn read_link(&self, path: &Path) -> io::Result<std::path::PathBuf> {
        let target = self.agent.stat(path).await.map_err(told)?.target;
        target.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not a link", path.display())))
    }
    async fn create_dir(&self, path: &Path, file: &flotilla::FileOptions) -> io::Result<()> {
        self.agent.create_dir(path, &options(file)).await.map(drop).map_err(told)
    }
    async fn read_bytes(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        self.agent.read_bytes(path, limit).await.map_err(told)
    }
    async fn list(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        Ok(self.agent.list(path).await.map_err(told)?.into_iter().map(dir_entry).collect())
    }
    async fn read_range(&self, path: &Path, start: u64, len: usize) -> io::Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        self.agent.read_range(path, start, Some(len as u64), None).await.map_err(told)?.bytes().await.map_err(told)
    }
    async fn follow_file(&self, path: &Path, start: u64) -> io::Result<FileFollow> {
        let download = self.agent.follow_file(path, start, None).await.map_err(told)?;
        Ok(Box::pin(futures::stream::try_unfold(download, |mut download| async move {
            Ok(download.chunk().await.map_err(told)?.map(|bytes| (bytes.to_vec(), download)))
        })))
    }
    async fn read_to(&self, path: &Path, mut destination: &mut (dyn tokio::io::AsyncWrite + Unpin + Send)) -> io::Result<u64> {
        self.agent.read(path).await.map_err(told)?.copy_to(&mut destination).await.map_err(told)
    }
    async fn write_bytes(&self, path: &Path, content: Vec<u8>, file: &flotilla::FileOptions) -> io::Result<()> {
        self.agent.write_bytes(path, content, &options(file)).await.map(drop).map_err(told)
    }
    async fn write(
        &self,
        path: &Path,
        content: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        file: &flotilla::FileOptions,
    ) -> io::Result<()> {
        self.agent.write(path, content, &options(file)).await.map(drop).map_err(told)
    }
    async fn symlink(&self, path: &Path, target: &Path, file: &flotilla::FileOptions) -> io::Result<()> {
        self.agent.symlink(path, target, &options(file)).await.map_err(told)
    }
    async fn rename(&self, rename: &flotilla::Rename) -> io::Result<()> {
        let rename = drydock_agent::Rename {
            from: rename.from.clone(),
            to: rename.to.clone(),
            exclusive: rename.exclusive,
            parents: rename.parents,
        };
        self.agent.rename(&rename).await.map_err(told)
    }
    async fn fetch_artifact(&self, sha256: &str, request: &flotilla::Fetch) -> io::Result<()> {
        self.agent.fetch_artifact(sha256, &fetch(request)).await.map(drop).map_err(|error| told(store_full(error)))
    }
    async fn fetch_artifact_or_push(
        &self,
        sha256: &str,
        request: &flotilla::Fetch,
        length: u64,
        content: tokio::fs::File,
    ) -> io::Result<()> {
        self.agent.fetch_artifact_or_push(sha256, &fetch(request), length, content).await.map(drop).map_err(|error| told(store_full(error)))
    }
    async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path, file: &flotilla::FileOptions) -> io::Result<()> {
        self.agent.link_artifact(path, sha256, member, &options(file)).await.map_err(told)
    }
    async fn has_artifact(&self, sha256: &str) -> io::Result<bool> {
        match self.agent.artifact(sha256).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(told(error)),
        }
    }
    async fn put_outward_forward(&self, forward: flotilla::OutwardForward, host: flotilla::Endpoint) -> io::Result<()> {
        let user = forward.user.map(|user| drydock_protocol::User { uid: user.uid, gid: user.gid });
        let forward = drydock_agent::OutwardForward { id: forward.id, unix: forward.unix, tcp: forward.tcp, user };
        self.agent.put_outward_forward(forward, endpoint(host)).await.map_err(told)
    }
    async fn remove_outward_forward(&self, id: &str) -> io::Result<()> {
        self.agent.remove_outward_forward(id).await.map_err(told)
    }
    fn retire(&self) {
        self.agent.retire();
    }
    async fn put_inward_forward(&self, forward: flotilla::InwardForward) -> io::Result<()> {
        self.agent
            .put_inward_forward(drydock_agent::InwardForward { id: forward.id, endpoint: endpoint(forward.endpoint) })
            .await
            .map_err(told)
    }
    async fn open_inward(&self, id: &str) -> io::Result<ByteStream> {
        Ok(Box::new(self.agent.open_inward(id).await.map_err(told)?))
    }
    async fn activity(&self) -> io::Result<flotilla::Activity> {
        let activity = self.agent.activity().await.map_err(told)?;
        Ok(flotilla::Activity {
            observed: activity.observed,
            sampled_at_ms: activity.sampled_at_ms,
            trees: activity
                .trees
                .into_iter()
                .map(|tree| flotilla::ProcessTree {
                    pid: tree.pid,
                    started_at_ms: tree.started_at_ms,
                    argv: tree.argv,
                    cpu_ms: tree.cpu_ms,
                    last_active_at_ms: tree.last_active_at_ms,
                })
                .collect(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
