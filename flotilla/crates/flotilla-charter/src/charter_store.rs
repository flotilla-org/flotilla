//! Read immutable charter inputs through the VCS seam or a local directory.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use flotilla_resources::{manifest_roots::SOURCE_NOT_FETCHED, CharterSource};
use sha2::{Digest, Sha256};

use flotilla_vcs::vcs::{TreeEntry, Vcs, REVISION_FETCH_TIMEOUT, REVISION_FETCH_UNAVAILABLE};

/// Bound source I/O while namespace authoring is excluded. This applies to
/// injected inspectors too, rather than relying on a particular VCS timeout.
pub async fn source_read<T>(read: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(std::time::Duration::from_secs(30), read)
        .await
        .map_err(|_| format!("{SOURCE_NOT_FETCHED}: charter source read exceeded 30 seconds"))?
}

/// Bounds on one source read. A read that would exceed any bound is refused
/// before the offending contents are read; like any source refusal, it keeps
/// the last applied revision and records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLimits {
    /// Files read: selected charter files, or every file of a layer directory.
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

/// Documented in docs/configuration.md. Charters are small declarative text;
/// image layer contents are further bounded when parsed.
pub const SOURCE_LIMITS: SourceLimits = SourceLimits { max_files: 2_000, max_file_bytes: 1024 * 1024, max_total_bytes: 16 * 1024 * 1024 };

/// Object caches whose last fetch is older than this are retired. A source
/// still in use simply refetches its tip.
pub const CHARTER_CACHE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Running admission of one read's files against its limits.
struct SourceTally {
    limits: SourceLimits,
    input: &'static str,
    files: usize,
    bytes: u64,
}

impl SourceTally {
    fn new(limits: SourceLimits, input: &'static str) -> Self {
        Self { limits, input, files: 0, bytes: 0 }
    }

    fn admit(&mut self, name: &str, size: u64) -> Result<(), String> {
        let SourceLimits { max_files, max_file_bytes, max_total_bytes } = self.limits;
        let input = self.input;
        if size > max_file_bytes {
            return Err(format!("{input} file {name} is {size} bytes, above the {max_file_bytes}-byte file limit"));
        }
        self.files += 1;
        if self.files > max_files {
            return Err(format!("{input} source exceeds the {max_files}-file limit at {name}"));
        }
        self.bytes += size;
        if self.bytes > max_total_bytes {
            return Err(format!("{input} source exceeds the {max_total_bytes}-byte total limit at {name}"));
        }
        Ok(())
    }
}

/// Read at most the admitted size, so a file growing after its size check
/// cannot exceed the limit either.
fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut contents = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit.saturating_add(1)).read_to_end(&mut contents))
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    if contents.len() as u64 > limit {
        return Err(format!("read {}: file exceeds the {limit}-byte file limit", path.display()));
    }
    Ok(contents)
}

/// Retire object caches below `cache` unused for [`CHARTER_CACHE_RETENTION`].
pub async fn retire_unused_caches(cache: &Path, vcs: &dyn Vcs) -> Result<Vec<PathBuf>, String> {
    let cutoff = SystemTime::now().checked_sub(CHARTER_CACHE_RETENTION).unwrap_or(SystemTime::UNIX_EPOCH);
    vcs.retire_revision_caches(cache, cutoff).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharterSnapshot {
    pub revision: String,
    pub files: BTreeMap<String, String>,
}

/// Resolve once, then read path-relative files from that immutable revision.
#[async_trait::async_trait]
pub trait RevisionedTree: Send + Sync {
    async fn resolve(&self, reference: &str) -> Result<String, String>;
    async fn read_files(&self, revision: &str, path: &str) -> Result<BTreeMap<String, String>, String>;
}

/// A local reference names the current directory contents (its spelling is ignored).
/// Resolution captures charter files and preserves their content-derived revision;
/// subsequent reads of that revision use the captured contents.
/// Captured revisions are retained for the tree lifetime. Construct a fresh tree
/// per source read, as read_charter_source does, to bound retained snapshots.
pub struct LocalDirectoryTree {
    directory: PathBuf,
    limits: SourceLimits,
    snapshots: Mutex<HashMap<String, LocalRevision>>,
}

impl LocalDirectoryTree {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory, limits: SOURCE_LIMITS, snapshots: Mutex::default() }
    }

    pub fn with_limits(mut self, limits: SourceLimits) -> Self {
        self.limits = limits;
        self
    }
}

#[async_trait::async_trait]
impl RevisionedTree for LocalDirectoryTree {
    async fn resolve(&self, _reference: &str) -> Result<String, String> {
        let directory = self.directory.clone();
        let limits = self.limits;
        let local =
            flotilla_provider_runtime::probe::blocking("local charter", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || {
                local_tree_snapshot(&directory, limits)
            })
            .await?;
        let revision = local.snapshot.revision.clone();
        self.snapshots.lock().expect("local tree snapshots poisoned").insert(revision.clone(), local);
        Ok(revision)
    }

    async fn read_files(&self, revision: &str, path: &str) -> Result<BTreeMap<String, String>, String> {
        let snapshots = self.snapshots.lock().expect("local tree snapshots poisoned");
        let local = snapshots.get(revision).ok_or("unknown local revision")?;
        let files = &local.snapshot.files;
        let paths = &local.paths;
        let normalized: PathBuf = Path::new(path).components().filter(|part| matches!(part, Component::Normal(_))).collect();
        let prefix = normalized.to_str().ok_or("charter path is not UTF-8")?;
        let selected: BTreeMap<_, _> = files
            .iter()
            .filter_map(|(name, contents)| {
                let relative = if prefix.is_empty() { name.as_str() } else { name.strip_prefix(prefix)?.strip_prefix('/')? };
                Some((relative.to_string(), contents.clone()))
            })
            .collect();
        if !prefix.is_empty() && !paths.iter().any(|name| name.strip_prefix(prefix).is_some_and(|suffix| suffix.starts_with('/'))) {
            return Err(format!("charter path {path} has no files at {revision}"));
        }
        Ok(selected)
    }
}

/// Git object reads are generic; this adapter owns charter selection and refusals.
pub struct GitRevisionedTree<'a> {
    pub vcs: &'a dyn Vcs,
    pub cache: &'a Path,
    pub repo: &'a str,
    pub limits: SourceLimits,
}

#[async_trait::async_trait]
impl RevisionedTree for GitRevisionedTree<'_> {
    async fn resolve(&self, reference: &str) -> Result<String, String> {
        self.vcs.fetch_revision(self.cache, self.repo, reference).await.map_err(|error| match error.as_str() {
            REVISION_FETCH_TIMEOUT => format!("{SOURCE_NOT_FETCHED}: fetch charter branch {reference}: timed out after 60s"),
            REVISION_FETCH_UNAVAILABLE => "bound charter inspection is unavailable".into(),
            _ => format!("{SOURCE_NOT_FETCHED}: {error}"),
        })
    }

    async fn read_files(&self, revision: &str, path: &str) -> Result<BTreeMap<String, String>, String> {
        let normalized: PathBuf = Path::new(path).components().filter(|part| matches!(part, Component::Normal(_))).collect();
        let prefix = normalized.to_str().ok_or("charter path is not UTF-8")?;
        let entries = self.vcs.files_at_revision(self.cache, self.repo, revision, path).await?;
        if !prefix.is_empty() && entries.is_empty() {
            return Err(format!("charter path {path} has no files at {revision}"));
        }
        // Admit every selected file from tree metadata before reading any blob.
        let mut tally = SourceTally::new(self.limits, "charter");
        let mut selected = Vec::new();
        for (name, entry) in entries {
            if !is_charter_file(Path::new(&name)) {
                continue;
            }
            let full = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            match entry {
                TreeEntry::File(file) => {
                    tally.admit(&full, file.size())?;
                    selected.push((name, full, file));
                }
                TreeEntry::Symlink | TreeEntry::Submodule => return Err(format!("charter path {full} is not a regular file")),
            }
        }
        let mut files = BTreeMap::new();
        for (name, full, file) in selected {
            let contents = file.read().await.map_err(|error| format!("read charter {full}: {error}"))?;
            let contents = String::from_utf8(contents).map_err(|_| format!("read charter {full}: stream did not contain valid UTF-8"))?;
            files.insert(name, contents);
        }
        Ok(files)
    }
}

/// The exclusion one daemon's charter authors share, one lock per namespace: the fleet's manifest
/// reconciliation and project registration and refresh write the same definitions, so each takes
/// its namespace's lock first. A clone shares the locks; each daemon holds its own, so two daemons
/// in one process (a shared test binary) never wait on each other's store (#4807). Weak entries
/// keep a namespace no author holds from retaining its lock.
#[derive(Clone, Default)]
pub struct AuthoringLocks(Arc<flotilla_provider_runtime::weak_registry::WeakRegistry<String, tokio::sync::Mutex<()>>>);

impl AuthoringLocks {
    /// `namespace`'s lock. Release its guard before entering another charter-authoring operation.
    pub fn namespace(&self, namespace: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.0.get(namespace)
    }
}

/// Where a charter source stands, told without reading its files: two that are equal are of the
/// same contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceHead {
    /// The commit its branch was fetched at.
    Commit(String),
    Directory(DirectoryListing),
}

/// Every entry below a local directory, as its file system describes it. An entry written to moves
/// its times, and one replaced has another inode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryListing {
    entries: BTreeMap<PathBuf, ListedEntry>,
    settled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListedEntry {
    kind: std::fs::FileType,
    size: u64,
    modified: SystemTime,
    identity: Option<EntryIdentity>,
}

/// What tells an entry from one put in its place with the same size and times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntryIdentity {
    inode: u64,
    /// Seconds and nanoseconds of the entry's last change of any kind, which no writer can set.
    changed: (i64, i64),
}

#[cfg(unix)]
fn identity(metadata: &std::fs::Metadata) -> Option<EntryIdentity> {
    use std::os::unix::fs::MetadataExt;
    Some(EntryIdentity { inode: metadata.ino(), changed: (metadata.ctime(), metadata.ctime_nsec()) })
}

/// Nothing here says it, so no listing tells every change and the files are read each time.
#[cfg(not(unix))]
fn identity(_: &std::fs::Metadata) -> Option<EntryIdentity> {
    None
}

/// How long after an entry is written a second write may still leave it the same times: file
/// systems stamp from a clock that ticks every few milliseconds.
const FILE_TIME_GRANULARITY: Duration = Duration::from_millis(100);

impl DirectoryListing {
    /// Lists `root`, leaving out `.git`, whose changes are no charter's. Blocking.
    pub fn read(root: &Path) -> Result<Self, String> {
        let mut entries = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            let failed = |error: std::io::Error| format!("read {}: {error}", directory.display());
            for entry in std::fs::read_dir(&directory).map_err(failed)? {
                let entry = entry.map_err(failed)?;
                if entry.file_name() == ".git" {
                    continue;
                }
                let path = entry.path();
                let metadata = entry.metadata().map_err(|error| format!("inspect {}: {error}", path.display()))?;
                if metadata.is_dir() {
                    pending.push(path.clone());
                }
                let listed = ListedEntry {
                    kind: metadata.file_type(),
                    size: metadata.len(),
                    modified: metadata.modified().map_err(|error| format!("inspect {}: {error}", path.display()))?,
                    identity: identity(&metadata),
                };
                entries.insert(path, listed);
            }
        }
        let still = SystemTime::now().checked_sub(FILE_TIME_GRANULARITY).unwrap_or(SystemTime::UNIX_EPOCH);
        Ok(Self { settled: entries.values().all(|entry| entry.identity.is_some() && entry.modified <= still), entries })
    }
}

impl SourceHead {
    /// Whether any later change to the source gives it another head: a directory written to as it
    /// was listed may be written again unseen, as may any whose file system names no entry's identity.
    pub fn tells_changes(&self) -> bool {
        match self {
            Self::Commit(_) => true,
            Self::Directory(listing) => listing.settled,
        }
    }
}

/// Fetches `source`'s branch into `cache`, or lists its directory, reading none of its files.
pub async fn source_head(source: &CharterSource, cache: &Path, vcs: Option<&dyn Vcs>) -> Result<SourceHead, String> {
    source.validate()?;
    source_read(async {
        match source {
            CharterSource::Repository { repo, branch, .. } => {
                let vcs = vcs.ok_or("charter VCS provider unavailable")?;
                GitRevisionedTree { vcs, cache, repo, limits: SOURCE_LIMITS }.resolve(branch).await.map(SourceHead::Commit)
            }
            CharterSource::LocalDirectory { directory } => {
                let directory = PathBuf::from(directory.as_str());
                flotilla_provider_runtime::probe::blocking("local charter", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || {
                    DirectoryListing::read(&directory)
                })
                .await
                .map(SourceHead::Directory)
            }
        }
    })
    .await
}

/// The cache holds Git objects only. No checkout, reset, or fast-forward step
/// occurs, and all blobs are read at one fetched commit.
pub async fn read_charter_source(source: &CharterSource, cache: &Path, vcs: Option<&dyn Vcs>) -> Result<CharterSnapshot, String> {
    read_charter_at(source, &source_head(source, cache, vcs).await?, cache, vcs).await
}

/// Reads `source` where [`source_head`] found it: a branch at the commit fetched then, a directory
/// as it is now.
pub async fn read_charter_at(
    source: &CharterSource,
    head: &SourceHead,
    cache: &Path,
    vcs: Option<&dyn Vcs>,
) -> Result<CharterSnapshot, String> {
    source.validate()?;
    source_read(async {
        match (source, head) {
            (CharterSource::Repository { repo, path, .. }, SourceHead::Commit(revision)) => {
                let vcs = vcs.ok_or("charter VCS provider unavailable")?;
                let tree = GitRevisionedTree { vcs, cache, repo, limits: SOURCE_LIMITS };
                let files = tree.read_files(revision, path).await?;
                Ok(CharterSnapshot { revision: revision.clone(), files })
            }
            (CharterSource::Repository { repo, .. }, SourceHead::Directory(_)) => Err(format!("charter repository {repo} was not fetched")),
            (CharterSource::LocalDirectory { directory }, _) => {
                let tree = LocalDirectoryTree::new(PathBuf::from(directory.as_str()));
                let revision = tree.resolve("").await?;
                let files = tree.read_files(&revision, ".").await?;
                Ok(CharterSnapshot { revision, files })
            }
        }
    })
    .await
}

/// The conventional project image layer directory (ADR 0062), at the root of
/// a project's primary repository.
pub const PROJECT_IMAGE_LAYER_PATH: &str = ".flotilla/image";

/// A delegated charter's (named ops home's) image layer directory, relative
/// to the charter path.
pub const CHARTER_IMAGE_LAYER_PATH: &str = "image";

/// Marks ImageLayers the primary-repository sync authored.
// Declared in flotilla-resources for the definitions import (#3824 layer 2b); this path goes with
// the annotation writers when the definitions move onto the engine (layer 2b-ii).
pub use flotilla_resources::definition_provenance::PROJECT_IMAGE_MANAGER;

/// Every regular file of one layer directory at one revision, keyed by path
/// relative to the directory. Unlike charter reads, no extension filter
/// applies: fragments and context files are layer inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerDirectorySnapshot {
    pub revision: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// A charter's image layer directory below its charter path (or local
/// directory).
pub fn charter_image_layer_source(source: &CharterSource) -> CharterSource {
    match source {
        CharterSource::Repository { repo, branch, path } => CharterSource::Repository {
            repo: repo.clone(),
            branch: branch.clone(),
            path: Path::new(path.as_str()).join(CHARTER_IMAGE_LAYER_PATH).to_string_lossy().into_owned().into(),
        },
        CharterSource::LocalDirectory { directory } => CharterSource::LocalDirectory {
            directory: Path::new(directory.as_str()).join(CHARTER_IMAGE_LAYER_PATH).to_string_lossy().into_owned().into(),
        },
    }
}

/// Read a layer directory at the source's head as last fetched. `None` means
/// the directory does not exist at that revision: the project has no layer.
pub async fn read_layer_directory(
    source: &CharterSource,
    cache: &Path,
    vcs: Option<&dyn Vcs>,
) -> Result<Option<LayerDirectorySnapshot>, String> {
    source.validate()?;
    source_read(async {
        match source {
            CharterSource::Repository { repo, branch, path } => {
                let vcs = vcs.ok_or("layer VCS provider unavailable")?;
                let tree = GitRevisionedTree { vcs, cache, repo, limits: SOURCE_LIMITS };
                let revision = tree.resolve(branch).await?;
                let entries = vcs.files_at_revision(cache, repo, &revision, path).await?;
                if entries.is_empty() {
                    return Ok(None);
                }
                let mut tally = SourceTally::new(SOURCE_LIMITS, "layer");
                let mut selected = Vec::new();
                for (name, entry) in entries {
                    match entry {
                        TreeEntry::File(file) => {
                            tally.admit(&name, file.size())?;
                            selected.push((name, file));
                        }
                        TreeEntry::Symlink | TreeEntry::Submodule => return Err(format!("layer path {name} is not a regular file")),
                    }
                }
                let mut files = BTreeMap::new();
                for (name, file) in selected {
                    files.insert(name.clone(), file.read().await.map_err(|error| format!("read layer file {name}: {error}"))?);
                }
                Ok(Some(LayerDirectorySnapshot { revision, files }))
            }
            CharterSource::LocalDirectory { directory } => {
                let directory = PathBuf::from(directory.as_str());
                flotilla_provider_runtime::probe::blocking(
                    "local image layer",
                    flotilla_provider_runtime::probe::PROBE_TIMEOUT,
                    move || local_layer_directory(&directory, SOURCE_LIMITS),
                )
                .await
            }
        }
    })
    .await
}

fn local_layer_directory(root: &Path, limits: SourceLimits) -> Result<Option<LayerDirectorySnapshot>, String> {
    fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>, tally: &mut SourceTally) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|error| format!("read {}: {error}", dir.display()))? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_symlink() {
                return Err(format!("layer directory contains symlink {}", path.display()));
            }
            if kind.is_dir() {
                collect(root, &path, files, tally)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
                let relative = relative.to_str().ok_or("layer path is not UTF-8")?.replace(std::path::MAIN_SEPARATOR, "/");
                let size = entry.metadata().map_err(|error| format!("inspect {}: {error}", path.display()))?.len();
                tally.admit(&relative, size)?;
                files.insert(relative, read_bounded(&path, tally.limits.max_file_bytes)?);
            }
        }
        Ok(())
    }
    if !root.is_dir() {
        return Ok(None);
    }
    let mut files = BTreeMap::new();
    collect(root, root, &mut files, &mut SourceTally::new(limits, "layer"))?;
    let mut digest = Sha256::new();
    for (path, contents) in &files {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((contents.len() as u64).to_be_bytes());
        digest.update(contents);
    }
    Ok(Some(LayerDirectorySnapshot { revision: format!("local:{:x}", digest.finalize()), files }))
}

pub fn is_charter_file(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        matches!(extension.to_ascii_lowercase().as_str(), "md" | "markdown" | "yaml" | "yml" | "json" | "toml" | "txt")
    })
}

struct LocalRevision {
    snapshot: CharterSnapshot,
    paths: BTreeSet<String>,
}

fn local_tree_snapshot(root: &Path, limits: SourceLimits) -> Result<LocalRevision, String> {
    fn collect(
        root: &Path,
        dir: &Path,
        files: &mut BTreeMap<String, String>,
        paths: &mut BTreeSet<String>,
        tally: &mut SourceTally,
    ) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|error| format!("read {}: {error}", dir.display()))? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if entry.file_name() == ".git" {
                continue;
            }
            if kind.is_symlink() {
                return Err(format!("charter source contains symlink {}", path.display()));
            }
            if kind.is_dir() {
                collect(root, &path, files, paths, tally)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
                paths.insert(relative.to_string_lossy().into_owned());
                if !is_charter_file(&path) {
                    continue;
                }
                let relative = relative.to_str().ok_or("charter path is not UTF-8")?.to_string();
                let size = entry.metadata().map_err(|error| format!("inspect {}: {error}", path.display()))?.len();
                tally.admit(&relative, size)?;
                let contents = String::from_utf8(read_bounded(&path, tally.limits.max_file_bytes)?)
                    .map_err(|_| format!("read {}: stream did not contain valid UTF-8", path.display()))?;
                files.insert(relative, contents);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    let mut paths = BTreeSet::new();
    collect(root, root, &mut files, &mut paths, &mut SourceTally::new(limits, "charter"))?;
    let mut digest = Sha256::new();
    for (path, contents) in &files {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((contents.len() as u64).to_be_bytes());
        digest.update(contents.as_bytes());
    }
    Ok(LocalRevision { snapshot: CharterSnapshot { revision: format!("local:{:x}", digest.finalize()), files }, paths })
}

pub use flotilla_resources::manifest_roots::source_status;

pub fn ops_root_name(project: &str, member: &flotilla_resources::ProjectRepositorySpec, host: &str) -> String {
    let store = serde_json::to_string(&(host, project, &member.repo, &member.subpath)).expect("charter identity is serializable");
    format!("ops-{:x}", Sha256::digest(store.as_bytes()))
}

#[cfg(test)]
mod tests {
    use flotilla_discovery_testkit::FakeCheckoutManager;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::ChannelLabel;
    use flotilla_provider_runtime::CommandRunner;
    use flotilla_provider_runtime::ProcessCommandRunner;
    use flotilla_vcs::providers::clone::ReferenceCloneStrategy;
    use flotilla_vcs::vcs::FlotillaVcs;
    use flotilla_vcs::vcs::GitCheckoutStrategy;

    async fn fixture_git(root: &Path, args: &[&str]) {
        ProcessCommandRunner.run("git", args, root, &ChannelLabel::Default).await.expect("fixture git");
    }

    fn git_tree_provider(root: &Path) -> FlotillaVcs {
        git_tree_provider_with_runner(root, Arc::new(ProcessCommandRunner))
    }

    fn git_tree_provider_with_runner(root: &Path, runner: Arc<dyn CommandRunner>) -> FlotillaVcs {
        let strategy = GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(
            runner.clone(),
            ExecutionEnvironmentPath::new(root.join(".git")),
        ));
        FlotillaVcs::new(ExecutionEnvironmentPath::new(root), runner, strategy)
    }

    async fn write_tree(root: &Path) {
        for directory in ["ops/nested", "ops-other", "ignored"] {
            std::fs::create_dir_all(root.join(directory)).expect("fixture directory");
        }
        for (path, text) in
            [("README.md", "root"), ("ops/project.YAML", "project"), ("ops/nested/guide.txt", "guide"), ("ops-other/no.md", "sibling")]
        {
            std::fs::write(root.join(path), text).expect("fixture file");
        }
        for path in ["ops/blob.bin", "ignored/blob.bin"] {
            std::fs::write(root.join(path), [0xff, 0x00]).expect("ignored binary");
        }
        fixture_git(root, &["init", "-b", "main"]).await;
        fixture_git(root, &["add", "."]).await;
        fixture_git(root, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "fixture"]).await;
    }

    // Both adapters resolve stable revisions, return path-relative charter files,
    // reject missing paths, and keep similarly prefixed siblings out of a subtree.
    async fn revisioned_tree_contract(tree: &dyn RevisionedTree) -> String {
        let revision = tree.resolve("main").await.expect("resolve reference");
        assert!(!revision.is_empty());
        assert_eq!(tree.resolve("main").await.expect("stable reference"), revision);
        let expected = BTreeMap::from([("project.YAML".into(), "project".into()), ("nested/guide.txt".into(), "guide".into())]);
        assert_eq!(tree.read_files(&revision, "ops").await.expect("subtree"), expected);
        assert_eq!(tree.read_files(&revision, "./ops/").await.expect("normalized subtree"), expected);
        let root = tree.read_files(&revision, ".").await.expect("root tree");
        assert_eq!(root.len(), 4);
        assert_eq!(root["README.md"], "root");
        assert!(tree.read_files(&revision, "ignored").await.expect("ignored-only subtree").is_empty());
        assert_eq!(
            tree.read_files(&revision, "missing").await.expect_err("source refusal"),
            format!("charter path missing has no files at {revision}")
        );
        assert!(tree.read_files("unknown", ".").await.is_err());
        revision
    }

    // ADR 0062: a layer directory reads every regular file below the
    // conventional path at the branch head, binary and extension-less files
    // included; an absent directory is the opt-out (no layer), through both
    // the Git and local adapters.
    #[tokio::test]
    async fn layer_directories_read_all_files_or_report_absence() {
        let dir = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        write_tree(dir.path()).await;
        let layer = dir.path().join("ops").join(CHARTER_IMAGE_LAYER_PATH);
        std::fs::create_dir_all(layer.join("prelude.d")).expect("layer directory");
        std::fs::write(layer.join("layer.yaml"), "name: native\n").expect("definition");
        std::fs::write(layer.join("Dockerfile.fragment"), "FROM ${BASE}\n").expect("fragment");
        std::fs::write(layer.join("prelude.d/50-native.sh"), [0x23, 0x21, 0xff]).expect("context file");
        fixture_git(dir.path(), &["add", "."]).await;
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "layer"]).await;
        let vcs = git_tree_provider(dir.path());
        let repo = dir.path().to_str().expect("repository path").to_string();
        let expected = BTreeMap::from([
            ("Dockerfile.fragment".to_string(), b"FROM ${BASE}\n".to_vec()),
            ("layer.yaml".to_string(), b"name: native\n".to_vec()),
            ("prelude.d/50-native.sh".to_string(), vec![0x23, 0x21, 0xff]),
        ]);
        let git = charter_image_layer_source(&CharterSource::Repository {
            repo: repo.as_str().into(),
            branch: "main".into(),
            path: "ops".into(),
        });
        let snapshot = read_layer_directory(&git, cache.path(), Some(&vcs)).await.expect("git layer").expect("present");
        assert_eq!(snapshot.files, expected);
        let local = charter_image_layer_source(&CharterSource::LocalDirectory {
            directory: dir.path().join("ops").to_string_lossy().into_owned().into(),
        });
        let snapshot = read_layer_directory(&local, cache.path(), None).await.expect("local layer").expect("present");
        assert_eq!(snapshot.files, expected);
        let absent =
            charter_image_layer_source(&CharterSource::Repository { repo: repo.into(), branch: "main".into(), path: "ops-other".into() });
        assert_eq!(read_layer_directory(&absent, cache.path(), Some(&vcs)).await.expect("absent git layer"), None);
        let absent = charter_image_layer_source(&CharterSource::LocalDirectory {
            directory: dir.path().join("ignored").to_string_lossy().into_owned().into(),
        });
        assert_eq!(read_layer_directory(&absent, cache.path(), None).await.expect("absent local layer"), None);
    }

    #[tokio::test]
    async fn local_revisioned_tree_contract() {
        let dir = tempfile::tempdir().expect("source");
        write_tree(dir.path()).await;
        let tree = LocalDirectoryTree::new(dir.path().to_path_buf());
        let revision = revisioned_tree_contract(&tree).await;
        std::fs::write(dir.path().join("README.md"), "edited").expect("edit");
        let next = tree.resolve("main").await.expect("resolve edit");
        assert_ne!(next, revision);
        assert_eq!(tree.read_files(&revision, ".").await.expect("immutable capture")["README.md"], "root");
        assert_eq!(tree.read_files(&next, ".").await.expect("new capture")["README.md"], "edited");
    }

    #[tokio::test]
    async fn git_revisioned_tree_contract() {
        let dir = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        write_tree(dir.path()).await;
        let vcs = git_tree_provider(dir.path());
        let repo = dir.path().to_str().expect("repository path");
        let tree = GitRevisionedTree { vcs: &vcs, cache: cache.path(), repo, limits: SOURCE_LIMITS };
        let revision = revisioned_tree_contract(&tree).await;
        // The generic VCS operation includes non-charter binary blobs unchanged.
        let files = vcs.files_at_revision(cache.path(), repo, &revision, "ops").await.expect("generic tree");
        let TreeEntry::File(binary) = &files["blob.bin"] else {
            panic!("regular binary blob");
        };
        assert_eq!(binary.read().await.expect("binary bytes"), [0xff, 0x00]);
        fixture_git(dir.path(), &["switch", "-c", "candidate"]).await;
        std::fs::write(dir.path().join("README.md"), "edited").expect("edit");
        fixture_git(dir.path(), &["add", "."]).await;
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "edit"]).await;
        let next = tree.resolve("candidate").await.expect("resolve another reference");
        assert_ne!(next, revision);
        assert_eq!(tree.read_files(&revision, ".").await.expect("immutable revision")["README.md"], "root");
        assert_eq!(tree.read_files(&next, ".").await.expect("new revision")["README.md"], "edited");
        assert!(tree.resolve("missing").await.is_err());
    }

    // Empty roots are valid for both implementations; a nonexistent directory is not.
    #[tokio::test]
    async fn empty_revisioned_trees() {
        let dir = tempfile::tempdir().expect("empty source");
        fixture_git(dir.path(), &["init", "-b", "main"]).await;
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "empty"])
            .await;
        let vcs = git_tree_provider(dir.path());
        let cache = tempfile::tempdir().expect("cache");
        let local = LocalDirectoryTree::new(dir.path().to_path_buf());
        let git = GitRevisionedTree {
            vcs: &vcs,
            cache: cache.path(),
            repo: dir.path().to_str().expect("repository path"),
            limits: SOURCE_LIMITS,
        };
        for tree in [&local as &dyn RevisionedTree, &git] {
            let revision = tree.resolve("main").await.expect("empty revision");
            assert!(tree.read_files(&revision, ".").await.expect("empty tree").is_empty());
            assert!(tree.read_files(&revision, "./").await.expect("normalized empty root").is_empty());
            assert!(tree.read_files(&revision, "missing").await.is_err());
        }
        assert!(LocalDirectoryTree::new(dir.path().join("missing")).resolve("main").await.is_err());
    }

    // Ignored filenames need not be UTF-8, just as ignored contents need not be
    // text. They must not change the existing local charter content digest.
    #[cfg(unix)]
    #[tokio::test]
    async fn local_tree_ignores_non_utf8_binary_filenames() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().expect("source");
        std::fs::write(dir.path().join("policy.yaml"), "policy").expect("charter");
        let tree = LocalDirectoryTree::new(dir.path().to_path_buf());
        let revision = tree.resolve("main").await.expect("revision");
        let ignored = std::ffi::OsString::from_vec(b"\xff.bin".to_vec());
        // APFS refuses non-UTF-8 names (EILSEQ), so such files cannot exist there.
        match std::fs::write(dir.path().join(ignored), [0xff]) {
            Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => return,
            result => result.expect("ignored binary"),
        }
        assert_eq!(tree.resolve("main").await.expect("ignored filename"), revision);
        assert_eq!(tree.read_files(&revision, ".").await.expect("charter"), BTreeMap::from([("policy.yaml".into(), "policy".into())]));
    }

    // This double observes the subprocess boundary, forwarding real Git reads.
    struct ObservedBlobRunner {
        reads: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl CommandRunner for ObservedBlobRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(cmd, args).await
        }
        async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, output: &Path) -> Result<(), String> {
            self.reads.lock().expect("blob read log").push(args.last().expect("blob command argument").to_string());
            ProcessCommandRunner.run_to_file(cmd, args, cwd, output).await
        }
    }

    // Charter reads must not perform blob I/O for ignored files; generic tree
    // enumeration must still expose those files for another consumer to read.
    #[tokio::test]
    async fn charter_reads_only_selected_blobs() {
        let dir = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        write_tree(dir.path()).await;
        let runner = Arc::new(ObservedBlobRunner { reads: Mutex::default() });
        let vcs = git_tree_provider_with_runner(dir.path(), runner.clone());
        let repo = dir.path().to_str().expect("repository path");
        let tree = GitRevisionedTree { vcs: &vcs, cache: cache.path(), repo, limits: SOURCE_LIMITS };
        let revision = tree.resolve("main").await.expect("revision");
        let files = vcs.files_at_revision(cache.path(), repo, &revision, "ops").await.expect("generic enumeration");
        assert!(files.contains_key("blob.bin"));
        assert!(runner.reads.lock().expect("blob read log").is_empty());
        tree.read_files(&revision, "ops").await.expect("charter read");
        assert_eq!(
            *runner.reads.lock().expect("blob read log"),
            [format!("{revision}:ops/nested/guide.txt"), format!("{revision}:ops/project.YAML")]
        );
        let TreeEntry::File(file) = &files["blob.bin"] else {
            panic!("regular blob");
        };
        assert_eq!(file.read().await.expect("generic binary read"), [0xff, 0x00]);
    }

    // #2743: both adapters admit a source exactly when its selected files fit
    // every limit. Refusals name the limit, and the Git adapter refuses from
    // tree metadata without reading any blob. Ignored files never count.
    #[hegel::test(test_cases = 30)]
    fn source_limits_refuse_oversized_charters(tc: hegel::TestCase) {
        // Sizes straddle the per-file bound; counts straddle the file bound.
        let sizes = tc.draw(gs::vecs(gs::integers::<usize>().min_value(0).max_value(12)).min_size(0).max_size(5));
        let limits = SourceLimits {
            max_files: tc.draw(gs::integers::<usize>().min_value(0).max_value(4)),
            max_file_bytes: tc.draw(gs::integers::<u64>().min_value(0).max_value(10)),
            max_total_bytes: tc.draw(gs::integers::<u64>().min_value(0).max_value(30)),
        };
        let admitted = sizes.len() <= limits.max_files
            && sizes.iter().all(|size| *size as u64 <= limits.max_file_bytes)
            && sizes.iter().sum::<usize>() as u64 <= limits.max_total_bytes;
        tokio::runtime::Runtime::new().expect("runtime").block_on(async {
            let dir = tempfile::tempdir().expect("source");
            let cache = tempfile::tempdir().expect("cache");
            let expected =
                sizes.iter().enumerate().map(|(index, size)| (format!("f{index}.yaml"), "x".repeat(*size))).collect::<BTreeMap<_, _>>();
            for (name, contents) in &expected {
                std::fs::write(dir.path().join(name), contents).expect("charter file");
            }
            std::fs::write(dir.path().join("ignored.bin"), vec![0; 64]).expect("ignored file");
            fixture_git(dir.path(), &["init", "-b", "main"]).await;
            fixture_git(dir.path(), &["add", "."]).await;
            fixture_git(
                dir.path(),
                &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "sized"],
            )
            .await;
            let runner = Arc::new(ObservedBlobRunner { reads: Mutex::default() });
            let vcs = git_tree_provider_with_runner(dir.path(), runner.clone());
            let git = GitRevisionedTree { vcs: &vcs, cache: cache.path(), repo: dir.path().to_str().expect("repository path"), limits };
            let local = LocalDirectoryTree::new(dir.path().to_path_buf()).with_limits(limits);
            let revision = git.resolve("main").await.expect("git revision");
            let read = git.read_files(&revision, ".").await;
            assert_eq!(runner.reads.lock().expect("blob read log").is_empty(), !admitted || expected.is_empty(), "{read:?}");
            let local_read = match local.resolve("main").await {
                Ok(revision) => local.read_files(&revision, ".").await,
                Err(error) => Err(error),
            };
            for result in [read, local_read] {
                match result {
                    Ok(files) => {
                        assert!(admitted);
                        assert_eq!(files, expected);
                    }
                    Err(error) => {
                        assert!(!admitted, "{error}");
                        assert!(error.contains("limit"), "{error}");
                    }
                }
            }
        });
    }

    // #2743: the documented default bounds refuse a layer or charter file one
    // byte over 1 MiB through both sources, and admit one exactly at it.
    #[tokio::test]
    async fn default_limits_bound_layer_and_charter_files() {
        let dir = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        let layer = dir.path().join("ops").join(CHARTER_IMAGE_LAYER_PATH);
        std::fs::create_dir_all(&layer).expect("layer directory");
        let limit = SOURCE_LIMITS.max_file_bytes as usize;
        std::fs::write(layer.join("context.bin"), vec![b'x'; limit]).expect("boundary layer file");
        std::fs::write(dir.path().join("ops/policy.yaml"), "x".repeat(limit)).expect("boundary charter file");
        fixture_git(dir.path(), &["init", "-b", "main"]).await;
        fixture_git(dir.path(), &["add", "."]).await;
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "boundary"]).await;
        let vcs = git_tree_provider(dir.path());
        let repo = dir.path().to_str().expect("repository path").to_string();
        let git = CharterSource::Repository { repo: repo.into(), branch: "main".into(), path: "ops".into() };
        let local = CharterSource::LocalDirectory { directory: dir.path().join("ops").to_string_lossy().into_owned().into() };
        for source in [&git, &local] {
            assert!(read_charter_source(source, cache.path(), Some(&vcs))
                .await
                .expect("boundary charter")
                .files
                .contains_key("policy.yaml"));
            assert!(read_layer_directory(&charter_image_layer_source(source), cache.path(), Some(&vcs))
                .await
                .expect("boundary layer")
                .is_some());
        }
        std::fs::write(layer.join("context.bin"), vec![b'x'; limit + 1]).expect("oversized layer file");
        std::fs::write(dir.path().join("ops/policy.yaml"), "x".repeat(limit + 1)).expect("oversized charter file");
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-am", "oversized"]).await;
        for source in [&git, &local] {
            let error = read_charter_source(source, cache.path(), Some(&vcs)).await.expect_err("oversized charter");
            assert!(
                error.contains("charter file ") && error.contains("policy.yaml is 1048577 bytes, above the 1048576-byte file limit"),
                "{error}"
            );
            let error =
                read_layer_directory(&charter_image_layer_source(source), cache.path(), Some(&vcs)).await.expect_err("oversized layer");
            assert_eq!(error, "layer file context.bin is 1048577 bytes, above the 1048576-byte file limit");
        }
    }

    // A leftover shallow.lock must recover through the real RevisionedTree/Vcs
    // path. This runner replaces only the Git subprocess, not the recovery logic.
    #[tokio::test]
    async fn charter_refresh_recovers_leftover_shallow_lock() {
        struct Git;
        #[async_trait::async_trait]
        impl CommandRunner for Git {
            async fn run(&self, _: &str, args: &[&str], cwd: &Path, _: &ChannelLabel) -> Result<String, String> {
                if args.contains(&"fetch") {
                    for name in ["shallow.lock", "FETCH_HEAD.lock", "packed-refs.lock", "config.lock", "HEAD.lock"] {
                        if cwd.join(name).exists() {
                            return Err(format!("Unable to create {}/{name}: File exists", cwd.display()));
                        }
                    }
                }
                Ok(if args.contains(&"ls-tree") {
                    "100644 blob abc 5\tproject.yaml\0".into()
                } else if args.contains(&"rev-parse") {
                    "commit".into()
                } else {
                    String::new()
                })
            }
            async fn run_output(
                &self,
                _: &str,
                _: &[&str],
                _: &Path,
                _: &ChannelLabel,
            ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
                unreachable!()
            }
            async fn run_to_file(&self, _: &str, _: &[&str], _: &Path, destination: &Path) -> Result<(), String> {
                tokio::fs::write(destination, "hello").await.map_err(|error| error.to_string())
            }
            async fn exists(&self, _: &str, _: &[&str]) -> bool {
                true
            }
        }
        let cache = tempfile::tempdir().unwrap();
        let repo = "https://example.test/charter";
        let directory = cache.path().join(format!("{:x}", Sha256::digest(repo.as_bytes())));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        for name in ["shallow.lock", "FETCH_HEAD.lock", "packed-refs.lock", "config.lock", "HEAD.lock"] {
            tokio::fs::write(directory.join(name), "leftover").await.unwrap();
        }
        tokio::fs::create_dir_all(directory.join("objects/pack")).await.unwrap();
        tokio::fs::write(directory.join("objects/pack/tmp_unrelated"), "keep").await.unwrap();
        let vcs = FlotillaVcs::object_cache(Arc::new(Git));
        let source = CharterSource::Repository { repo: repo.into(), branch: "main".into(), path: ".".into() };
        let snapshot = read_charter_source(&source, cache.path(), Some(&vcs)).await.expect("recovered refresh");
        assert_eq!(snapshot.revision, "commit");
        assert_eq!(snapshot.files, BTreeMap::from([("project.yaml".into(), "hello".into())]));
        assert!(!directory.join("shallow.lock").exists());
        assert_eq!(tokio::fs::read_to_string(directory.join("objects/pack/tmp_unrelated")).await.unwrap(), "keep");
    }

    // This double stands in for a hung Git subprocess; all earlier commands finish.
    struct HungFetchRunner;

    #[async_trait::async_trait]
    impl CommandRunner for HungFetchRunner {
        async fn run(&self, _cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            if args.contains(&"fetch") {
                std::future::pending().await
            } else {
                Ok(String::new())
            }
        }
        async fn run_output(
            &self,
            _cmd: &str,
            _args: &[&str],
            _cwd: &Path,
            _label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            unreachable!("tree fetch uses run")
        }
        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            true
        }
    }

    // The adapter preserves the 60-second fetch deadline and its existing text;
    // source reads retain their independent 30-second ceiling.
    #[tokio::test(start_paused = true)]
    async fn git_fetch_deadline_preserves_error_text() {
        let dir = tempfile::tempdir().expect("cache");
        let runner: Arc<dyn CommandRunner> = Arc::new(HungFetchRunner);
        let strategy =
            GitCheckoutStrategy::ReferenceClone(ReferenceCloneStrategy::new(runner.clone(), ExecutionEnvironmentPath::new(dir.path())));
        let vcs = FlotillaVcs::new(ExecutionEnvironmentPath::new(dir.path()), runner, strategy);
        let tree = GitRevisionedTree { vcs: &vcs, cache: dir.path(), repo: "https://example.test/repo", limits: SOURCE_LIMITS };
        assert_eq!(
            tree.resolve("main").await.expect_err("source refusal"),
            "charter source not fetched: fetch charter branch main: timed out after 60s"
        );
        let source = CharterSource::Repository { repo: "https://example.test/repo".into(), branch: "main".into(), path: ".".into() };
        assert_eq!(
            read_charter_source(&source, dir.path(), Some(&vcs)).await.expect_err("source refusal"),
            "charter source not fetched: charter source read exceeded 30 seconds"
        );
    }

    // Selected invalid text remains a source refusal; ignored binary files do not.
    #[tokio::test]
    async fn revisioned_trees_refuse_invalid_charter_text() {
        let dir = tempfile::tempdir().expect("source");
        let cache = tempfile::tempdir().expect("cache");
        write_tree(dir.path()).await;
        std::fs::write(dir.path().join("invalid.yaml"), [0xff]).expect("invalid text");
        fixture_git(dir.path(), &["add", "."]).await;
        fixture_git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "invalid text"]).await;
        assert!(LocalDirectoryTree::new(dir.path().to_path_buf())
            .resolve("main")
            .await
            .expect_err("source refusal")
            .contains("invalid.yaml"));
        let vcs = git_tree_provider(dir.path());
        let tree = GitRevisionedTree {
            vcs: &vcs,
            cache: cache.path(),
            repo: dir.path().to_str().expect("repository path"),
            limits: SOURCE_LIMITS,
        };
        let revision = tree.resolve("main").await.expect("git resolves invalid text");
        assert_eq!(
            tree.read_files(&revision, ".").await.expect_err("source refusal"),
            "read charter invalid.yaml: stream did not contain valid UTF-8"
        );
    }

    // Glue: providers without tree inspection preserve the existing charter refusal.
    #[tokio::test]
    async fn unavailable_revisioned_tree_preserves_charter_error() {
        let vcs = FakeCheckoutManager::new();
        let tree = GitRevisionedTree { vcs: &vcs, cache: Path::new("unused"), repo: "https://example.test/repo", limits: SOURCE_LIMITS };
        assert_eq!(tree.resolve("main").await.expect_err("source refusal"), "bound charter inspection is unavailable");
    }

    // #2777 review: a hung source must relinquish namespace authoring rather
    // than block unrelated Projects indefinitely.
    #[tokio::test(start_paused = true)]
    async fn source_read_deadline_releases_authoring_lock() {
        let lock = super::AuthoringLocks::default().namespace("deadline-test");
        let guard = lock.lock().await;
        let error = super::source_read(std::future::pending::<Result<(), String>>()).await.expect_err("deadline");
        assert!(error.contains("30 seconds"));
        drop(guard);
        assert!(lock.try_lock().is_ok());
    }

    // Behaviour (#4807): a namespace's authoring lock excludes the authors of one daemon, which
    // share its locks, and never another daemon's, whose locks are its own however its namespace
    // is named.
    #[test]
    fn a_daemons_authoring_locks_exclude_its_own_authors_only() {
        let daemon = super::AuthoringLocks::default();
        let reconciler = daemon.clone();
        let other = super::AuthoringLocks::default();

        let held = daemon.namespace("flotilla");
        let _guard = held.try_lock().expect("an unheld namespace");
        assert!(reconciler.namespace("flotilla").try_lock().is_err(), "the same daemon's author waits");
        assert!(reconciler.namespace("other").try_lock().is_ok(), "another namespace of the daemon proceeds");
        assert!(other.namespace("flotilla").try_lock().is_ok(), "another daemon's author of the namespace proceeds");
    }
    use hegel::generators as gs;

    use super::*;

    // #2720: failure retains the applied revision; recovery replaces it and
    // clears source attention. Repeated identical failures preserve stall time.
    #[hegel::test]
    fn source_status_retains_last_applied_revision(tc: hegel::TestCase) {
        // Span empty histories, first-pass failures, repeated refusals, and recovery.
        let steps = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let mut status = flotilla_resources::ManifestRootStatus::default();
        let mut expected = None;
        for step in 0..steps {
            let refused = tc.draw(gs::booleans());
            let previous = status.clone();
            let revision = format!("revision-{step}");
            status = source_status(status, Some(revision.clone()), refused.then_some("invalid source"), "root");
            if !refused {
                expected = Some(revision);
            }
            assert_eq!(status.applied_revision, expected);
            assert_eq!(status.source_error.is_some(), refused);
            assert_eq!(status.stalled.is_some(), refused);
            if refused && previous.source_error == status.source_error {
                assert_eq!(status.stalled, previous.stalled);
            }
        }
    }

    // #2720: a local revision describes the files actually read. Equal content
    // is stable; changes to a file's path or contents produce different revisions.
    #[hegel::test]
    fn local_revisions_describe_contents(tc: hegel::TestCase) {
        // Include empty text, UTF-8, embedded separators and changes in length.
        let length = tc.draw(gs::integers::<usize>().min_value(0).max_value(16));
        let text = if tc.draw(gs::booleans()) { "é\0\n" } else { "a" }.repeat(length);
        let dir = tempfile::tempdir().expect("local source");
        std::fs::write(dir.path().join("input.yaml"), &text).expect("write source");
        let first = local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("snapshot").snapshot;
        assert_eq!(first.files["input.yaml"], text);
        assert_eq!(local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("reread").snapshot, first);
        // Equal-length edits must change provenance, too.
        std::fs::write(dir.path().join("input.yaml"), format!("{text}x")).expect("edit source");
        let edited = local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("edited snapshot").snapshot;
        std::fs::write(dir.path().join("input.yaml"), format!("{text}y")).expect("same-length edit");
        assert_ne!(local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("same-length snapshot").snapshot.revision, edited.revision);
        assert_ne!(local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("changed snapshot").snapshot.revision, first.revision);
        std::fs::write(dir.path().join("input.yaml"), &text).expect("restore contents");
        std::fs::rename(dir.path().join("input.yaml"), dir.path().join("renamed.yaml")).expect("rename source");
        assert_ne!(local_tree_snapshot(dir.path(), SOURCE_LIMITS).expect("renamed snapshot").snapshot.revision, first.revision);
    }
}
