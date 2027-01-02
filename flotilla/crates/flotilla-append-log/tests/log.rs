//! The format and its guarantees, held through the crate's public functions on a store in memory and
//! paused time.

use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    ops::Range,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use flotilla_append_log::{list, roll_up, About, Error, Latest, Listing, Part, Rest, Writer};
use futures::{future::join_all, stream::BoxStream, FutureExt, StreamExt, TryStreamExt};
use hegel::generators as gs;
use object_store::{
    memory::InMemory, path::Path, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload, PutResult,
};
use tokio::time::{sleep, Instant};
use zstd::zstd_safe::{get_frame_header, FrameHeaderStatus};

const STREAM: &str = "sessions/claude-code/0f3c";
/// How long the store takes to answer a listing or a fetch.
const TRIP: Duration = Duration::from_millis(200);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// What a block holds of records that are each shorter.
const BLOCK: usize = 1024 * 1024;

/// A store in memory that takes [`TRIP`] to answer a read, counts requests, can stop answering, and
/// refuses to lose a live file that nothing checked covers.
#[derive(Debug, Default)]
struct Store {
    held: InMemory,
    /// How many more requests are answered; none for all.
    answers: Mutex<Option<usize>>,
    /// The rolled files read since they were written.
    checked: Mutex<Vec<Path>>,
    /// What the store holds from the next fetch on.
    becomes: Mutex<Option<BTreeMap<Path, Bytes>>>,
    lists: AtomicUsize,
    gets: AtomicUsize,
    under_way: AtomicUsize,
    most: AtomicUsize,
}

impl Store {
    fn new() -> Arc<Self> {
        Arc::default()
    }

    fn answer(&self) -> object_store::Result<()> {
        match self.answers.lock().unwrap().as_mut() {
            Some(0) => Err(object_store::Error::Generic { store: "S3", source: "connection refused".into() }),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn answers(&self, requests: Option<usize>) {
        *self.answers.lock().unwrap() = requests;
    }

    async fn objects(&self) -> BTreeMap<Path, Bytes> {
        let keys: Vec<Path> = self.held.list(None).map_ok(|meta| meta.location).try_collect().await.unwrap();
        let mut objects = BTreeMap::new();
        for key in keys {
            objects.insert(key.clone(), self.held.get(&key).await.unwrap().bytes().await.unwrap());
        }
        objects
    }

    async fn holding(objects: &BTreeMap<Path, Bytes>) -> Arc<Self> {
        let store = Self::new();
        store.become_now(objects.clone()).await;
        store
    }

    async fn become_now(&self, objects: BTreeMap<Path, Bytes>) {
        for key in self.objects().await.into_keys() {
            self.held.delete(&key).await.unwrap();
        }
        for (key, object) in objects {
            self.held.put(&key, object.into()).await.unwrap();
        }
    }

    async fn keys(&self, kind: &str) -> Vec<String> {
        let kind = format!("/{kind}/");
        self.objects().await.into_keys().map(String::from).filter(|key| key.contains(&kind)).collect()
    }

    /// What `reading` gives, the listings and fetches it made, and how many round trips it waited for.
    async fn requests<T>(&self, reading: impl Future<Output = T>) -> (T, usize, usize, usize) {
        self.lists.store(0, Ordering::SeqCst);
        self.gets.store(0, Ordering::SeqCst);
        let began = Instant::now();
        let given = reading.await;
        let trips = began.elapsed().as_millis().div_ceil(TRIP.as_millis()) as usize;
        assert!(self.most.load(Ordering::SeqCst) <= 16, "too many requests at once");
        (given, self.lists.load(Ordering::SeqCst), self.gets.load(Ordering::SeqCst), trips)
    }

    /// That a rolled file read since it was written covers the live file at `key`, and holds its bytes.
    async fn assert_covered(&self, key: &Path) {
        let objects = self.objects().await;
        let Some(live) = objects.get(key) else { return };
        let (kept, start) = key.as_ref().rsplit_once('/').unwrap();
        let (start, bytes): (usize, _) = (start.parse().unwrap(), unzstd(live));
        let rolled = kept.replace("/live/", "/rolled/");
        let covers = self.checked.lock().unwrap().iter().any(|checked| {
            let Some(span) = checked.as_ref().strip_prefix(&format!("{rolled}/")) else { return false };
            let (from, to) = span.split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            from <= start && start + bytes.len() <= to && unzstd(&objects[checked])[start - from..].starts_with(&bytes)
        });
        assert!(covers, "{key} is deleted, and no checked rolled file covers it");
    }
}

impl fmt::Display for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a distant store")
    }
}

#[async_trait]
impl ObjectStore for Store {
    async fn put_opts(&self, at: &Path, payload: PutPayload, options: PutOptions) -> object_store::Result<PutResult> {
        self.answer()?;
        self.held.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Path, options: PutMultipartOptions) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.held.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Path, options: GetOptions) -> object_store::Result<GetResult> {
        self.answer()?;
        let becomes = self.becomes.lock().unwrap().take();
        if let Some(objects) = becomes {
            self.become_now(objects).await;
        }
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.most.fetch_max(self.under_way.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        sleep(TRIP).await;
        self.under_way.fetch_sub(1, Ordering::SeqCst);
        if at.as_ref().contains("/rolled/") {
            self.checked.lock().unwrap().push(at.clone());
        }
        self.held.get_opts(at, options).await
    }

    async fn delete(&self, at: &Path) -> object_store::Result<()> {
        self.answer()?;
        if at.as_ref().contains("/live/") {
            self.assert_covered(at).await;
        }
        self.held.delete(at).await
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        if let Err(error) = self.answer() {
            return futures::stream::iter([Err(error)]).boxed();
        }
        let listing = self.held.list(prefix);
        sleep(TRIP).map(|()| listing).flatten_stream().boxed()
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> object_store::Result<ListResult> {
        self.held.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> object_store::Result<()> {
        self.held.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Path, to: &Path) -> object_store::Result<()> {
        self.held.copy_if_not_exists(from, to).await
    }
}

/// What the standard decoder makes of a file.
fn unzstd(file: &[u8]) -> Vec<u8> {
    zstd::decode_all(file).expect("the standard decoder reads it")
}

fn about(launch: &str) -> About {
    About::from([("launch".to_owned(), launch.to_owned())])
}

fn writer(store: &Arc<Store>, generation: u64, end: u64) -> Writer {
    Writer::new(Arc::clone(store) as Arc<dyn ObjectStore>, STREAM, generation, end, about("coder#1"))
}

async fn write(writer: &mut Writer, records: &[Vec<u8>]) {
    let records: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
    writer.write(&records).await.expect("a write");
}

/// Every generation whole, from a listing of its own.
async fn whole(store: &Store) -> Result<Vec<Part>, Error> {
    let mut listing = Listing::of(store, STREAM).await?;
    let ranges: Vec<(u64, Range<u64>)> = listing.generations().map(|(generation, _)| (generation, 0..u64::MAX)).collect();
    listing.read(store, &ranges, u64::MAX).await
}

async fn latest(listing: &mut Listing, store: &Store, generation: u64) -> Latest {
    listing.latest(store, &[generation]).await.remove(0).expect("its newest file reads")
}

/// The bytes of a stream of one generation.
async fn bytes(store: &Store) -> Vec<u8> {
    let parts = whole(store).await.expect("it reads whole");
    assert!(parts.len() <= 1, "one generation: {parts:?}");
    parts.into_iter().next().map(|part| part.bytes).unwrap_or_default()
}

async fn roll(store: &Arc<Store>, generation: u64) -> Result<(), Error> {
    roll_up(Arc::clone(store) as Arc<dyn ObjectStore>, STREAM, generation).await?.delete_live().await
}

/// `len` bytes that do not compress to nothing, different for each `seed`.
fn record(seed: usize, len: usize) -> Vec<u8> {
    let mut state = seed as u64 * 2_654_435_761 + 1;
    let letter = |_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        b'a' + (state % 16) as u8
    };
    (0..len).map(letter).collect()
}

/// A store holding one generation of `files` live files of two records each, and its bytes.
async fn live_files(files: usize) -> (Arc<Store>, Vec<u8>) {
    let store = Store::new();
    let (mut writer, mut expected) = (writer(&store, 0, 0), Vec::new());
    for file in 0..files {
        let records = [record(file * 2, 40 + file), record(file * 2 + 1, 300)];
        expected.extend(records.concat());
        write(&mut writer, &records).await;
    }
    (store, expected)
}

#[derive(Debug, Clone, Copy)]
enum Op {
    /// Writes a file of records, each of one of the lengths drawn.
    Write(usize, usize),
    /// Makes the writer again from what the store holds.
    Restart,
    RollUp,
    /// Closes the generation, and starts the next from there.
    Close,
}

// Any records, cut into files and rolled up at any points, read back as the same bytes: whole, and a
// page at a time from any place a page ends. Records longer than a block, closes, and generations with
// nothing in them are among them, and the standard decoder gives each file's own bytes.
fn what_is_written_reads_back(tc: hegel::TestCase) {
    let count = |low: usize, high: usize| tc.draw(gs::integers::<usize>().min_value(low).max_value(high));
    let start = count(0, 2) as u64 * 1_000;
    let room = [1, 700, 100_000, 3_000_000][count(0, 3)];
    let steps = count(1, 14);
    let ops: Vec<Op> = (0..steps)
        .map(|_| match count(0, 9) {
            0 => Op::Restart,
            1 | 2 => Op::RollUp,
            3 => Op::Close,
            _ => Op::Write(count(1, 4), [1, 90, 5_000, 400_000, BLOCK + 50_000][count(0, 4)]),
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("a runtime");
    runtime.block_on(async {
        let store = Store::new();
        // Each generation's start, bytes, and whether it is closed.
        let mut model: Vec<(u64, Vec<u8>, bool)> = vec![(start, Vec::new(), false)];
        let mut writing = writer(&store, 0, start);
        for (step, op) in ops.iter().enumerate() {
            let generation = model.len() - 1;
            match *op {
                Op::Write(records, len) => {
                    let records: Vec<Vec<u8>> = (0..records).map(|n| record(step * 10 + n, len + n)).collect();
                    write(&mut writing, &records).await;
                    model[generation].1.extend(records.concat());
                }
                Op::Restart => {
                    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
                    let held = listing.generations().any(|(held, _)| held == generation as u64);
                    let end = match held {
                        true => latest(&mut listing, &store, generation as u64).await.end,
                        false => model[generation].0,
                    };
                    writing = writer(&store, generation as u64, end);
                }
                Op::RollUp => {
                    for generation in 0..=generation {
                        if generation < model.len() - 1 || !model[generation].1.is_empty() {
                            roll(&store, generation as u64).await.expect("a roll-up");
                        }
                    }
                }
                Op::Close => {
                    let end = writing.end();
                    std::mem::replace(&mut writing, writer(&store, generation as u64 + 1, end)).close().await.expect("a close");
                    model[generation].2 = true;
                    model.push((end, Vec::new(), false));
                }
            }
            let held: Vec<_> = model.iter().enumerate().filter(|(_, (_, bytes, closed))| *closed || !bytes.is_empty()).collect();
            let parts = whole(&store).await.expect("it reads whole");
            assert_eq!(parts.len(), held.len());
            for (part, (generation, (start, bytes, closed))) in parts.iter().zip(&held) {
                assert_eq!((part.generation, part.offset), (*generation as u64, *start));
                assert!(part.bytes == *bytes, "generation {generation} differs");
                assert_eq!(part.rest, if *closed { Rest::Closed } else { Rest::Open });
            }
            let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
            for (generation, (start, bytes, _)) in held {
                let (mut at, mut paged) = (*start, Vec::new());
                loop {
                    let parts = listing.read(store.as_ref(), &[(generation as u64, at..u64::MAX)], room).await.expect("a page");
                    let [part] = parts.as_slice() else { panic!("one generation: {} parts", parts.len()) };
                    assert_eq!(part.offset, at);
                    at += part.bytes.len() as u64;
                    paged.extend_from_slice(&part.bytes);
                    if part.rest != Rest::More {
                        break;
                    }
                }
                assert!(paged == *bytes, "generation {generation} differs a page at a time");
            }
        }
        for (key, object) in store.objects().await {
            let held = unzstd(&object);
            let mut segments = key.as_ref().rsplit('/');
            let (name, generation): (_, usize) = (segments.next().unwrap(), segments.next().unwrap().parse().unwrap());
            let from = name.split('-').next().unwrap().parse::<u64>().unwrap() - model[generation].0;
            assert!(model[generation].1[from as usize..].starts_with(&held), "{key}");
        }
    });
}

/// A quarter of the cases: the four run side by side.
fn some_streams_read_back() {
    let settings = hegel::Settings::new().test_cases(15).suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(what_is_written_reads_back).settings(settings).run();
}

#[test]
fn any_stream_reads_back_however_it_is_cut_and_rolled_up_1() {
    some_streams_read_back();
}

#[test]
fn any_stream_reads_back_however_it_is_cut_and_rolled_up_2() {
    some_streams_read_back();
}

#[test]
fn any_stream_reads_back_however_it_is_cut_and_rolled_up_3() {
    some_streams_read_back();
}

#[test]
fn any_stream_reads_back_however_it_is_cut_and_rolled_up_4() {
    some_streams_read_back();
}

/// `file` with its index changed by `change` and sealed again.
fn with_index(file: &[u8], change: impl FnOnce(&mut Value)) -> Vec<u8> {
    let tail = file.len() - 16;
    let length = u32::from_le_bytes(file[tail..tail + 4].try_into().unwrap()) as usize;
    let mut index: Value = flotilla_cbor::from_slice(&file[tail - length..tail], &flotilla_cbor::DEFAULT_LIMITS).unwrap();
    change(&mut index);
    let index = flotilla_cbor::to_vec(&index, &flotilla_cbor::DEFAULT_LIMITS).unwrap();
    let mut changed = file[..tail - length - 4].to_vec();
    changed.extend((index.len() as u32 + 16).to_le_bytes());
    changed.extend(&index);
    changed.extend((index.len() as u32).to_le_bytes());
    changed.extend(crc32c::crc32c(&index).to_le_bytes());
    changed.extend(&file[file.len() - 8..]);
    changed
}

/// An index as its fields, whatever they are.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum Value {
    Flag(bool),
    Number(u64),
    Text(String),
    Hash(flotilla_cbor::Bytes),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}

impl Value {
    fn field(&mut self, name: &str) -> &mut Self {
        let Self::Map(fields) = self else { panic!("not a map: {self:?}") };
        fields.entry(name.to_owned()).or_insert(Self::Flag(true))
    }

    fn item(&mut self, index: usize) -> &mut Self {
        let Self::List(items) = self else { panic!("not a list: {self:?}") };
        &mut items[index]
    }
}

// A file this build cannot read is refused, whoever asks, and the error names the file and says what it
// is about it; a field it does not know is passed over.
#[tokio::test(start_paused = true)]
async fn a_file_it_cannot_read_is_refused_and_told_why() {
    let (store, expected) = live_files(1).await;
    let (key, file) = store.objects().await.pop_first().unwrap();
    let reads = |file: Vec<u8>| {
        let objects = BTreeMap::from([(key.clone(), Bytes::from(file))]);
        async move { whole(&*Store::holding(&objects).await).await }
    };
    let text = |text: &str| Value::Text(text.to_owned());
    let run = |index: &mut Value, change: &dyn Fn(&mut Value)| change(index.field("runs").item(0));
    assert_eq!(reads(with_index(&file, |_| {})).await.unwrap()[0].bytes, expected, "sealing it again changes nothing");

    let unknown = with_index(&file, |index| {
        *index.field("made") = text("later");
        run(index, &|run| *run.field("lines") = Value::Number(2));
        run(index, &|run| *run.field("blocks").item(0).field("time") = Value::List(vec![]));
    });
    assert_eq!(reads(unknown).await.unwrap()[0].bytes, expected, "fields of a later build");

    let mut newer = file.to_vec();
    let version = file.len() - 8;
    newer[version] = 2;
    let cases = [
        ("`zstd-dict`", with_index(&file, |index| run(index, &|run| *run.field("blocks").item(0).field("codec") = text("zstd-dict")))),
        ("needs `windows`, `tides`", with_index(&file, |index| *index.field("needs") = Value::List(vec![text("windows"), text("tides")]))),
        ("version 2", newer),
        ("do not fill", with_index(&file, |index| run(index, &|run| *run.field("end") = Value::Number(7)))),
        (
            "places a block outside",
            with_index(&file, |index| run(index, &|run| *run.field("blocks").item(0).field("at") = Value::Number(1 << 40))),
        ),
        (
            "not what its name says",
            with_index(&file, |index| {
                run(index, &|run| {
                    let Value::Number(end) = run.field("end").clone() else { panic!("a number") };
                    (*run.field("start"), *run.field("end")) = (Value::Number(5), Value::Number(end + 5));
                })
            }),
        ),
        ("holds nothing of generation 0", with_index(&file, |index| run(index, &|run| *run.field("stream") = text("another")))),
        ("too short", file[..9].to_vec()),
    ];
    for (why, changed) in cases {
        let error = reads(changed).await.expect_err(why);
        assert!(matches!(&error, Error::Refused { key: at, reason } if *at == key.to_string() && reason.contains(why)), "{why}: {error}");
    }
    // Whichever byte is damaged, in a block, the index or the tail, it is refused. Only a bit of a block
    // that the decoder does not use changes nothing.
    let mut unused = 0;
    for at in 0..file.len() {
        let mut damaged = file.to_vec();
        damaged[at] ^= 0x10;
        let block = at < file.len() - 24 - index_length(&file);
        let error = match reads(damaged).await {
            Ok(parts) if block => {
                assert_eq!(parts[0].bytes, expected, "byte {at}");
                unused += 1;
                continue;
            }
            read => read.expect_err("a damaged byte"),
        };
        assert!(matches!(&error, Error::Refused { key: named, .. } if *named == key.to_string()), "byte {at}: {error}");
        assert!(!block || error.to_string().contains("the block at 0 is damaged"), "byte {at}: {error}");
    }
    assert!(unused < 4, "{unused} bytes of a block are not checked");
    store.answers(Some(0));
    assert!(matches!(whole(&store).await, Err(Error::Store(_))), "a store that does not answer is told from a damaged file");
}

fn index_length(file: &[u8]) -> usize {
    u32::from_le_bytes(file[file.len() - 16..file.len() - 12].try_into().unwrap()) as usize
}

// Of two writers at one place one gets the name. The other goes on after it where it had the same bytes,
// whether it had more of them or fewer, and starts a new generation where it had others.
#[tokio::test(start_paused = true)]
async fn two_writers_at_one_offset() {
    let records: Vec<Vec<u8>> = (0..5).map(|n| record(n, 50)).collect();
    for (first, second) in [(2, 5), (5, 2), (3, 3)] {
        let store = Store::new();
        let (mut one, mut other) = (writer(&store, 0, 0), writer(&store, 0, 0));
        write(&mut one, &records[..first]).await;
        write(&mut other, &records[..second]).await;
        assert_eq!((other.generation(), other.end()), (0, second as u64 * 50), "its own records are stored");
        // Each goes on with what follows its own.
        write(&mut other, &records[second..]).await;
        write(&mut one, &records[first..]).await;
        assert_eq!((one.generation(), one.end(), other.generation(), other.end()), (0, 250, 0, 250));
        one.close().await.unwrap();
        other.close().await.unwrap();
        assert_eq!(bytes(&store).await, records.concat(), "{first} and {second} records");
    }

    let store = Store::new();
    let (mut one, mut other) = (writer(&store, 0, 0), writer(&store, 0, 0));
    write(&mut one, &records[..2]).await;
    write(&mut other, &[records[0].clone(), record(9, 50)]).await;
    assert_eq!((other.generation(), other.end()), (1, 100), "they part after the first record");
    write(&mut one, &records[2..3]).await;
    let parts = whole(&store).await.unwrap();
    let held: Vec<_> = parts.iter().map(|part| (part.generation, part.offset, part.bytes.clone())).collect();
    assert_eq!(held, [(0, 0, records[..3].concat()), (1, 50, record(9, 50))]);

    // A late writer finds the generation closed.
    one.close().await.unwrap();
    let mut late = writer(&store, 0, 150);
    write(&mut late, &records[3..4]).await;
    assert_eq!((late.generation(), late.end()), (2, 200));

    // At once, whoever wins.
    let store = Store::new();
    let mut writers: Vec<Writer> = (0..4).map(|_| writer(&store, 0, 0)).collect();
    join_all(writers.iter_mut().map(|writer| write(writer, &records))).await;
    assert_eq!((bytes(&store).await, store.keys("live").await.len()), (records.concat(), 1));
}

// Two writers that open one new generation at different places do not meet on one name. The format does
// not tell them apart, and the stream is refused rather than read wrong.
#[tokio::test(start_paused = true)]
async fn two_writers_at_different_offsets_of_one_new_generation_are_refused() {
    let store = Store::new();
    write(&mut writer(&store, 0, 0), &[record(1, 100)]).await;
    write(&mut writer(&store, 1, 100), &[record(2, 50)]).await;
    write(&mut writer(&store, 1, 0), &[record(3, 50)]).await;
    let error = whole(&store).await.expect_err("generation 1 is two writers'");
    assert!(error.to_string().contains("the next file starts at 100"), "{error}");
}

// However many requests a roll-up gets answered before it stops, the stream reads back whole, and doing
// it again finishes it. The store refuses a delete that nothing checked covers.
#[tokio::test(start_paused = true)]
async fn a_roll_up_that_stops_anywhere_loses_nothing() {
    let (store, mut expected) = live_files(5).await;
    roll(&store, 0).await.unwrap();
    let mut writing = writer(&store, 0, expected.len() as u64);
    for n in 20..24 {
        write(&mut writing, &[record(n, 70)]).await;
        expected.extend(record(n, 70));
    }
    writing.close().await.unwrap();
    let before = store.objects().await;
    let mut stopped = 0;
    for requests in 0.. {
        let store = Store::holding(&before).await;
        store.answers(Some(requests));
        let finished = roll(&store, 0).await.is_ok();
        store.answers(None);
        assert_eq!(bytes(&store).await, expected, "after {requests} requests");
        for again in 0..2 {
            roll(&store, 0).await.unwrap();
            assert_eq!(bytes(&store).await, expected, "after {requests} requests, again {again}");
            assert_eq!((store.keys("live").await.len(), store.keys("rolled").await.len()), (0, 2));
        }
        if finished {
            break;
        }
        stopped += 1;
    }
    assert!(stopped > 10, "it was stopped {stopped} times");
}

// Roll-ups at once, and with a writer going on, leave the stream whole, also where one started behind the
// other and their files overlap.
#[tokio::test(start_paused = true)]
async fn roll_ups_at_once_leave_the_stream_whole() {
    let (store, mut expected) = live_files(4).await;
    let mut writing = writer(&store, 0, expected.len() as u64);
    let before = Listing::of(store.as_ref(), STREAM).await.unwrap();
    for n in 0..6 {
        let more = record(50 + n, 80);
        let rolls = join_all((0..3).map(|late| {
            let store = &store;
            async move {
                sleep(TRIP * late).await;
                roll(store, 0).await
            }
        }));
        let writes = async {
            sleep(TRIP * n as u32 / 2).await;
            write(&mut writing, std::slice::from_ref(&more)).await;
        };
        let (rolled, ()) = tokio::join!(rolls, writes);
        rolled.into_iter().collect::<Result<(), _>>().unwrap();
        expected.extend(more);
        assert_eq!(bytes(&store).await, expected);
    }
    roll(&store, 0).await.unwrap();
    assert!(store.keys("live").await.is_empty());

    // Of files that overlap, those are read that leave no gap.
    let (one, mut expected) = live_files(3).await;
    let first = one.objects().await;
    roll(&one, 0).await.unwrap();
    let mut all = one.objects().await;
    let longer = Store::holding(&first).await;
    write(&mut writer(&longer, 0, expected.len() as u64), &[record(70, 90)]).await;
    let second = expected.len();
    expected.extend(record(70, 90));
    roll(&longer, 0).await.unwrap();
    all.extend(longer.objects().await);
    let last = Store::new();
    write(&mut writer(&last, 0, second as u64), &[record(70, 90)]).await;
    write(&mut writer(&last, 0, expected.len() as u64), &[record(71, 90)]).await;
    expected.extend(record(71, 90));
    roll(&last, 0).await.unwrap();
    all.extend(last.objects().await);
    let overlapping = Store::holding(&all).await;
    assert_eq!(overlapping.keys("rolled").await.len(), 3);
    assert_eq!(bytes(&overlapping).await, expected);
    drop(before);
}

// Live files stay for an hour after the rolled file is checked, and a rolled file that does not read back
// goes instead of them.
#[tokio::test(start_paused = true)]
async fn live_files_go_an_hour_after_a_good_check() {
    let (store, expected) = live_files(3).await;
    let rolled = tokio::spawn(roll_up(Arc::clone(&store) as Arc<dyn ObjectStore>, STREAM, 0)).await.unwrap().unwrap();
    let checked = Instant::now();
    let deleting = tokio::spawn(rolled.delete_live());
    sleep(HOUR - TRIP).await;
    assert_eq!(store.keys("live").await.len(), 3);
    deleting.await.unwrap().unwrap();
    assert!(checked.elapsed() >= HOUR && store.keys("live").await.is_empty());
    assert_eq!(bytes(&store).await, expected);

    let (store, expected) = live_files(3).await;
    let mut objects = store.objects().await;
    roll(&store, 0).await.unwrap();
    let (key, file) = store.objects().await.pop_first().unwrap();
    let mut damaged = file.to_vec();
    damaged[20] ^= 1;
    objects.insert(key.clone(), damaged.into());
    let store = Store::holding(&objects).await;
    assert!(whole(&store).await.is_err(), "the rolled file is read before the live ones");
    let error = roll(&store, 0).await.expect_err("it does not read back");
    assert!(error.to_string().contains("does not read back") && error.to_string().contains(key.as_ref()), "{error}");
    assert_eq!((bytes(&store).await, store.keys("live").await.len()), (expected.clone(), 3));
    roll(&store, 0).await.unwrap();
    assert_eq!((bytes(&store).await, store.keys("live").await.len()), (expected, 0));
}

// A reader whose files are rolled up and deleted after it listed them lists again and reads the same. A
// file the store goes on listing and does not hold is a hole, and so is one missing between others.
#[tokio::test(start_paused = true)]
async fn files_that_go_after_the_listing_are_looked_for_again() {
    let (store, expected) = live_files(20).await;
    let live = store.objects().await;
    roll(&store, 0).await.unwrap();
    let rolled = store.objects().await;
    let store = Store::holding(&live).await;
    *store.becomes.lock().unwrap() = Some(rolled.clone());
    let (read, lists, ..) = store.requests(whole(&store)).await;
    assert_eq!((read.unwrap()[0].bytes.clone(), lists), (expected.clone(), 2));

    // So is one that held its listing for long, going on from where it was.
    store.become_now(live.clone()).await;
    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
    let parts = listing.read(store.as_ref(), &[(0, 0..1_000)], u64::MAX).await.unwrap();
    store.become_now(rolled.clone()).await;
    let rest = listing.read(store.as_ref(), &[(0, 1_000..u64::MAX)], u64::MAX).await.unwrap();
    assert_eq!([parts[0].bytes.clone(), rest[0].bytes.clone()].concat(), expected);
    store.become_now(live.clone()).await;
    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
    store.become_now(rolled).await;
    assert_eq!(latest(&mut listing, &store, 0).await.end, expected.len() as u64);

    let missing = live.keys().nth(7).unwrap().clone();
    let mut without = live.clone();
    without.remove(&missing);
    let error = whole(&*Store::holding(&without).await).await.expect_err("a gap");
    assert!(error.to_string().contains("the next file starts at"), "{error}");
}

// A page of small files, whoever's generations they are, takes a few round trips and fetches little that
// it does not hold. A page before a damaged file does not hear of it.
#[tokio::test(start_paused = true)]
async fn small_files_are_fetched_several_at_a_time() {
    let (store, expected) = live_files(30).await;
    let (read, lists, gets, trips) = store.requests(whole(&store)).await;
    assert_eq!((read.unwrap()[0].bytes.clone(), lists, gets, trips), (expected.clone(), 1, 30, 3));
    let page = async {
        let mut listing = Listing::of(store.as_ref(), STREAM).await?;
        listing.read(store.as_ref(), &[(0, 0..u64::MAX)], 1_000).await
    };
    let (page, _, gets, trips) = store.requests(page).await;
    let page = page.unwrap();
    assert_eq!((page[0].bytes.as_slice(), page[0].rest), (&expected[..340 + 341 + 342], Rest::More));
    assert_eq!((gets, trips), (3, 2));

    let broken = store.objects().await.into_keys().nth(3).unwrap();
    store.held.put(&broken, PutPayload::from_static(b"nothing of a log")).await.unwrap();
    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
    assert!(listing.read(store.as_ref(), &[(0, 0..u64::MAX)], 1_000).await.is_ok());
    assert!(listing.read(store.as_ref(), &[(0, 0..u64::MAX)], 1_024).await.is_err());

    let store = Store::new();
    let mut expected = Vec::new();
    for generation in 0..30 {
        write(&mut writer(&store, generation, expected.len() as u64), &[record(generation as usize, 60)]).await;
        expected.extend(record(generation as usize, 60));
    }
    let (read, _, gets, trips) = store.requests(whole(&store)).await;
    let read: Vec<u8> = read.unwrap().into_iter().flat_map(|part| part.bytes).collect();
    assert_eq!((read, gets, trips), (expected, 30, 3));

    // So are the ends of many generations; one that does not read says so for itself.
    let broken = store.objects().await.into_keys().nth(3).unwrap();
    store.held.put(&broken, PutPayload::from_static(b"nothing of a log")).await.unwrap();
    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
    let newest_first: Vec<u64> = (0..30).rev().collect();
    let (ends, _, gets, trips) = store.requests(listing.latest(store.as_ref(), &newest_first)).await;
    assert_eq!((gets, trips), (30, 2));
    for (generation, end) in newest_first.iter().zip(ends) {
        match end {
            Ok(latest) => assert_eq!((latest.end, latest.closed), ((generation + 1) * 60, false)),
            Err(error) => assert!(*generation == 3 && error.to_string().contains(broken.as_ref()), "{error}"),
        }
    }
}

// A rolled stream is opened at its end by one listing and one fetch, and what that fetch brought is read
// without another. A reader going back from there fetches each block once.
#[tokio::test(start_paused = true)]
async fn a_rolled_stream_opens_at_its_end_in_one_fetch() {
    let store = Store::new();
    let (mut writing, mut expected) = (writer(&store, 0, 0), Vec::new());
    for n in 0..40 {
        // Two letters in sixteen repeat enough to leave the last block well under 256 KB.
        let records = [vec![b'-'; 50_000], record(n, 9_000)];
        write(&mut writing, &records).await;
        expected.extend(records.concat());
    }
    writing.close().await.unwrap();
    roll(&store, 0).await.unwrap();
    assert_eq!((store.keys("rolled").await.len(), store.keys("live").await.len()), (1, 0));
    let end = expected.len() as u64;

    let mut listing = None;
    let open = async {
        let mut listed = Listing::of(store.as_ref(), STREAM).await.unwrap();
        let latest = latest(&mut listed, &store, 0).await;
        let parts = listed.read(store.as_ref(), &[(0, latest.end - 200_000..latest.end)], u64::MAX).await.unwrap();
        listing = Some(listed);
        (latest, parts)
    };
    let ((latest, parts), lists, gets, trips) = store.requests(open).await;
    assert_eq!((latest.end, latest.closed, latest.about), (end, true, about("coder#1")));
    assert_eq!(parts[0].bytes, expected[expected.len() - 200_000..]);
    assert_eq!((lists, gets, trips), (1, 1, 2));
    assert_eq!(unzstd(&store.objects().await.pop_first().unwrap().1), expected);

    // Blocks are longer than a file's end here, so that going back takes fetches.
    let store = Store::new();
    let (mut writing, mut expected) = (writer(&store, 0, 0), Vec::new());
    for n in 0..20 {
        write(&mut writing, &[record(n, 300_000)]).await;
        expected.extend(record(n, 300_000));
    }
    roll(&store, 0).await.unwrap();
    let mut listing = Listing::of(store.as_ref(), STREAM).await.unwrap();
    let back = async {
        let mut to = expected.len() as u64;
        while to > 0 {
            let from = to.saturating_sub(250_000);
            let parts = listing.read(store.as_ref(), &[(0, from..to)], u64::MAX).await.unwrap();
            assert!(parts[0].bytes == expected[from as usize..to as usize], "{from} to {to}");
            to = from;
        }
    };
    let ((), _, gets, _) = store.requests(back).await;
    assert!(gets <= 8, "{gets} fetches for an index and 7 blocks");
}

// A block is one frame as the format says: its length stated, a window of at most 8 MB, no dictionary.
// Records share a block up to 1 MB, and a longer one has its own.
#[tokio::test(start_paused = true)]
async fn a_block_is_a_plain_zstd_frame() {
    let store = Store::new();
    let mut writing = writer(&store, 0, 0);
    let lengths = [10, 9 * BLOCK, 400_000, 400_000, 400_000];
    let records: Vec<Vec<u8>> = lengths.iter().enumerate().map(|(n, len)| record(n, *len)).collect();
    write(&mut writing, &records).await;
    let live = store.objects().await.pop_first().unwrap().1;
    roll(&store, 0).await.unwrap();
    let rolled = store.objects().await.pop_first().unwrap().1;
    for file in [live, rolled] {
        let (mut left, mut blocks) = (&file[..file.len() - index_length(&file) - 24], Vec::new());
        while !left.is_empty() {
            let Ok(FrameHeaderStatus::Complete(header)) = get_frame_header(left) else { panic!("a frame") };
            assert!(header.windowSize <= 8 << 20, "a window of {}", header.windowSize);
            assert_eq!(header.dictID, 0);
            blocks.push(header.frameContentSize as usize);
            left = &left[zstd::zstd_safe::find_frame_compressed_size(left).unwrap()..];
        }
        assert_eq!(blocks, [10, 9 * BLOCK, 800_000, 400_000]);
        assert!(unzstd(&file) == records.concat());
    }
    assert!(bytes(&store).await == records.concat());
}

// A listing finds each stream under a name's whole segments, its generations and when they were written,
// and passes over keys that are none of a stream's files.
#[tokio::test(start_paused = true)]
async fn streams_are_listed_by_name() {
    let store = Store::new();
    for stream in ["sessions/codex/a", "sessions/codex/a/live", "sessions/codex2/b", "others/c"] {
        let mut writer = Writer::new(Arc::clone(&store) as Arc<dyn ObjectStore>, stream, 3, 70, About::new());
        writer.write(&[b"one\n"]).await.unwrap();
        writer.close().await.unwrap();
    }
    store.held.put(&Path::from("streams/sessions/codex/a/live/3/x"), PutPayload::new()).await.unwrap();
    store.held.put(&Path::from("streams/sessions/codex/notes"), PutPayload::new()).await.unwrap();
    let found = list(store.as_ref(), "sessions/codex").await.unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), ["sessions/codex/a", "sessions/codex/a/live"]);
    let listing = Listing::of(store.as_ref(), "sessions/codex/a").await.unwrap();
    assert_eq!(listing.generations().collect::<Vec<_>>(), [(3, 70)]);
    assert!(listing.written().is_some_and(|(first, last)| first <= last));
    let mut none = Listing::of(store.as_ref(), "sessions/codex/none").await.unwrap();
    assert!(none.written().is_none() && none.generations().next().is_none());
    assert!(none.read(store.as_ref(), &[(0, 0..u64::MAX)], 1).await.unwrap_err().to_string().contains("no generation 0"));
    assert!(Listing::of(store.as_ref(), "a//b").await.is_err(), "not a name");
}
