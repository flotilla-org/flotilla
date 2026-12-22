use std::path::PathBuf;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tender_types::paths::control_socket;
use tokio::sync::mpsc;
use tracing::warn;

/// Tender's runtime directory, watched for its control socket appearing or going: a Tender that
/// starts binds it afresh, under a new epoch. Its parent is watched while it does not exist.
pub struct TenderWatch {
    runtime: PathBuf,
    watcher: Option<RecommendedWatcher>,
    watching: Option<PathBuf>,
}

impl TenderWatch {
    /// Wakes `wake` whenever the control socket below `runtime` may have appeared or gone, once
    /// this is armed.
    pub fn new(runtime: PathBuf, wake: mpsc::UnboundedSender<()>) -> Self {
        let (directory, control) = (runtime.clone(), control_socket(&runtime));
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // An error may hide a change, so it wakes a pass too; reading the directory changes nothing.
            let changed = |event: notify::Event| {
                !matches!(event.kind, EventKind::Access(_)) && event.paths.iter().any(|path| *path == directory || *path == control)
            };
            if event.map_or(true, changed) {
                let _ = wake.send(());
            }
        });
        let watcher = watcher.inspect_err(|error| warn!(%error, "not watching for Tender; its start and stop go unseen")).ok();
        Self { runtime, watcher, watching: None }
    }

    /// Watches the directory that is there now: called before each look at Tender, so that no
    /// change after the look is missed.
    pub fn arm(&mut self) {
        let target = if self.runtime.is_dir() { Some(self.runtime.as_path()) } else { self.runtime.parent() };
        let (Some(watcher), Some(target)) = (self.watcher.as_mut(), target) else { return };
        if self.watching.as_deref() == Some(target) {
            return;
        }
        if let Some(watching) = self.watching.take() {
            let _ = watcher.unwatch(&watching);
        }
        match watcher.watch(target, RecursiveMode::NonRecursive) {
            Ok(()) => self.watching = Some(target.to_path_buf()),
            Err(error) => warn!(directory = %target.display(), %error, "not watching for Tender; its start and stop go unseen"),
        }
    }
}
