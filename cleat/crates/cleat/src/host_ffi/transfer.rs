//! A session moves between this process and a daemon: its handle, its
//! attachment and every view of it go on with the new host.
use std::path::PathBuf;
#[cfg(unix)]
use std::{io::Write, os::unix::net::UnixStream, sync::Arc};

use cleat_client::ffi::{read_optional_utf8, str_to_ffi, CleatSession, CleatStr};
#[cfg(unix)]
use cleat_client::connection::Connection;

use super::{managed_layout, Hosting};
#[cfg(unix)]
use super::{InAppProgram, FIRST_FRAME};
#[cfg(unix)]
use crate::{
    daemon_connection::{connect_packet_stream, RuntimeDaemon},
    deadline,
    host::actor::SessionActor,
    runtime::RuntimeLayout,
    session::in_app::InAppHost,
};

#[derive(Default)]
pub(super) struct Transfer {
    #[cfg_attr(not(unix), allow(dead_code))]
    root: PathBuf,
    hosting: String,
    error: String,
    #[cfg(unix)]
    holder: Option<Holder>,
}

/// An adopted session's connection to the daemon it came from, its lock, and
/// its directory.
#[cfg(unix)]
type Holder = (UnixStream, std::fs::File, PathBuf);

impl Transfer {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root, ..Self::default() }
    }
}

/// Move an in-process session to an existing named daemon. Calls are serialized
/// with all other session operations; false leaves the session
/// where it was.
/// # Safety
/// `session` must be live and the name must address `daemon_name_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_transfer(session: *mut CleatSession, daemon_name: *const u8, daemon_name_len: usize) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let result = unsafe { read_optional_utf8(daemon_name, daemon_name_len) }
        .map_err(|err| err.to_string())
        .and_then(|name| name.ok_or_else(|| "daemon name is required".to_string()))
        .and_then(|name| transfer_session(session, name));
    finish(session, result)
}

/// Adopt a daemon session into this process without replacing its C handle.
/// # Safety
/// `session` must be live and exclusively owned for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_adopt(session: *mut CleatSession) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let result = adopt_session(session);
    finish(session, result)
}

fn finish(session: &mut CleatSession, result: Result<(), String>) -> bool {
    match result {
        Ok(()) => {
            session.host::<Hosting>().transfer.error.clear();
            session.wake().notify();
            true
        }
        Err(err) => {
            session.host::<Hosting>().transfer.error = err;
            false
        }
    }
}

/// Current hosting: `in_process`, `daemon:<name>`, or
/// `remote:<transport kind>` (`unix_socket` or `command`).
/// # Safety
/// `session` and `out` must be valid. The borrowed string lasts until the next
/// hosting query, transfer, adoption, or destruction of the session.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_hosting(session: *mut CleatSession, out: *mut CleatStr) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    let connection = session.attached().connection();
    let hosting = match (managed_layout(&connection), connection.kind()) {
        (Some(layout), _) => format!("daemon:{}", layout.daemon_name()),
        (None, kind @ "in_process") => kind.into(),
        (None, kind) => format!("remote:{kind}"),
    };
    let kept = &mut session.host::<Hosting>().transfer.hosting;
    *kept = hosting;
    *out = str_to_ffi(kept);
    true
}

/// Error from the last failed transfer/adoption, or an empty string on success.
/// # Safety
/// `session` and `out` must be valid. The string is borrowed until the next move
/// attempt or session destruction.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_transfer_error(session: *const CleatSession, out: *mut CleatStr) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = str_to_ffi(session.host_ref::<Hosting>().map_or("", |hosting| &hosting.transfer.error));
    true
}

#[cfg(not(unix))]
fn transfer_session(_: &mut CleatSession, _: String) -> Result<(), String> {
    Err("session transfer is not supported on this platform".into())
}
#[cfg(not(unix))]
fn adopt_session(_: &mut CleatSession) -> Result<(), String> {
    Err("session transfer is not supported on this platform".into())
}

#[cfg(unix)]
fn stream(layout: &RuntimeLayout) -> Result<UnixStream, String> {
    let stream =
        crate::platform::ipc::try_connect_session_stream(&layout.socket_path()).map_err(|err| format!("daemon unreachable: {err}"))?;
    stream.set_read_timeout(Some(crate::transfer::DEFAULT_HANDSHAKE_TIMEOUT)).map_err(|err| err.to_string())?;
    stream.set_write_timeout(Some(crate::transfer::DEFAULT_HANDSHAKE_TIMEOUT)).map_err(|err| err.to_string())?;
    Ok(stream)
}

#[cfg(unix)]
fn transfer_session(session: &mut CleatSession, name: String) -> Result<(), String> {
    check_borrows(session)?;
    let wake = session.wake().clone();
    let (id, channel) = (session.attached().id().to_owned(), session.attached().channel());
    let hosting = session.host::<Hosting>();
    let layout = RuntimeLayout::new(hosting.transfer.root.clone()).with_daemon(name)?;
    let host = hosting.program.as_ref().ok_or("session is not in-process")?.host()?;
    // Put back if the session stays.
    let held = hosting.transfer.holder.take();
    let (held, moved) = host.run(move |sessions| {
        let moved = sessions.actor(&id).and_then(|actor| move_to_daemon(actor, held.as_ref(), &layout));
        if moved.is_ok() {
            sessions.remove(&id, &format!("session {id} moved to daemon {}", layout.daemon_name()), Some(channel));
        }
        (held, moved.map(|()| layout))
    })?;
    let layout = match moved {
        Ok(layout) => layout,
        Err(err) => {
            hosting.transfer.holder = held;
            return Err(err);
        }
    };
    hosting.program = None;
    let connection = Connection::open(Box::new(RuntimeDaemon(layout)), Vec::new(), wake.callback());
    session.attached_mut().carry_to(connection);
    Ok(())
}

/// Hand the session of `embedded` to a daemon. `held` is what an
/// earlier adoption still holds.
#[cfg(unix)]
fn move_to_daemon(
    embedded: &SessionActor,
    held: Option<&Holder>,
    layout: &RuntimeLayout,
) -> Result<(), String> {
    let _limit = deadline::begin(format!("moving a session to daemon {}", layout.daemon_name()), deadline::limit());
    let mut stream = stream(layout)?;
    stream.write_all(b"POST /transfer/embedded HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: cleat-transfer/1\r\nContent-Length: 0\r\n\r\n").map_err(|err| err.to_string())?;
    let response = crate::http_uds::read_transfer_response_head(&mut stream).map_err(|err| err.to_string())?;
    if response.status != http::StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!("daemon refused embedded transfer: {}", response.status));
    }
    // Admission failures must be discovered before releasing the source.
    let _ = connect_packet_stream(layout, &[]).map_err(|err| err.to_string())?;
    let result = (|| {
        let mut source = embedded.prepare_transfer()?;
        // An initial embedded source starts a new recording at the snapshot.
        // An adopted source continues the daemon-owned recording descriptor.
        if held.is_none() {
            source.recording = None;
            source.markers.clear();
            source.recording_paused = false;
        }
        let offer = crate::embedded_transfer::offer(source)?;
        let id = offer.manifest.session.id.clone();
        let epoch = offer.manifest.hosting_epoch;
        let mut stream = crate::transfer::handshake_stream(stream, &offer.manifest, &offer.fds).map_err(|err| err.message().to_string())?;
        let tail = embedded.release_transfer()?;
        let destination = layout.session_dir(&id);
        let address = format!("daemon:{}", layout.daemon_name());
        let relocation = match held {
            Some((_, _, source)) if *source != destination => {
                Some(crate::embedded_transfer::RelocatedDirectory::prepare(source, &destination)?)
            }
            _ => None,
        };
        if held.is_none() {
            // The target prepared a recording at the snapshot. Append the tail
            // before the durable epoch commit, so a lost COMMIT frame cannot
            // lose already-read output from the recording.
            let file = std::fs::OpenOptions::new()
                .append(true)
                .open(destination.join(crate::recording::CAST_FILE_NAME))
                .map_err(|err| err.to_string())?;
            let mut recorder = crate::recording::SessionRecorder::adopt_append(&destination, file)?;
            recorder.output(&tail, std::time::Duration::ZERO);
            recorder.transferred(epoch, &address, std::time::Duration::ZERO);
            recorder.flush();
        }
        if crate::hosting_epoch::read(&destination).map_err(|err| err.to_string())? != epoch - 1 {
            return Err("stale holder: hosting epoch changed during transfer".into());
        }
        if let Err(err) = crate::hosting_epoch::increment(&destination) {
            if crate::hosting_epoch::read(&destination).ok() != Some(epoch) {
                return Err(err.to_string());
            }
        }
        if let Some(relocation) = relocation {
            relocation.commit();
        }
        // The durable epoch is the commit point. The target can recover a
        // lost COMMIT frame from it; the old actor must never be resumed.
        if let Err(err) = embedded.commit_transfer(epoch, address) {
            eprintln!("embedded transfer committed; actor release failed: {err}");
        }
        // COMMIT is irreversible. A lost confirmation must not resurrect the old
        // actor: the same handle reconnects to the authoritative daemon.
        let _ = crate::transfer::write_commit(&mut stream, &tail);
        let _ = crate::transfer::read_committed(&mut stream);
        Ok(())
    })();
    if result.is_err() {
        let _ = embedded.abort_transfer();
    }
    result
}

#[cfg(unix)]
fn adopt_session(session: &mut CleatSession) -> Result<(), String> {
    check_borrows(session)?;
    let connection = session.attached().connection();
    if connection.joined::<InAppHost>().is_some() {
        return Err("session is not daemon-backed".into());
    }
    let layout = managed_layout(&connection).ok_or("sessions cannot be adopted over a remote transport")?.clone();
    let id = session.attached().id().to_owned();
    let _limit = deadline::begin(format!("adopting session {id}"), deadline::limit());
    let mut inspect_stream = stream(&layout)?;
    crate::http_uds::write_request(
        &mut inspect_stream,
        http::Method::GET,
        &format!("/sessions/{}", crate::session_name::path_segment(&id)),
        &[],
    )
    .map_err(|err| err.to_string())?;
    let response = crate::http_uds::read_response(&mut inspect_stream).map_err(|err| err.to_string())?;
    let inspect: cleat_protocol::protocol::InspectResult =
        serde_json::from_slice(&response.body).map_err(|err| format!("inspect before adoption: {err}"))?;
    let dir = layout.session_dir(&id);
    let holder = crate::embedded_transfer::lock_holder(&dir)?;
    let mut stream = stream(&layout)?;
    crate::http_uds::write_request_with_epoch(
        &mut stream,
        http::Method::POST,
        &format!("/sessions/{}/adopt", crate::session_name::path_segment(&id)),
        &[],
        Some(inspect.hosting_epoch),
    )
    .map_err(|err| err.to_string())?;
    let response = crate::http_uds::read_transfer_response_head(&mut stream).map_err(|err| err.to_string())?;
    if response.status != http::StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!("daemon refused adoption: {}", response.status));
    }
    let received = crate::fd_transfer::receive(&mut stream)?;
    if received.manifest.session.id != id || received.manifest.hosting_epoch != inspect.hosting_epoch + 1 {
        return Err("stale holder: unexpected adoption identity or epoch".into());
    }
    let (manifest, fds) = received.commit();
    let (metadata, epoch, cell_size) = (manifest.session.clone(), manifest.hosting_epoch, manifest.cell_pixel_size);
    // The host is the session's own: where it came from has a layout, and a
    // directory of sessions, that the app's other sessions do not.
    let adopted = Adopted(InAppHost::open(layout.clone(), Vec::new(), session.wake()));
    let host = adopted.0.joined::<InAppHost>().expect("just joined");
    let actor = crate::embedded_transfer::actor(manifest, fds, dir.clone(), host.wake())?;
    crate::transfer::write_ready(&mut stream).map_err(|err| err.to_string())?;
    let tail = crate::transfer::read_commit(&mut stream)?.ok_or("daemon aborted adoption")?;
    actor.resume_adopted(tail)?;
    let _ = crate::transfer::write_committed(&mut stream);
    host.run(move |sessions| sessions.insert(metadata, actor, epoch, (cell_size.0.into(), cell_size.1.into())))??;
    let connection = adopted.keep();
    session.attached_mut().carry_to(Arc::clone(&connection));
    let hosting = session.host::<Hosting>();
    hosting.program = Some(InAppProgram { connection, id });
    hosting.transfer.root = layout.root().to_path_buf();
    hosting.transfer.holder = Some((stream, holder, dir));
    session.attached().wait_until_open(FIRST_FRAME);
    Ok(())
}

/// A host for a session on its way here, stopped if the session does not come.
#[cfg(unix)]
struct Adopted(Arc<Connection>);

#[cfg(unix)]
impl Adopted {
    fn keep(self) -> Arc<Connection> {
        let connection = Arc::clone(&self.0);
        std::mem::forget(self);
        connection
    }
}

#[cfg(unix)]
impl Drop for Adopted {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

#[cfg(unix)]
fn check_borrows(session: &CleatSession) -> Result<(), String> {
    if session.has_lent_update() {
        return Err("release the current render update before changing hosting".into());
    }
    Ok(())
}
