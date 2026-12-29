//! Copies of a store's file: whole and consistent whoever has it open, and private to this account.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};

use super::{beside, io_error, look::reader, parent, private, statement::error};
use crate::{Error, Store};

/// Where the copy made before an upgrade of the store at `path` is kept.
pub fn upgrade_copy(path: &Path) -> PathBuf {
    beside(path, ".before-upgrade")
}

/// Copies the store at `from` to `to`, which must not exist. It can be open, here or in another
/// process: the copy is what was committed when it began.
pub fn copy(from: &Path, to: &Path) -> Result<(), Error> {
    if to.exists() {
        let source = io::Error::from(io::ErrorKind::AlreadyExists);
        return Err(io_error("copy to", to)(source));
    }
    copy_over(&reader(from)?, to)
}

/// Copies what `from` reads to `to`, in place of anything there, once all of it is on disk.
fn copy_over(from: &Connection, to: &Path) -> Result<(), Error> {
    let partial = beside(to, ".partial");
    let copied = write_copy(from, &partial).and_then(|()| {
        fs::rename(&partial, to).map_err(io_error("name the copy", to))?;
        private::flush_directory(parent(to)).map_err(io_error("flush", parent(to)))
    });
    if copied.is_err() {
        let _ = fs::remove_file(&partial);
    }
    copied
}

fn write_copy(from: &Connection, partial: &Path) -> Result<(), Error> {
    match fs::remove_file(partial) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => return Err(io_error("remove", partial)(source)),
        _ => {}
    }
    let file = private::create_file(partial).map_err(|source| match source.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Error::Full(source.to_string()),
        _ => io_error("create", partial)(source),
    })?;
    {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut to = Connection::open_with_flags(partial, flags).map_err(error)?;
        let backup = Backup::new(from, &mut to).map_err(error)?;
        // All of it in one step, which waits for another process as a read does.
        match backup.step(-1).map_err(error)? {
            StepResult::Done => {}
            _ => return Err(Error::Busy("another process has the store to itself".into())),
        }
    }
    file.sync_all().map_err(io_error("flush", partial))
}

/// Copies the store before it is upgraded, over the copy of any earlier upgrade. Called with other
/// processes kept from writing.
pub(super) fn before_upgrade(path: &Path, store: &Store, from: u32) -> Result<(), Error> {
    copy_over(&reader(path)?, &upgrade_copy(path)).map_err(|error| match error {
        Error::Full(_) => {
            let bytes = fs::metadata(path).map_or(0, |file| file.len());
            Error::NoRoomToUpgrade { store: store.name, bytes, from, to: store.version }
        }
        error => error,
    })
}

/// The copy an upgrade left, removed when this is dropped once it is old enough.
#[derive(Debug)]
pub(super) struct UpgradeCopy {
    path: PathBuf,
    until: SystemTime,
}

impl UpgradeCopy {
    /// The one beside the store at `path`, if there is one that is not yet old.
    pub(super) fn kept(path: &Path, keep: Duration) -> Option<Self> {
        let path = upgrade_copy(path);
        let made = fs::metadata(&path).and_then(|copy| copy.modified()).ok()?;
        let copy = Self { path, until: made.checked_add(keep)? };
        (!copy.is_old()).then_some(copy)
    }

    pub(super) fn is_old(&self) -> bool {
        SystemTime::now() >= self.until
    }
}

impl Drop for UpgradeCopy {
    fn drop(&mut self) {
        if self.is_old()
            && let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, copy = %self.path.display(), "removing the copy made before a SQLite store's upgrade");
        }
    }
}
