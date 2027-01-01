//! A byte source over a harness home in a vessel, read through the vessel's agent: the thread's
//! transcript is found by the connector's declared log files, and read a part at a time.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use flotilla_agent_connector::{identify, LogFilePattern, LogRole, ThreadId};
use futures::{
    future::{try_join, try_join_all},
    stream::BoxStream,
};

use crate::source::{ByteSource, SourceFile};

/// A followed file's bytes, from an offset, then each append as it lands. It ends once its path
/// names another file or nothing, or the file shrinks below what was sent.
pub type Followed = BoxStream<'static, io::Result<Vec<u8>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListedKind {
    File,
    Directory,
    Other,
}

/// One entry of a listed directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub kind: ListedKind,
    pub size: u64,
    pub modified_ns: i128,
}

/// The files of a vessel, as its agent lists, reads and follows them.
#[async_trait]
pub trait VesselFiles: Send + Sync {
    /// The entries of the directory at `path`, or none while nothing is there.
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>>;
    /// What is at `path`, never following a final link, or none while nothing is there. A directory's
    /// `modified_ns` changes with the names in it.
    async fn entry(&self, path: &Path) -> io::Result<Option<Listed>>;
    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed>;
    /// Up to `len` bytes of the file at `path` from `offset`, fewer only where it ends.
    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    /// The file at `path` whole, or none while nothing is there; an error where it is larger than
    /// `limit` bytes.
    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>>;
}

/// How long a directory's modification time has stood before a listing of it is relied on until that
/// changes: longer than the clock such times are taken from takes to move on.
const STOOD: Duration = Duration::from_millis(100);

/// One thread's transcript under a harness home in a vessel. The declared trees are searched for it
/// until it is found; each look then asks after the directory it is in and the thread's transcripts there,
/// and lists that directory only where it has changed. The trees are searched again on a sign that the
/// thread moved to another file:
///
/// - Codex moves a thread when it is reverted: it writes a new rollout, under the day it is reverted
///   on, and never writes the old one again. One of the same day changes the directory, and is
///   current as soon as it is written. One of another day is looked for once the session acts
///   ([`ByteSource::acted`]): the hook that tells of a turn follows the turn's first line, and a turn's
///   end tells again.
/// - Claude Code never moves a thread: a resume appends to the file, wherever it is started. It is
///   looked for at the same times, and finds the same file.
/// - Either's file that is no longer where it was is searched for at that look.
///
/// Its bytes are read a part at a time, as they are shipped. What following it tells of an append is
/// that there is one: nothing of it is held here meanwhile.
pub struct VesselTranscript {
    files: Arc<dyn VesselFiles>,
    home: PathBuf,
    patterns: &'static [LogFilePattern],
    thread: ThreadId,
    found: Mutex<Found>,
}

/// Where the transcript was found.
#[derive(Default)]
struct Found {
    /// Its path under the home; none until a search finds it, and from when the session acts until the
    /// next does.
    path: Option<String>,
    /// How often the session acted, so what was found by a look it acted during is searched for again.
    acted: u64,
    /// The directory last looked in.
    beside: Option<Beside>,
}

/// A directory a transcript was found in, as it was last listed.
#[derive(Clone)]
struct Beside {
    /// Its path under the home.
    directory: String,
    modified_ns: i128,
    /// When it was first seen with that modification time.
    since: Instant,
    /// Whether it was listed once that time had stood, so that a name added after changes it.
    settled: bool,
    /// The thread's transcripts in it, by their paths under the home.
    transcripts: Vec<String>,
}

impl VesselTranscript {
    pub fn new(files: Arc<dyn VesselFiles>, home: impl Into<PathBuf>, patterns: &'static [LogFilePattern], thread: ThreadId) -> Self {
        Self { files, home: home.into(), patterns, thread, found: Mutex::default() }
    }

    /// The thread's transcript written last. The home is there before its harness names a thread, so
    /// a home that is not is an error, not a transcript yet to come.
    async fn search(&self) -> io::Result<Option<SourceFile>> {
        let Some(files) = transcripts(self.files.as_ref(), &self.home, self.patterns).await? else {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist", self.home.display())));
        };
        let of_thread = files.into_iter().filter(|(thread, _, _)| *thread == self.thread);
        Ok(newest(of_thread.map(|(_, modified, file)| (modified, file))))
    }

    /// The thread's transcript written last in the directory that held it at `found`; none where that is
    /// no longer there.
    async fn beside(&self, found: &str) -> io::Result<Option<SourceFile>> {
        let (directory, _) = found.rsplit_once('/').unwrap_or(("", found));
        let path = self.home.join(directory);
        let known = self.found().beside.clone().filter(|known| known.directory == directory);
        let transcripts = known.iter().filter(|known| known.settled).flat_map(|known| &known.transcripts);
        let entries = try_join_all(transcripts.map(|path| async move { Ok((path, self.files.entry(&self.home.join(path)).await?)) }));
        let (now, entries) = try_join(self.files.entry(&path), entries).await?;
        // A link's own time says nothing of the directory it names.
        let modified_ns = now.filter(|now| now.kind == ListedKind::Directory).map(|now| now.modified_ns);
        if known.as_ref().is_some_and(|known| known.settled && modified_ns == Some(known.modified_ns)) {
            let entries =
                entries.into_iter().map(|(path, entry)| Some((path.clone(), entry.filter(|entry| entry.kind == ListedKind::File)?)));
            if let Some(files) = entries.collect::<Option<Vec<_>>>() {
                return Ok(newest(files.into_iter().map(|(path, entry)| (entry.modified_ns, SourceFile { path, len: entry.size }))));
            }
        }
        let since = known.filter(|known| modified_ns == Some(known.modified_ns)).map_or_else(Instant::now, |known| known.since);
        let settled = since.elapsed() >= STOOD;
        let files = self.list(directory).await?.filter(|files| files.iter().any(|(_, file)| file.path == found));
        self.found().beside = files.as_ref().zip(modified_ns).map(|(files, modified_ns)| Beside {
            directory: directory.to_owned(),
            modified_ns,
            since,
            settled,
            transcripts: files.iter().map(|(_, file)| file.path.clone()).collect(),
        });
        Ok(files.and_then(|files| newest(files.into_iter())))
    }

    /// The thread's transcripts in `directory`, each with when it was written; none while that is not there.
    async fn list(&self, directory: &str) -> io::Result<Option<Vec<(i128, SourceFile)>>> {
        let Some(entries) = self.files.list(&self.home.join(directory)).await? else { return Ok(None) };
        let mut path = if directory.is_empty() { String::new() } else { format!("{directory}/") };
        let within = path.len();
        let of_thread = entries.iter().filter(|entry| entry.kind == ListedKind::File).filter_map(|entry| {
            path.truncate(within);
            path.push_str(&entry.name);
            let (thread, role) = identify(self.patterns, &path)?;
            let transcript = role == LogRole::Transcript && thread == self.thread;
            transcript.then(|| (entry.modified_ns, SourceFile { path: path.clone(), len: entry.size }))
        });
        Ok(Some(of_thread.collect()))
    }

    fn found(&self) -> MutexGuard<'_, Found> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The file written last, of those written at once the last by name.
fn newest(files: impl Iterator<Item = (i128, SourceFile)>) -> Option<SourceFile> {
    files.max_by(|(one, a), (other, b)| (one, &a.path).cmp(&(other, &b.path))).map(|(_, file)| file)
}

/// Every transcript under `home` now, with its thread and when it was written, from a listing of
/// the trees `patterns` declares, as deep as a declared file can be; none while there is no home.
pub async fn transcripts(
    files: &dyn VesselFiles,
    home: &Path,
    patterns: &[LogFilePattern],
) -> io::Result<Option<Vec<(ThreadId, i128, SourceFile)>>> {
    let depth = patterns.iter().map(|file| file.pattern.split('/').count()).max().unwrap_or(0);
    let tops: Vec<&str> = patterns.iter().filter_map(|file| file.pattern.split('/').next()).collect();
    let mut found = Vec::new();
    let mut pending = vec![(String::new(), 0)];
    while let Some((relative, level)) = pending.pop() {
        let Some(entries) = files.list(&home.join(&relative)).await? else {
            if relative.is_empty() {
                return Ok(None);
            }
            continue;
        };
        for entry in entries {
            let path = if relative.is_empty() { entry.name.clone() } else { format!("{relative}/{}", entry.name) };
            match entry.kind {
                ListedKind::Directory => {
                    let declared = level > 0 || tops.iter().any(|top| top.contains(['*', '?', '{']) || *top == entry.name);
                    if declared && level + 1 < depth {
                        pending.push((path, level + 1));
                    }
                }
                ListedKind::File => {
                    if let Some((thread, LogRole::Transcript)) = identify(patterns, &path) {
                        found.push((thread, entry.modified_ns, SourceFile { path, len: entry.size }));
                    }
                }
                ListedKind::Other => {}
            }
        }
    }
    Ok(Some(found))
}

#[async_trait]
impl ByteSource for VesselTranscript {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        let (found, acted) = {
            let found = self.found();
            (found.path.clone(), found.acted)
        };
        let beside = match &found {
            Some(path) => self.beside(path).await?,
            None => None,
        };
        let file = match beside {
            Some(file) => Some(file),
            None => self.search().await?,
        };
        let mut found = self.found();
        if found.acted == acted {
            found.path = file.as_ref().map(|file| file.path.clone());
        }
        Ok(file)
    }

    fn acted(&self) {
        let mut found = self.found();
        found.path = None;
        found.acted += 1;
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let want = usize::try_from(file.len.saturating_sub(offset)).unwrap_or(usize::MAX).min(len);
        if want == 0 {
            return Ok(Vec::new());
        }
        let bytes = self.files.read_range(&self.home.join(&file.path), offset, want).await?;
        match bytes.len() == want {
            true => Ok(bytes),
            false => Err(io::Error::other(format!("{} changed while it was read", file.path))),
        }
    }

    async fn follow(&self, file: &SourceFile) -> io::Result<Followed> {
        self.files.follow(&self.home.join(&file.path), file.len).await
    }
}
