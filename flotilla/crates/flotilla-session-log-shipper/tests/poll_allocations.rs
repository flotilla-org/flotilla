//! What finding a transcript allocates, and looking at it again. Its own target, because it installs a
//! process-wide counting allocator.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_agent_connector::{identify, LogRole, SessionLogs, ThreadId};
use flotilla_connector_claude_code::ClaudeCode;
use flotilla_connector_codex::Codex;
use flotilla_session_log_shipper::{ByteSource, Follow, Followed, Listed, ListedKind, SourceFile, VesselFiles};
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

    async fn follow(&self, _path: &Path, _offset: u64) -> io::Result<Followed> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn read(&self, _path: &Path, _limit: u64) -> io::Result<Option<Vec<u8>>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// One file of `len` bytes, sent in pieces of 64 KiB, and never ended.
struct Sent {
    len: usize,
}

#[async_trait]
impl VesselFiles for Sent {
    async fn list(&self, _path: &Path) -> io::Result<Option<Vec<Listed>>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn follow(&self, _path: &Path, offset: u64) -> io::Result<Followed> {
        const PIECE: usize = 64 * 1024;
        let len = self.len;
        let pieces = (offset as usize..len).step_by(PIECE).map(move |at| (at, PIECE.min(len - at)));
        let sent = pieces.map(|(at, len)| Ok((at..at + len).map(byte).collect()));
        Ok(futures::stream::iter(sent).chain(futures::stream::pending()).boxed())
    }

    async fn read(&self, _path: &Path, _limit: u64) -> io::Result<Option<Vec<u8>>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// The byte at `at` of a [`Sent`] file.
fn byte(at: usize) -> u8 {
    (at % 251) as u8
}

/// What `flotilla memory` says followed logs hold.
fn said() -> i64 {
    held::report().parts.iter().find(|part| part.name == "session log bytes to ship").map_or(0, |part| part.bytes)
}

// Behaviour: a followed log whose bytes are shipped holds none of them, one with an unfinished last
// line holds about that line, and `flotilla memory` says so. Every read has the file's own bytes.
#[test]
fn a_caught_up_log_holds_no_bytes() {
    const CHUNK: usize = 256 * 1024;
    const LEFT: usize = 100;
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let len = 5 * CHUNK + 1_000;
    let file = SourceFile { path: "log".into(), len: len as u64 };
    let follow = Follow::new(Arc::new(Sent { len }), "/home", Codex.latest().files(), ThreadId::new(THREAD).expect("a thread"));
    let read = |at: usize, want: usize| runtime.block_on(follow.read(&file, at as u64, want)).expect("the file's bytes");
    let release = |at: usize| runtime.block_on(follow.release(&file, at as u64));
    let (_, before) = held::grown(|| {
        drop(read(0, 1));
        release(1);
    });
    println!("with one piece begun: {before} bytes");
    let ((), grown) = held::grown(|| {
        let mut at = 1;
        while at < len - LEFT {
            // A chunk ends at its last finished line, short of what was read.
            let bytes = read(at, CHUNK);
            assert!(bytes.iter().enumerate().all(|(n, held)| *held == byte(at + n)), "from {at}");
            at = (at + bytes.len() - LEFT).max(at + 1);
            release(at);
        }
        assert_eq!(at, len - LEFT);
    });
    let unfinished = before + grown;
    println!("caught up but for {LEFT} bytes: {unfinished} bytes held, {} said", said());
    assert!((LEFT as i64..4_096).contains(&unfinished), "{unfinished}");
    assert!((LEFT as i64..4_096).contains(&said()), "{}", said());
    let ((), grown) = held::grown(|| release(len));
    println!("caught up: {} bytes held, {} said", unfinished + grown, said());
    assert!(unfinished + grown < 1_024, "{}", unfinished + grown);
    assert_eq!(said(), 0);
}

/// What one look at the thread's transcript allocates, the listing it is given included: the first,
/// and one after it.
fn looks(harness: &str, logs: &dyn SessionLogs, paths: Vec<String>) -> (Counts, Counts) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let follow = Follow::new(Arc::new(Home(paths)), "/home", logs.latest().files(), ThreadId::new(THREAD).expect("a thread"));
    let look = || {
        let (file, made) = counted(|| runtime.block_on(follow.transcript()));
        assert!(file.expect("a listed home").is_some());
        made
    };
    let (first, further) = (look(), look());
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
