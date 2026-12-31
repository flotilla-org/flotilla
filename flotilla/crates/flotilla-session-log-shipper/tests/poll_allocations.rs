//! What finding a transcript allocates and looking at it again, and what following one holds. Its own target, because it installs a
//! process-wide counting allocator.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_agent_connector::{identify, LogRole, SessionLogs, ThreadId};
use flotilla_connector_claude_code::ClaudeCode;
use flotilla_connector_codex::Codex;
use flotilla_environment::environment::{host_direct::HostVesselAgent, VesselAgent};
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_session_log_shipper::{ByteSource, Followed, Listed, ListedKind, VesselFiles, VesselTranscript};
use futures::StreamExt;
use rigging_alloc::{counted, held, Counts};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";

/// A home of files at `paths`, all alike.
struct Home(Vec<String>);

#[async_trait]
impl VesselFiles for Home {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let mut listed: Vec<Listed> = Vec::new();
        for file in self.0.iter().filter_map(|file| Path::new("/home").join(file).strip_prefix(path).ok().map(PathBuf::from)) {
            let mut parts = file.iter();
            let name = parts.next().expect("a name").to_string_lossy().into_owned();
            let kind = if parts.next().is_some() { ListedKind::Directory } else { ListedKind::File };
            if !listed.iter().any(|held| held.name == name) {
                listed.push(Listed { name, kind, size: 1, modified_ns: 0 });
            }
        }
        Ok((!listed.is_empty()).then_some(listed))
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Listed>> {
        let name = path.file_name().expect("a name").to_string_lossy().into_owned();
        let kind = if self.0.iter().any(|file| Path::new("/home").join(file) == path) { ListedKind::File } else { ListedKind::Directory };
        Ok(Some(Listed { name, kind, size: 1, modified_ns: 0 }))
    }

    async fn read_range(&self, _path: &Path, _offset: u64, _len: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn follow(&self, _path: &Path, _offset: u64) -> io::Result<Followed> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn read(&self, _path: &Path, _limit: u64) -> io::Result<Option<Vec<u8>>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// The bytes this process holds.
fn holds() -> i64 {
    held::report().total.expect("counted")
}

// Behaviour: a file followed on this host is followed whole when megabytes are added after a quiet
// time, and while it waits, before and after, the follow holds next to nothing.
#[tokio::test]
async fn a_followed_file_that_waits_holds_next_to_nothing() {
    const GROWTH: usize = 5_000_000;
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("log");
    let bytes = (0..GROWTH).map(|at| (at % 251) as u8).collect::<Vec<_>>();
    std::fs::write(&path, &bytes[..1_000]).expect("written");
    let agent = HostVesselAgent::new(Arc::new(ProcessCommandRunner));
    let before = holds();
    let mut follow = agent.follow_file(&path, 0).await.expect("followed");
    let mut at = 0;
    for end in [1_000, GROWTH] {
        std::fs::OpenOptions::new().append(true).open(&path).expect("opened").write_all(&bytes[at.max(1_000)..end]).expect("written");
        while at < end {
            let more = follow.next().await.expect("still followed").expect("read");
            assert!(more == bytes[at..at + more.len()], "from {at}");
            at += more.len();
        }
        let waited = tokio::time::timeout(Duration::from_millis(250), follow.next()).await;
        assert!(waited.is_err(), "nothing more to read");
        let held = holds() - before;
        println!("caught up at {at}: {held} bytes held");
        assert!(held < 32 * 1024, "{held}");
    }
}

/// What one look at the thread's transcript allocates, the listing it is given included: the first,
/// and one once its directory has stood unchanged.
fn looks(harness: &str, logs: &dyn SessionLogs, paths: Vec<String>) -> (Counts, Counts) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let transcript = VesselTranscript::new(Arc::new(Home(paths)), "/home", logs.latest().files(), ThreadId::new(THREAD).expect("a thread"));
    let look = || {
        let (file, made) = counted(|| runtime.block_on(transcript.transcript()));
        assert!(file.expect("a listed home").is_some());
        made
    };
    let first = look();
    look();
    std::thread::sleep(Duration::from_millis(120));
    look();
    let further = look();
    println!("{harness}: the first look {first:?}, a further one {further:?}");
    (first, further)
}

fn codex_home() -> Vec<String> {
    let other = |day: usize, n: usize| format!("sessions/2026/12/{day:02}/rollout-2026-12-{day:02}T10-00-{n:02}-0199a7f2-{n:04}.jsonl");
    let others = (1..=8).flat_map(|day| (0..10).map(move |n| other(day, n)));
    others.chain([format!("sessions/2026/12/08/rollout-2026-12-08T11-00-00-{THREAD}.jsonl")]).collect()
}

// Behaviour: a transcript that was found is looked at where it is, so what a look costs does
// not grow with the rest of its home.
#[test]
fn a_further_look_costs_its_own_directory() {
    let (first, further) = looks("codex, 81 rollouts of 8 days", &Codex, codex_home());
    assert!(further.allocated_bytes * 4 < first.allocated_bytes, "{first:?} {further:?}");
    let subagents = (0..40).map(|n| format!("projects/-workspace/{THREAD}/subagents/agent-{n}.jsonl"));
    let home = subagents.chain([format!("projects/-workspace/{THREAD}.jsonl")]).collect();
    let (first, further) = looks("claude-code, 40 sub-agents", &ClaudeCode, home);
    assert!(further.allocated_bytes * 4 < first.allocated_bytes, "{first:?} {further:?}");
}

// Behaviour: matching a path allocates the thread it returns, and nothing where it returns none.
#[test]
fn matching_a_path_allocates_only_its_thread() {
    let files = Codex.latest().files();
    let path = |suffix: &str| format!("sessions/2026/12/08/rollout-2026-12-08T11-00-00-{THREAD}{suffix}");
    for (path, matches) in [(path(".jsonl"), true), (path("_1.jsonl"), true), (path(".json"), false), ("history.jsonl".into(), false)] {
        let (found, made) = counted(|| identify(files, &path));
        println!("{path}: {made:?}");
        assert_eq!(found.is_some_and(|(thread, role)| thread.as_str() == THREAD && role == LogRole::Transcript), matches);
        let thread = if matches { (1, THREAD.len() as u64) } else { (0, 0) };
        assert_eq!((made.allocations, made.allocated_bytes), thread, "{path}");
    }
}
