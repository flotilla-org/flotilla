//! Who is behind each connection the daemon opens to a published endpoint.
//! On Unix the daemon binds its own end of each connection to a socket of its
//! own in [`paths::callers_dir`] before connecting, so the service reads that
//! path with `getpeername` and asks the control API. Nothing enters the
//! stream. The answer lasts as long as the connection.
//!
//! A named pipe's server learns nothing of its client but the client's
//! process, which is the daemon for every connection, so on Windows the
//! daemon connects as before and no caller is ever recorded.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
#[cfg(unix)]
use std::{
    collections::btree_map,
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
};

#[cfg(unix)]
use rand_core::{OsRng, RngCore};
#[cfg(windows)]
use rigging_stream::local;
#[cfg(unix)]
use tokio::net::UnixSocket;

#[cfg(unix)]
use crate::paths::{self, MAX_SOCKET_PATH};
use crate::{ByteStream, api::Caller};

type Open = Arc<Mutex<BTreeMap<PathBuf, Caller>>>;

/// The map holds no invariant a panic could break, so a poisoned lock is
/// still good, and an entry dropping while a panic unwinds never aborts.
fn open(open: &Open) -> MutexGuard<'_, BTreeMap<PathBuf, Caller>> {
    open.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub(super) struct Callers {
    #[cfg(unix)]
    directory: PathBuf,
    open: Open,
}

/// One connection's record, removed with its client socket as this drops.
pub(super) struct Entry {
    open: Open,
    socket: PathBuf,
}

/// Runs on the pump's task: a map removal and an unlink, neither of which
/// waits on anything else, so neither holds up the runtime.
impl Drop for Entry {
    fn drop(&mut self) {
        open(&self.open).remove(&self.socket);
        #[cfg(unix)]
        let _ = fs::remove_file(&self.socket);
    }
}

impl Callers {
    /// Client sockets belong to a running daemon; a previous run's are stale.
    /// The daemon has already checked that the runtime directory is this
    /// user's own and private.
    #[cfg_attr(windows, allow(unused_variables))]
    pub(super) fn start(runtime: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let directory = paths::callers_dir(runtime);
            match fs::remove_dir_all(&directory) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            fs::create_dir(&directory)?;
            fs::set_permissions(&directory, Permissions::from_mode(0o700))?;
            Ok(Self { directory, open: Open::default() })
        }
        #[cfg(windows)]
        Ok(Self { open: Open::default() })
    }

    /// The caller behind an open connection, by its client socket.
    pub(super) fn get(&self, socket: &Path) -> Option<Caller> {
        open(&self.open).get(socket).cloned()
    }

    /// Connect to `endpoint` from a client socket of its own, recorded as
    /// `caller`'s until the returned entry drops. Should the client socket's
    /// path not fit, the connection goes unrecorded rather than failing.
    #[cfg(unix)]
    pub(super) async fn connect(&self, endpoint: &Path, caller: Caller) -> io::Result<(ByteStream, Option<Entry>)> {
        let name = |token: [u8; 8]| self.directory.join(token.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        let client = UnixSocket::new_stream()?;
        if name([0; 8]).as_os_str().len() > MAX_SOCKET_PATH {
            tracing::warn!(directory = %self.directory.display(), "client socket path too long; this connection's caller is not recorded");
            return Ok((Box::new(client.connect(endpoint).await?), None));
        }
        // Recorded before the connection opens, so the service never asks
        // before the answer is there; the entry exists before the socket
        // does, so nothing is left behind if either step fails. A token
        // already in use is drawn again, under the same lock, so an open
        // connection's record is never replaced.
        let socket = {
            let mut open = open(&self.open);
            loop {
                let mut token = [0; 8];
                OsRng.fill_bytes(&mut token);
                if let btree_map::Entry::Vacant(vacant) = open.entry(name(token)) {
                    let socket = vacant.key().clone();
                    vacant.insert(caller);
                    break socket;
                }
            }
        };
        let entry = Entry { open: self.open.clone(), socket };
        client.bind(&entry.socket)?;
        Ok((Box::new(client.connect(endpoint).await?), Some(entry)))
    }

    #[cfg(windows)]
    pub(super) async fn connect(&self, endpoint: &Path, _: Caller) -> io::Result<(ByteStream, Option<Entry>)> {
        Ok((local::connect(endpoint).await?, None))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tempfile::Builder;
    use tokio::net::UnixListener;

    use super::*;
    use crate::{Fingerprint, PublicationId};

    // A runtime directory too deep for a client socket still carries the
    // connection, from no named socket, and records no caller.
    #[tokio::test]
    async fn a_client_socket_that_cannot_fit_goes_unrecorded() {
        let directory = Builder::new().prefix("tk-").tempdir().expect("directory");
        let runtime = directory.path().join("r".repeat(MAX_SOCKET_PATH));
        fs::create_dir(&runtime).expect("runtime");
        let callers = Callers::start(&runtime).expect("callers");
        let endpoint = directory.path().join("service");
        let listener = UnixListener::bind(&endpoint).expect("service");
        let caller =
            Caller { instance: Fingerprint("a".into()), via: None, publication: PublicationId::new("vessel/1", "x"), protection: None };
        let (_stream, entry) = callers.connect(&endpoint, caller).await.expect("connects");
        let (_service, peer) = listener.accept().await.expect("accept");
        assert!(entry.is_none() && peer.as_pathname().is_none());
        assert!(open(&callers.open).is_empty());
    }
}
