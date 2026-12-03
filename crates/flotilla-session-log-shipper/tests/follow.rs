//! The byte source that follows a transcript in a vessel, over a vessel whose agent lists and
//! follows files as drydock's does, shipped through a stream to `object_store`'s in-memory store.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_agent_connector::{SessionLogs, ThreadId};
use flotilla_connector_codex::Codex;
use flotilla_session_log_shipper::{read, Follow, Followed, Generation, Listed, ListedKind, Stream, StreamKey, VesselFiles};
use object_store::{memory::InMemory, ObjectStore};
use tokio::sync::watch;

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";
const OTHER: &str = "0199a7f2-0000-7e30-8a4b-3f2e1d0c9b8a";
const HOME: &str = "/vessel/agent-homes/requesters/convoy/coder/codex";

struct File {
    inode: u64,
    bytes: Vec<u8>,
    modified: i128,
}

#[derive(Default)]
struct Tree {
    files: BTreeMap<PathBuf, File>,
    writes: i128,
    /// Each follow the agent was asked for: the file, from where.
    follows: Vec<(PathBuf, u64)>,
}

/// A vessel's files as its agent serves them. A follow sends the file from its offset, then each
/// append, and ends once its path names another file or the file shrinks below what it sent.
#[derive(Clone)]
struct Vessel {
    tree: Arc<Mutex<Tree>>,
    changed: Arc<watch::Sender<()>>,
}

impl Vessel {
    fn new() -> Self {
        Self { tree: Arc::default(), changed: Arc::new(watch::channel(()).0) }
    }

    fn write(&self, path: &str, bytes: &[u8], replace: bool) {
        let mut tree = self.tree.lock().unwrap();
        tree.writes += 1;
        let (modified, inode) = (tree.writes, tree.writes as u64);
        let file = tree.files.entry(Path::new(HOME).join(path)).or_insert(File { inode, bytes: Vec::new(), modified });
        if replace {
            *file = File { inode, bytes: Vec::new(), modified };
        }
        file.bytes.extend_from_slice(bytes);
        file.modified = modified;
        drop(tree);
        self.changed.send_replace(());
    }

    fn append(&self, path: &str, bytes: &[u8]) {
        self.write(path, bytes, false);
    }

    /// A new file renamed over `path`.
    fn replace(&self, path: &str, bytes: &[u8]) {
        self.write(path, bytes, true);
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        self.tree.lock().unwrap().files[&Path::new(HOME).join(path)].bytes.clone()
    }

    fn follows(&self) -> Vec<(PathBuf, u64)> {
        self.tree.lock().unwrap().follows.clone()
    }
}

#[async_trait]
impl VesselFiles for Vessel {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let tree = self.tree.lock().unwrap();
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

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        let mut tree = self.tree.lock().unwrap();
        let file = tree.files.get(path).ok_or(io::ErrorKind::NotFound)?;
        if offset > file.bytes.len() as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "an offset past the end"));
        }
        let inode = file.inode;
        tree.follows.push((path.to_path_buf(), offset));
        let state = (Arc::clone(&self.tree), self.changed.subscribe(), path.to_path_buf(), offset);
        Ok(Box::pin(futures::stream::unfold(state, move |(tree, mut changed, path, sent)| async move {
            loop {
                let next = {
                    let held = tree.lock().unwrap();
                    match held.files.get(&path) {
                        Some(file) if file.inode == inode && file.bytes.len() as u64 > sent => Some(file.bytes[sent as usize..].to_vec()),
                        Some(file) if file.inode == inode && file.bytes.len() as u64 == sent => None,
                        _ => return None,
                    }
                };
                if let Some(bytes) = next {
                    let sent = sent + bytes.len() as u64;
                    return Some((Ok(bytes), (tree, changed, path, sent)));
                }
                changed.changed().await.ok()?;
            }
        })))
    }
}

fn rollout(stamp: &str, suffix: &str) -> String {
    format!("sessions/2026/12/03/rollout-2026-12-03T{stamp}-{THREAD}{suffix}.jsonl")
}

fn source(vessel: &Vessel) -> Follow {
    let files = Codex.session_log("0.160.0").expect("Codex 0.160.0's session log").files();
    Follow::new(Arc::new(vessel.clone()), HOME, files, ThreadId::new(THREAD).unwrap())
}

fn key() -> StreamKey {
    StreamKey::new("codex", ThreadId::new(THREAD).unwrap()).unwrap()
}

async fn stored(store: &InMemory) -> Vec<Generation> {
    read(store, &key()).await.expect("a stream a shipper writes")
}

// The thread's own rollout is followed once as it grows, never another thread's: each flush ships
// its finished lines and holds a torn one back. After a restart, the next follow opens where the
// store's last chunk starts, not at the file's start, and ships what followed without a duplicate
// or a gap.
#[tokio::test]
async fn a_rollout_is_followed_as_it_grows_and_again_from_where_the_store_ends() {
    let vessel = Vessel::new();
    let store = Arc::new(InMemory::new());
    let objects: Arc<dyn ObjectStore> = store.clone();
    let path = rollout("11-47-05", "");
    vessel.append(&path, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n{\"type\":\"tu");
    vessel.append(&format!("sessions/2026/12/03/rollout-2026-12-03T11-48-00-{OTHER}.jsonl"), b"{\"other\":1}\n");

    let follow = source(&vessel);
    let mut stream = Stream::open(Arc::clone(&objects), key(), "agent-session", 32).await.unwrap();
    stream.flush(&follow).await.unwrap();
    assert_eq!(stored(&store).await[0].bytes, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n");
    vessel.append(&path, b"rn\",\"n\":2}\n");
    stream.flush(&follow).await.unwrap();
    assert_eq!(stored(&store).await[0].bytes, vessel.bytes(&path));
    let rollout_path = Path::new(HOME).join(&path);
    assert_eq!(vessel.follows(), [(rollout_path.clone(), 0)], "one follow, of this thread's rollout");

    drop((stream, follow));
    vessel.append(&path, b"{\"type\":\"turn\",\"n\":3}\n");
    let follow = source(&vessel);
    let mut stream = Stream::open(objects, key(), "agent-session", 32).await.unwrap();
    stream.flush(&follow).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 1);
    assert_eq!(shipped[0].bytes, vessel.bytes(&path));
    let reopened = vessel.follows()[1].clone();
    assert_eq!(reopened.0, rollout_path);
    assert!(0 < reopened.1 && reopened.1 < shipped[0].bytes.len() as u64 - 22, "from the store's last chunk: {reopened:?}");
}

// A revert's new rollout is current as soon as it is written: the old one's generation closes
// and the new one's starts at its first byte. A rollout replaced under its own name ends the
// follow; the file is then read as it is now, and its generation starts again at 0.
#[tokio::test]
async fn a_revert_and_a_replacement_each_start_a_generation() {
    let vessel = Vessel::new();
    let store = Arc::new(InMemory::new());
    let first = rollout("11-47-05", "");
    vessel.append(&first, b"{\"type\":\"session_meta\"}\n");
    let follow = source(&vessel);
    let mut stream = Stream::open(store.clone(), key(), "agent-session", 64).await.unwrap();
    stream.flush(&follow).await.unwrap();

    let reverted = rollout("11-50-00", "_1");
    vessel.append(&reverted, b"{\"type\":\"session_meta\",\"history_base\":\"x\"}\n");
    stream.flush(&follow).await.unwrap();
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 2);
    assert!(shipped[0].closed);
    assert_eq!((shipped[1].file.as_str(), shipped[1].start), (reverted.as_str(), 0));
    assert_eq!(shipped[1].bytes, vessel.bytes(&reverted));

    vessel.replace(&reverted, b"{\"type\":\"session_meta\",\"history_base\":\"y\"}\n{\"type\":\"turn\"}\n");
    let mut flushes = 0;
    while stream.flush(&follow).await.is_err() {
        flushes += 1;
        assert!(flushes < 2, "the read that saw the follow end fails, once");
    }
    let shipped = stored(&store).await;
    assert_eq!(shipped.len(), 3, "{shipped:?}");
    assert!(shipped[1].closed);
    assert_eq!((shipped[2].file.as_str(), shipped[2].start, shipped[2].closed), (reverted.as_str(), 0, false));
    assert_eq!(shipped[2].bytes, vessel.bytes(&reverted));
}
