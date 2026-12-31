//! A named pipe as a byte stream: what a local socket is on Windows.
use std::{
    cell::Cell,
    fs,
    io::{self, Read, Write},
    mem::zeroed,
    path::Path,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, DuplicateHandle, GetLastError, DUPLICATE_SAME_ACCESS, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
        ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING},
    System::{
        Pipes::WaitNamedPipeW,
        Threading::{CreateEventW, GetCurrentProcess, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

#[derive(Debug)]
pub struct PipeStream {
    handle: HANDLE,
    /// Shared by every clone.
    cancelled: Arc<AtomicBool>,
    read_timeout: Cell<Option<Duration>>,
    write_timeout: Cell<Option<Duration>>,
}

// A Win32 handle belongs to the process, not to a thread, and this owns its own.
unsafe impl Send for PipeStream {}

impl PipeStream {
    /// Take over a pipe's handle, opened for overlapped I/O.
    ///
    /// # Safety
    /// `handle` must be such a handle, open, and owned by nobody else.
    pub unsafe fn from_handle(handle: HANDLE) -> Self {
        Self { handle, cancelled: Arc::default(), read_timeout: Cell::new(None), write_timeout: Cell::new(None) }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        let process = unsafe { GetCurrentProcess() };
        let mut handle = null_mut();
        let ok = unsafe { DuplicateHandle(process, self.handle, process, &mut handle, 0, 0, DUPLICATE_SAME_ACCESS) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: the duplicate was just made and has no other owner.
            let mut stream = unsafe { Self::from_handle(handle) };
            stream.cancelled = Arc::clone(&self.cancelled);
            stream.read_timeout.set(self.read_timeout.get());
            stream.write_timeout.set(self.write_timeout.get());
            Ok(stream)
        }
    }

    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        self.read_timeout.set(timeout);
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) {
        self.write_timeout.set(timeout);
    }

    /// Stop every read and write on the pipe, under way or still to come:
    /// reads end as at the end of the stream.
    pub fn cancel(&self) {
        // First, so that one that starts too late to be cancelled here sees it.
        self.cancelled.store(true, Ordering::SeqCst);
        // SAFETY: this owns the live handle; a null OVERLAPPED means all.
        unsafe { CancelIoEx(self.handle, null_mut()) };
    }
}

impl Drop for PipeStream {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Ok(0);
        }
        overlapped_read_blocking(self.handle, buf, self.read_timeout.get(), &self.cancelled)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Ok(0);
        }
        overlapped_write_blocking(self.handle, buf, self.write_timeout.get(), &self.cancelled)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Connect to the pipe that `path` names, or that the marker file there names.
pub fn connect(socket_path: &Path) -> io::Result<PipeStream> {
    connect_within(socket_path, Duration::from_secs(10))
}

/// As [`connect`], waiting no longer than `limit` for a pipe that is busy.
pub fn connect_within(socket_path: &Path, limit: Duration) -> io::Result<PipeStream> {
    let pipe_name = match pipe_path(socket_path) {
        Some(pipe_name) => pipe_name,
        None => pipe_name_from_marker_file(socket_path)?,
    };
    let handle = open_pipe(&pipe_name, limit)?;
    // SAFETY: just opened so, and owned by nobody else.
    Ok(unsafe { PipeStream::from_handle(handle) })
}

fn overlapped_read_blocking(handle: HANDLE, buf: &mut [u8], timeout: Option<Duration>, cancelled: &AtomicBool) -> io::Result<usize> {
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut overlapped: OVERLAPPED = unsafe { zeroed() };
    overlapped.hEvent = event;
    let mut read = 0;
    let ok = unsafe { ReadFile(handle, buf.as_mut_ptr(), buf.len().min(u32::MAX as usize) as u32, &mut read, &mut overlapped) };
    let result = if ok != 0 {
        Ok(read as usize)
    } else {
        match unsafe { GetLastError() } {
            ERROR_IO_PENDING => wait_overlapped(handle, &mut overlapped, timeout, cancelled),
            err => Err(io_error_from_code(err)),
        }
    };
    unsafe {
        CloseHandle(event);
    }
    // A pipe may close either during ReadFile or while its overlapped read
    // is pending. Both paths must have the same Read/EOF semantics.
    match result {
        Err(err) if err.raw_os_error().is_some_and(|code| code == ERROR_BROKEN_PIPE as i32 || code == ERROR_OPERATION_ABORTED as i32) => {
            Ok(0)
        }
        result => result,
    }
}

fn overlapped_write_blocking(handle: HANDLE, buf: &[u8], timeout: Option<Duration>, cancelled: &AtomicBool) -> io::Result<usize> {
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut overlapped: OVERLAPPED = unsafe { zeroed() };
    overlapped.hEvent = event;
    let mut written = 0;
    let ok = unsafe { WriteFile(handle, buf.as_ptr(), buf.len().min(u32::MAX as usize) as u32, &mut written, &mut overlapped) };
    let result = if ok != 0 {
        Ok(written as usize)
    } else {
        match unsafe { GetLastError() } {
            ERROR_IO_PENDING => wait_overlapped(handle, &mut overlapped, timeout, cancelled),
            ERROR_BROKEN_PIPE | ERROR_OPERATION_ABORTED => Ok(0),
            err => Err(io_error_from_code(err)),
        }
    };
    unsafe {
        CloseHandle(event);
    }
    result
}

fn wait_overlapped(handle: HANDLE, overlapped: &mut OVERLAPPED, timeout: Option<Duration>, cancelled: &AtomicBool) -> io::Result<usize> {
    if cancelled.load(Ordering::SeqCst) {
        // SAFETY: the operation is pending, and is waited for below.
        unsafe { CancelIoEx(handle, overlapped) };
    }
    match unsafe { WaitForSingleObject(overlapped.hEvent, timeout.map(wait_timeout_ms).unwrap_or(u32::MAX)) } {
        WAIT_OBJECT_0 => {
            let mut transferred = 0;
            let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(transferred as usize)
            }
        }
        status => {
            // The kernel may still own the stack OVERLAPPED and caller's buffer.
            // Cancel and reap before either can be freed, including on timeout.
            unsafe {
                CancelIoEx(handle, overlapped);
                let mut transferred = 0;
                let _ = GetOverlappedResult(handle, overlapped, &mut transferred, 1);
            }
            if status == WAIT_TIMEOUT {
                Err(io::Error::new(io::ErrorKind::TimedOut, "named-pipe operation timed out"))
            } else {
                Err(io::Error::other(format!("WaitForSingleObject overlapped returned {status}")))
            }
        }
    }
}

fn open_pipe(pipe_name: &[u16], limit: Duration) -> io::Result<HANDLE> {
    let deadline = Instant::now() + limit;
    loop {
        let handle = unsafe {
            CreateFileW(pipe_name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, null_mut())
        };
        if handle != INVALID_HANDLE_VALUE {
            return Ok(handle);
        }

        let error = unsafe { GetLastError() };
        match error {
            ERROR_PIPE_BUSY => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out waiting for named pipe"));
                }
                let remaining_ms = deadline.saturating_duration_since(now).as_millis().min(5_000) as u32;
                let waited = unsafe { WaitNamedPipeW(pipe_name.as_ptr(), remaining_ms) };
                if waited == 0 {
                    let err = io::Error::last_os_error();
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, format!("timed out waiting for named pipe: {err}")));
                    }
                }
            }
            ERROR_FILE_NOT_FOUND => return Err(io_error_from_code(error)),
            _ => return Err(io_error_from_code(error)),
        }
    }
}

/// A path that names a pipe itself (`\\.\pipe\...`), as a Tender Binding's
/// Local Endpoint does, rather than a marker file holding a pipe's name.
fn pipe_path(socket_path: &Path) -> Option<Vec<u16>> {
    let path = socket_path.to_str()?;
    let prefix = path.get(..9)?;
    (prefix.eq_ignore_ascii_case(r"\\.\pipe\") || prefix.eq_ignore_ascii_case(r"\\?\pipe\"))
        .then(|| path.encode_utf16().chain(Some(0)).collect())
}

fn pipe_name_from_marker_file(socket_path: &Path) -> io::Result<Vec<u16>> {
    let pipe_name = fs::read_to_string(socket_path)?;
    let pipe_name = pipe_name.trim_end_matches(['\r', '\n']);
    if pipe_name.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("empty named-pipe marker {}", socket_path.display())));
    }
    Ok(pipe_name.encode_utf16().chain(Some(0)).collect())
}

fn wait_timeout_ms(timeout: Duration) -> u32 {
    timeout.as_millis().min(u32::MAX as u128) as u32
}

fn io_error_from_code(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pipe_namespace_path_is_taken_as_a_pipe() {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        for pipe in [r"\\.\pipe\tender\b\x", r"\\?\pipe\tender\b\x", r"\\.\PIPE\tender\b\x"] {
            assert_eq!(pipe_path(Path::new(pipe)), Some(wide(pipe)), "{pipe}");
        }
        for marker in [r"C:\Users\x\socket", r"\\server\pipe\x", r"\\.\pipe", "socket", "\\\\.\\pipe\u{e9}x"] {
            assert_eq!(pipe_path(Path::new(marker)), None, "{marker}");
        }
    }
}
