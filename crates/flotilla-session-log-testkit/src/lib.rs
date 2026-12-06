//! Session-log fixtures recorded against a real harness, and the checks a connector's
//! [`SessionLog`] must pass against them.
//!
//! A fixture is a run of harness steps (start, resume, fork, compaction, ...) with the harness
//! home after each: every file's size, digest and first line, and whether the bytes it had
//! before the step are still its first bytes. It holds no log content beyond first lines. With
//! `REPLAY=record` the connector's test drives the real harness and writes the fixture;
//! `REPLAY=passthrough` drives it without writing; otherwise the fixture is read.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use flotilla_agent_connector::{identify, Fork, HomeFiles, LogRole, Replacement, SessionLog, ThreadId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fixture {
    pub harness: String,
    pub version: String,
    pub steps: Vec<Step>,
    pub restores: Vec<Restore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepKind {
    /// A new thread and its first turn.
    Start,
    /// A turn on an existing thread from a new harness process.
    Resume,
    /// A sub-agent run inside a turn.
    Subagent,
    /// A fork of `parent` into a new thread.
    Fork,
    Compact,
    /// The thread's history cut back to before a turn.
    Revert,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub kind: StepKind,
    /// The thread the harness reported for this step.
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The harness home after the step.
    pub home: BTreeMap<String, FileState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    pub size: u64,
    pub sha256: String,
    /// The digest of the file's first bytes, as many as it had before the step, where it had
    /// that many. It equals the earlier digest when the step only appended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_sha256: Option<String>,
    pub ends_with_newline: bool,
    /// The first line of a `.jsonl` file, recorded when it is new to the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line: Option<String>,
}

/// A resume from nothing but the declared restore set, copied into an empty home.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restore {
    pub thread: String,
    pub files: BTreeSet<String>,
    /// Whether the resumed harness had the thread's history: its model was given, or answered
    /// with, a word only the first turn held.
    pub recalled: bool,
}

/// Reads the fixture `<harness>-<version>.json` in `dir`, or with `REPLAY=record` records it with
/// `record` and writes it. A fixture recorded from another harness or version is refused.
fn fixture(dir: &Path, harness: &str, version: &str, record: impl FnOnce() -> Fixture) -> Fixture {
    let path = &dir.join(format!("{harness}-{version}.json"));
    let fixture = recorded(path, record);
    assert_eq!(
        (fixture.harness.as_str(), fixture.version.as_str()),
        (harness, version),
        "{} was recorded from another harness",
        path.display()
    );
    fixture
}

/// The version of `harness` its stdlib image layer (`stdlib/image-layers/harness-<harness>`)
/// pins: the version crews run, so the one a fixture must be recorded at.
pub fn pinned_version(harness: &str) -> String {
    #[derive(Deserialize)]
    struct Layer {
        pins: BTreeMap<String, Pin>,
    }
    #[derive(Deserialize)]
    struct Pin {
        version: String,
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../stdlib/image-layers/harness-{harness}/layer.yaml"));
    let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let layer: Layer = serde_yml::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
    let mut pins = layer.pins.into_values();
    match (pins.next(), pins.next()) {
        (Some(pin), None) => pin.version,
        _ => panic!("{} does not pin exactly one artifact", path.display()),
    }
}

/// Every fixture of `harness` in `dir`: the pinned version's first, as [`fixture`] reads or
/// records it, then each other version's still kept beside it.
pub fn fixtures(dir: &Path, harness: &str, record: impl FnOnce() -> Fixture) -> Vec<Fixture> {
    let pinned = pinned_version(harness);
    let mut others = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("a fixture directory entry").file_name().to_string_lossy().into_owned())
        .filter_map(|name| name.strip_prefix(&format!("{harness}-"))?.strip_suffix(".json").map(str::to_owned))
        .filter(|version| *version != pinned)
        .collect::<Vec<_>>();
    others.sort();
    let mut fixtures = vec![fixture(dir, harness, &pinned, record)];
    for version in others {
        let path = dir.join(format!("{harness}-{version}.json"));
        let kept = read(&path);
        assert_eq!(
            (kept.harness.as_str(), kept.version.as_str()),
            (harness, version.as_str()),
            "{} was recorded from another harness",
            path.display()
        );
        fixtures.push(kept);
    }
    fixtures
}

fn recorded(path: &Path, record: impl FnOnce() -> Fixture) -> Fixture {
    match std::env::var("REPLAY").as_deref() {
        Ok("record") => {
            let fixture = record();
            let mut text = serde_json::to_string_pretty(&fixture).expect("fixture serializes");
            text.push('\n');
            fs::create_dir_all(path.parent().expect("a fixture has a directory")).expect("create the fixture's directory");
            fs::write(path, text).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
            fixture
        }
        Ok("passthrough") => record(),
        _ => read(path),
    }
}

fn read(path: &Path) -> Fixture {
    let text = fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

/// Files in a harness home that are not logs and only add noise or secrets to a fixture.
const UNRECORDED: &[&str] =
    &["auth.json", ".credentials.json", "skills", "plugins", "cache", ".tmp", "tmp", "shell-snapshots", "backups", "statsig"];

/// Steps through a harness run, taking the home after each.
pub struct Recorder {
    home: PathBuf,
    steps: Vec<Step>,
}

impl Recorder {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into(), steps: Vec::new() }
    }

    pub fn step(&mut self, kind: StepKind, thread: &str, parent: Option<&str>) {
        let before = self.steps.last().map(|step| &step.home);
        let home = snapshot(&self.home, before);
        self.steps.push(Step { kind, thread: thread.to_owned(), parent: parent.map(str::to_owned), home });
    }

    pub fn finish(self, harness: &str, version: &str, restores: Vec<Restore>) -> Fixture {
        Fixture { harness: harness.to_owned(), version: version.to_owned(), steps: self.steps, restores }
    }
}

fn snapshot(home: &Path, before: Option<&BTreeMap<String, FileState>>) -> BTreeMap<String, FileState> {
    let mut files = BTreeMap::new();
    walk(home, home, &mut |path, relative| {
        let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let earlier = before.and_then(|before| before.get(relative));
        let kept_sha256 = earlier.and_then(|earlier| {
            let kept = usize::try_from(earlier.size).ok()?;
            Some(hex(&Sha256::digest(bytes.get(..kept)?)))
        });
        let first_line = (relative.ends_with(".jsonl") && earlier.is_none())
            .then(|| bytes.split(|b| *b == b'\n').next().map(|line| String::from_utf8_lossy(line).into_owned()))
            .flatten();
        let state = FileState {
            size: bytes.len() as u64,
            sha256: hex(&Sha256::digest(&bytes)),
            kept_sha256,
            ends_with_newline: bytes.last() == Some(&b'\n'),
            first_line,
        };
        files.insert(relative.to_owned(), state);
    });
    files
}

fn walk(home: &Path, dir: &Path, visit: &mut dyn FnMut(&Path, &str)) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap_or_else(|error| panic!("list {}: {error}", dir.display())).flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let relative = path.strip_prefix(home).expect("under the home").to_string_lossy().replace('\\', "/");
        if dir == home && UNRECORDED.contains(&relative.as_str()) {
            continue;
        }
        let kind = entry.file_type().expect("file type");
        if kind.is_dir() {
            walk(home, &path, visit);
        } else if kind.is_file() {
            visit(&path, &relative);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Copies `files` from one harness home into another, keeping their names.
pub fn restore_into(from: &Path, to: &Path, files: &BTreeSet<String>) {
    for file in files {
        let target = to.join(file);
        fs::create_dir_all(target.parent().expect("a file has a parent")).expect("create the restored file's directory");
        fs::copy(from.join(file), &target).unwrap_or_else(|error| panic!("restore {file}: {error}"));
    }
}

/// A live home as the restore set reads it.
pub struct LiveHome<'a>(pub &'a Path);

impl HomeFiles for LiveHome<'_> {
    fn paths(&self) -> Vec<String> {
        let mut paths = Vec::new();
        walk(self.0, self.0, &mut |_, relative| paths.push(relative.to_owned()));
        paths
    }

    fn first_line(&self, path: &str) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(self.0.join(path)).ok()?.read_to_end(&mut bytes).ok()?;
        bytes.split(|b| *b == b'\n').next().map(<[u8]>::to_vec)
    }
}

/// The home after one of a fixture's steps.
pub struct RecordedHome<'a> {
    fixture: &'a Fixture,
    step: usize,
}

impl Fixture {
    pub fn home(&self, step: usize) -> RecordedHome<'_> {
        RecordedHome { fixture: self, step }
    }

    fn before(&self, step: usize) -> Option<&BTreeMap<String, FileState>> {
        step.checked_sub(1).map(|earlier| &self.steps[earlier].home)
    }
}

impl HomeFiles for RecordedHome<'_> {
    fn paths(&self) -> Vec<String> {
        self.fixture.steps[self.step].home.keys().cloned().collect()
    }

    fn first_line(&self, path: &str) -> Option<Vec<u8>> {
        self.fixture.steps[..=self.step].iter().rev().find_map(|step| step.home.get(path)?.first_line.clone()).map(String::into_bytes)
    }
}

fn thread(id: &str) -> ThreadId {
    ThreadId::new(id).unwrap_or_else(|error| panic!("the harness reported {error}"))
}

/// Files that are new or changed in a step.
fn touched(fixture: &Fixture, step: usize) -> impl Iterator<Item = (&String, &FileState)> {
    let before = fixture.before(step);
    fixture.steps[step].home.iter().filter(move |(path, state)| !unchanged(before.and_then(|before| before.get(*path)), Some(state)))
}

fn unchanged(was: Option<&FileState>, now: Option<&FileState>) -> bool {
    was.map(|state| &state.sha256) == now.map(|state| &state.sha256)
}

fn transcripts<'a>(log: &dyn SessionLog, home: &'a BTreeMap<String, FileState>, owner: &ThreadId) -> Vec<&'a String> {
    home.keys().filter(|path| identify(log.files(), path) == Some((owner.clone(), LogRole::Transcript))).collect()
}

/// A thread's transcript is identified from its path as soon as it appears, as the thread the
/// harness reported for the step that started it.
pub fn check_early_identity(fixture: &Fixture, log: &dyn SessionLog) {
    let reported: BTreeSet<ThreadId> = fixture.steps.iter().map(|step| thread(&step.thread)).collect();
    for (index, step) in fixture.steps.iter().enumerate() {
        let before = fixture.before(index);
        let appeared: Vec<(ThreadId, LogRole)> = touched(fixture, index)
            .filter(|(path, _)| before.is_none_or(|before| !before.contains_key(*path)))
            .filter_map(|(path, _)| identify(log.files(), path))
            .collect();
        if matches!(step.kind, StepKind::Start | StepKind::Fork) {
            assert!(
                appeared.contains(&(thread(&step.thread), LogRole::Transcript)),
                "{:?} step on {} left no new transcript identified as its thread",
                step.kind,
                step.thread
            );
        }
        for (owner, _) in touched(fixture, index).filter_map(|(path, _)| identify(log.files(), path)) {
            assert!(
                reported.contains(&owner),
                "a file changed in the {:?} step is identified as {owner}, a thread the harness never reported",
                step.kind
            );
        }
    }
}

/// Whether a step only appended to its thread's transcripts: no new one, none rewritten, and
/// one grew.
fn appended(fixture: &Fixture, log: &dyn SessionLog, index: usize) -> bool {
    let step = &fixture.steps[index];
    let owner = thread(&step.thread);
    let before = fixture.before(index).expect("a step on an existing thread follows another");
    let earlier = transcripts(log, before, &owner);
    transcripts(log, &step.home, &owner) == earlier
        && earlier.iter().all(|path| step.home[*path].kept_sha256.as_ref() == Some(&before[*path].sha256))
        && earlier.iter().any(|path| step.home[*path].size > before[*path].size)
}

/// Resuming a thread appends to its transcript exactly when the declaration says so.
pub fn check_resume(fixture: &Fixture, log: &dyn SessionLog) {
    let resumes = indices(fixture, StepKind::Resume);
    assert!(!resumes.is_empty(), "the fixture records no resume");
    for index in resumes {
        assert_eq!(appended(fixture, log, index), log.traits().resume_appends, "resume of {}", fixture.steps[index].thread);
    }
}

/// Compaction appends to the transcript exactly when the declaration says so.
pub fn check_compaction(fixture: &Fixture, log: &dyn SessionLog) {
    let compactions = indices(fixture, StepKind::Compact);
    assert!(!compactions.is_empty(), "the fixture records no compaction");
    for index in compactions {
        assert_eq!(appended(fixture, log, index), log.traits().compaction_appends, "compaction of {}", fixture.steps[index].thread);
    }
}

/// A fork is a new thread whose transcript is its own; the parent's is untouched. Its restore set
/// holds the parent's transcript exactly when the fork references it.
pub fn check_fork(fixture: &Fixture, log: &dyn SessionLog) {
    let forks = indices(fixture, StepKind::Fork);
    assert!(!forks.is_empty(), "the fixture records no fork");
    for index in forks {
        let step = &fixture.steps[index];
        let (child, parent) = (thread(&step.thread), thread(step.parent.as_deref().expect("a fork names its parent")));
        assert_ne!(child, parent, "a fork is a new thread");
        let before = fixture.before(index).expect("a fork follows its parent's start");
        for path in transcripts(log, before, &parent) {
            assert!(unchanged(before.get(path), step.home.get(path)), "forking changed the parent's transcript {path}");
        }
        let restore = log.restore_set(&child, &fixture.home(index));
        let parents: BTreeSet<String> = transcripts(log, &step.home, &parent).into_iter().cloned().collect();
        match log.traits().fork {
            Fork::Copies => assert!(restore.is_disjoint(&parents), "a copying fork's restore set holds its parent's transcript"),
            Fork::References => assert!(!restore.is_disjoint(&parents), "a referencing fork's restore set lacks its parent's transcript"),
        }
    }
}

/// Each declared replacement is recorded: a revert writes a new transcript for the same thread
/// and leaves the old one as it was. A harness that declares none was never seen replacing one.
pub fn check_replacements(fixture: &Fixture, log: &dyn SessionLog) {
    let reverts = indices(fixture, StepKind::Revert);
    assert_eq!(
        log.traits().replacements.contains(&Replacement::NewFile),
        !reverts.is_empty(),
        "declared replacements differ from those recorded"
    );
    for index in reverts {
        let step = &fixture.steps[index];
        let owner = thread(&step.thread);
        let before = fixture.before(index).expect("a revert follows its thread's start");
        let earlier = transcripts(log, before, &owner);
        let now = transcripts(log, &step.home, &owner);
        assert!(now.len() > earlier.len(), "the revert wrote no new transcript for {owner}");
        for path in earlier {
            assert!(unchanged(before.get(path), step.home.get(path)), "the revert changed the old transcript {path}");
        }
    }
}

/// A sub-agent's files are sidecars of the thread that ran it.
pub fn check_sidecars(fixture: &Fixture, log: &dyn SessionLog) {
    let runs = indices(fixture, StepKind::Subagent);
    assert!(!runs.is_empty(), "the fixture records no sub-agent");
    for index in runs {
        let owner = thread(&fixture.steps[index].thread);
        let sidecars: Vec<&String> = touched(fixture, index)
            .filter(|(path, _)| identify(log.files(), path) == Some((owner.clone(), LogRole::Sidecar)))
            .map(|(path, _)| path)
            .collect();
        assert!(!sidecars.is_empty(), "the sub-agent run left no sidecar of {owner}");
    }
}

/// Every log file ends its last line between steps, so a chunk cut at the last newline holds
/// everything written.
pub fn check_whole_lines(fixture: &Fixture, log: &dyn SessionLog) {
    for step in &fixture.steps {
        for (path, state) in &step.home {
            if identify(log.files(), path).is_some() {
                assert!(state.ends_with_newline, "{path} ends in an unfinished line after the {:?} step", step.kind);
            }
        }
    }
}

/// The restore set of each recorded restore is what was copied, and the harness resumed from it
/// alone with the thread's history.
pub fn check_restores(fixture: &Fixture, log: &dyn SessionLog) {
    assert!(!fixture.restores.is_empty(), "the fixture records no restore");
    let last = fixture.steps.len() - 1;
    for restore in &fixture.restores {
        assert_eq!(log.restore_set(&thread(&restore.thread), &fixture.home(last)), restore.files, "restore set of {}", restore.thread);
        assert!(restore.recalled, "the harness resumed {} from its restore set without its history", restore.thread);
    }
}

fn indices(fixture: &Fixture, kind: StepKind) -> Vec<usize> {
    fixture.steps.iter().enumerate().filter(|(_, step)| step.kind == kind).map(|(index, _)| index).collect()
}
