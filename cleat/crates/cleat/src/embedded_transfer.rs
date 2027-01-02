//! Shared Unix embedded-host Transfer machinery. Ownership changes only at COMMIT.
use std::{fs::File, os::fd::OwnedFd, path::PathBuf};

use crate::{
    host::actor::{SessionActor, WakeCallback},
    runtime::SessionMetadata,
    session_runtime::{AdoptedSession, SessionRuntime, TransferSource},
    transfer_manifest::{FdManifestEntry, FdRole, FdTransferManifest, MANIFEST_VERSION, MIN_SUPPORTED_VERSION},
};

pub(crate) struct Offer {
    pub manifest: FdTransferManifest,
    pub fds: Vec<OwnedFd>,
}

pub(crate) fn offer(source: TransferSource) -> Result<Offer, String> {
    let mut fds = vec![source.pty_master];
    let mut roles = vec![FdRole::pty_master()];
    if let Some(recording) = source.recording {
        fds.push(recording.into());
        roles.push(FdRole::recording());
    }
    #[cfg(target_os = "linux")]
    if let Ok(pidfd) = crate::child_observation::pidfd_open(source.child_pid) {
        fds.push(pidfd);
        roles.push(FdRole::pidfd());
    }
    Ok(Offer {
        manifest: FdTransferManifest {
            version: MANIFEST_VERSION,
            min_supported_version: MIN_SUPPORTED_VERSION,
            fds: roles.into_iter().enumerate().map(|(index, role)| FdManifestEntry { index, role }).collect(),
            session: source.session,
            size: source.size,
            cell_pixel_size: source.cell_pixel_size,
            child_pid: source.child_pid,
            hosting_epoch: source.hosting_epoch.checked_add(1).ok_or("hosting epoch exhausted")?,
            replay_snapshot: source.replay_snapshot,
            markers: source.markers,
            submitted_keys: source.submitted_keys,
            set_aside_drafts: source.set_aside_drafts,
            recording_paused: source.recording_paused,
            controller_input_history: source.controller_input_history,
            program_status: source.program_status,
            program_reported: source.program_reported,
        },
        fds,
    })
}

pub(crate) fn actor(
    manifest: FdTransferManifest,
    fds: Vec<OwnedFd>,
    session_dir: PathBuf,
    wake: WakeCallback,
) -> Result<SessionActor, String> {
    if manifest.replay_snapshot.engine != manifest.session.vt_engine.as_str() {
        return Err("snapshot engine does not match session".into());
    }
    let descriptors = crate::transfer::classify_descriptors(&manifest, fds)?;
    #[cfg(target_os = "linux")]
    let observer = match descriptors.pidfd {
        Some(fd) => Some(crate::child_observation::ChildObserver::from_pidfd(fd)),
        None => crate::child_observation::ChildObserver::new(manifest.child_pid).ok(),
    };
    #[cfg(not(target_os = "linux"))]
    let observer = {
        drop(descriptors.pidfd);
        crate::child_observation::ChildObserver::new(manifest.child_pid).ok()
    };
    let pty_child = crate::platform::pty::PtyChild::adopt(descriptors.pty_master, manifest.child_pid, observer)?;
    let size = manifest.size;
    let metadata: SessionMetadata = manifest.session.clone();
    let adopted = AdoptedSession {
        session_dir,
        session: manifest.session,
        cell_pixel_size: manifest.cell_pixel_size,
        hosting_epoch: manifest.hosting_epoch,
        replay_snapshot: manifest.replay_snapshot,
        markers: manifest.markers,
        submitted_keys: manifest.submitted_keys,
        set_aside_drafts: manifest.set_aside_drafts,
        recording_paused: manifest.recording_paused,
        controller_input_history: manifest.controller_input_history,
        program_status: manifest.program_status,
        program_reported: manifest.program_reported,
        pty_child,
        recording: descriptors.recording,
    };
    SessionActor::spawn_adopted(size.rows, wake, move || {
        let engine = crate::vt::make_vt_engine_with_colors(metadata.vt_engine, size.cols, size.rows, metadata.colors)?;
        SessionRuntime::adopt(adopted, engine)
    })
}

const HOLDER_LOCK: &str = "embedded-holder.lock";

/// A separate open file description held only by the embedded process. The
/// kernel drops this lock even after SIGKILL, including if the daemon restarts.
///
/// Whoever only looks ([`held_elsewhere`]) has the lock for a moment too, so a
/// refusal alone would not say that there is a holder. A look has the session's
/// directory locked meanwhile: this waits for looks to end, and keeps new ones out.
pub(crate) fn lock_holder(dir: &std::path::Path) -> Result<File, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(HOLDER_LOCK))
        .map_err(|err| err.to_string())?;
    let looks = File::open(dir).map_err(|err| err.to_string())?;
    while let Err(err) = crate::deadline::lock(&looks) {
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(format!("lock the session's directory: {err}"));
        }
    }
    let locked = file.try_lock();
    // Closing would leave it locked while a process being forked has a copy.
    let _ = looks.unlock();
    match locked {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err("session already has an embedded holder".into()),
        Err(std::fs::TryLockError::Error(err)) => Err(format!("lock the session for its embedded holder: {err}")),
    }
}

/// Whether an embedded process has the session, or is taking it. It never waits.
pub(crate) fn held_elsewhere(dir: &std::path::Path) -> bool {
    let file = match File::open(dir.join(HOLDER_LOCK)) {
        Ok(file) => file,
        Err(err) => return err.kind() != std::io::ErrorKind::NotFound,
    };
    let Ok(looks) = File::open(dir) else { return true };
    if looks.try_lock_shared().is_err() {
        return true;
    }
    let held = file.try_lock_shared().is_err();
    // In this order: once the directory is free, a refusal means a holder.
    let _ = file.unlock();
    let _ = looks.unlock();
    held
}

/// An embedded holder may return to a different daemon. The target has a
/// private, paused snapshot directory at READY. Park it while moving the
/// retained directory into place; until the epoch commits, Drop rolls back.
/// Both paths belong to the same runtime root. Refuse EXDEV rather than copy:
/// the live append descriptor and kernel lease must keep naming the same inode.
pub(crate) struct RelocatedDirectory {
    source: PathBuf,
    target: PathBuf,
    prepared: PathBuf,
    committed: bool,
}

impl RelocatedDirectory {
    pub(crate) fn prepare(source: &std::path::Path, target: &std::path::Path) -> Result<Self, String> {
        let prepared = target.with_extension(format!("prepared-{}", uuid::Uuid::new_v4()));
        std::fs::rename(target, &prepared).map_err(|err| format!("park prepared directory: {err}"))?;
        if let Err(err) = std::fs::rename(source, target) {
            let _ = std::fs::rename(&prepared, target);
            return Err(format!("move retained recording: {err}"));
        }
        Ok(Self { source: source.into(), target: target.into(), prepared, committed: false })
    }

    pub(crate) fn commit(mut self) {
        self.committed = true;
        let _ = std::fs::remove_dir_all(&self.prepared);
    }
}

impl Drop for RelocatedDirectory {
    fn drop(&mut self) {
        if !self.committed {
            if let Err(err) = std::fs::rename(&self.target, &self.source) {
                eprintln!("restore retained recording directory: {err}");
                return;
            }
            let _ = std::fs::rename(&self.prepared, &self.target);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    // flotilla-org/flotilla#6248: a daemon looks whenever it describes a session,
    // and an adopter that came at that moment was told of a holder there was not.
    #[test]
    fn a_look_at_who_holds_a_session_never_refuses_its_holder() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert!(!held_elsewhere(dir));
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        held_elsewhere(dir);
                    }
                });
            }
            let refused = (0..2000).find_map(|_| match lock_holder(dir) {
                Ok(holder) => {
                    let (seen, second) = (held_elsewhere(dir), lock_holder(dir));
                    holder.unlock().unwrap();
                    (!seen || second.is_ok()).then(|| "a held session was taken to be free".to_string())
                }
                Err(err) => Some(err),
            });
            done.store(true, Ordering::Relaxed);
            assert_eq!(refused, None);
        });
        assert!(!held_elsewhere(dir));
    }
}
