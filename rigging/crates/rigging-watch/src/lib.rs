//! Tells of changes to the files and directories it is asked to watch.
//!
//! [`Watcher::watch`] is for one file, or the names in one directory; [`Watcher::watch_below`] for a
//! directory and everything below it. Neither takes a path that is not there: watch the nearest
//! directory above it, and watch again once told of a name on the way. A watch ends with what it
//! was on: after a name is told of, whatever has that name now is watched by watching it again.

use std::{
    io,
    path::{Path, PathBuf},
};

use notify::{EventKind, event::ModifyKind};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(not(target_os = "macos"))]
mod system;

/// One change. Reading a file is none, and is never told of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// What this path names came, went or was replaced.
    Name(PathBuf),
    /// What is at this path was written to, or its attributes changed.
    Content(PathBuf),
    /// Changes that could not be told of may have been made to anything watched.
    Missed,
}

/// Watches until dropped.
pub struct Watcher(system::Watcher);

impl Watcher {
    /// Calls `tell` with each change to what this watches, on a thread of its own.
    pub fn new(tell: impl Fn(Told) + Send + Sync + 'static) -> io::Result<Self> {
        system::Watcher::new(tell).map(Self)
    }

    /// Watches the file at `path`, or the names in the directory there. A file's every write is told
    /// of as it is made. A write to a file in a watched directory may not be: watch the file too.
    /// Nothing below the directory's own entries is told of. Watching a path again is watching what
    /// it names now.
    pub fn watch(&mut self, path: &Path) -> io::Result<()> {
        self.0.watch(path)
    }

    /// Watches what is at `path` and everything below it. A write to a file below it may be told of
    /// only once the writer closes the file, and a socket being bound there not at all.
    pub fn watch_below(&mut self, path: &Path) -> io::Result<()> {
        self.0.watch_below(path)
    }

    /// Stops watching `path`, if it is watched.
    pub fn unwatch(&mut self, path: &Path) {
        self.0.unwatch(path);
    }
}

/// Tells of one of `notify`'s events.
fn told(event: notify::Result<notify::Event>, tell: &impl Fn(Told)) {
    let event = match event {
        Ok(event) if !event.need_rescan() => event,
        _ => return tell(Told::Missed),
    };
    let change = match event.kind {
        EventKind::Access(_) => return,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => Told::Content,
        _ => Told::Name,
    };
    for path in event.paths {
        tell(change(path));
    }
}
