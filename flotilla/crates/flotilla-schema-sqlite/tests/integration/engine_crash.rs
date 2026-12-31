//! Killing the process while it writes (#5081): nothing reported done is lost.
//!
//! The writer runs in a child process, this test binary run again with `ENGINE_CRASH_DIR` set
//! ([`crash_child`]). It commits a fixed log in batches through `Durable`, takes a snapshot every
//! few batches, and prints what it was told is done. The parent kills it with SIGKILL at a varying
//! moment, during commits and snapshots alike, then checks the file and starts the next child,
//! which carries on from where the log ends.

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::{mpsc, Arc},
    time::Duration,
};

use flotilla_schema::engine::{Batch, Entry, EntryLog, PageLimit};
use flotilla_schema_sqlite::{MemoryState, SharedOptions, SqliteLog};

use crate::{
    engine_durable::{full_replay, open},
    engine_state::{entries_of, held},
    fixtures::{addr, message, origin, registry, store, Message, Resource, LOCAL},
};

const DIR: &str = "ENGINE_CRASH_DIR";

/// The fixed log every child writes: messages created, a third of them deleted.
fn crash_entries() -> Vec<Entry> {
    let mut source = store();
    for n in 0..300 {
        let mut write = source.write().expect("write");
        let stamp = write.insert(&format!("m{n}"), &message::sample_in(addr(&format!("inbox-{n}"))), &origin()).expect("insert");
        if n % 3 == 0 {
            write.delete::<Resource<Message>>(stamp, &origin()).expect("delete");
        }
        write.commit().expect("commit");
    }
    entries_of(&mut source, LOCAL)
}

// The child's work: not a test of its own. Without `ENGINE_CRASH_DIR` it returns at once.
#[test]
fn crash_child() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    // Ends the line libtest began with this test's name, so that each line below stands alone.
    println!();
    let path = std::path::Path::new(&dir).join("engine.sqlite");
    let entries = crash_entries();
    let log = Arc::new(SqliteLog::open(&path, SharedOptions::default()).expect("open"));
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), 2048);
    let mut next = log.info(LOCAL).expect("info").map_or(1, |info| info.next);
    let rest: Vec<Entry> = entries.into_iter().filter(|entry| entry.position() >= next).collect();
    for chunk in rest.chunks(3) {
        next = engine.commit(Batch { log: LOCAL.into(), expected: next, term: 1, entries: chunk.to_vec() }).expect("commit");
        println!("done {next}");
        for due in engine.snapshots_due() {
            println!("snapshotting");
            if let Some(info) = engine.snapshot(&due).expect("snapshot") {
                println!("snapshot {}", info.position);
            }
        }
    }
    println!("finished");
}

/// A small generator of kill delays, up to 60 ms, the same on every run.
struct Delays(u64);

impl Delays {
    fn next(&mut self) -> Duration {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        Duration::from_micros((self.0 >> 33) % 60_000)
    }
}

// Behaviour: a writer killed at any moment of a commit or a snapshot loses nothing it reported
// done. After each kill the log holds a prefix of the batches written, reaching at least the last
// position reported done, every snapshot reported done is either loadable or replaced by a newer
// one, and a start (from the newest usable snapshot and the entries after it) gives the state of
// applying every entry the log holds. Children are killed until one finishes the whole log.
#[test]
fn a_killed_writer_loses_nothing_reported_done() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let entries = crash_entries();
    let mut delays = Delays(5081);
    let mut finished = false;
    let mut kills = 0;
    // Kills that landed while a snapshot was being taken, and while a batch was being committed.
    let (mut in_snapshot, mut in_commit) = (0, 0);
    // Twenty-four writers killed at a varying moment once writing, then one left to finish.
    for round in 0..25 {
        let last = round == 24;
        let mut child = Command::new(std::env::current_exe().expect("test binary"))
            .args(["engine_crash::crash_child", "--exact", "--nocapture", "--test-threads=1"])
            .env(DIR, temp.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the writer");
        let stdout = child.stdout.take().expect("stdout");
        let (lines_out, lines_in) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if lines_out.send(line).is_err() {
                    break;
                }
            }
        });
        let mut lines = Vec::new();
        // Killed only once it is writing: after its first write is done.
        while let Ok(line) = lines_in.recv_timeout(Duration::from_secs(120)) {
            let writing = line.starts_with("done ");
            lines.push(line);
            if writing {
                break;
            }
        }
        if !last {
            std::thread::sleep(delays.next());
            child.kill().expect("kill the writer");
        }
        let status = child.wait().expect("wait");
        reader.join().expect("reader");
        lines.extend(lines_in.try_iter());
        kills += usize::from(!status.success());
        if !status.success() {
            match lines.last().map(String::as_str) {
                Some("snapshotting") => in_snapshot += 1,
                Some(line) if line.starts_with("done ") => in_commit += 1,
                _ => {}
            }
        }
        let done = lines.iter().filter_map(|line| line.strip_prefix("done ")?.parse::<u64>().ok()).max().unwrap_or(0);
        let snapshot = lines.iter().filter_map(|line| line.strip_prefix("snapshot ")?.parse::<u64>().ok()).max();
        finished = lines.iter().any(|line| line == "finished");

        let left = std::fs::read_dir(temp.path()).expect("the store's directory").map(|file| file.expect("file").file_name());
        let beside: Vec<_> = left.filter(|name| !name.to_string_lossy().starts_with("engine.sqlite")).collect();
        assert!(beside.is_empty(), "a snapshot under way leaves nothing beside the store: {beside:?}");
        let log = Arc::new(SqliteLog::open(&temp.path().join("engine.sqlite"), SharedOptions::default()).expect("reopen"));
        let mut held_entries = Vec::new();
        let mut from = 1;
        loop {
            let page = log.read(LOCAL, from, PageLimit::default()).expect("read");
            for logged in &page.entries {
                let documents = log.documents(&logged.documents).expect("documents");
                held_entries.push(logged.with_documents(&documents).expect("documents held"));
            }
            if page.end {
                break;
            }
            from = page.next;
        }
        assert_eq!(held_entries[..], entries[..held_entries.len()], "the log holds a prefix of what was written");
        let next = held_entries.last().map_or(1, |entry| entry.position() + 1);
        assert!(next >= done, "reported done through {done}, the log holds through {next}");
        if let Some(snapshot) = snapshot {
            let newest = log.snapshots(LOCAL).expect("snapshots").first().map(|info| info.position).expect("a snapshot");
            assert!(newest >= snapshot, "the snapshot at {snapshot} reported done is held or replaced");
            log.load_snapshot(LOCAL, newest).expect("the newest snapshot loads");
        }
        let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), 2048);
        let mut state = engine.into_state();
        assert_eq!(held(&mut *state, LOCAL), full_replay(&held_entries).0, "a start gives the state of every entry held");
        drop(state);
        if finished {
            assert_eq!(held_entries, entries);
            break;
        }
    }
    assert!(finished, "a writer finished the log");
    eprintln!("{kills} writers killed: {in_snapshot} during a snapshot, {in_commit} during commits");
    assert!(in_snapshot > 0 && in_commit > 0, "writers were killed during snapshots ({in_snapshot}) and commits ({in_commit})");
}
