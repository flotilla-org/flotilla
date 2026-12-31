use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    io,
    mem::zeroed,
    path::Path,
    ptr::{null, null_mut},
    sync::Mutex,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{ReadFile, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX},
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId, PeekNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{CreateEventW, OpenProcess, ResetEvent, SetEvent, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

pub use cleat_client::pipe::PipeStream as SessionStream;

use crate::deadline;

/// Connect, within the time of the verb that this thread runs.
pub fn try_connect_session_stream(socket_path: &Path) -> io::Result<SessionStream> {
    let Some(left) = deadline::remaining()? else { return cleat_client::pipe::connect(socket_path) };
    cleat_client::pipe::connect_within(socket_path, left).map_err(|err| {
        if err.kind() == io::ErrorKind::TimedOut {
            deadline::expired()
        } else {
            err
        }
    })
}

pub struct SessionListener {
    pipe_name: Vec<u16>,
    pending: Mutex<Option<PendingPipeInstance>>,
}

// Win32 HANDLE values are process-local kernel handle values. These wrappers
// own their handles and close them on drop, so moving them between threads is
// equivalent to moving a Unix file descriptor wrapper.
unsafe impl Send for SessionListener {}
unsafe impl Sync for SessionListener {}

impl SessionListener {
    pub fn accept(&self) -> io::Result<(SessionStream, ())> {
        let mut pending = self.pending.lock().map_err(|_| io::Error::other("session listener mutex poisoned"))?;
        let instance = pending.as_mut().ok_or_else(|| io::Error::other("session listener has no pending pipe instance"))?;
        if !instance.poll_connected()? {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "no named-pipe client is waiting"));
        }

        let instance = pending.take().expect("pending checked");
        *pending = Some(PendingPipeInstance::new(&self.pipe_name)?);
        // SAFETY: the instance was created for overlapped I/O and gives up its handle.
        Ok((unsafe { SessionStream::from_handle(instance.into_handle()) }, ()))
    }
}

impl Drop for SessionListener {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            if let Some(handle) = pending.take() {
                drop(handle);
            }
        }
    }
}

/// The process at the other end of a connection this one opened.
pub(crate) struct PeerProcess(HANDLE);

// As for the other handles here.
unsafe impl Send for PeerProcess {}

impl PeerProcess {
    pub fn of(stream: &SessionStream) -> io::Result<Self> {
        let mut pid = 0;
        // SAFETY: the stream owns a live pipe handle, and `pid` is live.
        if unsafe { GetNamedPipeServerProcessId(stream.handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this takes no pointers; the handle is checked and then owned.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(process))
    }

    pub fn exits_within(&self, timeout: Duration) -> bool {
        // The largest value means for ever.
        let timeout = timeout.as_millis().min(u32::MAX.into()) as u32;
        // SAFETY: this owns the live process handle.
        unsafe { WaitForSingleObject(self.0, timeout) == WAIT_OBJECT_0 }
    }
}

impl Drop for PeerProcess {
    fn drop(&mut self) {
        // SAFETY: this owns the handle and closes it once.
        unsafe { CloseHandle(self.0) };
    }
}

pub fn connect_session_stream(socket_path: &Path) -> Result<SessionStream, String> {
    try_connect_session_stream(socket_path).map_err(|err| format!("connect {}: {err}", socket_path.display()))
}

pub fn validate_session_socket_path(_socket_path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn bind_session_listener(socket_path: &Path) -> Result<SessionListener, String> {
    let pipe_name = pipe_name_for_socket_path(socket_path);
    let handle = PendingPipeInstance::new(&pipe_name).map_err(|err| format!("create named pipe {}: {err}", display_wide(&pipe_name)))?;
    fs::write(socket_path, display_wide(&pipe_name)).map_err(|err| format!("write named-pipe marker {}: {err}", socket_path.display()))?;

    Ok(SessionListener { pipe_name, pending: Mutex::new(Some(handle)) })
}

pub fn set_listener_nonblocking(_listener: &SessionListener, _nonblocking: bool) -> Result<(), String> {
    // Windows uses overlapped pipe operations for nonblocking readiness. PIPE_NOWAIT
    // is intentionally not used; Microsoft documents it as a LAN Manager
    // compatibility mode, not an async I/O mechanism.
    Ok(())
}

pub fn set_stream_nonblocking(_stream: &SessionStream, _nonblocking: bool) -> Result<(), String> {
    Ok(())
}

pub fn set_stream_read_timeout(stream: &SessionStream, timeout: Option<Duration>) -> Result<(), String> {
    stream.set_read_timeout(timeout);
    Ok(())
}

pub fn set_stream_write_timeout(stream: &SessionStream, timeout: Option<Duration>) -> Result<(), String> {
    stream.set_write_timeout(timeout);
    Ok(())
}

pub fn shutdown_stream(stream: &SessionStream) {
    stream.cancel();
}

struct PendingPipeInstance {
    handle: HANDLE,
    connect: Option<PendingConnect>,
}

impl PendingPipeInstance {
    fn new(pipe_name: &[u16]) -> io::Result<Self> {
        Ok(Self { handle: create_pipe_instance(pipe_name)?, connect: None })
    }

    fn poll_connected(&mut self) -> io::Result<bool> {
        if self.connect.is_none() {
            let mut connect = PendingConnect::new()?;
            let connected = unsafe { ConnectNamedPipe(self.handle, connect.overlapped_mut()) };
            if connected != 0 {
                return Ok(true);
            }
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => {
                    unsafe {
                        SetEvent(connect.event);
                    }
                    return Ok(true);
                }
                ERROR_IO_PENDING => {
                    self.connect = Some(connect);
                    return Ok(false);
                }
                ERROR_NO_DATA => return self.disconnect_closed_client(),
                ERROR_PIPE_LISTING_ALIAS => return Ok(false),
                err => return Err(io_error_from_code(err)),
            }
        }

        let connect = self.connect.as_mut().expect("connect initialized");
        match unsafe { WaitForSingleObject(connect.event, 0) } {
            WAIT_TIMEOUT => Ok(false),
            WAIT_OBJECT_0 => {
                let mut transferred = 0;
                let ok = unsafe { GetOverlappedResult(self.handle, connect.overlapped_mut(), &mut transferred, 0) };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_PIPE_CONNECTED {
                        self.connect = None;
                        Ok(true)
                    } else if err == ERROR_NO_DATA {
                        self.disconnect_closed_client()
                    } else {
                        Err(io_error_from_code(err))
                    }
                } else {
                    self.connect = None;
                    Ok(true)
                }
            }
            status => Err(io::Error::other(format!("WaitForSingleObject connect returned {status}"))),
        }
    }

    fn disconnect_closed_client(&mut self) -> io::Result<bool> {
        // A startup probe can connect and close before our first accept poll.
        // ERROR_NO_DATA leaves the instance connected to that closed client;
        // retrying ConnectNamedPipe alone would keep it busy forever.
        self.connect = None;
        if unsafe { DisconnectNamedPipe(self.handle) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(false)
        }
    }

    fn into_handle(mut self) -> HANDLE {
        self.connect = None;
        let handle = self.handle;
        self.handle = null_mut();
        handle
    }
}

impl Drop for PendingPipeInstance {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CancelIoEx(self.handle, null_mut());
                CloseHandle(self.handle);
            }
        }
    }
}

struct PendingConnect {
    event: HANDLE,
    overlapped: Box<OVERLAPPED>,
}

impl PendingConnect {
    fn new() -> io::Result<Self> {
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut overlapped = Box::new(unsafe { zeroed::<OVERLAPPED>() });
        overlapped.hEvent = event;
        Ok(Self { event, overlapped })
    }

    fn overlapped_mut(&mut self) -> *mut OVERLAPPED {
        &mut *self.overlapped
    }
}

impl Drop for PendingConnect {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.event);
        }
    }
}

pub(crate) struct OverlappedRead {
    handle: HANDLE,
    event: HANDLE,
    overlapped: Box<OVERLAPPED>,
    buffer: Vec<u8>,
    pending: bool,
}

impl OverlappedRead {
    pub(crate) fn new(stream: &SessionStream, capacity: usize) -> io::Result<Self> {
        let handle = stream.handle();
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut overlapped = Box::new(unsafe { zeroed::<OVERLAPPED>() });
        overlapped.hEvent = event;
        Ok(Self { handle, event, overlapped, buffer: vec![0; capacity], pending: false })
    }

    pub(crate) fn poll(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.poll_timeout(Duration::ZERO)
    }

    pub(crate) fn poll_timeout(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        if !self.pending {
            unsafe {
                ResetEvent(self.event);
            }
            *self.overlapped = unsafe { zeroed::<OVERLAPPED>() };
            self.overlapped.hEvent = self.event;
            let mut read = 0;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    self.buffer.as_mut_ptr(),
                    self.buffer.len().min(u32::MAX as usize) as u32,
                    &mut read,
                    &mut *self.overlapped,
                )
            };
            if ok != 0 {
                return Ok(Some(self.buffer[..read as usize].to_vec()));
            }
            match unsafe { GetLastError() } {
                ERROR_IO_PENDING => self.pending = true,
                ERROR_BROKEN_PIPE | ERROR_OPERATION_ABORTED | ERROR_NO_DATA => return Ok(Some(Vec::new())),
                err => return Err(io_error_from_code(err)),
            }
        }

        match unsafe { WaitForSingleObject(self.event, wait_timeout_ms(timeout)) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut transferred = 0;
                let ok = unsafe { GetOverlappedResult(self.handle, &*self.overlapped, &mut transferred, 0) };
                self.pending = false;
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    match err {
                        ERROR_BROKEN_PIPE | ERROR_OPERATION_ABORTED | ERROR_NO_DATA => Ok(Some(Vec::new())),
                        _ => Err(io_error_from_code(err)),
                    }
                } else {
                    Ok(Some(self.buffer[..transferred as usize].to_vec()))
                }
            }
            status => Err(io::Error::other(format!("WaitForSingleObject read returned {status}"))),
        }
    }
}

impl Drop for OverlappedRead {
    fn drop(&mut self) {
        unsafe {
            if self.pending {
                CancelIoEx(self.handle, &*self.overlapped);
                let mut transferred = 0;
                let _ = GetOverlappedResult(self.handle, &*self.overlapped, &mut transferred, 1);
            }
            CloseHandle(self.event);
        }
    }
}

// windows-sys imports Win32 constants as static values, which cannot be used
// directly in Rust match patterns.
const ERROR_PIPE_LISTING_ALIAS: u32 = ERROR_PIPE_LISTENING;

fn create_pipe_instance(pipe_name: &[u16]) -> io::Result<HANDLE> {
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT;
    let handle = unsafe {
        CreateNamedPipeW(pipe_name.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, pipe_mode, 255, 64 * 1024, 64 * 1024, 0, null())
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(handle)
    }
}

pub(crate) fn handle_has_available_bytes(handle: HANDLE) -> Result<bool, String> {
    let mut available = 0;
    let ok = unsafe { PeekNamedPipe(handle, null_mut(), 0, null_mut(), &mut available, null_mut()) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        match err {
            ERROR_BROKEN_PIPE | ERROR_OPERATION_ABORTED | ERROR_NO_DATA => Ok(false),
            _ => Err(format!("peek named pipe: {}", io_error_from_code(err))),
        }
    } else {
        Ok(available > 0)
    }
}

fn pipe_name_for_socket_path(socket_path: &Path) -> Vec<u16> {
    let mut hasher = DefaultHasher::new();
    socket_path.to_string_lossy().hash(&mut hasher);
    format!(r"\\.\pipe\cleat-{:016x}", hasher.finish()).encode_utf16().chain(Some(0)).collect()
}

fn display_wide(value: &[u16]) -> String {
    String::from_utf16_lossy(value.strip_suffix(&[0]).unwrap_or(value))
}

fn wait_timeout_ms(timeout: Duration) -> u32 {
    timeout.as_millis().min(u32::MAX as u128) as u32
}

fn io_error_from_code(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        path::PathBuf,
        thread,
        time::Instant,
    };

    use super::*;

    #[test]
    fn listener_recovers_when_probe_disconnects_before_first_accept() {
        let temp = tempfile::tempdir().unwrap();
        let socket_path = temp.path().join("socket");
        let listener = bind_session_listener(&socket_path).unwrap();
        // Deterministically exercise the startup probe race: no accept has
        // called ConnectNamedPipe when the client's handle is closed.
        drop(connect_session_stream(&socket_path).unwrap());
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        let client = thread::spawn(move || {
            let mut stream = connect_session_stream(&socket_path).unwrap();
            set_stream_read_timeout(&stream, Some(Duration::from_secs(5))).unwrap();
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [42]);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "listener stayed busy after the probe disconnected");
                    thread::sleep(Duration::from_millis(1));
                }
                Err(err) => panic!("accept: {err}"),
            }
        };
        stream.write_all(&[42]).unwrap();
        client.join().unwrap();
    }

    #[test]
    fn read_timeout_cancels_pending_io_and_stream_remains_usable() {
        let temp = tempfile::tempdir().unwrap();
        let socket_path = temp.path().join("socket");
        let listener = bind_session_listener(&socket_path).unwrap();
        let (timed_out_tx, timed_out_rx) = std::sync::mpsc::channel();
        let client = thread::spawn(move || {
            let mut stream = connect_session_stream(&socket_path).unwrap();
            set_stream_read_timeout(&stream, Some(Duration::from_millis(30))).unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap_err().kind(), io::ErrorKind::TimedOut);
            timed_out_tx.send(()).unwrap();
            set_stream_read_timeout(&stream, Some(Duration::from_secs(2))).unwrap();
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [42]);
        });
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(1)),
                Err(err) => panic!("accept: {err}"),
            }
        };
        timed_out_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        stream.write_all(&[42]).unwrap();
        client.join().unwrap();
    }

    #[test]
    fn pending_read_reports_eof_when_peer_closes() {
        let temp = tempfile::tempdir().unwrap();
        let socket_path = temp.path().join("socket");
        let listener = bind_session_listener(&socket_path).expect("bind listener");
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let client = thread::spawn(move || {
            let mut stream = connect_session_stream(&socket_path).expect("connect client");
            let mut response = [0; 4];
            stream.read_exact(&mut response).expect("read response");
            assert_eq!(&response, b"done");
            ready_tx.send(()).unwrap();
            let mut trailing = Vec::new();
            stream.read_to_end(&mut trailing).expect("peer closure is EOF");
            assert!(trailing.is_empty());
        });
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(value) => break value,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(1)),
                Err(err) => panic!("accept: {err}"),
            }
        };
        stream.write_all(b"done").expect("write response");
        ready_rx.recv().unwrap();
        // Keep the peer open long enough for the client's next read to pend.
        thread::sleep(Duration::from_millis(50));
        drop(stream);
        client.join().expect("client thread");
    }

    #[test]
    fn a_pipe_path_connects_to_that_pipe() {
        let temp = tempfile::tempdir().unwrap();
        let socket_path = temp.path().join("socket");
        let listener = bind_session_listener(&socket_path).expect("bind listener");
        set_listener_nonblocking(&listener, true).expect("listener nonblocking");
        let pipe = PathBuf::from(fs::read_to_string(&socket_path).unwrap());
        assert!(pipe.to_str().unwrap().starts_with(r"\\.\pipe\"), "{pipe:?}");

        let client = thread::spawn(move || {
            let mut stream = connect_session_stream(&pipe).expect("connect by pipe name");
            stream.write_all(b"ping").expect("write ping");
        });
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(value) => break value,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
                Err(err) => panic!("accept: {err}"),
            }
        };
        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).expect("read ping");
        assert_eq!(&buf, b"ping");
        client.join().expect("client thread");
    }

    #[test]
    fn named_pipe_stream_round_trips_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let socket_path = temp.path().join("socket");
        let listener = bind_session_listener(&socket_path).expect("bind listener");
        set_listener_nonblocking(&listener, true).expect("listener nonblocking");

        let client = thread::spawn({
            let socket_path = socket_path.clone();
            move || {
                let mut stream = connect_session_stream(&socket_path).expect("connect client");
                stream.write_all(b"ping").expect("write ping");
                let mut buf = [0u8; 4];
                stream.read_exact(&mut buf).expect("read pong");
                assert_eq!(&buf, b"pong");
            }
        });

        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(value) => break value,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
                Err(err) => panic!("accept: {err}"),
            }
        };

        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).expect("read ping");
        assert_eq!(&buf, b"ping");
        stream.write_all(b"pong").expect("write pong");
        client.join().expect("client thread");
    }
}
