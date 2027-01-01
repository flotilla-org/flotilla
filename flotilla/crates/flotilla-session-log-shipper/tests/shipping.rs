//! The shipper's contract, held against `object_store`'s in-memory and local-filesystem stores
//! and an install's bucket on a relay, through the crate's public interface.

use std::{
    collections::HashMap,
    io,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_agent_connector::ThreadId;
use flotilla_session_log_shipper::{
    list, read, read_page, spawn, summary, ByteSource, Cursor, Followed, Generation, Settings, SourceFile, Stream, StreamKey,
};
use hegel::generators as gs;
use object_store::{local::LocalFileSystem, memory::InMemory, ObjectStore};
use tokio::sync::watch;

/// A harness home holding one thread's transcripts. It stands in for the files a harness writes;
/// the byte source over a real home comes with its own tests.
#[derive(Default)]
struct Home {
    current: Option<String>,
    files: HashMap<String, Vec<u8>>,
}

#[derive(Default, Clone)]
struct Transcripts(Arc<Mutex<Home>>, Arc<watch::Sender<()>>);

impl Transcripts {
    fn write(&self, path: &str, bytes: &[u8]) {
        let mut home = self.0.lock().unwrap();
        home.current = Some(path.to_owned());
        home.files.insert(path.to_owned(), bytes.to_vec());
        self.1.send_replace(());
    }

    fn append(&self, bytes: &[u8]) {
        let mut home = self.0.lock().unwrap();
        let path = home.current.clone().expect("a transcript");
        home.files.get_mut(&path).expect("the transcript").extend_from_slice(bytes);
        self.1.send_replace(());
    }
}

#[async_trait]
impl ByteSource for Transcripts {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        let home = self.0.lock().unwrap();
        Ok(home.current.as_ref().map(|path| SourceFile { path: path.clone(), len: home.files[path].len() as u64 }))
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let home = self.0.lock().unwrap();
        let bytes = home.files.get(&file.path).ok_or(io::ErrorKind::NotFound)?;
        let start = (offset as usize).min(bytes.len());
        Ok(bytes[start..(start + len).min(bytes.len())].to_vec())
    }

    async fn follow(&self, file: &SourceFile) -> io::Result<Followed> {
        let state = (self.clone(), self.1.subscribe(), file.clone());
        Ok(Box::pin(futures::stream::unfold(state, |(transcripts, mut changed, mut file)| async move {
            loop {
                let len = transcripts.0.lock().unwrap().files[&file.path].len() as u64;
                if len > file.len {
                    let more = transcripts.read(&file, file.len, usize::MAX >> 1).await;
                    file.len = len;
                    return Some((more, (transcripts, changed, file)));
                }
                changed.changed().await.ok()?;
            }
        })))
    }
}

fn key() -> StreamKey {
    StreamKey::new("codex", ThreadId::new("0199a7f2-thread").unwrap()).unwrap()
}

/// Every store the contract is held against, fresh. The directory lives as long as the store.
fn stores() -> Vec<(Arc<dyn ObjectStore>, Option<tempfile::TempDir>)> {
    let directory = tempfile::tempdir().expect("a store directory");
    let local = LocalFileSystem::new_with_prefix(directory.path()).expect("a local store");
    vec![(Arc::new(InMemory::new()), None), (Arc::new(local), Some(directory)), (flotilla_relay_store_testkit::store(), None)]
}

/// What the store should hold, kept by the test from what the harness and the shipper did.
#[derive(Debug, Clone)]
struct Expected {
    launch: String,
    path: String,
    /// Which writing of `path` the generation shipped from: a rewrite starts another.
    lineage: usize,
    start: u64,
    end: u64,
    closed: bool,
}

struct Model {
    launch: String,
    launches: usize,
    path: String,
    lineage: usize,
    /// Each lineage's bytes, by `(path, lineage)`.
    contents: HashMap<(String, usize), Vec<u8>>,
    generations: Vec<Expected>,
    lines: usize,
}

impl Model {
    fn content(&self) -> &Vec<u8> {
        &self.contents[&(self.path.clone(), self.lineage)]
    }

    fn finished(&self) -> u64 {
        self.content().iter().rposition(|byte| *byte == b'\n').map_or(0, |newline| newline as u64 + 1)
    }

    /// A line no other line equals, so bytes of one lineage never pass for another's.
    fn line(&mut self, payload: usize) -> Vec<u8> {
        self.lines += 1;
        format!("{{\"n\":{},\"pad\":\"{}\"}}\n", self.lines, "x".repeat(payload)).into_bytes()
    }

    fn continues(&self, generation: &Expected) -> bool {
        generation.path == self.path && generation.lineage == self.lineage && self.content().len() as u64 >= generation.end
    }

    /// What a flush by the current launch does.
    fn flush(&mut self) {
        let finished = self.finished();
        if let Some(last) = self.generations.last().cloned() {
            if last.launch == self.launch && !last.closed {
                if self.continues(&last) {
                    self.generations.last_mut().unwrap().end = finished.max(last.end);
                    return;
                }
                self.generations.last_mut().unwrap().closed = true;
            }
        }
        let start = match self.generations.last() {
            Some(last) if self.continues(last) => last.end,
            _ => 0,
        };
        if finished > start {
            self.generations.push(Expected {
                launch: self.launch.clone(),
                path: self.path.clone(),
                lineage: self.lineage,
                start,
                end: finished,
                closed: false,
            });
        }
    }

    fn new_launch(&mut self) {
        self.launches += 1;
        self.launch = format!("agent-session-{}", self.launches);
    }

    /// The store holds exactly the generations expected, each the bytes of the file it came from.
    fn check(&self, stored: &[Generation]) {
        assert_eq!(stored.len(), self.generations.len(), "generations: {stored:#?}\nexpected {:#?}", self.generations);
        for (number, (stored, expected)) in stored.iter().zip(&self.generations).enumerate() {
            assert_eq!(stored.number, number as u64);
            assert_eq!((&stored.launch, &stored.file, stored.start), (&expected.launch, &expected.path, expected.start));
            assert_eq!(
                stored.start + stored.bytes.len() as u64,
                expected.end,
                "generation {number} ends where its file's last shipped line does"
            );
            assert_eq!(stored.closed, expected.closed, "generation {number} closed");
            let content = &self.contents[&(expected.path.clone(), expected.lineage)];
            assert_eq!(stored.bytes, content[expected.start as usize..expected.end as usize], "generation {number} holds its file's bytes");
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    /// The harness appends finished lines.
    Lines(usize, usize),
    /// The harness writes part of a line.
    Torn(usize),
    Flush,
    /// The daemon restarts: the stream is opened again for the same launch.
    Restart,
    /// A writer for the same launch (a retry, or a daemon that did not know it was replaced)
    /// ships first; this one then flushes over the same keys.
    Race,
    /// The harness starts another transcript for the thread, as a Codex revert does.
    Replace,
    /// The file is rewritten in place, shorter than what was shipped, and flushed before it can
    /// grow back: transcripts are append-only, so only a shorter file is told from growth.
    Rewrite,
    /// A new launch resumes the thread without the last one closing its generation.
    Resume,
    /// The launch closes its generation; the next session on the thread is a new launch.
    Close,
}

fn op(tc: &hegel::TestCase) -> Op {
    match tc.draw(gs::integers::<u8>().min_value(0).max_value(10)) {
        0 | 1 => Op::Lines(
            tc.draw(gs::integers::<usize>().min_value(1).max_value(3)),
            tc.draw(gs::integers::<usize>().min_value(0).max_value(40)),
        ),
        2 => Op::Torn(tc.draw(gs::integers::<usize>().min_value(1).max_value(30))),
        3 | 4 => Op::Flush,
        5 => Op::Restart,
        6 => Op::Race,
        7 => Op::Replace,
        8 => Op::Rewrite,
        9 => Op::Close,
        _ => Op::Resume,
    }
}

// The stream holds, after every step, each generation as the exact bytes of the file it came
// from: appended bytes in order, cut at line ends, an unfinished last line held back. A restart
// carries on in the same generation without a duplicate or a gap; a racing writer's chunk is kept
// because its bytes are the file's; a replaced or truncated file starts a new generation at 0; a
// resumed thread starts a new generation where the last one ended; a close marker ends a launch's
// generation. Chunk sizes from 8 to 64 bytes put lines both shorter and longer than a chunk.
fn the_stream_is_the_transcript(tc: hegel::TestCase) {
    let chunk_bytes = tc.draw(gs::integers::<usize>().min_value(8).max_value(64));
    let page_bytes = tc.draw(gs::integers::<usize>().min_value(1).max_value(200));
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(24));
    let ops: Vec<Op> = (0..steps).map(|_| op(&tc)).collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(async {
        for (store, _directory) in stores() {
            let source = Transcripts::default();
            let mut model = Model {
                launch: String::new(),
                launches: 0,
                path: "sessions/2026/12/01/rollout-a.jsonl".into(),
                lineage: 0,
                contents: HashMap::new(),
                generations: Vec::new(),
                lines: 0,
            };
            model.new_launch();
            model.contents.insert((model.path.clone(), 0), Vec::new());
            source.write(&model.path, b"");
            let open_cut = |launch: String, chunk_bytes: usize| {
                let store = Arc::clone(&store);
                async move { Stream::open(store, key(), &launch, chunk_bytes).await.expect("open") }
            };
            let open = |launch: String| open_cut(launch, chunk_bytes);
            let mut stream = open(model.launch.clone()).await;
            for op in &ops {
                match *op {
                    Op::Lines(count, payload) => {
                        for _ in 0..count {
                            let line = model.line(payload);
                            source.append(&line);
                            let lineage = (model.path.clone(), model.lineage);
                            model.contents.get_mut(&lineage).unwrap().extend_from_slice(&line);
                        }
                    }
                    Op::Torn(len) => {
                        let part = vec![b'y'; len];
                        source.append(&part);
                        let lineage = (model.path.clone(), model.lineage);
                        model.contents.get_mut(&lineage).unwrap().extend_from_slice(&part);
                    }
                    Op::Flush => {
                        stream.flush(&source).await.expect("flush");
                        model.flush();
                    }
                    Op::Restart => {
                        stream = open(model.launch.clone()).await;
                    }
                    Op::Race => {
                        // It cuts its chunks elsewhere, so its chunks are not the ones this writer
                        // would have written.
                        open_cut(model.launch.clone(), chunk_bytes * 2 + 3).await.flush(&source).await.expect("the other writer's flush");
                        stream.flush(&source).await.expect("flush after losing the race");
                        model.flush();
                    }
                    Op::Replace => {
                        model.lineage += 1;
                        model.path = format!("sessions/2026/12/01/rollout-{}.jsonl", model.lineage);
                        model.contents.insert((model.path.clone(), model.lineage), Vec::new());
                        source.write(&model.path, b"");
                    }
                    Op::Rewrite => {
                        model.lineage += 1;
                        let line = model.line(0);
                        model.contents.insert((model.path.clone(), model.lineage), line.clone());
                        source.write(&model.path, &line);
                        // Shorter than anything shipped from it only if it was shipped past one line.
                        let shipped = model.generations.last().is_some_and(|last| last.path == model.path && last.end > line.len() as u64);
                        if !shipped {
                            // A rewrite the shipper cannot tell from growth is not what this op
                            // exercises; make it a replacement instead.
                            model.lineage += 1;
                            model.path = format!("sessions/2026/12/01/rollout-{}.jsonl", model.lineage);
                            model.contents.insert((model.path.clone(), model.lineage), line.clone());
                            source.write(&model.path, &line);
                        }
                        stream.flush(&source).await.expect("flush");
                        model.flush();
                    }
                    Op::Resume => {
                        model.new_launch();
                        stream = open(model.launch.clone()).await;
                    }
                    Op::Close => {
                        stream.close(&source).await.expect("close");
                        model.flush();
                        if let Some(last) = model.generations.last_mut().filter(|last| last.launch == model.launch) {
                            last.closed = true;
                        }
                        model.new_launch();
                        stream = open(model.launch.clone()).await;
                    }
                }
                let whole = read(store.as_ref(), &key()).await.expect("a well-formed stream");
                model.check(&whole);
                assert_paged(store.as_ref(), &whole, page_bytes).await;
            }
        }
    });
}

/// Reads the stream a page of `page_bytes` at a time from `0.0`, each page from the cursor the one
/// before named, and checks the pages join to `whole`: each generation's bytes from where it
/// starts, closed where it is, with the last page naming no more. The stream's summary agrees.
async fn assert_paged(store: &dyn ObjectStore, whole: &[Generation], page_bytes: usize) {
    let mut joined: Vec<Generation> = Vec::new();
    let mut from = Cursor::default();
    loop {
        let page = match read_page(store, &key(), from, page_bytes).await {
            Ok(page) => page,
            Err(flotilla_session_log_shipper::ReadError::Missing { .. }) if whole.is_empty() => return,
            Err(error) => panic!("page from {from}: {error}"),
        };
        for part in page.parts {
            match joined.last_mut().filter(|generation| generation.number == part.generation) {
                Some(generation) => {
                    assert_eq!(part.offset, generation.start + generation.bytes.len() as u64, "a page carries on where the last ended");
                    generation.bytes.extend_from_slice(&part.bytes);
                    generation.closed = part.closed;
                }
                None => joined.push(Generation {
                    number: part.generation,
                    launch: part.launch,
                    file: part.file,
                    start: part.offset,
                    bytes: part.bytes,
                    chain: String::new(),
                    closed: part.closed,
                }),
            }
        }
        assert!(page.next >= from, "a page never names an earlier cursor");
        if !page.more {
            // Read again from where it ended, it reads nothing more.
            let again = read_page(store, &key(), page.next, page_bytes).await.expect("a page past the end");
            assert!(again.parts.is_empty() && !again.more && again.next == page.next, "{again:?}");
            break;
        }
        from = page.next;
    }
    let drop_chain = |generations: &[Generation]| -> Vec<Generation> {
        generations.iter().cloned().map(|generation| Generation { chain: String::new(), ..generation }).collect()
    };
    // A generation with no chunk but its close marker holds no bytes in either read.
    assert_eq!(drop_chain(&joined), drop_chain(whole));
    let summary = summary(store, &key()).await.expect("a summary").expect("a stream");
    assert_eq!((summary.generations, summary.closed), (whole.len() as u64, whole.last().is_some_and(|last| last.closed)));
    assert!(summary.first <= summary.last);
    let listed = list(store).await.expect("a listing");
    assert_eq!(listed, vec![summary]);
}

#[test]
fn the_stream_is_the_transcript_property() {
    let settings = match flotilla_relay_store_testkit::running() {
        None => hegel::Settings::new().test_cases(200),
        Some(_) => hegel::Settings::new().test_cases(15).suppress_health_check([hegel::HealthCheck::TooSlow]),
    };
    hegel::Hegel::new(the_stream_is_the_transcript).settings(settings).run();
}

/// A source that notes where each read starts.
#[derive(Default)]
struct Counting {
    transcripts: Transcripts,
    reads: Mutex<Vec<u64>>,
}

#[async_trait]
impl ByteSource for Counting {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        self.transcripts.transcript().await
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.reads.lock().unwrap().push(offset);
        self.transcripts.read(file, offset, len).await
    }
}

/// A transcript whose looks are counted, and refused while it is out of reach.
#[derive(Default, Clone)]
struct Reached {
    transcripts: Transcripts,
    looks: Arc<AtomicUsize>,
    lost: Arc<AtomicBool>,
}

#[async_trait]
impl ByteSource for Reached {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        self.looks.fetch_add(1, Ordering::SeqCst);
        match self.lost.load(Ordering::SeqCst) {
            true => Err(io::ErrorKind::NotConnected.into()),
            false => self.transcripts.transcript().await,
        }
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.transcripts.read(file, offset, len).await
    }

    async fn follow(&self, file: &SourceFile) -> io::Result<Followed> {
        self.transcripts.follow(file).await
    }
}

// Behaviour: a transcript nothing is appended to is not looked at, however long it stands. One that
// cannot be read is tried again until it can, and what was appended meanwhile is shipped.
#[tokio::test(start_paused = true)]
async fn a_quiet_transcript_is_left_alone_and_an_unread_one_is_tried_again() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let source = Reached::default();
    source.transcripts.write("projects/p/t.jsonl", b"one\n");
    let stream = Stream::open(Arc::clone(&store), key(), "launch", 1).await.unwrap();
    let shipping = spawn(stream, Arc::new(source.clone()), Settings { chunk_bytes: 1, ..Settings::default() });
    let mut progress = shipping.progress();
    progress.wait_for(|progress| progress.bytes == 4).await.unwrap();
    let looks = source.looks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
    assert_eq!(source.looks.load(Ordering::SeqCst), looks, "nothing told of a change");

    source.lost.store(true, Ordering::SeqCst);
    source.transcripts.append(b"two\n");
    progress.wait_for(|progress| progress.failure.is_some()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    let looks = source.looks.load(Ordering::SeqCst) - looks;
    assert!((60..80).contains(&looks), "once a minute at the longest, not each second: {looks}");
    source.lost.store(false, Ordering::SeqCst);
    progress.wait_for(|progress| progress.bytes == 8).await.unwrap();
    assert_eq!(shipped(&read(store.as_ref(), &key()).await.unwrap()), b"one\ntwo\n");
}

// A flush reads the transcript only past what the stream holds, after a restart as well: no
// shipped byte is read again.
#[tokio::test]
async fn a_flush_reads_only_new_bytes() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let source = Counting::default();
    source.transcripts.write("projects/p/t.jsonl", b"one\ntwo\n");
    let mut stream = Stream::open(Arc::clone(&store), key(), "launch", 4).await.unwrap();
    stream.flush(&source).await.unwrap();
    let reads_from = |end: u64| {
        let reads = std::mem::take(&mut *source.reads.lock().unwrap());
        assert!(!reads.is_empty() && reads.iter().all(|offset| *offset >= end), "reads from {end}: {reads:?}");
    };
    reads_from(0);

    source.transcripts.append(b"three\n");
    stream.flush(&source).await.unwrap();
    reads_from(8);

    source.transcripts.append(b"four\n");
    let mut stream = Stream::open(Arc::clone(&store), key(), "launch", 4).await.unwrap();
    stream.flush(&source).await.unwrap();
    reads_from(14);
    assert_eq!(shipped(&read(store.as_ref(), &key()).await.unwrap()), b"one\ntwo\nthree\nfour\n");
}

fn shipped(stored: &[Generation]) -> Vec<u8> {
    stored.iter().flat_map(|generation| generation.bytes.clone()).collect()
}

// Chunks are written once `chunk_bytes` wait, once the flush interval has passed with any
// waiting, or at a turn's end and the first look after it, whichever comes first; and nothing
// is written before then.
// Dropping the handle stops shipping without a close marker, and closing writes one.
#[tokio::test(start_paused = true)]
async fn chunks_go_on_size_timer_or_turn_end() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let source = Transcripts::default();
    source.write("projects/p/t.jsonl", b"");
    let settings =
        Settings { chunk_bytes: 64, flush_interval: Duration::from_secs(30), settle: Duration::from_secs(1), ..Settings::default() };
    let stream = Stream::open(Arc::clone(&store), key(), "launch", settings.chunk_bytes).await.unwrap();
    let shipping = spawn(stream, Arc::new(source.clone()), settings.clone());

    source.append(b"short line\n");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(read(store.as_ref(), &key()).await.unwrap().is_empty(), "a short line waits for the timer");
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert_eq!(shipped(&read(store.as_ref(), &key()).await.unwrap()), b"short line\n", "the timer ships it");

    let long = format!("{}\n", "z".repeat(80));
    source.append(long.as_bytes());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        shipped(&read(store.as_ref(), &key()).await.unwrap()),
        format!("short line\n{long}").into_bytes(),
        "a chunk's worth goes at once"
    );

    source.append(b"end of turn\n");
    shipping.flush().await.unwrap();
    assert!(shipped(&read(store.as_ref(), &key()).await.unwrap()).ends_with(b"end of turn\n"), "a turn's end ships at once");
    source.append(b"written after the turn's end\n");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(shipped(&read(store.as_ref(), &key()).await.unwrap()).ends_with(b"written after the turn's end\n"), "the next look ships it");
    source.append(b"next turn\n");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!shipped(&read(store.as_ref(), &key()).await.unwrap()).ends_with(b"next turn\n"), "then lines wait for the timer again");
    drop(shipping);
    tokio::time::sleep(Duration::from_secs(60)).await;
    source.append(b"after the daemon stopped\n");
    let stored = read(store.as_ref(), &key()).await.unwrap();
    assert!(!stored[0].closed);

    let stream = Stream::open(Arc::clone(&store), key(), "launch", settings.chunk_bytes).await.unwrap();
    spawn(stream, Arc::new(source.clone()), settings).close().await.unwrap();
    let stored = read(store.as_ref(), &key()).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].closed);
    assert!(stored[0].bytes.ends_with(b"after the daemon stopped\n"));
}

// A launch taking over a thread counts as waiting only what the last launch left unshipped, so
// it writes nothing until its own lines reach a chunk's size, the timer or a turn's end; then its
// generation starts where the last one ended.
#[tokio::test(start_paused = true)]
async fn a_new_launch_waits_for_its_own_lines() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let source = Transcripts::default();
    let earlier = "e".repeat(40) + "\n";
    source.write("projects/p/t.jsonl", earlier.repeat(3).as_bytes());
    let settings =
        Settings { chunk_bytes: 64, flush_interval: Duration::from_secs(30), settle: Duration::from_secs(1), ..Settings::default() };
    Stream::open(Arc::clone(&store), key(), "first", settings.chunk_bytes).await.unwrap().flush(&source).await.unwrap();

    let stream = Stream::open(Arc::clone(&store), key(), "second", settings.chunk_bytes).await.unwrap();
    let _shipping = spawn(stream, Arc::new(source.clone()), settings);
    tokio::time::sleep(Duration::from_secs(10)).await;
    source.append(b"resumed\n");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(read(store.as_ref(), &key()).await.unwrap().len(), 1, "nothing of its own has waited long enough");
    tokio::time::sleep(Duration::from_secs(15)).await;
    let stored = read(store.as_ref(), &key()).await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!((stored[1].start, stored[1].bytes.as_slice()), (earlier.len() as u64 * 3, b"resumed\n".as_slice()));
}

/// Hands on the span each look at the transcript is made in.
struct Spanned(tokio::sync::mpsc::UnboundedSender<Option<&'static str>>);

#[async_trait]
impl ByteSource for Spanned {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        let _ = self.0.send(tracing::Span::current().metadata().map(|span| span.name()));
        Ok(None)
    }

    async fn read(&self, _file: &SourceFile, _offset: u64, _len: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

// Behaviour: what ships a stream runs in the span it was spawned in, so what it allocates counts
// for that operation.
#[tokio::test(start_paused = true)]
async fn a_stream_is_shipped_in_the_span_that_spawned_it() {
    let _spans = tracing::subscriber::set_default(tracing_subscriber::registry());
    let (spans, mut looked) = tokio::sync::mpsc::unbounded_channel();
    let stream = Stream::open(Arc::new(InMemory::new()), key(), "a-session", 1).await.unwrap();
    let shipping = tracing::info_span!("shipper").in_scope(|| spawn(stream, Arc::new(Spanned(spans)), Settings::default()));
    for _ in 0..2 {
        assert_eq!(looked.recv().await, Some(Some("shipper")));
        shipping.acted();
    }
}

/// A vessel's transcript that answers no look until it is let, and then that it is gone: each look is
/// counted.
struct Silent(Arc<AtomicUsize>, watch::Receiver<bool>);

#[async_trait]
impl ByteSource for Silent {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let _ = self.1.clone().wait_for(|answers| *answers).await;
        Err(io::ErrorKind::NotConnected.into())
    }

    async fn read(&self, _file: &SourceFile, _offset: u64, _len: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::NotConnected.into())
    }
}

// Behaviour (#6147): the turn ends that come while a vessel does not answer are settled together, by
// one look at it and not one each, and a close asked for meanwhile settles them too.
#[tokio::test(start_paused = true)]
async fn turn_ends_that_wait_on_a_silent_vessel_are_settled_together() {
    let (looks, (answer, answers)) = (Arc::new(AtomicUsize::new(0)), watch::channel(false));
    let stream = Stream::open(Arc::new(InMemory::new()), key(), "a-session", 1).await.unwrap();
    let shipping = spawn(stream, Arc::new(Silent(Arc::clone(&looks), answers)), Settings::default());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(looks.load(Ordering::SeqCst), 1, "the first look waits");
    let ends: Vec<_> = (0..7).map(|_| shipping.flush()).collect();
    // The close is asked for here, before the vessel answers: one asked for once the turn ends' look has
    // begun needs its own, for what was written since.
    let mut closed = std::pin::pin!(shipping.close());
    assert!(futures::poll!(closed.as_mut()).is_pending());
    answer.send_replace(true);
    for end in futures::future::join_all(ends).await {
        assert!(end.is_err(), "the vessel is gone");
    }
    assert!(closed.await.is_err());
    assert_eq!(looks.load(Ordering::SeqCst), 2, "one more for all of them");
}

// Behaviour (#6178): a look that falls due while a turn's end waits on a silent vessel is not made on
// top of the turn end's own, where it would hold up what was asked meanwhile.
#[tokio::test(start_paused = true)]
async fn a_look_that_falls_due_while_a_turn_end_waits_is_not_made_as_well() {
    let (looks, (answer, answers)) = (Arc::new(AtomicUsize::new(0)), watch::channel(true));
    let stream = Stream::open(Arc::new(InMemory::new()), key(), "a-session", 1).await.unwrap();
    let shipping = spawn(stream, Arc::new(Silent(Arc::clone(&looks), answers)), Settings::default());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(looks.load(Ordering::SeqCst), 1, "the first look failed, and another is due in half a second");
    answer.send_replace(false);
    let end = shipping.flush();
    tokio::time::sleep(Duration::from_secs(5)).await;
    answer.send_replace(true);
    assert!(end.await.is_err(), "the vessel is gone");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(looks.load(Ordering::SeqCst), 2, "the turn end's look was the one due");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(looks.load(Ordering::SeqCst), 3, "the next comes `settle` after the turn's end");
}
