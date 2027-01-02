//! A stream reads the same through every reader, whichever of its generations are stored in chunks and
//! whichever in the append-only log format.

use std::{collections::BTreeMap, io, sync::Arc};

use async_trait::async_trait;
use flotilla_agent_connector::{SessionLog, SessionLogs, ThreadId};
use flotilla_append_log::{roll_up, Writer};
use flotilla_connector_codex::Codex;
use flotilla_session_log_shipper::{
    list, read, read_page, restore_set, summary, ByteSource, Cursor, Generation, Place, ReadError, Shipped, SourceFile, Stream, StreamKey,
};
use futures::TryStreamExt;
use object_store::{memory::InMemory, path::Path, ObjectStore};

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";
const ROLLOUT: &str = "sessions/2026/12/03/rollout-2026-12-03T11-47-05-0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a.jsonl";

struct Transcript(String);

#[async_trait]
impl ByteSource for Transcript {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        Ok(Some(SourceFile { path: ROLLOUT.to_owned(), len: self.0.len() as u64 }))
    }

    async fn read(&self, _: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.as_bytes()[offset as usize..].iter().take(len).copied().collect())
    }
}

fn key() -> StreamKey {
    StreamKey::new("codex", ThreadId::new(THREAD).unwrap()).unwrap()
}

fn stream() -> String {
    format!("sessions/codex/{THREAD}")
}

/// The transcript's first `count` lines, of many lengths.
fn lines(count: usize) -> String {
    (0..count).map(|n| format!("{{\"type\":\"session_meta\",\"n\":{n},\"pad\":\"{}\"}}\n", "x".repeat(n * 37 % 90))).collect()
}

/// How a generation is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stored {
    Chunks,
    /// In live files of the append-only log format.
    Live,
    RolledUp,
    /// In files, its chunks not yet deleted.
    Both,
    /// In files, its first chunk deleted and the others not yet.
    Changing,
}

const WAYS: [Stored; 5] = [Stored::Chunks, Stored::Live, Stored::RolledUp, Stored::Both, Stored::Changing];

/// The thread as three launches left it, in chunks, the last one still running.
async fn three_launches() -> Arc<InMemory> {
    let store = Arc::new(InMemory::new());
    for launch in 1..=3 {
        let mut stream = Stream::open(store.clone(), key(), &format!("coder#{launch}"), 150).await.unwrap();
        stream.flush(&Transcript(lines(launch * 7))).await.unwrap();
        if launch < 3 {
            stream.close(&Transcript(lines(launch * 7))).await.unwrap();
        }
    }
    store
}

async fn copied(store: &InMemory) -> Arc<InMemory> {
    let copy = InMemory::new();
    for key in keys(store).await {
        copy.put(&key, store.get(&key).await.unwrap().bytes().await.unwrap().into()).await.unwrap();
    }
    Arc::new(copy)
}

async fn keys(store: &InMemory) -> Vec<Path> {
    store.list(None).map_ok(|meta| meta.location).try_collect().await.unwrap()
}

fn about(launch: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("launch".to_owned(), launch.to_owned()), ("file".to_owned(), ROLLOUT.to_owned())])
}

/// Stores `generation`, which is in chunks, as `stored`.
async fn store_as(store: &Arc<InMemory>, generation: &Generation, stored: Stored) {
    if stored == Stored::Chunks {
        return;
    }
    let mut writer = Writer::new(store.clone(), stream(), generation.number, generation.start, about(&generation.launch));
    let lines: Vec<&[u8]> = generation.bytes.split_inclusive(|byte| *byte == b'\n').collect();
    for lines in lines.chunks(3) {
        writer.write(lines).await.unwrap();
    }
    if generation.closed {
        writer.close().await.unwrap();
    }
    if stored == Stored::RolledUp {
        roll_up(store.clone(), &stream(), generation.number).await.unwrap().delete_live().await.unwrap();
    }
    match stored {
        Stored::Both => {}
        Stored::Changing => store.delete(&Path::from(key().chunk(generation.number, 0))).await.unwrap(),
        _ => delete_chunks(store, generation.number).await,
    }
}

async fn delete_chunks(store: &InMemory, generation: u64) {
    for chunk in keys(store).await {
        if chunk.as_ref().starts_with(&key().generation(generation)) {
            store.delete(&chunk).await.unwrap();
        }
    }
}

/// The generations, but for the chunks' hash chain.
async fn generations(store: &InMemory) -> Vec<Generation> {
    let read = read(store, &key()).await.expect("it reads whole");
    read.into_iter().map(|generation| Generation { chain: None, ..generation }).collect()
}

// Every mix of ways the three generations are stored reads as the stream did when it was all in chunks:
// whole, a page at a time from each cursor a page names, listed, summed up, restored, and as each
// launch's transcript from any offset.
#[tokio::test(start_paused = true)]
async fn a_stream_in_both_formats_reads_as_one() {
    let log: &dyn SessionLog = Codex.latest();
    let thread = ThreadId::new(THREAD).unwrap();
    let original = three_launches().await;
    let expected = generations(&original).await;
    assert_eq!(expected.len(), 3);
    for mix in 0..WAYS.len().pow(3) {
        let ways = [WAYS[mix % 5], WAYS[mix / 5 % 5], WAYS[mix / 25]];
        let store = copied(&original).await;
        for (generation, stored) in expected.iter().zip(ways) {
            store_as(&store, generation, stored).await;
        }
        assert_eq!(generations(&store).await, expected, "{ways:?}");

        for max_bytes in [1, 400, 1_500] {
            let (mut from, mut paged) = (Cursor::default(), Vec::<Generation>::new());
            loop {
                // A cursor is the same place once written out and read again.
                let named = from.to_string().parse().unwrap();
                let page =
                    read_page(store.as_ref(), &key(), named, max_bytes).await.unwrap_or_else(|error| panic!("{ways:?} {from}: {error}"));
                assert!(page.parts.iter().map(|part| part.bytes.len()).sum::<usize>() < max_bytes + 1_500, "{ways:?} {from}");
                for part in page.parts {
                    if paged.last().is_none_or(|last| last.number != part.generation) {
                        let (number, start, bytes) = (part.generation, part.offset, Vec::new());
                        paged.push(Generation { number, launch: part.launch, file: part.file, start, bytes, chain: None, closed: false });
                    }
                    let last = paged.last_mut().unwrap();
                    assert_eq!(last.start + last.bytes.len() as u64, part.offset);
                    last.bytes.extend(part.bytes);
                    last.closed = part.closed;
                }
                from = page.next;
                if !page.more {
                    break;
                }
            }
            assert_eq!(paged, expected, "{ways:?}, {max_bytes} bytes a page");
            let end = read_page(store.as_ref(), &key(), from, max_bytes).await.unwrap();
            assert_eq!((end.parts, end.next, end.more), (Vec::new(), from, false), "{ways:?}: a read from the end names it again");
        }

        let summed = summary(store.as_ref(), &key()).await.unwrap().expect("its summary");
        assert_eq!((summed.generations, summed.launch.as_str(), summed.closed), (3, "coder#3", false));
        assert_eq!(list(store.as_ref()).await.unwrap(), [summed]);

        let files = restore_set(store.as_ref(), "codex", &thread, log).await.unwrap().expect("its files");
        assert_eq!(files, BTreeMap::from([(ROLLOUT.to_owned(), lines(21).into_bytes())]), "{ways:?}");

        for launch in 1..=3 {
            let whole = lines(launch * 7).into_bytes();
            let shipped = Shipped::open(store.clone(), &key(), &format!("coder#{launch}")).await.unwrap().expect("its log");
            let file = shipped.file().clone();
            assert_eq!((file.len, shipped.closed(), shipped.newest()), (whole.len() as u64, launch < 3, launch == 3), "{ways:?}");
            for step in 0..40 {
                let (offset, len) = (step * 7919 % whole.len(), 1 + step * 131 % 1_200);
                let read = shipped.read(&file, offset as u64, len).await.unwrap_or_else(|error| panic!("{ways:?} {offset}: {error}"));
                assert_eq!(read, whole[offset..(offset + len).min(whole.len())], "{ways:?}: {len} bytes from {offset}");
            }
        }
        assert!(Shipped::open(store.clone(), &key(), "coder#4").await.unwrap().is_none());
    }
}

// A page's cursor into an old generation goes on among its chunks while the store holds them, and once
// they are gone says where to read instead. One into a new generation is a byte of the transcript, which
// stays where it is through a roll-up.
#[tokio::test(start_paused = true)]
async fn a_cursor_stays_the_place_it_named() {
    let store = three_launches().await;
    let original = generations(&store).await;
    let first = read_page(store.as_ref(), &key(), Cursor::default(), 1).await.unwrap();
    assert_eq!(first.next.to_string(), "0.1");
    store_as(&store, &original[0], Stored::Both).await;
    let on = read_page(store.as_ref(), &key(), first.next, usize::MAX).await.unwrap();
    let all: Vec<u8> = first.parts.iter().chain(&on.parts).flat_map(|part| part.bytes.clone()).collect();
    assert_eq!(all, lines(21).into_bytes());
    delete_chunks(&store, 0).await;
    let error = read_page(store.as_ref(), &key(), first.next, 1).await.expect_err("its chunks are gone");
    assert!(error.to_string().contains("read the generation from 0.0"), "{error}");

    let first = read_page(store.as_ref(), &key(), Cursor::default(), 1).await.unwrap();
    let held = first.parts[0].bytes.len() as u64;
    assert_eq!((first.next, first.next.to_string()), (Cursor { generation: 0, place: Place::Byte(held) }, format!("0@{held}")));
    let before = read_page(store.as_ref(), &key(), first.next, 600).await.unwrap();
    roll_up(store.clone(), &stream(), 0).await.unwrap().delete_live().await.unwrap();
    let after = read_page(store.as_ref(), &key(), first.next, 600).await.unwrap();
    assert!(after.parts[0].bytes.starts_with(&before.parts[0].bytes) && after.parts[0].offset == held);

    for (cursor, why) in [("0@99999", "before byte 99999"), ("1@0", "stored in chunks"), ("7.2", "holds nothing of this generation")] {
        let error = read_page(store.as_ref(), &key(), cursor.parse().unwrap(), 1).await.expect_err(cursor);
        assert!(matches!(error, ReadError::Malformed { .. }) && error.to_string().contains(why), "{cursor}: {error}");
    }
    for text in ["", "3", "3@", "@3", "3.x", "3@4.5"] {
        assert!(text.parse::<Cursor>().is_err(), "{text}");
    }
}

// A transcript read over a long time goes on where its chunks are changed for files and its files are
// rolled up meanwhile.
#[tokio::test(start_paused = true)]
async fn an_open_transcript_outlives_the_objects_it_was_listed_with() {
    let store = three_launches().await;
    let original = generations(&store).await;
    let whole = lines(21).into_bytes();
    let shipped = Shipped::open(store.clone(), &key(), "coder#3").await.unwrap().expect("its log");
    let file = shipped.file().clone();
    let assert_reads =
        async |from: usize| assert_eq!(shipped.read(&file, from as u64, 900).await.unwrap(), whole[from..whole.len().min(from + 900)]);
    assert_reads(0).await;
    for generation in &original {
        store_as(&store, generation, Stored::Live).await;
        for from in [1_000, 0, 500] {
            assert_reads(from).await;
        }
    }
    for generation in &original {
        roll_up(store.clone(), &stream(), generation.number).await.unwrap().delete_live().await.unwrap();
        for from in [1_000, 0, 500] {
            assert_reads(from).await;
        }
    }
}

// A writer that found other lines than its own where it was went on in a new generation from there. Its
// transcript is the older lines up to that place and then its own.
#[tokio::test(start_paused = true)]
async fn a_generation_takes_over_from_where_it_starts() {
    let store = Arc::new(InMemory::new());
    let mut one = Writer::new(store.clone(), stream(), 0, 0, about("coder#1"));
    one.write(&[b"{\"n\":1}\n", b"{\"n\":2}\n"]).await.unwrap();
    let mut other = Writer::new(store.clone(), stream(), 0, 0, about("coder#2"));
    other.write(&[b"{\"n\":1}\n", b"{\"other\":2}\n", b"{\"other\":3}\n"]).await.unwrap();
    other.close().await.unwrap();
    let whole = b"{\"n\":1}\n{\"other\":2}\n{\"other\":3}\n".to_vec();
    let shipped = Shipped::open(store.clone(), &key(), "coder#2").await.unwrap().expect("its log");
    assert_eq!(shipped.read(&shipped.file().clone(), 0, 1_000).await.unwrap(), whole);
    let thread = ThreadId::new(THREAD).unwrap();
    let files = restore_set(store.as_ref(), "codex", &thread, Codex.latest()).await.unwrap().expect("its files");
    assert_eq!(files[ROLLOUT], whole);
}
