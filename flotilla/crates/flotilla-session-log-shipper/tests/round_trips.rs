//! How many round trips to the store the readers wait for, on a store that takes time to answer, and
//! that what they read and refuse is the same however many chunks they ask for at once.

use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    io,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_agent_connector::ThreadId;
use flotilla_append_log::{roll_up, Writer};
use flotilla_session_log_shipper::{
    list, newest_memory, read, read_page, ByteSource, Cursor, Followed, Listed, ListedKind, Memory, MemoryKey, Page, Place, ReadError,
    Shipped, SourceFile, Stream, StreamKey, VesselFiles,
};
use futures::{stream::BoxStream, FutureExt, StreamExt};
use object_store::{
    memory::InMemory, path::Path as Key, Error, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};
use tokio::time::{sleep, Instant};

/// How long the store takes to answer a request.
const TRIP: Duration = Duration::from_millis(200);
/// The most requests a reader has with the store at once.
const AT_ONCE: usize = 16;

/// How a store fails a `get`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fails {
    /// It does not answer.
    Silent,
    /// It answers that it holds no such object.
    Gone,
}

/// A store in memory that takes [`TRIP`] to answer each read.
#[derive(Debug, Default)]
struct Distant {
    held: Arc<InMemory>,
    /// The chunks whose `get` fails, by the end of their keys, and after how long.
    fails: Mutex<BTreeMap<String, (Fails, Duration)>>,
    gets: AtomicUsize,
    under_way: AtomicUsize,
    most: AtomicUsize,
}

impl Distant {
    fn fail(&self, chunk: Cursor, how: Fails, after: Duration) {
        let Place::Chunk(seq) = chunk.place else { panic!("a chunk") };
        let location = key().chunk(chunk.generation, seq);
        self.fails.lock().unwrap().insert(location, (how, after));
    }

    /// What `reading` gives, how many round trips it took and how many objects it asked for. It never
    /// has more than [`AT_ONCE`] requests under way.
    async fn trips<T>(&self, reading: impl Future<Output = T>) -> (T, usize, usize) {
        self.gets.store(0, Ordering::SeqCst);
        let began = Instant::now();
        let result = reading.await;
        let trips = began.elapsed().as_millis().div_ceil(TRIP.as_millis()) as usize;
        assert!(self.most.load(Ordering::SeqCst) <= AT_ONCE, "{} requests at once", self.most.load(Ordering::SeqCst));
        (result, trips, self.gets.load(Ordering::SeqCst))
    }
}

impl fmt::Display for Distant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a distant store")
    }
}

#[async_trait]
impl ObjectStore for Distant {
    async fn put_opts(&self, at: &Key, payload: PutPayload, options: PutOptions) -> object_store::Result<PutResult> {
        self.held.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Key, options: PutMultipartOptions) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.held.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Key, options: GetOptions) -> object_store::Result<GetResult> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.most.fetch_max(self.under_way.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        let fails = self.fails.lock().unwrap().get(at.as_ref()).copied();
        sleep(fails.map_or(TRIP, |(_, after)| after)).await;
        self.under_way.fetch_sub(1, Ordering::SeqCst);
        match fails {
            None => self.held.get_opts(at, options).await,
            Some((Fails::Silent, _)) => Err(Error::Generic { store: "S3", source: "connection refused".into() }),
            Some((Fails::Gone, _)) => Err(Error::NotFound { path: at.to_string(), source: "deleted".into() }),
        }
    }

    async fn delete(&self, at: &Key) -> object_store::Result<()> {
        self.held.delete(at).await
    }

    fn list(&self, prefix: Option<&Key>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        let listing = self.held.list(prefix);
        sleep(TRIP).map(|()| listing).flatten_stream().boxed()
    }

    async fn list_with_delimiter(&self, prefix: Option<&Key>) -> object_store::Result<ListResult> {
        self.held.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Key, to: &Key) -> object_store::Result<()> {
        self.held.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Key, to: &Key) -> object_store::Result<()> {
        self.held.copy_if_not_exists(from, to).await
    }
}

const FILE: &str = "projects/p/thread.jsonl";

/// A transcript as it stands.
struct Transcript(String);

#[async_trait]
impl ByteSource for Transcript {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        Ok(Some(SourceFile { path: FILE.to_owned(), len: self.0.len() as u64 }))
    }

    async fn read(&self, _: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.as_bytes()[offset as usize..].iter().take(len).copied().collect())
    }
}

fn key() -> StreamKey {
    thread("thread")
}

fn thread(name: &str) -> StreamKey {
    StreamKey::new("claude-code", ThreadId::new(name).unwrap()).unwrap()
}

/// The transcript's `n`th line, which is shipped as a chunk of its own.
fn line(n: usize) -> String {
    format!("{{\"line\":{n},\"pad\":\"{}\"}}\n", "x".repeat(n * 37 % 90))
}

fn lines(count: usize) -> String {
    (0..count).map(line).collect()
}

/// Launch `launch` ships `content` a line a chunk, and ends.
async fn ship(store: &Arc<Distant>, key: StreamKey, launch: &str, content: String) {
    // Written straight to what the store holds, so nothing of it is counted.
    let held = Arc::clone(&store.held) as Arc<dyn ObjectStore>;
    let mut stream = Stream::open(held, key, launch, 1).await.unwrap();
    stream.close(&Transcript(content)).await.unwrap();
}

/// A store holding the thread as three launches wrote it, 10 lines each: 11 chunks a generation.
async fn three_launches() -> Arc<Distant> {
    let store = Arc::new(Distant::default());
    for launch in 1..=3 {
        ship(&store, key(), &format!("coder#{launch}"), lines(launch * 10)).await;
    }
    store
}

fn seq_of(cursor: Cursor) -> u64 {
    let Place::Chunk(seq) = cursor.place else { panic!("a chunk: {cursor}") };
    seq
}

fn bytes(page: &Page) -> Vec<u8> {
    page.parts.iter().flat_map(|part| part.bytes.clone()).collect()
}

// A page of 30 small chunks, and the whole stream, take a listing and as many round trips as it
// takes to ask for the chunks some at a time.
#[tokio::test(start_paused = true)]
async fn a_page_of_small_chunks_takes_a_few_round_trips() {
    let store = Arc::new(Distant::default());
    ship(&store, key(), "coder#1", lines(30)).await;
    let (page, trips, gets) = store.trips(read_page(store.as_ref(), &key(), Cursor::default(), 1 << 20)).await;
    let page = page.unwrap();
    assert_eq!((bytes(&page), page.more, page.parts[0].closed), (lines(30).into_bytes(), false, true));
    assert_eq!((trips, gets), (3, 31), "a listing, and 30 chunks and a close marker in two goes");

    let (whole, trips, _) = store.trips(read(store.as_ref(), &key())).await;
    assert_eq!((whole.unwrap()[0].bytes.clone(), trips), (lines(30).into_bytes(), 3));
}

// From every cursor and of every size, a page holds the fewest chunks that fill it, as the chunks
// say when they are counted one by one, and at most one chunk is fetched past those and the one before
// the cursor.
#[tokio::test(start_paused = true)]
async fn a_page_fetches_little_but_the_chunks_it_holds() {
    let store = three_launches().await;
    let mut chunks = Vec::new();
    for generation in 0..3_u64 {
        let of = |seq: u64| if seq == 10 { String::new() } else { line((generation * 10 + seq) as usize) };
        chunks.extend((0..=10).map(|seq| (Cursor { generation, place: Place::Chunk(seq) }, of(seq))));
    }
    for (index, (from, _)) in chunks.iter().enumerate() {
        for max_bytes in [0, 1, 100, 300, 1_000, usize::MAX] {
            let mut expected = String::new();
            let held = chunks[index..].iter().take_while(|(_, line)| {
                let wanted = expected.len() < max_bytes.max(1);
                expected.push_str(if wanted { line } else { "" });
                wanted
            });
            let count = held.count();
            let (page, _, gets) = store.trips(read_page(store.as_ref(), &key(), *from, max_bytes)).await;
            let page = page.unwrap_or_else(|error| panic!("{max_bytes} bytes from {from}: {error}"));
            assert_eq!(String::from_utf8(bytes(&page)).unwrap(), expected, "{max_bytes} bytes from {from}");
            assert_eq!(page.more, index + count < chunks.len());
            let last = chunks[index + count - 1].0;
            assert_eq!(page.next, Cursor { place: Place::Chunk(seq_of(last) + 1), ..last });
            let needed = count + usize::from(seq_of(*from) > 0);
            assert!((needed..=needed + 1).contains(&gets), "{gets} chunks fetched of {needed}, {max_bytes} bytes from {from}");
        }
    }
}

// Where chunks asked for together fail, a reader is told of the first in the stream, as when they were
// read one at a time, though a later one's failure came sooner: a store that did not answer is told
// from one that lost a chunk. The failure of a chunk after the page's end is none of the page's.
#[tokio::test(start_paused = true)]
async fn the_first_chunk_that_fails_says_how_a_read_fails() {
    let chunk = |seq| Cursor { generation: 0, place: Place::Chunk(seq) };
    for (first, second) in [(Fails::Silent, Fails::Gone), (Fails::Gone, Fails::Silent)] {
        let store = three_launches().await;
        store.fail(chunk(3), first, TRIP * 3);
        let told = |error: ReadError| {
            assert_eq!(error.is_unanswered(), first == Fails::Silent, "{error}");
            assert_eq!(matches!(&error, ReadError::Malformed { key: at, .. } if *at == key().chunk(0, 3)), first == Fails::Gone, "{error}");
        };
        told(read(store.as_ref(), &key()).await.expect_err("one fails and the others do not"));
        store.fail(chunk(5), second, TRIP / 2);
        told(read(store.as_ref(), &key()).await.expect_err("two fail"));
        told(read_page(store.as_ref(), &key(), chunk(4), 1 << 20).await.expect_err("the chunk before the cursor fails"));

        let filled = (line(0) + &line(1) + &line(2)).len();
        let page = read_page(store.as_ref(), &key(), Cursor::default(), filled).await.expect("a page that ends before it");
        assert_eq!((bytes(&page).len(), page.next), (filled, chunk(3)));
    }
}

// What a broken chunk says of the stream stands, though the store did not answer for one after it.
#[tokio::test(start_paused = true)]
async fn a_broken_chunk_is_told_before_a_later_one_that_was_not_answered() {
    let store = three_launches().await;
    let broken = Key::parse(key().chunk(0, 3)).unwrap();
    store.held.put(&broken, PutPayload::from_static(b"no header")).await.unwrap();
    store.fail(Cursor { generation: 0, place: Place::Chunk(4) }, Fails::Silent, TRIP / 2);
    let error = read(store.as_ref(), &key()).await.expect_err("a broken stream");
    assert!(matches!(&error, ReadError::Malformed { key: at, .. } if *at == broken.to_string()), "{error}");
}

// Forty streams are listed in a listing and three goes at their last chunks, in key order; one whose
// last chunk is not answered for fails the listing.
#[tokio::test(start_paused = true)]
async fn many_streams_are_listed_in_a_few_round_trips() {
    let store = Arc::new(Distant::default());
    let keys: Vec<StreamKey> = (0..40).map(|n| thread(&format!("thread-{n:02}"))).collect();
    for (n, key) in keys.iter().enumerate() {
        ship(&store, key.clone(), &format!("coder#{n}"), lines(3)).await;
    }
    let (listed, trips, gets) = store.trips(list(store.as_ref())).await;
    let listed = listed.unwrap();
    assert_eq!(listed.iter().map(|stream| &stream.key).collect::<Vec<_>>(), keys.iter().collect::<Vec<_>>());
    assert!(listed.iter().enumerate().all(|(n, stream)| stream.closed && stream.launch == format!("coder#{n}")), "{listed:?}");
    assert_eq!((trips, gets), (4, 40));

    store.fails.lock().unwrap().insert(keys[20].chunk(0, 3), (Fails::Silent, TRIP));
    assert!(list(store.as_ref()).await.expect_err("a stream not answered for").is_unanswered());
}

// An ended launch's transcript is read through its generations in a few round trips, and the launch is
// found behind many later ones in a few.
#[tokio::test(start_paused = true)]
async fn a_shipped_transcript_is_read_in_a_few_round_trips() {
    let store = three_launches().await;
    let objects = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let shipped = Shipped::open(objects, &key(), "coder#3").await.unwrap().expect("its log");
    let file = shipped.file().clone();
    let (whole, trips, gets) = store.trips(shipped.read(&file, 0, usize::MAX)).await;
    assert_eq!(whole.unwrap(), lines(30).into_bytes());
    assert!(trips <= 8, "{trips} round trips for 30 chunks");
    assert!(gets <= 35, "{gets} chunks fetched for 30 and the ends of two generations");

    for launch in 4..=30 {
        ship(&store, key(), &format!("coder#{launch}"), lines(launch * 10)).await;
    }
    let objects = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let (found, trips, _) = store.trips(Shipped::open(objects, &key(), "coder#1")).await;
    assert_eq!(found.unwrap().expect("its log").file().len, lines(10).len() as u64);
    assert!(trips <= 7, "{trips} round trips past 29 later launches");
    let objects = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let (found, trips, gets) = store.trips(Shipped::open(objects, &key(), "coder#30")).await;
    assert!(found.unwrap().is_some());
    assert_eq!((trips, gets), (2, 1), "the newest launch's log is found at once, and no other looked at");
}

/// Launch `launch` leaves `lines` past byte `start` as `generation` of the thread, in files of the
/// append-only log format of a line each, and ends. Written as [`ship`] writes.
async fn leave_files(store: &Arc<Distant>, generation: u64, launch: &str, start: usize, lines: &[String]) {
    let held = Arc::clone(&store.held) as Arc<dyn ObjectStore>;
    let about = BTreeMap::from([("launch".to_owned(), launch.to_owned()), ("file".to_owned(), FILE.to_owned())]);
    let mut writer = Writer::new(held, "sessions/claude-code/thread", generation, start as u64, about);
    for line in lines {
        writer.write(&[line.as_bytes()]).await.unwrap();
    }
    writer.close().await.unwrap();
}

// Files of the append-only log format are read as chunks are: several at a time, by every reader, also
// where each launch left one, and a store that does not answer is told from one that lost a file.
#[tokio::test(start_paused = true)]
async fn files_are_read_in_a_few_round_trips_too() {
    let store = Arc::new(Distant::default());
    let all: Vec<String> = (0..30).map(line).collect();
    leave_files(&store, 0, "coder#1", 0, &all).await;
    let (page, trips, gets) = store.trips(read_page(store.as_ref(), &key(), Cursor::default(), 1 << 20)).await;
    let page = page.unwrap();
    assert_eq!((bytes(&page), page.more, page.parts[0].closed), (lines(30).into_bytes(), false, true));
    assert_eq!((trips, gets), (3, 31), "two listings at once, and 30 files and a close in two goes");
    let objects = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let opened = async {
        let shipped = Shipped::open(objects, &key(), "coder#1").await.unwrap().expect("its log");
        let file = shipped.file().clone();
        shipped.read(&file, 0, usize::MAX).await.unwrap()
    };
    let (whole, trips, _) = store.trips(opened).await;
    assert_eq!((whole, trips), (lines(30).into_bytes(), 4), "the listings, its end, and 30 files in two goes");

    let file = |start: usize| format!("streams/sessions/claude-code/thread/live/{:020}/{start:020}", 0);
    let third = file(lines(3).len());
    for (how, unanswered) in [(Fails::Silent, true), (Fails::Gone, false)] {
        store.fails.lock().unwrap().insert(third.clone(), (how, TRIP * 3));
        store.fails.lock().unwrap().insert(file(lines(5).len()), (Fails::Silent, TRIP / 2));
        let error = read(store.as_ref(), &key()).await.expect_err("two fail");
        assert_eq!((error.is_unanswered(), error.to_string().contains(&third)), (unanswered, !unanswered), "{error}");
        let page = read_page(store.as_ref(), &key(), Cursor::default(), lines(3).len()).await.expect("a page that ends before them");
        assert_eq!(bytes(&page), lines(3).into_bytes());
    }

    let store = Arc::new(Distant::default());
    for launch in 0..30 {
        leave_files(&store, launch as u64, &format!("coder#{launch}"), lines(launch).len(), &all[launch..=launch]).await;
    }
    let (whole, trips, _) = store.trips(read(store.as_ref(), &key())).await;
    assert_eq!(whole.unwrap().into_iter().flat_map(|generation| generation.bytes).collect::<Vec<_>>(), lines(30).into_bytes());
    assert!(trips <= 5, "{trips} round trips for 30 launches' files");
    let objects = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let (found, trips, _) = store.trips(Shipped::open(Arc::clone(&objects), &key(), "coder#0")).await;
    assert_eq!(found.unwrap().expect("its log").file().len, lines(1).len() as u64);
    assert!(trips <= 7, "{trips} round trips past 29 later launches");
    let (found, trips, gets) = store.trips(Shipped::open(objects, &key(), "coder#29")).await;
    let shipped = found.unwrap().expect("its log");
    assert_eq!((trips, gets), (2, 1));
    let file = shipped.file().clone();
    let (whole, trips, _) = store.trips(shipped.read(&file, 0, usize::MAX)).await;
    assert_eq!(whole.unwrap(), lines(30).into_bytes());
    assert!(trips <= 9, "{trips} round trips to where 29 launches' files are and for their bytes");
}

// A conversation rolled up is opened at its end, and its last lines read, by the listings and one fetch.
#[tokio::test(start_paused = true)]
async fn a_rolled_up_transcript_opens_at_its_end_in_one_fetch() {
    let store = Arc::new(Distant::default());
    let all: Vec<String> = (0..300).map(line).collect();
    leave_files(&store, 0, "coder#1", 0, &all).await;
    let held = Arc::clone(&store.held) as Arc<dyn ObjectStore>;
    roll_up(held, "sessions/claude-code/thread", 0).await.unwrap().delete_live().await.unwrap();
    let opened = async {
        let shipped = Shipped::open(Arc::clone(&store) as Arc<dyn ObjectStore>, &key(), "coder#1").await.unwrap().expect("its log");
        let file = shipped.file().clone();
        (shipped.closed(), shipped.read(&file, file.len - 5_000, 5_000).await.unwrap())
    };
    let ((closed, end), trips, gets) = store.trips(opened).await;
    assert_eq!((closed, end.as_slice()), (true, &lines(300).as_bytes()[lines(300).len() - 5_000..]));
    assert_eq!((trips, gets), (2, 1));
}

/// A harness home holding 30 memory files.
struct Home;

const HOME: &str = "/home/crew/harness";

#[async_trait]
impl VesselFiles for Home {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let listed = |name: String, kind| Listed { name, kind, size: 1, modified_ns: 0 };
        Ok(Some(match path == Path::new(HOME) {
            true => vec![listed("memory".to_owned(), ListedKind::Directory)],
            false => (0..30).map(|n| listed(format!("{n:02}.md"), ListedKind::File)).collect(),
        }))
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
        Ok(Some(path.to_string_lossy().into_owned().into_bytes()))
    }
}

// A conversation's memory files come back in a few round trips, each with its own bytes or its own
// failure, and a later launch's writer opens in as few.
#[tokio::test(start_paused = true)]
async fn memory_files_are_read_in_a_few_round_trips() {
    const TREES: &[flotilla_agent_connector::MemoryTree] = &[flotilla_agent_connector::MemoryTree { root: "memory", except: &[] }];
    let store = Arc::new(Distant::default());
    let key = MemoryKey::new("claude-code", "convoy-1", "coder").unwrap();
    let open = |launch| Memory::open(Arc::clone(&store) as Arc<dyn ObjectStore>, key.clone(), launch, Arc::new(Home), HOME, TREES);
    assert_eq!(open("coder#1").await.unwrap().ship().await.unwrap(), 30);
    let silent = key.version("memory/07.md", 0).unwrap();
    let (reopened, trips, _) = store.trips(open("coder#2")).await;
    assert_eq!((reopened.unwrap().ship().await.unwrap(), trips), (0, 3), "nothing changed since");

    store.fails.lock().unwrap().insert(silent, (Fails::Silent, TRIP));
    let (newest, trips, _) = store.trips(newest_memory(store.as_ref(), &key)).await;
    let newest = newest.unwrap();
    assert_eq!((newest.len(), trips), (30, 3));
    for (path, file) in newest {
        match file {
            Ok(file) => assert_eq!(file.bytes, Some(format!("{HOME}/{path}").into_bytes())),
            Err(error) => assert!(path == "memory/07.md" && error.is_unanswered(), "{path}: {error}"),
        }
    }
    assert!(open("coder#3").await.err().expect("one file is not answered for").is_unanswered());
}
