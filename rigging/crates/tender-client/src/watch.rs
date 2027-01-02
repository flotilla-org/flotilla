use std::path::PathBuf;

use rigging_watch::{Told, Watcher};
use tender_types::paths::control_socket;
use tokio::sync::mpsc;
use tracing::warn;

/// Tender's runtime directory, watched for its control socket appearing or going: a Tender that
/// starts binds it afresh, under a new epoch. Its parent is watched while it does not exist.
pub struct TenderWatch {
    runtime: PathBuf,
    watcher: Option<Watcher>,
    watching: Option<PathBuf>,
}

impl TenderWatch {
    /// Wakes `wake` whenever the control socket below `runtime` may have appeared or gone, once
    /// this is armed.
    pub fn new(runtime: PathBuf, wake: mpsc::UnboundedSender<()>) -> Self {
        let (directory, control) = (runtime.clone(), control_socket(&runtime));
        let watcher = Watcher::new(move |told| {
            let changed = match told {
                Told::Name(path) | Told::Content(path) => path == directory || path == control,
                Told::Missed => true,
            };
            if changed {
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
        if let Some(watching) = self.watching.take() {
            watcher.unwatch(&watching);
        }
        // Again even where it is the same path: another directory may have taken its place.
        match watcher.watch(target) {
            Ok(()) => self.watching = Some(target.to_path_buf()),
            Err(error) => warn!(directory = %target.display(), %error, "not watching for Tender; its start and stop go unseen"),
        }
    }
}
