//! The host-tail byte source over a real directory laid out as a Codex home, shipped through a
//! stream to `object_store`'s in-memory store.

use std::{fs, io::Write, path::Path, sync::Arc, time::Duration};

use flotilla_agent_connector::{SessionLogs, ThreadId};
use flotilla_connector_codex::Codex;
use flotilla_session_log_shipper::{read, ByteSource, HomeTail, Stream, StreamKey};
use object_store::{memory::InMemory, ObjectStore};

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";
const OTHER: &str = "0199a7f2-0000-7e30-8a4b-3f2e1d0c9b8a";

fn append(home: &Path, path: &str, bytes: &[u8]) {
    let path = home.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(bytes).unwrap();
}

// The source follows the thread's own rollout under the declared paths, never another thread's,
// and moves to the newer rollout a revert starts; the stream ships each as it grows, holding a
// torn line back, and starts a generation at the new rollout's start.
#[tokio::test]
async fn a_codex_rollout_ships_as_it_grows_and_a_revert_starts_a_generation() {
    let home = tempfile::tempdir().unwrap();
    let files = Codex.session_log("0.160.0").expect("Codex 0.160.0's session log").files();
    let thread = ThreadId::new(THREAD).unwrap();
    let source = HomeTail::new(home.path(), files, thread.clone()).searching_every(Duration::ZERO);
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let key = StreamKey::new("codex", thread).unwrap();
    let mut stream = Stream::open(Arc::clone(&store), key.clone(), "agent-session", 64).await.unwrap();

    assert_eq!(source.transcript().await.unwrap(), None, "no rollout yet");
    let rollout = format!("sessions/2026/12/03/rollout-2026-12-03T11-47-05-{THREAD}.jsonl");
    append(home.path(), &format!("sessions/2026/12/03/rollout-2026-12-03T11-40-00-{OTHER}.jsonl"), b"{\"other\":1}\n");
    append(home.path(), &rollout, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n{\"type\":\"tu");
    assert_eq!(source.transcript().await.unwrap().map(|file| file.path), Some(rollout.clone()));
    stream.flush(&source).await.unwrap();
    let stored = read(store.as_ref(), &key).await.unwrap();
    assert_eq!(stored[0].bytes, b"{\"type\":\"session_meta\"}\n{\"type\":\"turn\",\"n\":1}\n");

    append(home.path(), &rollout, b"rn\",\"n\":2}\n");
    stream.flush(&source).await.unwrap();
    assert_eq!(read(store.as_ref(), &key).await.unwrap()[0].bytes, fs::read(home.path().join(&rollout)).unwrap());

    // A revert writes a new rollout and leaves the old one as it was.
    std::thread::sleep(Duration::from_millis(20));
    let reverted = format!("sessions/2026/12/03/rollout-2026-12-03T11-50-00-{THREAD}_1.jsonl");
    append(home.path(), &reverted, b"{\"type\":\"session_meta\",\"history_base\":\"x\"}\n");
    stream.flush(&source).await.unwrap();
    let stored = read(store.as_ref(), &key).await.unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored[0].closed);
    assert_eq!((stored[1].file.as_str(), stored[1].start), (reverted.as_str(), 0));
    assert_eq!(stored[1].bytes, fs::read(home.path().join(&reverted)).unwrap());
}
