//! Dead instances' endpoints, swept from the default address's directory at
//! launch (#574). A crash leaves an instance's socket behind, and every
//! launch leaves its `<uuid>.lock` (rigging's `UnixServer::bind` never
//! unlinks it), so without a sweep they pile up in the per-user directory.
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::{
        fs::{FileTypeExt, OpenOptionsExt},
        io::AsRawFd,
        net::UnixStream,
    },
    path::Path,
};

use uuid::Uuid;

/// Removes from `dir` the socket and lock file of every instance that is
/// gone, but `own`'s, and returns how many instances it swept. Only names
/// that are an instance's UUID are read; any error leaves that instance's
/// files as they are.
pub fn sweep(dir: &Path, own: &str) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let instances: BTreeSet<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let id = name.strip_suffix(".lock").unwrap_or(&name);
            let canonical = Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id);
            (canonical && id != own).then(|| id.to_owned())
        })
        .collect();
    instances.iter().filter(|id| sweep_instance(dir, id)).count()
}

/// Sweeps one instance's files: whether they were dead and are gone.
fn sweep_instance(dir: &Path, id: &str) -> bool {
    let socket = dir.join(id);
    let lock_path = dir.join(format!("{id}.lock"));
    // Never created, never followed through a link, and never blocking on a
    // FIFO left in its place.
    let lock = match OpenOptions::new().read(true).custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&lock_path) {
        Ok(file) if file.metadata().is_ok_and(|meta| meta.is_file()) => Some(file),
        Ok(_) => return false,
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(_) => return false,
    };
    // Held by someone else: a live instance owns both files.
    if lock.as_ref().is_some_and(|lock| !locked(lock)) {
        return false;
    }
    match fs::symlink_metadata(&socket) {
        Ok(meta) if meta.file_type().is_socket() => match UnixStream::connect(&socket) {
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                if fs::remove_file(&socket).is_err() {
                    return false;
                }
            }
            // A live server that doesn't take the lock, or one we can't tell.
            _ => return false,
        },
        Ok(_) => {
            eprintln!("wheelhouse ingress: {} isn't a socket; leaving it", socket.display());
            return false;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(_) => return false,
    }
    if lock.is_some() {
        // Unlinking a lock file is a race in general: a newcomer could lock a
        // fresh inode at the same path while we hold the old one. Here no
        // newcomer comes, as an instance's UUID is made afresh and never
        // reused, so nobody else will ever bind `<uuid>` or lock its file.
        let _ = fs::remove_file(&lock_path);
    }
    // The lock is released as `lock` closes, after the unlink.
    drop(lock);
    true
}

/// Takes `lock`'s exclusive `flock` without waiting: false when another
/// open file description holds it.
fn locked(lock: &File) -> bool {
    // SAFETY: the descriptor is open for the duration of the call.
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::{
            fs::{symlink, DirBuilderExt},
            net::UnixListener,
        },
        path::PathBuf,
    };

    use rigging_http_serve::UnixServer;
    use tokio::runtime::Builder;

    use super::*;
    use crate::socket_test_dir;

    const OWN: &str = "00000000-0000-4000-8000-000000000000";

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = socket_test_dir();
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Dir(dir)
        }

        fn id() -> String {
            Uuid::new_v4().to_string()
        }

        /// A dead socket: bound, never listening, closed without unlinking it.
        /// Not a dropped `UnixListener`: a child another test's thread forks
        /// before the drop keeps a copy listening until it execs, and the
        /// sweep rightly keeps a socket that answers.
        fn dead_socket(&self, name: &str) {
            let path = self.0.join(name);
            // SAFETY: an all-zero sockaddr_un is valid, and its path is copied
            // in bounds, NUL-terminated by the zeroes after it.
            unsafe {
                let mut address: libc::sockaddr_un = std::mem::zeroed();
                address.sun_family = libc::AF_UNIX as libc::sa_family_t;
                let bytes = path.as_os_str().as_encoded_bytes();
                assert!(bytes.len() < address.sun_path.len());
                for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
                    *slot = *byte as libc::c_char;
                }
                let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
                assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
                let bound = libc::bind(fd, (&raw const address).cast(), size_of::<libc::sockaddr_un>() as libc::socklen_t);
                let error = std::io::Error::last_os_error();
                libc::close(fd);
                assert_eq!(bound, 0, "bind {}: {error}", path.display());
            }
        }

        fn lock_file(&self, id: &str) -> PathBuf {
            let path = self.0.join(format!("{id}.lock"));
            fs::write(&path, "").unwrap();
            path
        }

        fn has(&self, name: &str) -> bool {
            fs::symlink_metadata(self.0.join(name)).is_ok()
        }

        fn sweep(&self) -> usize {
            sweep(&self.0, OWN)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_dead_instances_socket_and_lock_are_swept() {
        let dir = Dir::new();
        let id = Dir::id();
        dir.dead_socket(&id);
        dir.lock_file(&id);
        // A clean exit leaves its lock alone.
        let exited = Dir::id();
        dir.lock_file(&exited);
        assert_eq!(dir.sweep(), 2);
        assert!(!dir.has(&id) && !dir.has(&format!("{id}.lock")) && !dir.has(&format!("{exited}.lock")));
    }

    #[test]
    fn a_live_instances_files_are_kept() {
        let dir = Dir::new();
        let id = Dir::id();
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let _server = runtime.block_on(UnixServer::bind(dir.0.join(&id), 0o600)).unwrap();
        assert_eq!(dir.sweep(), 0);
        assert!(dir.has(&id) && dir.has(&format!("{id}.lock")));
    }

    #[test]
    fn a_held_lock_keeps_its_dead_socket() {
        let dir = Dir::new();
        let id = Dir::id();
        dir.dead_socket(&id);
        let held = File::open(dir.lock_file(&id)).unwrap();
        assert!(locked(&held));
        assert_eq!(dir.sweep(), 0);
        assert!(dir.has(&id) && dir.has(&format!("{id}.lock")));
    }

    // A socket from before rigging took a lock is swept when dead, kept
    // when something still listens on it.
    #[test]
    fn a_socket_without_a_lock_is_swept_only_when_dead() {
        let dir = Dir::new();
        let (dead, live) = (Dir::id(), Dir::id());
        dir.dead_socket(&dead);
        let _listener = UnixListener::bind(dir.0.join(&live)).unwrap();
        assert_eq!(dir.sweep(), 1);
        assert!(!dir.has(&dead) && dir.has(&live));
    }

    #[test]
    fn other_entries_are_left_alone() {
        let dir = Dir::new();
        // A name that isn't a UUID, and one that isn't the canonical form.
        dir.dead_socket("by-hand");
        dir.dead_socket(&Dir::id().to_uppercase());
        // A link named like an instance, to a dead socket.
        let (link, target) = (Dir::id(), Dir::id());
        dir.dead_socket(&format!("{target}.target"));
        symlink(dir.0.join(format!("{target}.target")), dir.0.join(&link)).unwrap();
        // A regular file named like one, beside its lock.
        let file = Dir::id();
        fs::write(dir.0.join(&file), "").unwrap();
        dir.lock_file(&file);
        // This instance's own.
        dir.dead_socket(OWN);
        dir.lock_file(OWN);
        let before: BTreeSet<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(dir.sweep(), 0);
        let after: BTreeSet<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(before, after);
    }
}
