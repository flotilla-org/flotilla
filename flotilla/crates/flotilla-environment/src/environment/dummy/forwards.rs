//! The sockets of a dummy vessel's daemons as this host reaches them: each a local socket the
//! daemon's process carries to the guest's, as drydock's inward exposures are. They end with that
//! process, which leaves their files behind where nothing answers, and the next one binds the same
//! paths again.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use tokio::{
    io::copy_bidirectional,
    net::{UnixListener, UnixStream},
    task::{JoinHandle, JoinSet},
};

/// A vessel's forwards, by the guest's socket.
#[derive(Default)]
pub(super) struct Forwards(Mutex<BTreeMap<PathBuf, Forward>>);

struct Forward {
    local: PathBuf,
    /// None once the process that served it has ended.
    serving: Option<JoinHandle<()>>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.end();
        let _ = std::fs::remove_file(&self.local);
    }
}

impl Forward {
    fn end(&mut self) {
        if let Some(serving) = self.serving.take() {
            serving.abort();
        }
    }
}

impl Forwards {
    fn standing(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Forward>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The local socket that reaches `guest`, a socket on this host that stands in for one in the
    /// vessel.
    pub(super) fn reach(&self, guest: &Path) -> Result<PathBuf, String> {
        let mut standing = self.standing();
        let forward = standing.entry(guest.to_path_buf()).or_insert_with(|| {
            // Directly under /tmp, whatever TMPDIR is: a socket's path must fit in sun_path.
            let local = PathBuf::from(format!("/tmp/dummy-forward-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]));
            Forward { local, serving: None }
        });
        if forward.serving.is_none() {
            let _ = std::fs::remove_file(&forward.local);
            let listener = UnixListener::bind(&forward.local).map_err(|error| format!("bind {}: {error}", forward.local.display()))?;
            forward.serving = Some(tokio::spawn(serve(listener, guest.to_path_buf())));
        }
        Ok(forward.local.clone())
    }

    /// The process that serves them ends: its connections break, and nothing answers at its sockets.
    pub(super) fn end(&self) {
        self.standing().values_mut().for_each(Forward::end);
    }

    /// The vessel is gone, and its forwards with it.
    pub(super) fn clear(&self) {
        self.standing().clear();
    }
}

/// Carries each connection to `guest`; dropping this breaks them all.
async fn serve(listener: UnixListener, guest: PathBuf) {
    let mut connections = JoinSet::new();
    while let Ok((mut near, _)) = listener.accept().await {
        while connections.try_join_next().is_some() {}
        let guest = guest.clone();
        connections.spawn(async move {
            if let Ok(mut far) = UnixStream::connect(&guest).await {
                let _ = copy_bidirectional(&mut near, &mut far).await;
            }
        });
    }
}
