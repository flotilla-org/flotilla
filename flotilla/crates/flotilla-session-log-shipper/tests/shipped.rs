//! A shipped transcript read at any offset, against what the harness wrote.

use std::{
    io,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_agent_connector::ThreadId;
use flotilla_session_log_shipper::{ByteSource, Shipped, SourceFile, Stream, StreamKey};
use object_store::{memory::InMemory, ObjectStore};

const CHUNK: usize = 512;

/// The transcript a harness writes: its path, and its bytes.
struct Transcript(Mutex<(String, Vec<u8>)>);

impl Transcript {
    /// Appends `lines` lines of many lengths, some longer than a chunk.
    fn append(&self, lines: usize) {
        let mut file = self.0.lock().unwrap();
        for _ in 0..lines {
            let at = file.1.len();
            let line = format!("{{\"at\":{at},\"pad\":\"{}\"}}\n", "x".repeat(at * 7919 % 900));
            file.1.extend(line.into_bytes());
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().1.clone()
    }
}

#[async_trait]
impl ByteSource for Transcript {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        let file = self.0.lock().unwrap();
        Ok(Some(SourceFile { path: file.0.clone(), len: file.1.len() as u64 }))
    }

    async fn read(&self, _: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let file = self.0.lock().unwrap();
        Ok(file.1[offset as usize..].iter().take(len).copied().collect())
    }
}

/// Checks reads of `launch`'s transcript from many offsets, back and forth, against `whole`.
async fn assert_reads(store: &Arc<dyn ObjectStore>, key: &StreamKey, launch: &str, whole: &[u8]) {
    let shipped = Shipped::open(Arc::clone(store), key, launch).await.expect("a readable log").expect("the launch's log");
    let file = shipped.file().clone();
    assert_eq!(file.len, whole.len() as u64);
    for step in 0..400_usize {
        let offset = step * 7919 % whole.len();
        let len = 1 + step * 31 % 3_000;
        let read = shipped.read(&file, offset as u64, len).await.expect("a read");
        assert_eq!(read, whole[offset..(offset + len).min(whole.len())], "{len} bytes from {offset}");
    }
    assert!(shipped.read(&file, file.len, 10).await.expect("a read past the end").is_empty());
}

// Each launch's transcript is read back at any offset, through the generations it carries on
// from: a later launch's lines are not in an earlier one's, and once the file is replaced only
// the new file's are read.
#[tokio::test]
async fn a_launchs_transcript_is_read_at_any_offset() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let key = StreamKey::new("claude-code", ThreadId::new("thread").unwrap()).unwrap();
    let transcript = Transcript(Mutex::new(("projects/p/thread.jsonl".to_owned(), Vec::new())));
    let ship = async |launch: &str, lines: usize| {
        let mut stream = Stream::open(Arc::clone(&store), key.clone(), launch, CHUNK).await.expect("the stream opens");
        for _ in 0..4 {
            transcript.append(lines);
            stream.flush(&transcript).await.expect("a flush");
        }
        stream.close(&transcript).await.expect("a close");
        transcript.bytes()
    };
    let first = ship("one", 40).await;
    let second = ship("two", 10).await;
    assert_reads(&store, &key, "one", &first).await;
    assert_reads(&store, &key, "two", &second).await;

    transcript.0.lock().unwrap().1.clear();
    let replaced = ship("three", 5).await;
    assert!(replaced.len() < second.len());
    assert_reads(&store, &key, "three", &replaced).await;
    assert_reads(&store, &key, "two", &second).await;
    assert!(Shipped::open(Arc::clone(&store), &key, "four").await.expect("a readable log").is_none());

    let mut open = Stream::open(Arc::clone(&store), key.clone(), "five", CHUNK).await.expect("the stream opens");
    transcript.append(3);
    open.flush(&transcript).await.expect("a flush");
    for (launch, closed, newest) in [("one", true, false), ("three", true, false), ("five", false, true)] {
        let shipped = Shipped::open(Arc::clone(&store), &key, launch).await.expect("a readable log").expect("the launch's log");
        assert_eq!((shipped.closed(), shipped.newest()), (closed, newest), "{launch}");
    }
}
