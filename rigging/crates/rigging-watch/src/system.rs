//! `notify`'s own choice of what this system offers.

use std::{io, path::Path};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _, event::ModifyKind};

use crate::Told;

pub(crate) struct Watcher(RecommendedWatcher);

impl Watcher {
    pub(crate) fn new(tell: impl Fn(Told) + Send + Sync + 'static) -> io::Result<Self> {
        notify::recommended_watcher(move |event| told(event, &tell)).map(Self).map_err(io::Error::other)
    }

    pub(crate) fn watch(&mut self, path: &Path) -> io::Result<()> {
        self.begin(path, RecursiveMode::NonRecursive)
    }

    pub(crate) fn watch_below(&mut self, path: &Path) -> io::Result<()> {
        self.begin(path, RecursiveMode::Recursive)
    }

    fn begin(&mut self, path: &Path, mode: RecursiveMode) -> io::Result<()> {
        // An earlier watch of this path may be on what it named before; Windows would keep both.
        self.unwatch(path);
        self.0.watch(path, mode).map_err(io::Error::other)
    }

    pub(crate) fn unwatch(&mut self, path: &Path) {
        // Fails only where nothing watches it.
        drop(self.0.unwatch(path));
    }
}

pub(crate) fn told(event: notify::Result<notify::Event>, tell: &impl Fn(Told)) {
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
