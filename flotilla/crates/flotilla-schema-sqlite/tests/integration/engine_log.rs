//! The engine's log in SQLite (#5081): entries, pages, refusals, shared flushes, snapshots,
//! documents and a slow follower.

use std::sync::{Arc, Barrier};

use flotilla_schema::{
    engine::{snapshot::PartSink, Batch, Entry, EntryLog, History, LogError, PageLimit, SnapshotDraft, SnapshotPart, SnapshotRefusal},
    Hash, Timestamp,
};
use flotilla_schema_sqlite::{SharedOptions, SqliteLog, WalPolicy, ENGINE_LOG_DDL};
use hegel::{generators as gs, TestCase};
use rusqlite::Connection;

use crate::{
    engine_state::{entries_of, written},
    fixtures::{message, origin, store, LOCAL},
};

pub(crate) struct TempLog {
    pub dir: tempfile::TempDir,
}

impl TempLog {
    pub(crate) fn new() -> TempLog {
        TempLog { dir: tempfile::tempdir().expect("temporary directory") }
    }

    pub(crate) fn path(&self) -> std::path::PathBuf {
        self.dir.path().join("engine.sqlite")
    }

    pub(crate) fn open(&self) -> SqliteLog {
        SqliteLog::open(&self.path(), SharedOptions::default()).expect("open log")
    }

    pub(crate) fn raw(&self) -> Connection {
        Connection::open(self.path()).expect("raw connection")
    }
}

/// `entries` as batches of `sizes`, one after another.
pub(crate) fn batches(log: &str, entries: &[Entry], sizes: &[usize]) -> Vec<Batch> {
    let mut batches = Vec::new();
    let mut rest = entries;
    let mut expected = 1;
    for size in sizes.iter().copied().cycle() {
        if rest.is_empty() {
            break;
        }
        let (batch, after) = rest.split_at(size.clamp(1, rest.len()));
        batches.push(Batch { log: log.into(), expected, term: 1, entries: batch.to_vec() });
        expected = batch.last().map_or(expected, |entry| entry.position() + 1);
        rest = after;
    }
    batches
}

/// Every entry of `log`, read `page` at a time with the documents put back.
fn read_all(log: &SqliteLog, name: &str, page: PageLimit) -> Vec<Entry> {
    let mut from = 1;
    let mut read = Vec::new();
    loop {
        let found = log.read(name, from, page).expect("read");
        for logged in &found.entries {
            let documents = log.documents(&logged.documents).expect("documents");
            read.push(logged.with_documents(&documents).expect("every document held"));
        }
        if found.end {
            return read;
        }
        from = found.next;
    }
}

// Behaviour: a generated log appended in generated batches reads back, a page at a time under any
// limit on entries or bytes, as the same entries with the same documents (stored once, named by
// hash), and survives reopening: the next position is one past the last entry. A record's history
// and the edges about a master read through their own indexes.
#[hegel::test]
fn appended_entries_read_back_a_page_at_a_time(tc: TestCase) {
    let mut source = written(&tc, 20);
    let entries = entries_of(&mut source, LOCAL);
    let sizes: Vec<usize> = (0..4).map(|_| tc.draw(gs::integers::<usize>().min_value(1).max_value(6))).collect();
    let page = PageLimit {
        entries: tc.draw(gs::integers::<u32>().min_value(1).max_value(8)),
        bytes: tc.draw(gs::integers::<usize>().min_value(1).max_value(4096)),
    };
    let temp = TempLog::new();
    let log = temp.open();
    for batch in batches(LOCAL, &entries, &sizes) {
        log.append(batch).expect("append");
    }
    assert_eq!(read_all(&log, LOCAL, page), entries);
    let next = entries.last().map_or(1, |entry| entry.position() + 1);
    assert_eq!(log.info(LOCAL).expect("info").map(|info| info.next), (!entries.is_empty()).then_some(next));
    for entry in &entries {
        if let Some((kind, name)) = entry.record() {
            let history = log.history(History::of(LOCAL, kind, name, 1000)).expect("history");
            assert!(history.iter().any(|logged| logged.position() == entry.position()));
            assert!(history.iter().all(|logged| logged.entry.record() == Some((kind, name))));
        }
        if let Some(about) = entry.about() {
            assert!(log.about(&about, None, 1000).expect("about").iter().any(|logged| logged.position() == entry.position()));
        }
    }
    let documents: usize = temp.raw().query_row("SELECT count(*) FROM document", [], |row| row.get(0)).expect("count");
    let distinct: std::collections::BTreeSet<&Hash> = entries.iter().flat_map(|entry| entry.documents().map(|(hash, _)| hash)).collect();
    assert_eq!(documents, distinct.len(), "each document is stored once");
    drop(log);
    let log = temp.open();
    assert_eq!(read_all(&log, LOCAL, PageLimit::default()), entries);
    if !entries.is_empty() {
        assert_eq!(log.info(LOCAL).expect("info").expect("held").next, next);
    }
}

fn one_message_log() -> Vec<Entry> {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("m1", &message::sample(), &origin()).expect("m1");
    write.insert("m2", &message::sample(), &origin()).expect("m2");
    write.commit().expect("commit");
    entries_of(&mut source, LOCAL)
}

// Behaviour: a batch is refused whole, leaving the log as it was, when the log has moved past the
// position its writer expected, when its term is older than one the log has taken, when an entry
// belongs to another log, or when positions do not increase; a refused batch takes no position.
#[test]
fn a_batch_is_refused_whole_when_the_log_moved_or_its_term_is_old() {
    let entries = one_message_log();
    let temp = TempLog::new();
    let log = temp.open();
    let first = Batch { log: LOCAL.into(), expected: 1, term: 2, entries: entries[..2].to_vec() };
    assert_eq!(log.append(first.clone()).expect("append"), 3);
    assert!(matches!(log.append(first.clone()), Err(LogError::Moved { expected: 1, next: 3, .. })));
    let rest = Batch { log: LOCAL.into(), expected: 3, term: 1, entries: entries[2..].to_vec() };
    assert!(matches!(log.append(rest.clone()), Err(LogError::Term { term: 1, current: 2, .. })));
    let reversed = Batch { term: 2, entries: entries[2..].iter().rev().cloned().collect(), ..rest.clone() };
    assert!(matches!(log.append(reversed), Err(LogError::Refused { .. })));
    let elsewhere = Batch { log: "elsewhere".into(), expected: 1, term: 2, entries: entries[2..].to_vec() };
    assert!(matches!(log.append(elsewhere), Err(LogError::Refused { .. })));
    assert_eq!(log.read(LOCAL, 1, PageLimit::default()).expect("read").entries.len(), 2);
    assert_eq!(log.append(Batch { term: 2, ..rest }).expect("append"), entries.last().expect("entries").position() + 1);
}

// Behaviour: writes waiting together share one commit, so one flush, and each still succeeds or
// fails on its own: of seventeen appends sent while the writer is held, one whose log has moved is
// refused and the sixteen others land, all in one commit. Each was answered only once that commit
// returned: a connection of its own reads every one it was told is done.
#[test]
fn writes_waiting_together_share_one_commit_and_each_succeeds_or_fails_alone() {
    let entries = one_message_log();
    let retarget = |log: &str| -> Vec<Entry> {
        entries
            .iter()
            .map(|entry| match entry.clone() {
                Entry::Change(mut change) => {
                    change.home = log.into();
                    Entry::Change(change)
                }
                Entry::Event(mut event) => {
                    event.home = log.into();
                    Entry::Event(event)
                }
            })
            .collect()
    };
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let before = log.reading();
    let hold = log.hold_writes();
    let start = Arc::new(Barrier::new(18));
    let mut threads = Vec::new();
    for n in 0..17 {
        let (log, start) = (Arc::clone(&log), Arc::clone(&start));
        let name = format!("host-{n}");
        let batch = Batch { log: name.clone(), expected: if n == 16 { 7 } else { 1 }, term: 1, entries: retarget(&name) };
        threads.push(std::thread::spawn(move || {
            start.wait();
            (name, log.append(batch))
        }));
    }
    start.wait();
    while log.queued() < 17 {
        std::thread::yield_now();
    }
    drop(hold);
    let results: Vec<_> = threads.into_iter().map(|thread| thread.join().expect("thread")).collect();
    let after = log.reading();
    assert_eq!(after.commits - before.commits, 1, "one commit for every waiting write");
    assert_eq!(after.jobs - before.jobs, 17);
    assert_eq!(after.failed - before.failed, 1);
    let reader = temp.raw();
    for (name, result) in results {
        match name.as_str() {
            "host-16" => assert!(matches!(result, Err(LogError::Moved { expected: 7, next: 1, .. })), "{result:?}"),
            _ => {
                assert_eq!(result.expect("append"), entries.last().expect("entries").position() + 1);
                let held: i64 = reader
                    .query_row("SELECT count(*) FROM entry JOIN log ON log.id = entry.log WHERE log.name = ?1", [&name], |row| row.get(0))
                    .expect("count");
                assert_eq!(held as usize, entries.len(), "{name} is on disk once answered");
            }
        }
    }
}

/// `parts` as a log is given them.
pub(crate) fn draft_of(log: &SqliteLog, parts: &[SnapshotPart]) -> SnapshotDraft {
    let mut draft = log.draft_snapshot().expect("draft");
    for part in parts {
        draft.begin(&part.kind).expect("begin");
        draft.write(&part.body).expect("write");
    }
    draft
}

fn part(kind: &str, body: &[u8]) -> SnapshotPart {
    SnapshotPart { kind: kind.into(), body: body.to_vec() }
}

// Behaviour: a snapshot is saved in parts and loads back as saved; it moves the log's next
// position past it; a log keeps the snapshots it is told to keep, newest first. A part missing or
// damaged (its body no longer matches its digest) refuses that snapshot, naming the part, while
// the older one still loads.
#[test]
fn snapshots_load_as_saved_and_a_missing_or_damaged_part_refuses_one() {
    let temp = TempLog::new();
    let log = temp.open();
    let parts = vec![part("k1", b"first kind"), part("k2", b"second kind")];
    log.save_snapshot(LOCAL, 10, Timestamp(5), draft_of(&log, &parts)).expect("save");
    log.save_snapshot(LOCAL, 20, Timestamp(6), draft_of(&log, &parts)).expect("save");
    log.save_snapshot(LOCAL, 30, Timestamp(7), draft_of(&log, &parts)).expect("save");
    assert_eq!(log.info(LOCAL).expect("info").expect("held").next, 31);
    assert_eq!(log.load_snapshot(LOCAL, 30).expect("load").parts, parts);
    log.retain_snapshots(LOCAL, 2).expect("retain");
    let kept: Vec<u64> = log.snapshots(LOCAL).expect("list").into_iter().map(|info| info.position).collect();
    assert_eq!(kept, [30, 20]);
    let raw = temp.raw();
    raw.execute("UPDATE snapshot_part SET body = x'00' WHERE position = 30 AND part = 1", []).expect("damage");
    assert!(matches!(log.load_snapshot(LOCAL, 30), Err(LogError::Snapshot { reason: SnapshotRefusal::Damaged { part: 1, .. }, .. })));
    raw.execute("DELETE FROM snapshot_part WHERE position = 20 AND part = 0", []).expect("lose a part");
    assert!(matches!(log.load_snapshot(LOCAL, 20), Err(LogError::Snapshot { reason: SnapshotRefusal::Missing { part: 0, parts: 2 }, .. })));
    assert!(matches!(log.load_snapshot(LOCAL, 10), Err(LogError::Snapshot { reason: SnapshotRefusal::Absent, .. })));
}

/// Removes the documents no entry names, but those `named` does.
fn collect(log: &SqliteLog, named: &dyn Fn(&Hash) -> bool) -> Result<usize, LogError> {
    log.remove_documents(log.unlinked_documents()?.into_iter().filter(|hash| !named(hash)).collect())
}

// Behaviour: a document is deleted only when no entry names it and the state (as the caller says)
// does not: removing an archived record's entries unlinks the documents only they named, raises the
// floor past them, and the next position never falls back onto a removed one, also after reopening.
// A log keeping no snapshot past the records removes nothing (#5105).
#[test]
fn a_document_goes_only_when_neither_state_nor_an_entry_names_it() {
    let entries = one_message_log();
    let temp = TempLog::new();
    let log = temp.open();
    let next = log.append(Batch { log: LOCAL.into(), expected: 1, term: 1, entries: entries.clone() }).expect("append");
    let documents = |log: &SqliteLog| -> usize {
        log.read(LOCAL, 1, PageLimit::default()).expect("read").entries.iter().map(|e| e.documents.len()).sum()
    };
    let named: Vec<Hash> = entries.iter().flat_map(|entry| entry.documents().map(|(hash, _)| *hash)).collect();
    assert!(!named.is_empty(), "a message names documents");
    assert_eq!(collect(&log, &|_| false).expect("collect"), 0, "every document is named by an entry");
    assert_eq!(log.remove_record(LOCAL, "ms", "m1").expect("remove"), 0, "no snapshot is past the record yet");
    assert_eq!(log.info(LOCAL).expect("info").expect("held").floor, 0);
    log.save_snapshot(LOCAL, next - 1, Timestamp(1), draft_of(&log, &[])).expect("a snapshot past both");
    let removed = log.remove_record(LOCAL, "ms", "m2").expect("remove") + log.remove_record(LOCAL, "ms", "m1").expect("remove");
    assert!(removed >= 2, "the records' entries go: {removed}");
    assert_eq!(documents(&log), 0);
    let state_names = named[0];
    let collected = collect(&log, &|hash| *hash == state_names).expect("collect");
    assert_eq!(log.documents(&named).expect("documents").keys().copied().collect::<Vec<_>>(), vec![state_names], "{collected}");
    let info = log.info(LOCAL).expect("info").expect("held");
    assert!(info.floor > 1 && info.next == next, "{info:?}");
    drop(log);
    assert_eq!(temp.open().info(LOCAL).expect("info").expect("held").next, next, "the next position survives reopening");
}

// Behaviour: a file of a later format is refused, as is a file that is not an engine log; a new
// file holds exactly the agreed tables.
#[test]
fn a_later_or_foreign_file_is_refused() {
    let temp = TempLog::new();
    drop(temp.open());
    let raw = temp.raw();
    let tables: Vec<String> = raw
        .prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY rowid")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let agreed: Vec<String> = ENGINE_LOG_DDL.split(";\n").map(str::trim).filter(|sql| !sql.is_empty()).map(str::to_owned).collect();
    assert_eq!(tables, agreed);
    raw.pragma_update(None, "user_version", 2).expect("later format");
    drop(raw);
    assert!(matches!(SqliteLog::open(&temp.path(), SharedOptions::default()), Err(LogError::Format { found: 2, known: 1 })));
    let foreign = TempLog::new();
    foreign.raw().execute_batch("CREATE TABLE log (change INTEGER);").expect("an old store");
    assert!(matches!(SqliteLog::open(&foreign.path(), SharedOptions::default()), Err(LogError::Unreadable(_))));
    foreign.raw().pragma_update(None, "user_version", 2).expect("a later format with other tables");
    assert!(matches!(SqliteLog::open(&foreign.path(), SharedOptions::default()), Err(LogError::Format { found: 2, known: 1 })));
}

// Behaviour: a slow follower reading a log a page at a time holds no read between pages, so the
// writer's checkpoints complete while it goes through the log and none is starved.
#[test]
fn a_slow_follower_does_not_stop_checkpoints() {
    let entries = one_message_log();
    let temp = TempLog::new();
    let options = SharedOptions { wal: WalPolicy { checkpoint_pages: 4, ..WalPolicy::default() }, ..SharedOptions::default() };
    let log = Arc::new(SqliteLog::open(&temp.path(), options).expect("open"));
    let mut expected = 1;
    let mut append = |log: &SqliteLog, round: u64| {
        let shifted: Vec<Entry> = entries
            .iter()
            .map(|entry| match entry.clone() {
                Entry::Change(mut change) => {
                    change.seq += round * 100;
                    Entry::Change(change)
                }
                Entry::Event(mut event) => {
                    event.home_seq += round * 100;
                    event.change += round * 100;
                    Entry::Event(event)
                }
            })
            .collect();
        expected = log.append(Batch { log: LOCAL.into(), expected, term: 1, entries: shifted }).expect("append");
        // Waits for this append's checkpoint. It runs beside the writer, whose next append would be
        // a reader of its own to it while it commits, and could keep it from completing.
        drop(log.hold_writes());
    };
    for round in 0..20 {
        append(&log, round);
    }
    let mut from = 1;
    let mut round = 20;
    loop {
        let page = log.read(LOCAL, from, PageLimit { entries: 2, bytes: usize::MAX }).expect("read");
        // The follower is slow: while it sends this page, the writer goes on.
        for _ in 0..3 {
            append(&log, round);
            round += 1;
        }
        if page.entries.is_empty() || round > 80 {
            break;
        }
        from = page.next;
    }
    let reading = log.checkpoints().reading();
    assert!(reading.complete > 0, "{reading:?}");
    assert_eq!(reading.starved, 0, "{reading:?}");
}

/// Builds before `rigging-sqlite` made a file with its format alone. It opens as it is, unmarked, so
/// such a build can open it again.
#[test]
fn a_file_an_earlier_build_made_opens_and_stays_one() {
    let temp = TempLog::new();
    let raw = temp.raw();
    raw.execute_batch(&format!("PRAGMA journal_mode = WAL; {ENGINE_LOG_DDL} PRAGMA user_version = 1;")).expect("the earlier build's file");
    let header = |raw: &Connection| -> (i64, i64) {
        let read = |sql| raw.query_row(sql, [], |row| row.get(0)).expect("header");
        (read("PRAGMA user_version"), read("PRAGMA application_id"))
    };
    let log = temp.open();
    let entries = one_message_log();
    for batch in batches(LOCAL, &entries, &[1]) {
        log.append(batch).expect("append");
    }
    log.close().expect("close");
    assert_eq!(header(&raw), (1, 0));
    assert_eq!(read_all(&temp.open(), LOCAL, PageLimit::default()), entries);
}
