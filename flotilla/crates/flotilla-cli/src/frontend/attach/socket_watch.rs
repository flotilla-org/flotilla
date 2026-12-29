//! When a Binding's socket may answer again: whatever serves it binds it afresh as it starts.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;

/// Watches the directory of one socket for that socket being bound. A socket whose directory cannot
/// be watched, such as a Windows pipe, is never told of: the caller's clock covers it.
pub(super) struct SocketWatch {
    woken: Arc<Notify>,
    watcher: Option<RecommendedWatcher>,
    watching: Option<PathBuf>,
}

impl SocketWatch {
    pub(super) fn new() -> Self {
        let woken = Arc::new(Notify::new());
        let wake = Arc::clone(&woken);
        // Any change there wakes a look, whatever it names: kqueue may name another entry than the
        // one that changed, and an error may hide a change.
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if !event.is_ok_and(|event| matches!(event.kind, EventKind::Access(_))) {
                wake.notify_one();
            }
        });
        Self { woken, watcher: watcher.ok(), watching: None }
    }

    /// Watches the socket `endpoint` leads to: called before each look at it, so that none bound
    /// after the look is missed. A Binding of this host's own publication is a link to its socket.
    pub(super) fn arm(&mut self, endpoint: &Path) {
        let socket = std::fs::read_link(endpoint).unwrap_or_else(|_| endpoint.to_owned());
        let (Some(watcher), Some(directory)) = (self.watcher.as_mut(), socket.parent()) else { return };
        if self.watching.as_deref() == Some(directory) {
            return;
        }
        if let Some(earlier) = self.watching.take() {
            let _ = watcher.unwatch(&earlier);
        }
        if watcher.watch(directory, RecursiveMode::NonRecursive).is_ok() {
            self.watching = Some(directory.to_owned());
        }
    }

    /// Resolves once the socket may have been bound since it was armed. Dropping this loses nothing.
    pub(super) async fn bound(&self) {
        self.woken.notified().await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{os::unix::fs::symlink, time::Duration};

    use super::*;

    // A Binding's link stays while what it leads to is bound again: that alone wakes the viewer, in
    // real time, as no clock of the viewer's does.
    #[tokio::test]
    async fn a_socket_bound_again_behind_its_link_is_told_of() {
        let dir = tempfile::tempdir_in("/tmp").expect("a directory");
        let [binding, forwards] = ["b", "f"].map(|name| dir.path().join(name));
        std::fs::create_dir(&forwards).expect("the forwards' directory");
        let socket = forwards.join("s");
        drop(tokio::net::UnixListener::bind(&socket).expect("the stopped process's socket"));
        symlink(&socket, &binding).expect("the Binding");
        let mut watch = SocketWatch::new();
        watch.arm(&binding);
        std::fs::remove_file(&socket).expect("the stale socket goes");
        let _listener = tokio::net::UnixListener::bind(&socket).expect("the new process's socket");
        tokio::time::timeout(Duration::from_secs(20), watch.bound()).await.expect("told");
    }
}
