//! The byte source that reads a transcript in a vessel, shipped through a stream to
//! `object_store`'s in-memory store. Each scenario runs against every vessel whose agent lists and
//! reads files: an in-memory one that serves them as drydock's agent does, and a host-direct
//! one, whose files are this host's.

use std::{
    collections::BTreeMap,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_agent_connector::{SessionLogs, ThreadId};
use flotilla_connector_codex::Codex;
use flotilla_environment::environment::{host_direct::HostVesselAgent, DirEntry, EntryKind, VesselAgent};
use flotilla_session_log_shipper::{
    read, spawn, ByteSource, Followed, Generation, Listed, ListedKind, Settings, Stream, StreamKey, VesselFiles, VesselTranscript,
};
use object_store::{memory::InMemory, ObjectStore};
use tokio::sync::watch;

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";
const OTHER: &str = "0199a7f2-0000-7e30-8a4b-3f2e1d0c9b8a";
const HARNESS_HOME: &str = "agent-homes/requesters/convoy/coder/codex";

/// A vessel under test: a harness writes its transcripts under the harness home, and its agent
/// serves them.
trait Vessel: VesselFiles + Clone + 'static {
    fn home(&self) -> PathBuf;
    /// Appends `bytes` to the file at `path` under the home, or writes a new file renamed over it.
    fn write(&self, path: &str, bytes: &[u8], replace: bool);
    fn bytes(&self, path: &str) -> Vec<u8>;
    fn remove(&self, path: &str);
}

struct File {
    bytes: Vec<u8>,
    modified: i128,
}

#[derive(Default)]
struct Tree {
    files: BTreeMap<PathBuf, File>,
    /// When a name was last added to each directory, or taken from it.
    directories: BTreeMap<PathBuf, i128>,
    writes: i128,
}

/// A vessel's files as its agent serves them.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Tree>>, Arc<watch::Sender<()>>);

impl Vessel for Fake {
    fn home(&self) -> PathBuf {
        Path::new("/vessel").join(HARNESS_HOME)
    }

    fn write(&self, path: &str, bytes: &[u8], replace: bool) {
        let (path, mut tree) = (self.home().join(path), self.0.lock().unwrap());
        tree.writes += 1;
        let modified = tree.writes;
        if replace || !tree.files.contains_key(&path) {
            tree.directories.insert(path.parent().unwrap().to_owned(), modified);
            tree.files.insert(path.clone(), File { bytes: Vec::new(), modified });
        }
        let file = tree.files.get_mut(&path).unwrap();
        file.bytes.extend_from_slice(bytes);
        file.modified = modified;
        self.1.send_replace(());
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        self.0.lock().unwrap().files[&self.home().join(path)].bytes.clone()
    }

    fn remove(&self, path: &str) {
        let (path, mut tree) = (self.home().join(path), self.0.lock().unwrap());
        tree.writes += 1;
        let modified = tree.writes;
        tree.directories.insert(path.parent().unwrap().to_owned(), modified);
        tree.files.remove(&path);
    }
}

#[async_trait]
impl VesselFiles for Fake {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let tree = self.0.lock().unwrap();
        let mut listed = BTreeMap::new();
        for (file, held) in tree.files.iter().filter_map(|(file, held)| Some((file.strip_prefix(path).ok()?, held))) {
            let mut parts = file.iter();
            let name = parts.next().expect("a name").to_string_lossy().into_owned();
            let entry = match parts.next() {
                Some(_) => Listed { name: name.clone(), kind: ListedKind::Directory, size: 0, modified_ns: 0 },
                None => Listed { name: name.clone(), kind: ListedKind::File, size: held.bytes.len() as u64, modified_ns: held.modified },
            };
            listed.insert(name, entry);
        }
        Ok((!listed.is_empty()).then(|| listed.into_values().collect()))
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Listed>> {
        let tree = self.0.lock().unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let directory = tree.directories.get(path).map(|modified| (ListedKind::Directory, 0, *modified));
        let entry = tree.files.get(path).map(|file| (ListedKind::File, file.bytes.len() as u64, file.modified)).or(directory);
        Ok(entry.map(|(kind, size, modified_ns)| Listed { name, kind, size, modified_ns }))
    }

    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let tree = self.0.lock().unwrap();
        let bytes = &tree.files.get(path).ok_or(io::ErrorKind::NotFound)?.bytes;
        Ok(bytes.iter().skip(offset as usize).take(len).copied().collect())
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        let state = (self.clone(), self.1.subscribe(), path.to_owned(), offset);
        Ok(Box::pin(futures::stream::unfold(state, |(vessel, mut changed, path, sent)| async move {
            loop {
                let more = vessel.read_range(&path, sent, usize::MAX).await.ok()?;
                if !more.is_empty() {
                    let sent = sent + more.len() as u64;
                    return Some((Ok(more), (vessel, changed, path, sent)));
                }
                changed.changed().await.ok()?;
            }
        })))
    }

    async fn read(&self, path: &Path, _limit: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().files.get(path).map(|file| file.bytes.clone()))
    }
}

/// A host-direct vessel: a directory on this host, its files listed and followed by the agent a
/// host-direct environment hands back.
#[derive(Clone)]
struct HostDirect {
    directory: Arc<tempfile::TempDir>,
    agent: Arc<HostVesselAgent>,
}

impl HostDirect {
    fn new() -> Self {
        let runner = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        Self { directory: Arc::new(tempfile::tempdir().unwrap()), agent: Arc::new(HostVesselAgent::new(runner)) }
    }
}

impl Vessel for HostDirect {
    fn home(&self) -> PathBuf {
        self.directory.path().join(HARNESS_HOME)
    }

    fn write(&self, path: &str, bytes: &[u8], replace: bool) {
        let path = self.home().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if replace {
            let staged = path.with_extension("staged");
            std::fs::write(&staged, bytes).unwrap();
            std::fs::rename(staged, path).unwrap();
        } else {
            std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(bytes).unwrap();
        }
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.home().join(path)).unwrap()
    }

    fn remove(&self, path: &str) {
        std::fs::remove_file(self.home().join(path)).unwrap();
    }
}

fn listed(entry: DirEntry) -> Listed {
    let kind = match entry.kind {
        EntryKind::File => ListedKind::File,
        EntryKind::Directory => ListedKind::Directory,
        EntryKind::Symlink | EntryKind::Other => ListedKind::Other,
    };
    Listed { name: entry.name, kind, size: entry.size, modified_ns: entry.modified_ns }
}

#[async_trait]
impl VesselFiles for HostDirect {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let entries = self.agent.list_dir(path).await.map_err(io::Error::other)?;
        Ok(entries.map(|entries| entries.into_iter().map(listed).collect()))
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Listed>> {
        Ok(self.agent.entry(path).await.map_err(io::Error::other)?.map(listed))
    }

    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.agent.read_range(path, offset, len).await.map_err(io::Error::other)
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        Ok(self.agent.follow_file(path, offset).await.map_err(io::Error::other)?)
    }

    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
        self.agent.read(path, limit).await.map_err(io::Error::other)
    }
}

/// A vessel's files, with each part of one its agent read, the file and from where, and each
/// directory it listed.
struct Recorded<V> {
    vessel: V,
    lists: Mutex<Vec<PathBuf>>,
    reads: Mutex<Vec<(PathBuf, u64)>>,
}

#[async_trait]
impl<V: Vessel> VesselFiles for Recorded<V> {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        self.lists.lock().unwrap().push(path.to_path_buf());
        self.vessel.list(path).await
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        self.vessel.follow(path, offset).await
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Listed>> {
        self.vessel.entry(path).await
    }

    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.reads.lock().unwrap().push((path.to_path_buf(), offset));
        self.vessel.read_range(path, offset, len).await
    }

    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
        self.vessel.read(path, limit).await
    }
}

fn recorded<V: Vessel>(vessel: &V) -> Arc<Recorded<V>> {
    Arc::new(Recorded { vessel: vessel.clone(), lists: Mutex::default(), reads: Mutex::default() })
}

/// Runs each scenario against each vessel.
macro_rules! scenarios {
    ($($scenario:ident),* $(,)?) => {
        mod fake {
            $(#[tokio::test]
            async fn $scenario() {
                super::$scenario(super::Fake::default()).await
            })*
        }
        mod host_direct {
            $(#[tokio::test]
            async fn $scenario() {
                super::$scenario(super::HostDirect::new()).await
            })*
        }
    };
}

scenarios!(
    a_rollout_is_read_as_it_grows_and_again_from_where_the_store_ends,
    a_revert_and_a_replacement_each_start_a_generation,
    a_found_rollout_is_not_searched_for_until_the_thread_may_have_moved,
    a_directory_is_listed_again_only_once_it_changes,
);

fn rollout(stamp: &str, suffix: &str) -> String {
    format!("sessions/2026/12/03/rollout-2026-12-03T{stamp}-{THREAD}{suffix}.jsonl")
}

/// The rollout a revert on the next day starts.
fn next_day() -> String {
    format!("sessions/2026/12/04/rollout-2026-12-04T00-01-00-{THREAD}_1.jsonl")
}

fn source<V: Vessel>(vessel: &V, files: Arc<Recorded<V>>) -> VesselTranscript {
    let pinned = &flotilla_resources::stdlib::stdlib_harness_pins()["codex"];
    let declared = Codex.session_log(pinned).expect("the pinned Codex's session log").files();
    VesselTranscript::new(files, vessel.home(), declared, ThreadId::new(THREAD).unwrap())
}

fn key() -> StreamKey {
    StreamKey::new("codex", ThreadId::new(THREAD).unwrap()).unwrap()
}

async fn stored(store: &InMemory) -> Vec<Generation> {
    read(store, &key()).await.expect("a stream a shipper writes")
}

// The thread's own rollout is read on as it grows, never another thread's: each flush ships its
// finished lines and holds a torn one back. After a restart, it is read from where the store ends, not
// from the file's start, and what followed is shipped without a duplicate or a gap.
async fn a_rollout_is_read_as_it_grows_and_again_from_where_the_store_ends(vessel: impl Vessel) {
    let files = recorded(&vessel);
    let store = Arc::new(InMemory::new());
    let objects: Arc<dyn ObjectStore> = store.clone();
    let path = rollout("11-47-05", "");
    vessel.write(&path, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n{\"type\":\"tu", false);
    vessel.write(&format!("sessions/2026/12/03/rollout-2026-12-03T11-48-00-{OTHER}.jsonl"), b"{\"other\":1}\n", false);

    let follow = source(&vessel, Arc::clone(&files));
    let mut stream = Stream::open(Arc::clone(&objects), key(), "agent-session", 32).await.unwrap();
    stream.flush(&follow).await.unwrap();
    assert_eq!(stored(&store).await[0].bytes, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n");
    vessel.write(&path, b"rn\",\"n\":2}\n", false);
    stream.flush(&follow).await.unwrap();
    assert_eq!(stored(&store).await[0].bytes, vessel.bytes(&path));
    let rollout_path = vessel.home().join(&path);
    assert!(files.reads.lock().unwrap().iter().all(|(path, _)| *path == rollout_path), "this thread's rollout alone");
    files.reads.lock().unwrap().clear();

    drop((stream, follow));
    let ended = vessel.bytes(&path).len() as u64;
    vessel.write(&path, b"{\"type\":\"turn\",\"n\":3}\n", false);
    let follow = source(&vessel, Arc::clone(&files));
    let mut stream = Stream::open(objects, key(), "agent-session", 32).await.unwrap();
    stream.flush(&follow).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 1);
    assert_eq!(shipped[0].bytes, vessel.bytes(&path));
    assert_eq!(files.reads.lock().unwrap()[0], (rollout_path, ended), "from where the store ends");
}

// A revert's new rollout is current as soon as it is written: the old one's generation closes
// and the new one's starts at its first byte. A rollout replaced under its own name by a shorter
// one is read as it is now, and its generation starts again at 0.
async fn a_revert_and_a_replacement_each_start_a_generation(vessel: impl Vessel) {
    let store = Arc::new(InMemory::new());
    let first = rollout("11-47-05", "");
    vessel.write(&first, b"{\"type\":\"session_meta\"}\n", false);
    let follow = source(&vessel, recorded(&vessel));
    let mut stream = Stream::open(store.clone(), key(), "agent-session", 64).await.unwrap();
    stream.flush(&follow).await.unwrap();

    let reverted = rollout("11-50-00", "_1");
    vessel.write(&reverted, b"{\"type\":\"session_meta\",\"history_base\":\"x\"}\n", false);
    stream.flush(&follow).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 2);
    assert!(shipped[0].closed);
    assert_eq!((shipped[1].file.as_str(), shipped[1].start), (reverted.as_str(), 0));
    assert_eq!(shipped[1].bytes, vessel.bytes(&reverted));

    vessel.write(&reverted, b"{\"type\":\"turn\"}\n", true);
    stream.flush(&follow).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 3, "{shipped:?}");
    assert!(shipped[1].closed);
    assert_eq!((shipped[2].file.as_str(), shipped[2].start, shipped[2].closed), (reverted.as_str(), 0, false));
    assert_eq!(shipped[2].bytes, vessel.bytes(&reverted));
}

// Behaviour: once found, a rollout is looked at where it is: its directory is listed and no
// other, which tells its length and a rollout a revert wrote beside it. A revert of another day is
// found once the session acts, and a rollout that is gone is searched for at that look.
async fn a_found_rollout_is_not_searched_for_until_the_thread_may_have_moved(vessel: impl Vessel) {
    let files = recorded(&vessel);
    let follow = source(&vessel, Arc::clone(&files));
    let look = || async {
        files.lists.lock().unwrap().clear();
        let file = follow.transcript().await.unwrap().map(|file| (file.path, file.len));
        (file, files.lists.lock().unwrap().clone())
    };
    let [first, beside, moved] = [rollout("11-47-05", ""), rollout("11-50-00", "_1"), next_day()];
    let day = vessel.home().join("sessions/2026/12/03");
    let whole_tree = 5;

    vessel.write(&format!("sessions/2026/12/03/rollout-2026-12-03T11-48-00-{OTHER}.jsonl"), b"{}\n", false);
    for _ in 0..2 {
        let (file, listed) = look().await;
        assert_eq!((file, listed.len()), (None, whole_tree), "searched for while there is none");
    }
    vessel.write(&first, b"{}\n", false);
    assert_eq!(look().await.0, Some((first.clone(), 3)));
    vessel.write(&first, b"{}\n", false);
    assert_eq!(look().await, (Some((first, 6)), vec![day.clone()]), "its length now");
    vessel.write(&beside, b"{}\n", false);
    assert_eq!(look().await, (Some((beside.clone(), 3)), vec![day.clone()]), "a revert of the same day");

    vessel.write(&moved, b"{}\n", false);
    assert_eq!(look().await, (Some((beside.clone(), 3)), vec![day]));
    follow.acted();
    let (file, listed) = look().await;
    assert_eq!((file, listed.len()), (Some((moved.clone(), 3)), whole_tree + 1), "a revert of another day");
    assert_eq!(look().await.1.len(), 1);
    vessel.remove(&moved);
    assert_eq!(look().await.0, Some((beside, 3)), "one that is gone");
}

// Behaviour: a directory that has not changed is not listed again: its transcript's length is asked
// after alone. One that has is listed at that look, so a new rollout in it is found as soon as by listing
// it each time, and the thread's rollouts there are compared by when they were last written.
async fn a_directory_is_listed_again_only_once_it_changes(vessel: impl Vessel) {
    let files = recorded(&vessel);
    let follow = source(&vessel, Arc::clone(&files));
    let look = || async {
        files.lists.lock().unwrap().clear();
        let file = follow.transcript().await.unwrap().map(|file| (file.path, file.len));
        (file, files.lists.lock().unwrap().len())
    };
    let stood = || tokio::time::sleep(Duration::from_millis(120));
    let [first, beside] = [rollout("11-47-05", ""), rollout("11-50-00", "_1")];
    vessel.write(&first, b"{}\n", false);
    look().await;
    assert_eq!(look().await, (Some((first.clone(), 3)), 1), "it may still change unseen");
    stood().await;
    assert_eq!(look().await.1, 1);
    for lines in 1..4 {
        assert_eq!(look().await, (Some((first.clone(), 3 * lines)), 0));
        vessel.write(&first, b"{}\n", false);
    }

    vessel.write(&beside, b"{}\n", false);
    assert_eq!(look().await, (Some((beside.clone(), 3)), 1), "a new name is found at once");
    stood().await;
    look().await;
    assert_eq!(look().await, (Some((beside.clone(), 3)), 0));
    vessel.write(&first, b"{}\n", false);
    assert_eq!(look().await, (Some((first.clone(), 15)), 0), "the one written last, of those there");
    vessel.remove(&first);
    assert_eq!(look().await.0, Some((beside, 3)));
}

// Behaviour: a shipped rollout is looked at where it is; when its session acts after a revert on
// another day, the next look ships the new rollout.
#[tokio::test(start_paused = true)]
async fn a_thread_moved_to_another_day_is_shipped_from_there_once_its_session_acts() {
    let vessel = Fake::default();
    let files = recorded(&vessel);
    let store = Arc::new(InMemory::new());
    let first = rollout("11-47-05", "");
    vessel.write(&first, b"{\"n\":1}\n", false);
    let stream = Stream::open(store.clone(), key(), "agent-session", 1).await.unwrap();
    // Any finished line is shipped at the look that finds it.
    let shipping = spawn(stream, Arc::new(source(&vessel, Arc::clone(&files))), Settings { chunk_bytes: 1, ..Settings::default() });
    let mut progress = shipping.progress();
    progress.wait_for(|progress| progress.bytes == 8).await.unwrap();

    files.lists.lock().unwrap().clear();
    vessel.write(&first, b"{\"n\":2}\n", false);
    progress.wait_for(|progress| progress.bytes == 16).await.unwrap();
    let day = vessel.home().join("sessions/2026/12/03");
    assert!(files.lists.lock().unwrap().iter().all(|listed| *listed == day), "a look searched");

    vessel.write(&next_day(), b"{\"n\":3}\n", false);
    shipping.acted();
    progress.wait_for(|progress| progress.generation == Some(1) && progress.bytes == 8).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.iter().map(|part| part.file.clone()).collect::<Vec<_>>(), [first, next_day()]);
    assert_eq!(shipped[1].bytes, vessel.bytes(&next_day()));
}
