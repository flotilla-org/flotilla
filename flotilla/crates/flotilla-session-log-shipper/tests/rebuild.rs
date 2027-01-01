//! What a launch in a new home takes back from the store: the files a thread's resume needs,
//! whole or not at all, and the newest version of each memory file.

use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_agent_connector::{MemoryTree, SessionLog, SessionLogs, ThreadId};
use flotilla_connector_codex::Codex;
use flotilla_session_log_shipper::{
    newest_memory, restore_set, ByteSource, Followed, Listed, ListedKind, Memory, MemoryKey, NotRestored, SourceFile, Stream, StreamKey,
    VesselFiles,
};
use futures::{stream::BoxStream, TryStreamExt};
use hegel::generators as gs;
use object_store::{
    memory::InMemory, path::Path as Key, Error, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";
const PARENT: &str = "0199a7f2-0000-7e30-8a4b-3f2e1d0c9b8a";
const HOME: &str = "/home/crew/harness";

/// A thread's transcript as it stands: a stand-in for the harness that writes it.
struct Transcript(&'static str, String);

#[async_trait]
impl ByteSource for Transcript {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        Ok(Some(SourceFile { path: self.0.to_owned(), len: self.1.len() as u64 }))
    }

    async fn read(&self, _: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let bytes = &self.1.as_bytes()[offset as usize..];
        Ok(bytes[..len.min(bytes.len())].to_vec())
    }
}

/// Launch `launch` ships `thread`'s transcript as it stands, in small chunks, and ends.
async fn ship(store: &Arc<InMemory>, thread: &str, launch: &str, file: &'static str, content: &str) {
    let key = StreamKey::new("codex", ThreadId::new(thread).unwrap()).unwrap();
    let mut stream = Stream::open(Arc::clone(store) as Arc<dyn ObjectStore>, key, launch, 40).await.unwrap();
    stream.close(&Transcript(file, content.to_owned())).await.unwrap();
}

fn log() -> &'static dyn SessionLog {
    Codex.latest()
}

async fn restored(store: &dyn ObjectStore) -> Result<Option<BTreeMap<String, String>>, NotRestored> {
    let files = restore_set(store, "codex", &ThreadId::new(THREAD).unwrap(), log()).await?;
    Ok(files.map(|files| files.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect()))
}

const ROLLOUT: &str = "sessions/2026/12/03/rollout-2026-12-03T11-47-05-0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a.jsonl";
const PARENTS: &str = "sessions/2026/12/02/rollout-2026-12-02T09-00-00-0199a7f2-0000-7e30-8a4b-3f2e1d0c9b8a.jsonl";

// A thread two launches wrote comes back whole, as one file under the name it had. Whichever
// object of its stream is lost or altered, nothing comes back but the reason: never part of the
// conversation. Only a lost close marker takes no line of it, and still leaves it whole.
#[tokio::test]
async fn a_thread_comes_back_whole_or_not_at_all() {
    let first = "{\"type\":\"session_meta\"}\n{\"turn\":1,\"text\":\"the first turn\"}\n{\"turn\":2}\n".to_owned();
    let whole = format!("{first}{{\"turn\":3,\"text\":\"a later launch's\"}}\n{{\"turn\":4}}\n");
    let store = Arc::new(InMemory::new());
    assert_eq!(restored(store.as_ref()).await, Ok(None), "nothing of the thread was shipped");
    ship(&store, THREAD, "coder#1", ROLLOUT, &first).await;
    ship(&store, THREAD, "coder#2", ROLLOUT, &whole).await;
    let expected = Ok(Some(BTreeMap::from([(ROLLOUT.to_owned(), whole)])));
    assert_eq!(restored(store.as_ref()).await, expected);

    let mut objects: Vec<_> = store.list(None).map_ok(|meta| meta.location).try_collect().await.unwrap();
    objects.sort();
    assert!(objects.len() > 4, "several chunks in each generation: {objects:?}");
    for object in &objects {
        let held = store.get(object).await.unwrap().bytes().await.unwrap();
        store.delete(object).await.unwrap();
        let without = restored(store.as_ref()).await;
        if String::from_utf8_lossy(&held).contains("\"close\":true") {
            assert_eq!(without, expected, "without the close marker {object}");
        } else {
            assert!(matches!(without, Err(NotRestored::Damaged(_))), "without {object}: {without:?}");
        }
        let mut altered = held.to_vec();
        let last = altered.len() - 2;
        altered[last] ^= 1;
        store.put(object, PutPayload::from(altered)).await.unwrap();
        assert!(restored(store.as_ref()).await.is_err(), "with {object} altered");
        store.put(object, PutPayload::from(held)).await.unwrap();
    }
    assert_eq!(restored(store.as_ref()).await, expected, "each object put back");
}

/// A store that lists what it holds and gives none of it, with the error `.1` makes.
#[derive(Debug)]
struct Withholds(Arc<InMemory>, fn(&Key) -> Error);

impl std::fmt::Display for Withholds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a store that gives nothing")
    }
}

#[async_trait]
impl ObjectStore for Withholds {
    async fn put_opts(&self, at: &Key, payload: PutPayload, options: PutOptions) -> object_store::Result<PutResult> {
        self.0.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Key, options: PutMultipartOptions) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.0.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Key, _: GetOptions) -> object_store::Result<GetResult> {
        Err(self.1(at))
    }

    async fn delete(&self, at: &Key) -> object_store::Result<()> {
        self.0.delete(at).await
    }

    fn list(&self, prefix: Option<&Key>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.0.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Key>) -> object_store::Result<ListResult> {
        self.0.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Key, to: &Key) -> object_store::Result<()> {
        self.0.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Key, to: &Key) -> object_store::Result<()> {
        self.0.copy_if_not_exists(from, to).await
    }
}

// A store that does not answer says nothing of the conversation (#6196); one that answers that an
// object it listed is gone does.
#[tokio::test]
async fn a_store_that_does_not_answer_is_told_from_one_that_lost_part() {
    let store = Arc::new(InMemory::new());
    ship(&store, THREAD, "coder#1", ROLLOUT, "{\"type\":\"session_meta\"}\n").await;
    let refused = Withholds(Arc::clone(&store), |_| Error::Generic { store: "S3", source: "connection refused".into() });
    let unanswered = restored(&refused).await;
    assert!(matches!(&unanswered, Err(NotRestored::Unanswered(why)) if why.contains("connection refused")), "{unanswered:?}");
    let lost = Withholds(store, |at| Error::NotFound { path: at.to_string(), source: "deleted".into() });
    let damaged = restored(&lost).await;
    assert!(matches!(&damaged, Err(NotRestored::Damaged(_))), "{damaged:?}");
}

// A Codex fork's rollout names its parent's for its earlier history: both come back, and the
// fork alone does not, nor with less of the parent than it names.
#[tokio::test]
async fn a_fork_comes_back_with_the_history_it_names() {
    let parent = "{\"type\":\"session_meta\"}\n{\"turn\":1}\n";
    let fork = |bytes: usize| {
        let base = format!("{{\"thread_id\":\"{PARENT}\",\"end_byte_offset\":{bytes}}}");
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"history_base\":{base}}}}}\n{{\"turn\":2}}\n")
    };
    let store = Arc::new(InMemory::new());
    ship(&store, THREAD, "coder#1", ROLLOUT, &fork(parent.len())).await;
    let alone = restored(store.as_ref()).await.expect_err("its parent was not shipped");
    assert!(matches!(&alone, NotRestored::Damaged(why) if why.contains(PARENT)), "{alone}");
    ship(&store, PARENT, "coder#1", PARENTS, parent).await;
    let expected = BTreeMap::from([(ROLLOUT.to_owned(), fork(parent.len())), (PARENTS.to_owned(), parent.to_owned())]);
    assert_eq!(restored(store.as_ref()).await, Ok(Some(expected)));

    let store = Arc::new(InMemory::new());
    ship(&store, THREAD, "coder#1", ROLLOUT, &fork(parent.len() + 1)).await;
    ship(&store, PARENT, "coder#1", PARENTS, parent).await;
    assert!(restored(store.as_ref()).await.is_err(), "the parent's shipped log ends before the history the fork names");
}

/// A harness home in memory: a stand-in for a vessel's files, which its agent serves.
#[derive(Default)]
struct Home(Mutex<BTreeMap<String, Vec<u8>>>);

#[async_trait]
impl VesselFiles for Home {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let mut listed = BTreeMap::new();
        for (file, bytes) in self.0.lock().unwrap().iter() {
            let file = Path::new(HOME).join(file);
            let Ok(beneath) = file.strip_prefix(path) else { continue };
            let mut parts = beneath.iter().map(|part| part.to_string_lossy().into_owned());
            let Some(name) = parts.next() else { continue };
            let kind = if parts.next().is_some() { ListedKind::Directory } else { ListedKind::File };
            listed.insert(name.clone(), Listed { name, kind, size: bytes.len() as u64, modified_ns: 0 });
        }
        Ok((path == Path::new(HOME) || !listed.is_empty()).then(|| listed.into_values().collect()))
    }

    async fn entry(&self, _: &Path) -> io::Result<Option<Listed>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn read_range(&self, _: &Path, _: u64, _: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn follow(&self, _: &Path, _: u64) -> io::Result<Followed> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn read(&self, path: &Path, _: u64) -> io::Result<Option<Vec<u8>>> {
        let path = path.strip_prefix(HOME).unwrap().to_string_lossy().into_owned();
        Ok(self.0.lock().unwrap().get(&path).cloned())
    }
}

const TREES: &[MemoryTree] = &[MemoryTree { root: "projects/*/memory", except: &[".git"] }];
/// Memory files, then files beside them that are not.
const FILES: [&str; 5] = [
    "projects/p/memory/MEMORY.md",
    "projects/p/memory/a note/é.md",
    "projects/q/memory/MEMORY.md",
    "projects/p/t.jsonl",
    "projects/p/memory/.git/HEAD",
];

#[derive(Debug, Clone, Copy)]
enum Op {
    /// The harness writes the file, an empty one included.
    Write(usize, u8),
    Delete(usize),
    Ship,
    /// Another launch, in a new home holding the newest version of each file.
    Relaunch,
    /// Another launch, in a new home nothing was restored to.
    RelaunchBare,
}

fn memory_files(home: &Home) -> BTreeMap<String, Vec<u8>> {
    home.0
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| FILES[..3].contains(&path.as_str()))
        .map(|(path, bytes)| (path.clone(), bytes.clone()))
        .collect()
}

// Whatever a harness writes to and deletes from its memory across launches, the store's newest
// versions after a ship are the files as they stand in its home: a file its harness deleted does
// not come back, and one that was never restored to a home is not taken for deleted there. A
// ship with nothing changed writes nothing, no version is ever removed, and no other file ships.
#[hegel::test]
fn the_newest_versions_are_the_memory_as_it_stands(tc: hegel::TestCase) {
    let ops: Vec<Op> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(20)))
        .map(|_| {
            let file = tc.draw(gs::integers::<usize>().min_value(0).max_value(FILES.len() - 1));
            match tc.draw(gs::integers::<u8>().min_value(0).max_value(7)) {
                0..=2 => Op::Write(file, tc.draw(gs::integers::<u8>().min_value(0).max_value(3))),
                3 => Op::Delete(file),
                4..=5 => Op::Ship,
                6 => Op::Relaunch,
                _ => Op::RelaunchBare,
            }
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let store = Arc::new(InMemory::new());
        let objects: Arc<dyn ObjectStore> = store.clone();
        let key = MemoryKey::new("claude-code", "convoy-1#7@feta", "coder").unwrap();
        let mut home = Arc::new(Home::default());
        let open = |home: &Arc<Home>, launch: usize| {
            let (objects, key, files) = (Arc::clone(&objects), key.clone(), Arc::clone(home) as Arc<dyn VesselFiles>);
            async move { Memory::open(objects, key, &format!("coder#{launch}"), files, HOME, TREES).await }
        };
        let mut memory = open(&home, 0).await.unwrap();
        // What the store should hold as newest: the files of every home, as last shipped.
        let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        // The files the current launch's writer has seen.
        let mut seen: Vec<String> = Vec::new();
        let mut objects_before = 0;
        for (launch, op) in ops.into_iter().chain([Op::Ship]).enumerate() {
            match op {
                Op::Write(file, bytes) => drop(home.0.lock().unwrap().insert(FILES[file].to_owned(), vec![b'x'; bytes.into()])),
                Op::Delete(file) => drop(home.0.lock().unwrap().remove(FILES[file])),
                Op::Ship => {
                    memory.ship().await.unwrap();
                    let present = memory_files(&home);
                    expected.retain(|path, _| present.contains_key(path) || !seen.contains(path));
                    seen = present.keys().cloned().collect();
                    expected.extend(present);
                    assert_eq!(memory.ship().await.unwrap(), 0, "nothing changed since");
                }
                Op::Relaunch | Op::RelaunchBare => {
                    home = Arc::new(Home::default());
                    if matches!(op, Op::Relaunch) {
                        *home.0.lock().unwrap() = expected.clone();
                    }
                    memory = open(&home, launch).await.unwrap();
                    seen.clear();
                }
            }
            let newest = newest_memory(store.as_ref(), &key).await.unwrap();
            let newest: BTreeMap<String, Vec<u8>> =
                newest.into_iter().filter_map(|(path, file)| Some((path, file.expect("a version reads back").bytes?))).collect();
            assert_eq!(newest, expected, "after {op:?}");
            let count = store.list(None).try_collect::<Vec<_>>().await.unwrap().len();
            assert!(count >= objects_before, "a version was removed");
            objects_before = count;
        }
    });
}

// A version altered in the store is not restored, nor an older one in its place; the next ship
// of the file as it stands puts it right.
#[tokio::test]
async fn an_altered_memory_version_is_reported_and_shipped_again() {
    let store = Arc::new(InMemory::new());
    let key = MemoryKey::new("claude-code", "convoy-1", "coder").unwrap();
    let home = Arc::new(Home::default());
    let open = || {
        Memory::open(
            Arc::clone(&store) as Arc<dyn ObjectStore>,
            key.clone(),
            "coder#1",
            Arc::clone(&home) as Arc<dyn VesselFiles>,
            HOME,
            TREES,
        )
    };
    let mut memory = open().await.unwrap();
    for note in ["old", "new"] {
        home.0.lock().unwrap().insert(FILES[0].to_owned(), note.into());
        assert_eq!(memory.ship().await.unwrap(), 1);
    }
    let newest = object_store::path::Path::parse(key.version(FILES[0], 1).unwrap()).unwrap();
    let mut altered = store.get(&newest).await.unwrap().bytes().await.unwrap().to_vec();
    altered.extend_from_slice(b"er");
    store.put(&newest, PutPayload::from(altered)).await.unwrap();
    assert!(newest_memory(store.as_ref(), &key).await.unwrap()[FILES[0]].is_err());
    assert_eq!(open().await.unwrap().ship().await.unwrap(), 1);
    let file = newest_memory(store.as_ref(), &key).await.unwrap().remove(FILES[0]).unwrap().unwrap();
    assert_eq!((file.version, file.bytes), (2, Some(b"new".to_vec())));
}
