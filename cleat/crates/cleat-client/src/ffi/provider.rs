//! A provider: one connection to a host, its state and its directory.
use std::{
    any::Any,
    ffi::c_void,
    path::PathBuf,
    ptr,
    sync::{Arc, Mutex, PoisonError},
};

use cleat_protocol::{
    limit::{Limit, Refusal, SessionLimit},
    packet::DirectoryEntry,
};
use serde::Serialize;

use super::{
    text::{copy_text, copy_whole, read_optional_utf8, read_strings},
    types::*,
    view::rights,
};
use crate::{
    client::ConnectionStatus,
    connection::{Connection, WakeFn},
    transport::{Command, Open, Socket},
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CleatDirectoryEntry {
    pub session_id: CleatStr,
    pub state: CleatStr,
    pub tags: *const CleatStr,
    pub tag_count: usize,
    pub controller_count: u32,
    pub watcher_count: u32,
    pub recreatable: bool,
    pub cols: u16,
    pub rows: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CleatDirectory {
    pub generation: u64,
    pub entries: *const CleatDirectoryEntry,
    pub entry_count: usize,
}

/// Keeps the heap buffers behind `directory`'s FFI pointers alive.
pub(super) struct OwnedDirectory {
    directory: CleatDirectory,
    _entries: Vec<CleatDirectoryEntry>,
    _tag_lists: Vec<Vec<CleatStr>>,
    _strings: Vec<String>,
}

impl OwnedDirectory {
    fn from_state(generation: u64, mut sessions: Vec<DirectoryEntry>) -> Box<Self> {
        struct EntryIndices {
            session_id: usize,
            state: usize,
            tags: Vec<usize>,
            controller_count: u32,
            watcher_count: u32,
            recreatable: bool,
            cols: u16,
            rows: u16,
        }
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        let mut strings = Vec::new();
        let mut per_entry: Vec<EntryIndices> = Vec::with_capacity(sessions.len());
        for entry in sessions {
            let session_id = strings.len();
            strings.push(entry.session_id);
            let state = strings.len();
            strings.push(entry.state);
            let mut tags = Vec::with_capacity(entry.tags.len());
            for tag in entry.tags {
                tags.push(strings.len());
                strings.push(tag);
            }
            per_entry.push(EntryIndices {
                session_id,
                state,
                tags,
                controller_count: entry.controller_count,
                watcher_count: entry.watcher_count,
                recreatable: entry.recreatable,
                cols: entry.cols,
                rows: entry.rows,
            });
        }
        let str_ref = |index: usize| CleatStr { ptr: strings[index].as_ptr(), len: strings[index].len() };
        let tag_lists: Vec<Vec<CleatStr>> =
            per_entry.iter().map(|entry| entry.tags.iter().map(|&index| str_ref(index)).collect()).collect();
        let entries: Vec<CleatDirectoryEntry> = per_entry
            .iter()
            .zip(tag_lists.iter())
            .map(|(entry, tags)| CleatDirectoryEntry {
                session_id: str_ref(entry.session_id),
                state: str_ref(entry.state),
                tags: if tags.is_empty() { ptr::null() } else { tags.as_ptr() },
                tag_count: tags.len(),
                controller_count: entry.controller_count,
                watcher_count: entry.watcher_count,
                recreatable: entry.recreatable,
                cols: entry.cols,
                rows: entry.rows,
            })
            .collect();
        // Every pointer handed to the FFI targets a Vec/String HEAP buffer.
        // Moving the owning headers into the struct/Box relocates only the
        // headers, never the buffers, so the pointers computed above stay
        // valid — nothing here is self-referential and no fix-up is needed.
        let entries_ptr = if entries.is_empty() { ptr::null() } else { entries.as_ptr() };
        Box::new(Self {
            directory: CleatDirectory { generation, entries: entries_ptr, entry_count: entries.len() },
            _entries: entries,
            _tag_lists: tag_lists,
            _strings: strings,
        })
    }
}

#[no_mangle]
pub extern "C" fn cleat_provider_abi_version() -> u32 {
    CLEAT_PROVIDER_ABI_VERSION
}

/// The caller's wake callback, once it has set one.
#[derive(Clone, Default)]
pub struct Wake(Arc<Mutex<(CleatWakeFn, usize)>>);

impl Wake {
    pub fn notify(&self) {
        let (wake, user_data) = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wake) = wake {
            unsafe { wake(user_data as *mut c_void) };
        }
    }

    pub fn callback(&self) -> WakeFn {
        let wake = self.clone();
        Arc::new(move || wake.notify())
    }
}

pub struct CleatProvider {
    connection: Arc<Connection>,
    wake: Wake,
    last_directory: Option<Box<OwnedDirectory>>,
    host: Option<Box<dyn Any>>,
}

impl CleatProvider {
    /// `host` is what whoever made the provider keeps with it.
    pub fn new(connection: Arc<Connection>, wake: Wake, host: Option<Box<dyn Any>>) -> Self {
        Self { connection, wake, last_directory: None, host }
    }

    /// Open a connection that wakes the provider's caller.
    pub fn connect(opener: Box<dyn Open>, selectors: Vec<String>, host: Option<Box<dyn Any>>) -> Self {
        let wake = Wake::default();
        Self::new(Connection::open(opener, selectors, wake.callback()), wake, host)
    }

    pub fn connection(&self) -> &Arc<Connection> {
        &self.connection
    }

    pub fn wake(&self) -> &Wake {
        &self.wake
    }

    pub fn host<T: 'static>(&self) -> Option<&T> {
        self.host.as_ref()?.downcast_ref()
    }
}

/// Open a connection to a daemon over a socket on this machine that leads to
/// it, or a command whose stdio carries the packet stream
/// (`ssh host cleat proxy --daemon work`). Nothing is discovered, started or
/// recovered, and the declared output context is remote. A socket is opened
/// again whenever it fails. A command is started again only when it ended
/// without an error; `cleat_provider_transport_state` says why it stopped.
///
/// # Safety
///
/// `desc` and `transport` must point to valid structures. `transport.size`
/// must cover the fields of this ABI version.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_open_transport(
    desc: *const CleatConnectionDesc,
    transport: *const CleatProviderTransport,
) -> *mut CleatProvider {
    unsafe { open_transport(desc, transport, None) }
}

/// As `cleat_provider_open_transport`, for a connection on which the daemon
/// allows no more than `limit`. Null for a limit that does not make sense.
/// A daemon from before limits is not used: the connection's state says
/// `CLEAT_REFUSAL_DAEMON_TOO_OLD`.
///
/// # Safety
///
/// As `cleat_provider_open_transport`; `limit` must point to a valid
/// structure, and its `size` cover the fields of this ABI version.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_open_transport_limited(
    desc: *const CleatConnectionDesc,
    transport: *const CleatProviderTransport,
    limit: *const CleatLimit,
) -> *mut CleatProvider {
    match unsafe { limit.as_ref().and_then(|limit| read_limit(limit)) } {
        Some(limit) => unsafe { open_transport(desc, transport, Some(limit)) },
        None => ptr::null_mut(),
    }
}

unsafe fn read_limit(limit: &CleatLimit) -> Option<Limit> {
    // A later caller may limit more than this knows of.
    if limit.size != std::mem::size_of::<CleatLimit>() || (limit.names.is_null() && limit.name_count > 0) {
        return None;
    }
    let names = unsafe { read_strings(limit.names, limit.name_count) }.ok()?;
    let sessions = match limit.sessions {
        CLEAT_LIMIT_ALL_SESSIONS if names.is_empty() => SessionLimit::All,
        CLEAT_LIMIT_NAMED_SESSIONS => SessionLimit::Named(names),
        CLEAT_LIMIT_TAGGED_SESSIONS => SessionLimit::Tagged(names),
        _ => return None,
    };
    let rights = Some(limit.role).filter(|role| *role != CLEAT_ROLE_UNKNOWN).and_then(|role| rights(role).ok())?;
    Some(Limit { sessions, rights }).filter(|limit| limit.check().is_ok())
}

/// What a caller in C is told of a refusal.
pub(super) fn refusal_code(refusal: Option<Refusal>) -> u32 {
    match refusal {
        None => CLEAT_REFUSAL_NONE,
        Some(Refusal::ClientTooOld) => CLEAT_REFUSAL_CLIENT_TOO_OLD,
        Some(Refusal::DaemonTooOld) => CLEAT_REFUSAL_DAEMON_TOO_OLD,
        Some(Refusal::InvalidLimit) => CLEAT_REFUSAL_INVALID_LIMIT,
        Some(Refusal::NotAllowed) => CLEAT_REFUSAL_NOT_ALLOWED,
        Some(Refusal::StaleHolder) => CLEAT_REFUSAL_STALE_HOLDER,
    }
}

/// Why the daemon refused the connection (`CLEAT_REFUSAL_*`), until one opens.
///
/// # Safety
///
/// `provider` must be null or a valid provider pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_refusal(provider: *const CleatProvider) -> u32 {
    refusal_code(unsafe { provider.as_ref() }.and_then(|provider| provider.connection.read(|client| client.status().refusal)))
}

unsafe fn open_transport(
    desc: *const CleatConnectionDesc,
    transport: *const CleatProviderTransport,
    limit: Option<Limit>,
) -> *mut CleatProvider {
    let (Some(desc), Some(transport)) = (unsafe { desc.as_ref() }, unsafe { transport.as_ref() }) else {
        return ptr::null_mut();
    };
    if desc.abi_version != CLEAT_PROVIDER_ABI_VERSION || transport.size < std::mem::size_of::<CleatProviderTransport>() {
        return ptr::null_mut();
    }
    let (Some(opener), Ok(selectors)) =
        (opener_from_ffi(transport), unsafe { read_strings(desc.directory_selectors, desc.directory_selector_count) })
    else {
        return ptr::null_mut();
    };
    let wake = Wake::default();
    let connection = match limit {
        Some(limit) => Connection::open_limited(opener, selectors, limit, wake.callback()),
        None => Connection::open(opener, selectors, wake.callback()),
    };
    Box::into_raw(Box::new(CleatProvider::new(connection, wake, None)))
}

fn opener_from_ffi(transport: &CleatProviderTransport) -> Option<Box<dyn Open>> {
    match transport.kind {
        CLEAT_TRANSPORT_UNIX_SOCKET => {
            let path = unsafe { read_optional_utf8(transport.socket_path, transport.socket_path_len) }.ok()??;
            Some(Box::new(Socket(PathBuf::from(path))))
        }
        CLEAT_TRANSPORT_COMMAND => {
            let argv = unsafe { read_strings(transport.argv, transport.argc) }.ok()?;
            argv.first().is_some_and(|program| !program.is_empty()).then(|| Box::new(Command(argv)) as Box<dyn Open>)
        }
        _ => None,
    }
}

/// Copy the connection's state as UTF-8 JSON (no NUL):
/// `{"kind","connected","error","warning","retrying"}`. `error` says why the
/// transport is down (a command transport's own last stderr line when it
/// exits); `warning` is the daemon's output-admission warning; `retrying` is
/// false once a command transport has failed. A provider that runs terminals
/// in this process is of kind `in_process` and connected until it closes. A
/// null buffer queries the size.
///
/// # Safety
///
/// `provider` and `out_len` must be valid; a non-null buffer must hold
/// `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_transport_state_json(
    provider: *const CleatProvider,
    buffer: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> bool {
    #[derive(Serialize)]
    struct State<'a> {
        kind: &'static str,
        #[serde(flatten)]
        status: &'a ConnectionStatus,
    }
    let (Some(provider), Some(out_len)) = (unsafe { provider.as_ref() }, unsafe { out_len.as_mut() }) else {
        return false;
    };
    let connection = &provider.connection;
    let state = connection.read(|client| serde_json::to_vec(&State { kind: connection.kind(), status: client.status() }));
    state.is_ok_and(|bytes| unsafe { copy_whole(&bytes, buffer, capacity, out_len) })
}

/// Fill `state` with the connection's state: whether it is connected,
/// whether it is still retrying (false once a command transport has failed),
/// why it is down, and the daemon's output-admission warning. The texts are
/// copied into the caller's buffers, cut at a character boundary to fit.
/// False for a `state.size` too small for this ABI.
///
/// # Safety
///
/// `provider` and `state` must be valid. Each non-null text buffer must hold
/// its capacity in bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_transport_state(provider: *const CleatProvider, state: *mut CleatTransportState) -> bool {
    let (Some(provider), Some(state)) = (unsafe { provider.as_ref() }, unsafe { state.as_mut() }) else {
        return false;
    };
    if state.size < std::mem::size_of::<CleatTransportState>() {
        return false;
    }
    let status = provider.connection.read(|client| client.status().clone());
    state.connected = status.connected;
    state.retrying = status.retrying;
    state.error_len = unsafe { copy_text(status.error.as_deref().unwrap_or_default(), state.error, state.error_capacity) };
    state.warning_len = unsafe { copy_text(status.warning.as_deref().unwrap_or_default(), state.warning, state.warning_capacity) };
    true
}

/// Generation counter of the directory of sessions. Starts at 0
/// before the first snapshot arrives and bumps on every snapshot or delta;
/// callers poll it and re-read the directory when it changes.
///
/// # Safety
///
/// `provider` must be a valid provider pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_directory_generation(provider: *const CleatProvider) -> u64 {
    unsafe { provider.as_ref() }.map_or(0, |provider| provider.connection.read(|client| client.directory().generation))
}

/// Copy the current directory (session ids, opaque tags, state,
/// controller/watcher counts, sizes) into caller-visible storage. Entries are
/// sorted by session id. Only one directory may be live per provider; release
/// the previous one first.
///
/// # Safety
///
/// `provider` must be a valid provider pointer. `out` must point to writable
/// `CleatDirectory` storage. Pointers in `out` stay valid until
/// `cleat_provider_directory_release`.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_directory_snapshot(provider: *mut CleatProvider, out: *mut CleatDirectory) -> bool {
    let provider = match unsafe { provider.as_mut() } {
        Some(provider) => provider,
        None => return false,
    };
    if provider.last_directory.is_some() {
        return false;
    }
    let out = match unsafe { out.as_mut() } {
        Some(out) => out,
        None => return false,
    };
    let (generation, sessions) = provider.connection.read(|client| {
        let directory = client.directory();
        (directory.generation, directory.entries.values().cloned().collect())
    });
    let owned = OwnedDirectory::from_state(generation, sessions);
    *out = owned.directory;
    provider.last_directory = Some(owned);
    true
}

/// # Safety
///
/// `provider` must be a valid provider pointer. `directory` must be the live
/// directory returned by `cleat_provider_directory_snapshot`.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_directory_release(provider: *mut CleatProvider, directory: *mut CleatDirectory) {
    let Some(provider) = (unsafe { provider.as_mut() }) else {
        return;
    };
    if let Some(directory) = unsafe { directory.as_mut() } {
        *directory = CleatDirectory::default();
    }
    provider.last_directory = None;
}

/// # Safety
///
/// `provider` must be a valid provider pointer. `user_data` is stored
/// opaquely and passed back to `wake` when provider state transitions to dirty.
/// The callback is a scheduling nudge: it may run synchronously from a Cleat
/// API call today, and future backends may call it from provider-owned IO
/// threads. Callers should bounce to their session-owner thread before calling
/// session APIs.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_set_wake_callback(provider: *mut CleatProvider, wake: CleatWakeFn, user_data: *mut c_void) {
    if let Some(provider) = unsafe { provider.as_mut() } {
        *provider.wake.0.lock().unwrap_or_else(PoisonError::into_inner) = (wake, user_data as usize);
    }
}

/// # Safety
///
/// `provider` must be a pointer that a provider was opened as and that has not
/// already been closed.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_close(provider: *mut CleatProvider) {
    if !provider.is_null() {
        let provider = unsafe { Box::from_raw(provider) };
        provider.connection.shutdown();
        drop(provider);
    }
}
