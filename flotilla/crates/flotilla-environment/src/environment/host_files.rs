//! A host-direct vessel's files, listed and followed in this process: the vessel is the host
//! the daemon runs on, and its files are the daemon user's own. Following has the semantics of
//! drydock's vessel agent ([`super::FileFollow`]): from an offset, then each append, ending once
//! the path names another file or nothing, or the file shrinks below what was sent.

#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::{
    fs::{File, Metadata},
    io,
    os::unix::fs::{FileExt, MetadataExt},
    path::Path,
    sync::Arc,
    time::Duration,
};

use flotilla_provider_runtime::carry;

#[cfg(target_os = "linux")]
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
#[cfg(target_os = "linux")]
use tokio::io::{unix::AsyncFd, Interest};

use super::{DirEntry, EntryKind, FileFollow};

/// How often a followed file is looked at again once its appends are read, where this host tells
/// of no change to it, as drydock's agent does.
const FOLLOW_POLL: Duration = Duration::from_millis(100);

/// The most bytes one item of a follow carries.
const FOLLOW_CHUNK: usize = 256 * 1024;

/// The entries of the directory at `path`, never following a final symbolic link, or `None`
/// when nothing is there.
pub(super) async fn list_dir(path: &Path) -> Result<Option<Vec<DirEntry>>, String> {
    let directory = path.to_owned();
    tokio::task::spawn_blocking(carry(move || listed(&directory)))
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
        entries.push(described(item.file_name().to_string_lossy().into_owned(), &metadata));
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Some(entries))
}

fn described(name: String, metadata: &Metadata) -> DirEntry {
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
    let modified_ns = i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec());
    DirEntry { name, kind, size: metadata.len(), modified_ns }
}

/// What is at `path`, never following a final symbolic link, or `None` when nothing is.
pub(super) async fn entry(path: &Path) -> io::Result<Option<DirEntry>> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => Ok(Some(described(name, &metadata))),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Follow the regular file at `path` from `start`, at most its length.
pub(super) async fn follow_file(path: &Path, start: u64) -> Result<FileFollow, String> {
    let failed = |error: io::Error| format!("follow {}: {error}", path.display());
    let opening = path.to_owned();
    let opened = tokio::task::spawn_blocking(carry(move || {
        let file = File::open(&opening)?;
        let metadata = file.metadata()?;
        // Made before the first look, so no change falls between them.
        let watch = Watch::of(&opening).inspect_err(|error| tracing::debug!(path = %opening.display(), %error, "followed by polling")).ok();
        Ok((file, metadata, watch))
    }));
    let (file, opened, watch) = opened.await.map_err(io::Error::other).flatten().map_err(failed)?;
    if !opened.is_file() {
        return Err(format!("follow {}: not a regular file", path.display()));
    }
    if start > opened.len() {
        return Err(format!("follow {}: {start} is past its end at {}", path.display(), opened.len()));
    }
    let followed = Followed { file: Arc::new(file), identity: (opened.dev(), opened.ino()), path: path.into(), sent: start, watch };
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
    file: Arc<File>,
    /// The file's device and inode when it was opened: its path naming another is its end.
    identity: (u64, u64),
    path: Arc<Path>,
    sent: u64,
    /// None where this host refuses to watch it.
    watch: Option<Watch>,
}

/// Tells of each change to a file and to the names beside it. Read on the runtime's own reactor, so
/// a paused clock never passes a change that is already there.
#[cfg(target_os = "linux")]
struct Watch(AsyncFd<OwnedFd>);

#[cfg(target_os = "linux")]
impl Watch {
    /// Blocking.
    fn of(path: &Path) -> io::Result<Self> {
        let told = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        // ATTRIB tells of the file's name taken from it, by a removal or another renamed over it.
        inotify::add_watch(&told, path, WatchFlags::MODIFY | WatchFlags::ATTRIB | WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF)?;
        // For the path naming another file.
        if let Some(directory) = path.parent() {
            let names = WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::MOVED_FROM | WatchFlags::DELETE | WatchFlags::MOVE_SELF;
            inotify::add_watch(&told, directory, names)?;
        }
        // Deprecated for descriptors a caller might close early; the AsyncFd owns this one.
        #[allow(deprecated)]
        Ok(Self(AsyncFd::with_interest(told, Interest::READABLE)?))
    }

    /// Waits until something changed since this was made, or since it last said so.
    async fn changed(&self) -> io::Result<()> {
        let mut events = [0u8; 4096];
        loop {
            let mut ready = self.0.readable().await?;
            if let Ok(read) = ready.try_io(|told| Ok(rustix::io::read(told, &mut events)?)) {
                return read.map(drop);
            }
        }
    }
}

/// Tells of each change to a file and to the names beside it.
#[cfg(not(target_os = "linux"))]
struct Watch {
    told: Arc<tokio::sync::Notify>,
    _watcher: notify::RecommendedWatcher,
}

#[cfg(not(target_os = "linux"))]
impl Watch {
    /// Blocking.
    fn of(path: &Path) -> notify::Result<Self> {
        use notify::{RecursiveMode, Watcher};
        let told = Arc::new(tokio::sync::Notify::new());
        let tell = Arc::clone(&told);
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if !event.is_ok_and(|event| event.kind.is_access()) {
                tell.notify_one();
            }
        })?;
        watcher.watch(path, RecursiveMode::NonRecursive)?;
        // For the path naming another file.
        if let Some(directory) = path.parent() {
            watcher.watch(directory, RecursiveMode::NonRecursive)?;
        }
        Ok(Self { told, _watcher: watcher })
    }

    /// Waits until something changed since this was made, or since it last said so.
    async fn changed(&self) -> io::Result<()> {
        self.told.notified().await;
        Ok(())
    }
}

/// What one look at a followed file finds.
enum Look {
    Appended(Vec<u8>),
    /// Nothing more yet.
    CaughtUp,
    Ended,
}

impl Followed {
    /// The next bytes appended, once there are any; none once the file has ended. A buffer is made
    /// only for bytes that are there, and of their size, so a follow that waits holds none.
    async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let (file, path, identity, sent) = (Arc::clone(&self.file), Arc::clone(&self.path), self.identity, self.sent);
            let look = tokio::task::spawn_blocking(carry(move || look(&file, &path, identity, sent))).await.map_err(io::Error::other)??;
            match look {
                Look::Appended(bytes) => {
                    self.sent += bytes.len() as u64;
                    return Ok(Some(bytes));
                }
                Look::CaughtUp => match &self.watch {
                    Some(watch) => watch.changed().await?,
                    None => tokio::time::sleep(FOLLOW_POLL).await,
                },
                Look::Ended => return Ok(None),
            }
        }
    }
}

fn look(file: &File, path: &Path, identity: (u64, u64), sent: u64) -> io::Result<Look> {
    // Looked at before the length, so bytes written before a replacement are still sent.
    let same = std::fs::metadata(path).is_ok_and(|now| (now.dev(), now.ino()) == identity);
    let Ok(len) = file.metadata().map(|now| now.len()) else { return Ok(Look::Ended) };
    if len <= sent {
        return Ok(if same && len == sent { Look::CaughtUp } else { Look::Ended });
    }
    let bytes = read_at(file, sent, usize::try_from(len - sent).unwrap_or(usize::MAX).min(FOLLOW_CHUNK))?;
    // None where the file was cut short since, which the next look finds.
    Ok(if bytes.is_empty() { Look::CaughtUp } else { Look::Appended(bytes) })
}

/// Up to `len` bytes of `file` from `start`, fewer only where it ends.
fn read_at(file: &File, start: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; len];
    let mut read = 0;
    while read < len {
        match file.read_at(&mut bytes[read..], start + read as u64) {
            Ok(0) => break,
            Ok(more) => read += more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(read);
    bytes.shrink_to_fit();
    Ok(bytes)
}

/// Up to `len` bytes of the regular file at `path` from `start`, fewer only where it ends.
pub(super) async fn read_range(path: &Path, start: u64, len: usize) -> Result<Vec<u8>, String> {
    let opened = path.to_owned();
    let read = tokio::task::spawn_blocking(carry(move || {
        let file = File::open(opened)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        read_at(&file, start, usize::try_from(metadata.len().saturating_sub(start)).unwrap_or(usize::MAX).min(len))
    }));
    read.await.map_err(io::Error::other).flatten().map_err(|error| format!("read {}: {error}", path.display()))
}
