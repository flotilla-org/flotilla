//! What only a file on disk does.

use std::{
    env, fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use rigging_sqlite::{
    BytesAt, Database, Error, Store,
    file::{File, Options, copy, look, upgrade_copy},
    params,
};
use rusqlite::Connection;

const LOG: Store = Store {
    name: "log",
    version: 1,
    prepare: |write, _| write.script("CREATE TABLE entry (n INTEGER PRIMARY KEY, writer TEXT NOT NULL) STRICT;"),
    unmarked: None,
};

const LOG_2: Store =
    Store { name: "log", version: 2, prepare: |write, _| write.script("ALTER TABLE entry ADD COLUMN note TEXT"), unmarked: None };

fn add(db: &File, writer: &str) -> Result<i64, Error> {
    db.write(|write| {
        let n = write.first("SELECT ifnull(max(n), 0) + 1 FROM entry", &[], |row| row.get::<i64>(0))?.unwrap_or(1);
        write.execute("INSERT INTO entry (n, writer) VALUES (?1, ?2)", params![n, writer])?;
        Ok(n)
    })
}

fn count(db: &File) -> i64 {
    db.read(|read| read.first("SELECT count(*) FROM entry", &[], |row| row.get(0))).expect("count").unwrap_or_default()
}

/// A store's path in a directory of its own, and what holds that directory.
fn place() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("store").join("log.sqlite");
    (directory, path)
}

fn open(path: &Path, store: &Store) -> Result<File, Error> {
    File::open(path, store, Options::default())
}

/// Every file in the store's directory and its bytes.
fn everything(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let directory = fs::read_dir(path.parent().expect("directory")).expect("list");
    let mut files: Vec<_> =
        directory.map(|entry| entry.expect("entry").path()).map(|path| (path.clone(), fs::read(path).expect("read"))).collect();
    files.sort();
    files
}

const CHILD: &str = "RIGGING_SQLITE_TEST_WRITES_TO";

/// Not a test of its own: what the tests below run as another process, which adds entries and says
/// so once each is reported written.
#[test]
fn another_process() {
    let Some(path) = env::var_os(CHILD) else { return };
    let db = open(Path::new(&path), &LOG).expect("open");
    println!("\nopen");
    let writer = std::process::id().to_string();
    for _ in 0..env::var("TIMES").expect("TIMES").parse::<u32>().expect("number") {
        println!("\nwrote {}", add(&db, &writer).expect("write"));
    }
}

fn start(path: &Path, times: u32) -> Child {
    Command::new(env::current_exe().expect("this binary"))
        .args(["--exact", "another_process", "--nocapture"])
        .env(CHILD, path)
        .env("TIMES", times.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start")
}

#[test]
fn a_process_killed_after_a_commit_loses_nothing_it_reported() {
    let (_directory, path) = place();
    for kill_after in [1, 20, 57] {
        let before = if path.exists() { count(&open(&path, &LOG).expect("open")) } else { 0 };
        let mut child = start(&path, u32::MAX);
        let lines = BufReader::new(child.stdout.take().expect("output")).lines().map_while(Result::ok);
        let mut wrote = lines.filter_map(|line| line.strip_prefix("wrote ")?.parse::<i64>().ok());
        let last = wrote.nth(kill_after - 1).expect("a write");
        child.kill().expect("kill");
        // Anything reported before it died counts too.
        let last = wrote.last().unwrap_or(last);
        child.wait().expect("wait");
        let after = count(&open(&path, &LOG).expect("open"));
        assert!(after >= last && last >= before + kill_after as i64, "{after} entries, {last} reported, {before} before");
    }
}

#[test]
fn two_processes_writing_at_once_both_succeed() {
    const EACH: u32 = 150;
    let (_directory, path) = place();
    let children: Vec<Child> = (0..2).map(|_| start(&path, EACH)).collect();
    for child in children {
        let output = child.wait_with_output().expect("output");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }
    assert_eq!(count(&open(&path, &LOG).expect("open")), i64::from(2 * EACH));
}

#[test]
fn a_write_waits_for_another_and_then_says_it_is_busy() {
    let (_directory, path) = place();
    let db = File::open(&path, &LOG, Options { wait: Duration::from_millis(50), ..Options::default() }).expect("open");
    let other = Connection::open(&path).expect("another");
    other.execute_batch("BEGIN IMMEDIATE").expect("hold");
    assert!(matches!(add(&db, "a"), Err(Error::Busy(_))));
    assert_eq!(count(&db), 0, "a read does not wait");
    other.execute_batch("COMMIT").expect("let go");
    add(&db, "a").expect("write");
}

#[cfg(unix)]
fn assert_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path).expect("metadata").permissions().mode();
    assert_eq!(mode & 0o077, 0, "{}: {mode:o}", path.display());
}

/// One entry in the list of who may use it, this account's.
#[cfg(windows)]
fn assert_private(path: &Path) {
    let output = Command::new("icacls").arg(path).output().expect("icacls");
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    let entries: Vec<&str> = listed.lines().filter(|line| line.contains(":(")).collect();
    assert!(entries.len() == 1 && entries[0].contains("(F)"), "{listed}");
    let user = env::var("USERNAME").expect("USERNAME").to_lowercase();
    assert!(entries[0].to_lowercase().contains(&format!("\\{user}:")), "{listed}");
}

#[test]
fn a_store_is_this_accounts_alone() {
    let (_directory, path) = place();
    let db = open(&path, &LOG).expect("open");
    add(&db, "a").expect("write");
    assert_private(path.parent().expect("directory"));
    for (path, _) in everything(&path) {
        assert_private(&path);
    }
    drop(db);
    let copied = path.with_extension("copy");
    copy(&path, &copied).expect("copy");
    open(&path, &LOG_2).expect("upgrade");
    assert_private(&copied);
    assert_private(&upgrade_copy(&path));
}

#[cfg(unix)]
#[test]
fn a_store_others_could_read_is_made_private() {
    use std::os::unix::fs::PermissionsExt;
    let allow = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("permissions");
    // With what SQLite keeps beside it, which takes the file's permissions when it is made.
    let all_private = |path: &Path| {
        let files = everything(path);
        assert_eq!(files.len(), 3, "the store, its log and the log's index: {:?}", fs::read_dir(path.parent().expect("directory")));
        files.iter().for_each(|(file, _)| assert_private(file));
    };
    let (_directory, path) = place();
    let directory = path.parent().expect("directory");
    drop(open(&path, &LOG).expect("open"));
    allow(&path, 0o644);
    allow(directory, 0o755);
    let db = open(&path, &LOG).expect("open");
    assert_private(directory);
    all_private(&path);
    add(&db, "a").expect("write");
    all_private(&path);

    // The log of a process that died, its last write still in it.
    let (_other, left) = place();
    fs::create_dir(left.parent().expect("directory")).expect("directory");
    for suffix in ["", "-wal"] {
        let name = |path: &Path| PathBuf::from(format!("{}{suffix}", path.display()));
        fs::copy(name(&path), name(&left)).expect("copy");
        allow(&name(&left), 0o644);
    }
    let db = open(&left, &LOG).expect("open");
    all_private(&left);
    assert_eq!(count(&db), 1);
}

/// One from before this crate, in SQLite's older mode, which another process is reading.
#[test]
fn a_file_another_process_is_reading_is_waited_for() {
    let (_directory, path) = place();
    fs::create_dir(path.parent().expect("directory")).expect("directory");
    let other = Connection::open(&path).expect("another");
    other
        .execute_batch("CREATE TABLE entry (n INTEGER PRIMARY KEY, writer TEXT NOT NULL) STRICT; BEGIN; SELECT * FROM entry")
        .expect("make");
    let known = Store { unmarked: Some(|_, _| Ok(Some(1))), ..LOG };
    let impatient = Options { wait: Duration::from_millis(50), ..Options::default() };
    assert!(matches!(File::open(&path, &known, impatient), Err(Error::Busy(_))));
    let reader = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        other.execute_batch("COMMIT").expect("let go");
    });
    add(&open(&path, &known).expect("open"), "a").expect("write");
    reader.join().expect("reader");
}

#[test]
fn a_refused_file_is_left_as_it_was() {
    let refused = |path: &Path| {
        let before = everything(path);
        let error = open(path, &LOG).expect_err("refused");
        assert_eq!(everything(path).len(), before.len(), "{error}");
        assert!(everything(path) == before, "changed: {error}");
        error
    };
    let made = |sql: &str| {
        let (directory, path) = place();
        fs::create_dir(path.parent().expect("directory")).expect("directory");
        Connection::open(&path).and_then(|conn| conn.execute_batch(sql)).expect("make");
        (directory, path)
    };
    let (_directory, path) = made("CREATE TABLE thing (a); INSERT INTO thing VALUES (1)");
    assert!(matches!(refused(&path), Error::NotThisStore { .. }));
    let (_directory, path) = made("PRAGMA journal_mode = WAL; PRAGMA user_version = 1; CREATE TABLE thing (a)");
    assert!(matches!(refused(&path), Error::NotThisStore { .. }));
    let (_directory, path) = made("PRAGMA application_id = 77; PRAGMA user_version = 1; CREATE TABLE entry (n)");
    assert!(matches!(refused(&path), Error::NotThisStore { .. }));

    let (_directory, path) = place();
    drop(open(&path, &Store { version: 3, ..LOG }).expect("open"));
    assert!(matches!(refused(&path), Error::Later { found: 3, known: 1, .. }));

    fs::write(&path, "not a database, and long enough to be read as one. ".repeat(20)).expect("write");
    assert!(matches!(refused(&path), Error::NotThisStore { .. }));
}

/// A log left by a process that died is not copied into a file that is refused.
#[test]
fn a_refused_files_log_is_left_too() {
    let (_directory, path) = place();
    let later = open(&path, &Store { version: 3, ..LOG }).expect("open");
    add(&later, "a").expect("write");
    let (_other, left) = place();
    fs::create_dir(left.parent().expect("directory")).expect("directory");
    for suffix in ["", "-wal"] {
        let name = |path: &Path| PathBuf::from(format!("{}{suffix}", path.display()));
        fs::copy(name(&path), name(&left)).expect("copy");
    }
    let log = PathBuf::from(format!("{}-wal", left.display()));
    #[cfg(unix)]
    for path in [&left, &log] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("permissions");
    }
    let now = || [&left, &log].map(|path| (fs::read(path).expect("read"), fs::metadata(path).expect("metadata").permissions()));
    let before = now();
    assert!(!before[1].0.is_empty());
    assert!(matches!(open(&left, &LOG), Err(Error::Later { found: 3, .. })));
    assert!(now() == before, "changed");
}

#[test]
fn an_upgrade_leaves_one_copy_for_as_long_as_the_store_says() {
    let (_directory, path) = place();
    let db = open(&path, &LOG).expect("open");
    add(&db, "a").expect("write");
    let copied = upgrade_copy(&path);
    fs::write(&copied, "an earlier upgrade's").expect("write");
    // The store is open elsewhere, with its last write still in the log.
    drop(open(&path, &LOG_2).expect("upgrade"));
    drop(db);
    let before = look(&copied).expect("look");
    assert_eq!((before.version, before.tables), (1, vec![("entry".into(), 1)]));
    assert!(look(&path).expect("look").version == 2 && everything(&path).len() == 2, "{:?}", fs::read_dir(path.parent().unwrap()));

    drop(open(&path, &LOG_2).expect("open"));
    assert!(copied.exists(), "kept");
    let soon = Options { keep_copy: Duration::from_millis(1), ..Options::default() };
    drop(File::open(&path, &LOG_2, soon).expect("open"));
    assert!(!copied.exists(), "removed at a later start");
}

#[test]
fn a_store_that_stays_open_removes_its_old_copy() {
    let (_directory, path) = place();
    drop(open(&path, &LOG).expect("open"));
    let keep_copy = Duration::from_millis(1500);
    let db = File::open(&path, &LOG_2, Options { keep_copy, ..Options::default() }).expect("upgrade");
    add(&db, "a").expect("write");
    assert!(upgrade_copy(&path).exists());
    std::thread::sleep(keep_copy);
    add(&db, "a").expect("write");
    assert!(!upgrade_copy(&path).exists());
}

#[test]
fn a_store_is_looked_at_and_copied_open_or_closed() {
    let (_directory, path) = place();
    let db = open(&path, &LOG).expect("open");
    add(&db, "a").expect("write");
    add(&db, "b").expect("write");
    let seen = look(&path).expect("look");
    assert_eq!((seen.version, &seen.tables, seen.problems.len()), (1, &vec![("entry".into(), 2)], 0));
    assert!(seen.log_bytes > 0);
    let copied = path.with_extension("copy");
    copy(&path, &copied).expect("copy");
    add(&db, "c").expect("write");
    drop(db);
    assert_eq!(count(&open(&copied, &LOG).expect("open the copy")), 2);
    assert!(matches!(copy(&path, &copied), Err(Error::Io { .. })), "a copy replaces nothing");
    let seen = look(&path).expect("look");
    assert_eq!((seen.tables, seen.bytes > 0), (vec![("entry".into(), 3)], true));
    assert!(look(&path.with_extension("absent")).is_err());
    assert!(!path.with_extension("absent").exists());
}

#[test]
fn a_look_reports_damage() {
    let (_directory, path) = place();
    let db = open(&path, &LOG).expect("open");
    db.write(|write| (0..2000).try_for_each(|n| write.execute("INSERT INTO entry VALUES (?1, 'a writer')", params![n]).map(drop)))
        .expect("write");
    drop(db);
    let mut bytes = fs::read(&path).expect("read");
    let from = 4096 * 3;
    bytes[from..from + 4096].fill(0xa5);
    fs::write(&path, bytes).expect("write");
    assert!(!look(&path).expect("look").problems.is_empty());
}

#[test]
fn a_function_that_panics_leaves_the_store_usable() {
    let db = File::in_memory(&LOG).expect("open");
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        db.write(|write| -> Result<(), Error> {
            write.execute("INSERT INTO entry VALUES (1, 'a')", &[])?;
            panic!("in the middle")
        })
    }));
    assert!(panicked.is_err());
    assert_eq!(count(&db), 0);
    add(&db, "b").expect("write");
}

/// Behaviour: a value put there as zeros is filled in pieces and lent back in pieces, whatever its
/// size; what is not exactly its length is refused, and what a failed write filled is undone.
#[test]
fn a_value_is_filled_and_read_in_pieces() {
    const BLOBS: Store = Store {
        name: "blobs",
        version: 1,
        prepare: |write, _| write.script("CREATE TABLE piece (id INTEGER PRIMARY KEY, bytes BLOB NOT NULL) STRICT"),
        unmarked: None,
    };
    let (_directory, path) = place();
    let db = File::open(&path, &BLOBS, Options::default()).expect("open");
    let put = |bytes: &[u8], len: usize| {
        db.write(|write| {
            let row = write.first("INSERT INTO piece (bytes) VALUES (zeroblob(?1)) RETURNING id", params![len as u64], |row| row.get(0))?;
            let row: i64 = row.expect("an id");
            write.fill(BytesAt { table: "piece", column: "bytes", row }, &mut &bytes[..])?;
            Ok::<_, Error>(row)
        })
    };
    for len in [0, 1, 256 * 1024, 3 * 1024 * 1024 + 7] {
        let bytes: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
        let row = put(&bytes, len).expect("fill");
        let mut read = Vec::new();
        db.read(|lent| {
            io::Read::read_to_end(&mut lent.bytes(BytesAt { table: "piece", column: "bytes", row })?, &mut read).expect("read");
            Ok::<_, Error>(())
        })
        .expect("bytes");
        assert!(read == bytes, "{len} bytes come back");
    }
    assert!(put(b"short", 6).is_err());
    assert!(put(b"too long", 6).is_err());
    let kept: i64 = db.read(|read| read.first("SELECT count(*) FROM piece", &[], |row| row.get(0))).expect("count").expect("a row");
    assert_eq!(kept, 4, "a refused fill leaves no row");
}
