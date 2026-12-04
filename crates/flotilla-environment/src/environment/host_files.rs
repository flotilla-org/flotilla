//! A host-direct vessel's files, listed and followed in this process: the vessel is the host
//! the daemon runs on, and its files are the daemon user's own. Following has the semantics of
//! drydock's vessel agent ([`super::FileFollow`]): from an offset, then each append, ending once
//! the path names another file or nothing, or the file shrinks below what was sent.

use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::{DirEntry, EntryKind, FileFollow};

/// How often a followed file is looked at again once its appends are read, as drydock's agent
/// does: polling works alike on every platform.
const FOLLOW_POLL: Duration = Duration::from_millis(100);

/// The most bytes one item of a follow carries.
const FOLLOW_CHUNK: usize = 256 * 1024;

/// The entries of the directory at `path`, never following a final symbolic link, or `None`
/// when nothing is there.
pub(super) async fn list_dir(path: &Path) -> Result<Option<Vec<DirEntry>>, String> {
    let directory = path.to_owned();
    tokio::task::spawn_blocking(move || listed(&directory))
        .await
        .map_err(|error| format!("list {}: {error}", path.display()))?
        .map_err(|error| format!("list {}: {error}", path.display()))
}

fn listed(path: &Path) -> io::Result<Option<Vec<DirEntry>>> {
    let items = match std::fs::read_dir(path) {
        Ok(items) => items,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut entries = Vec::new();
    for item in items {
        let item = item?;
        // An entry removed while listing is simply not listed.
        let Ok(metadata) = std::fs::symlink_metadata(item.path()) else { continue };
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Directory
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        entries.push(DirEntry {
            name: item.file_name().to_string_lossy().into_owned(),
            kind,
            size: metadata.len(),
            modified_ns: i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec()),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Some(entries))
}

/// Follow the regular file at `path` from `start`, at most its length.
pub(super) async fn follow_file(path: &Path, start: u64) -> Result<FileFollow, String> {
    let failed = |error: io::Error| format!("follow {}: {error}", path.display());
    let mut file = tokio::fs::File::open(path).await.map_err(failed)?;
    let opened = file.metadata().await.map_err(failed)?;
    if !opened.is_file() {
        return Err(format!("follow {}: not a regular file", path.display()));
    }
    if start > opened.len() {
        return Err(format!("follow {}: {start} is past its end at {}", path.display(), opened.len()));
    }
    file.seek(io::SeekFrom::Start(start)).await.map_err(failed)?;
    let followed = Followed { file, identity: (opened.dev(), opened.ino()), path: path.to_owned(), sent: start };
    Ok(Box::pin(futures::stream::unfold(Some(followed), |followed| async move {
        let mut followed = followed?;
        match followed.next().await {
            Ok(Some(bytes)) => Some((Ok(bytes), Some(followed))),
            Ok(None) => None,
            Err(error) => Some((Err(error), None)),
        }
    })))
}

struct Followed {
    file: tokio::fs::File,
    /// The file's device and inode when it was opened: its path naming another is its end.
    identity: (u64, u64),
    path: PathBuf,
    sent: u64,
}

impl Followed {
    /// The next bytes appended, once there are any; none once the file has ended.
    async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut buffer = vec![0; FOLLOW_CHUNK];
        loop {
            // Looked at before reading, so bytes written before a replacement or truncation are
            // still sent.
            let same = tokio::fs::metadata(&self.path).await.is_ok_and(|now| (now.dev(), now.ino()) == self.identity);
            let shrunk = !self.file.metadata().await.is_ok_and(|now| now.len() >= self.sent);
            match self.file.read(&mut buffer).await? {
                0 if !same || shrunk => return Ok(None),
                0 => tokio::time::sleep(FOLLOW_POLL).await,
                read => {
                    self.sent += read as u64;
                    buffer.truncate(read);
                    return Ok(Some(buffer));
                }
            }
        }
    }
}
