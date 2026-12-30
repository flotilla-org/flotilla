use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use flotilla_schema_sqlite::{stream::Service, SharedOptions, StoreOptions, WalPolicy, WalReading};

use crate::fixtures::{addr, message, origin, registry};

const LIMIT: u64 = 128 * 1024;

fn policy() -> WalPolicy {
    WalPolicy { checkpoint_pages: 64, size_limit: LIMIT, warn_after_starved: 4 }
}

fn open(dir: &Path) -> (Arc<Service>, PathBuf) {
    let path = dir.join("store.sqlite");
    let options = StoreOptions { log: SharedOptions { wal: policy(), ..SharedOptions::default() }, ..StoreOptions::default() };
    let service = Service::open_with(&path, "home", registry(), options).expect("service");
    (Arc::new(service), dir.join("store.sqlite-wal"))
}

fn log_bytes(wal: &Path) -> u64 {
    std::fs::metadata(wal).expect("write-ahead log").len()
}

/// Inserts `count` messages in one transaction.
fn burst(service: &Service, prefix: &str, count: usize) {
    service
        .with_store(|store| {
            let mut write = store.write()?;
            for index in 0..count {
                write.insert(&format!("{prefix}-{index}"), &message::sample_in(addr("inbox")), &origin())?;
            }
            write.commit()
        })
        .expect("burst");
}

/// [`burst`] of enough to fill the log by itself: its checkpoint runs beside the writer, and is
/// waited for.
fn bulk(service: &Service, prefix: &str, count: usize) {
    let ran = |wal: WalReading| wal.complete + wal.starved;
    let before = ran(service.wal());
    burst(service, prefix, count);
    let deadline = Instant::now() + Duration::from_secs(60);
    while ran(service.wal()) == before {
        assert!(Instant::now() < deadline, "the burst was never checkpointed: {:?}", service.wal());
        std::thread::sleep(Duration::from_millis(1));
    }
}

// A burst leaves the log far past its limit; the writer checkpoints it whole, and the next
// commit restarts the log and gives the file back down to the limit.
#[test]
fn the_log_shrinks_to_its_limit_once_a_burst_is_checkpointed() {
    let dir = tempfile::tempdir().expect("dir");
    let (service, wal) = open(dir.path());
    bulk(&service, "burst", 3000);
    assert!(log_bytes(&wal) > 4 * LIMIT, "the burst grew the log to {} bytes", log_bytes(&wal));
    let reading = service.wal();
    assert!(reading.complete >= 1, "{reading:?}");
    assert_eq!(reading.uncheckpointed, 0, "{reading:?}");
    burst(&service, "after", 1);
    assert!(log_bytes(&wal) <= LIMIT, "the log file is {} bytes, past its {LIMIT}-byte limit", log_bytes(&wal));
}

// A reader holding a read transaction (here an operator's own connection to the file; no read of
// the store holds one) keeps every checkpoint from completing: the starved checkpoints are counted
// and warned of. Once it ends, the next checkpoint completes and the log shrinks back.
#[test]
fn a_held_reader_starves_checkpoints_until_it_ends() {
    let (logging, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logging = tracing::dispatcher::set_default(&logging);
    let dir = tempfile::tempdir().expect("dir");
    let (service, wal) = open(dir.path());
    burst(&service, "seed", 1);
    let reader = rusqlite::Connection::open(dir.path().join("store.sqlite")).expect("a connection of its own");
    reader.execute_batch("BEGIN; SELECT count(*) FROM log;").expect("a held read");
    let before = service.wal();

    for round in 0..4 {
        bulk(&service, &format!("held-{round}"), 1000);
    }
    let starved = service.wal();
    assert_eq!(starved.starved - before.starved, 4, "{starved:?}");
    assert_eq!(starved.complete, before.complete, "{starved:?}");
    assert!(starved.uncheckpointed > 0, "{starved:?}");
    assert!(log_bytes(&wal) > LIMIT, "the held log is {} bytes", log_bytes(&wal));
    assert!(logs.text().contains("another connection to the file is reading it"), "{}", logs.text());

    drop(reader);
    burst(&service, "released", 1);
    let released = service.wal();
    assert_eq!(released.uncheckpointed, 0, "{released:?}");
    assert_eq!(released.complete, before.complete + 1, "{released:?}");
    assert!(logs.text().contains("completed once readers released the log"), "{}", logs.text());
    burst(&service, "restarted", 1);
    assert!(log_bytes(&wal) <= LIMIT, "the log file is {} bytes, past its {LIMIT}-byte limit", log_bytes(&wal));
}
