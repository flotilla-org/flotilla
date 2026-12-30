//! A byte source over a harness home in a vessel, read through the vessel's agent: the thread's
//! transcript is found by the connector's declared log files, and its bytes come by following it.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use flotilla_agent_connector::{identify, LogFilePattern, LogRole, ThreadId};
use futures::{stream::BoxStream, StreamExt};
use tokio::sync::Mutex;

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

/// The files of a vessel, as its agent lists and follows them.
#[async_trait]
pub trait VesselFiles: Send + Sync {
    /// The entries of the directory at `path`, or none while nothing is there.
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>>;
    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed>;
    /// The file at `path` whole, or none while nothing is there; an error where it is larger than
    /// `limit` bytes.
    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>>;
}

/// One thread's transcript under a harness home in a vessel. The declared trees are searched for it
/// until it is found; each look then lists only the directory it is in, which tells its length. They
/// are searched again on a sign that the thread moved to another file:
///
/// - Codex moves a thread when it is reverted: it writes a new rollout, under the day it is reverted
///   on, and never writes the old one again. One of the same day is in the directory listed, and is
///   current as soon as it is written. One of another day is looked for once the session acts
///   ([`ByteSource::acted`]): the hook that tells of a turn follows the turn's first line, and a turn's
///   end tells again.
/// - Claude Code never moves a thread: a resume appends to the file, wherever it is started. It is
///   looked for at the same times, and finds the same file.
/// - Either's file that is no longer where it was is searched for at that look.
///
/// The bytes come from one follow of the file, opened where the stream first reads it.
pub struct Follow {
    files: Arc<dyn VesselFiles>,
    home: PathBuf,
    patterns: &'static [LogFilePattern],
    thread: ThreadId,
    found: StdMutex<Found>,
    following: Mutex<Option<Following>>,
}

/// Where the transcript was found.
#[derive(Default)]
struct Found {
    /// Its path under the home; none until a search finds it, and from when the session acts until the
    /// next does.
    path: Option<String>,
    /// How often the session acted, so what was found by a look it acted during is searched for again.
    acted: u64,
}

/// The open follow and the bytes it has sent that a read may still want: from where the stream
/// ends.
struct Following {
    path: String,
    /// Where in the file `bytes` starts.
    base: u64,
    bytes: Vec<u8>,
    follow: Followed,
}

impl Follow {
    pub fn new(files: Arc<dyn VesselFiles>, home: impl Into<PathBuf>, patterns: &'static [LogFilePattern], thread: ThreadId) -> Self {
        Self { files, home: home.into(), patterns, thread, found: StdMutex::default(), following: Mutex::new(None) }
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
        let (directory, name) = found.rsplit_once('/').unwrap_or(("", found));
        let Some(entries) = self.files.list(&self.home.join(directory)).await? else { return Ok(None) };
        let files = || entries.iter().filter(|entry| entry.kind == ListedKind::File);
        if !files().any(|entry| entry.name == name) {
            return Ok(None);
        }
        let mut path = found.to_owned();
        let of_thread = files().filter_map(|entry| {
            path.truncate(found.len() - name.len());
            path.push_str(&entry.name);
            let (thread, role) = identify(self.patterns, &path)?;
            let transcript = role == LogRole::Transcript && thread == self.thread;
            transcript.then(|| (entry.modified_ns, SourceFile { path: path.clone(), len: entry.size }))
        });
        Ok(newest(of_thread))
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
impl ByteSource for Follow {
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

    /// The bytes come from the open follow; a read before them or of another file opens a follow
    /// at `offset`. A follow that ends before the read has its bytes fails the read and is let
    /// go, so the next read opens the file as it is now rather than join one file's bytes to
    /// another's.
    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let want = usize::try_from(file.len.saturating_sub(offset)).unwrap_or(usize::MAX).min(len);
        if want == 0 {
            return Ok(Vec::new());
        }
        let mut following = self.following.lock().await;
        let open = match following.take() {
            Some(open) if open.path == file.path && open.base <= offset => open,
            _ => {
                let follow = self.files.follow(&self.home.join(&file.path), offset).await?;
                Following { path: file.path.clone(), base: offset, bytes: Vec::new(), follow }
            }
        };
        let open = following.insert(open);
        let skip = usize::try_from(offset - open.base).unwrap_or(usize::MAX);
        while open.bytes.len() < skip.saturating_add(want) {
            let failed = match open.follow.next().await {
                Some(Ok(bytes)) => {
                    open.bytes.extend_from_slice(&bytes);
                    continue;
                }
                Some(Err(error)) => error,
                None => io::Error::other(format!("{} changed while it was followed", file.path)),
            };
            *following = None;
            return Err(failed);
        }
        let bytes = &open.bytes[skip..];
        Ok(bytes[..bytes.len().min(len)].to_vec())
    }

    async fn release(&self, file: &SourceFile, offset: u64) {
        if let Some(open) = self.following.lock().await.as_mut().filter(|open| open.path == file.path && open.base < offset) {
            let released = usize::try_from(offset - open.base).unwrap_or(usize::MAX).min(open.bytes.len());
            open.bytes.drain(..released);
            open.base += released as u64;
        }
    }
}
