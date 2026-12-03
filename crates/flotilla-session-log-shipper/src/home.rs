//! A byte source over a harness home the host can read: a mounted vessel home, or a home on the
//! host itself.

use std::{
    fs, io,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use async_trait::async_trait;
use flotilla_agent_connector::{identify, LogFilePattern, LogRole, ThreadId};

use crate::source::{ByteSource, SourceFile};

/// One thread's transcript under a harness home on this host, found by the connector's
/// declared log files, searched each time it is asked, so a newer transcript (the one a Codex
/// revert starts) is current as soon as it is written. The search reads only the declared trees.
pub struct HomeTail(Arc<Home>);

struct Home {
    home: PathBuf,
    files: &'static [LogFilePattern],
    thread: ThreadId,
}

impl HomeTail {
    pub fn new(home: impl Into<PathBuf>, files: &'static [LogFilePattern], thread: ThreadId) -> Self {
        Self(Arc::new(Home { home: home.into(), files, thread }))
    }
}

impl Home {
    /// The thread's transcripts under the home, written last first.
    fn search(&self) -> io::Result<Vec<(SystemTime, String)>> {
        let depth = self.files.iter().map(|file| file.pattern.split('/').count()).max().unwrap_or(0);
        let tops: Vec<&str> = self.files.iter().filter_map(|file| file.pattern.split('/').next()).collect();
        let mut found = Vec::new();
        let mut pending = vec![(self.home.clone(), String::new(), 0)];
        while let Some((directory, relative, level)) = pending.pop() {
            let entries = match fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                let path = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    // Only the trees a declared file can be in, as deep as one can be.
                    let declared = level > 0 || tops.iter().any(|top| top.contains(['*', '?', '{']) || *top == name);
                    if declared && level + 1 < depth {
                        pending.push((entry.path(), path, level + 1));
                    }
                } else if kind.is_file()
                    && identify(self.files, &path).is_some_and(|(thread, role)| thread == self.thread && role == LogRole::Transcript)
                {
                    found.push((entry.metadata()?.modified()?, path));
                }
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        Ok(found)
    }

    /// The transcript written last, as it is now.
    fn transcript_now(&self) -> io::Result<Option<SourceFile>> {
        for (_, path) in self.search()? {
            match fs::metadata(self.home.join(&path)) {
                Ok(metadata) => return Ok(Some(SourceFile { path, len: metadata.len() })),
                // Gone since the search: the next one is current.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

fn read_range(path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::with_capacity(len.min(1 << 20));
    file.take(len as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[async_trait]
impl ByteSource for HomeTail {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        let home = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || home.transcript_now()).await?
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let path = self.0.home.join(&file.path);
        tokio::task::spawn_blocking(move || read_range(&path, offset, len)).await?
    }
}
