#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle as OwnedFd;
use std::ptr::NonNull;
#[cfg(unix)]
use std::{fs::File, os::fd::AsRawFd};

use crate::{
    error::{CaptureTransferError, Result},
    model::PayloadKind,
};

/// A shared-memory mapping and the OS object that backs it.
///
/// On Unix the backing is an anonymous memfd/shm object identified by its fd.
/// On Windows it is an unnamed pagefile-backed section identified only by its
/// handle, so later setup-channel work can duplicate the handle into a
/// verified peer process (Wheelhouse ADR 0011).
#[derive(Debug)]
pub struct SharedMemorySegment {
    ptr: NonNull<u8>,
    len: usize,
    writable: bool,
    #[cfg(unix)]
    _file: File,
    #[cfg(windows)]
    mapping: OwnedFd,
}

// SAFETY: SharedMemorySegment owns a shared mapping. Shared reads are safe;
// producer writes use explicit offset/length APIs and are guarded by the slot
// manager so pinned ranges are not overwritten. Drop unmaps only when the final
// owner goes away.
unsafe impl Send for SharedMemorySegment {}
// SAFETY: Interior-mutable writes through with_slice_at_mut/write_at are safe
// across threads only under the VideoSlotManager claim/commit discipline: claims
// reserve exclusive slot ranges, and committed frames are not overwritten while
// pinned by consumers.
unsafe impl Sync for SharedMemorySegment {}

impl SharedMemorySegment {
    /// Raw access for internal typed shared-memory layouts. Unlike `as_slice`,
    /// this does not construct a plain reference spanning mutable atomic words.
    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub const fn payload_kind(&self) -> PayloadKind {
        PayloadKind::CpuShm
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: ptr points to a live mapping of len bytes owned by self.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    #[must_use]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        assert!(self.writable);
        // SAFETY: ptr points to a live mutable mapping of len bytes owned by self.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    #[must_use]
    pub fn slice_at(&self, offset: usize, len: usize) -> &[u8] {
        assert!(offset <= self.len);
        assert!(len <= self.len - offset);
        // SAFETY: offset and len were bounds-checked against the live mapping.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr().add(offset), len) }
    }

    pub fn with_slice_at_mut<R>(&self, offset: usize, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
        assert!(self.writable);
        assert!(offset <= self.len);
        assert!(len <= self.len - offset);
        // SAFETY: offset and len were bounds-checked. The slot manager only
        // hands this out for producer-owned slots that are not pinned.
        let slice = unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr().add(offset), len) };
        f(slice)
    }

    pub fn write_at(&self, offset: usize, bytes: &[u8]) {
        assert!(self.writable);
        assert!(offset <= self.len);
        assert!(bytes.len() <= self.len - offset);
        // SAFETY: offset and len were bounds-checked. Callers only write into a
        // producer-owned slot that is not pinned by acquired frames.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.as_ptr().add(offset), bytes.len());
        }
    }
}

#[cfg(unix)]
impl SharedMemorySegment {
    pub fn new(len: usize) -> Result<Self> {
        Self::create(len, false).map(|(segment, _)| segment)
    }

    /// A new segment plus a descriptor that maps it only read-only and can
    /// neither write nor resize it: for a ring no reader may corrupt.
    pub fn with_read_only_fd(len: usize) -> Result<(Self, OwnedFd)> {
        let (segment, read_only) = Self::create(len, true)?;
        Ok((segment, read_only.expect("read-only descriptor requested").into()))
    }

    fn create(len: usize, read_only: bool) -> Result<(Self, Option<File>)> {
        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }

        let (file, read_only) = create_anonymous_backing(len, read_only)?;

        // SAFETY: mmap is called with a valid file descriptor, non-zero length,
        // and read/write shared permissions. The mapping is released in Drop.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };

        if raw == libc::MAP_FAILED {
            return Err(CaptureTransferError::SharedMemory {
                operation: "mmap",
                message: std::io::Error::last_os_error().to_string(),
            });
        }

        // Linux: this seal only stops later writable mappings and writes, so
        // it follows the producer's own mapping.
        #[cfg(target_os = "linux")]
        if read_only.is_some() {
            seal(&file, libc::F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL)?;
        }
        let segment = Self {
            ptr: NonNull::new(raw.cast::<u8>()).expect("mmap returned null without MAP_FAILED"),
            len,
            writable: true,
            _file: file,
        };
        Ok((segment, read_only))
    }

    pub fn map_read_only(fd: OwnedFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }
        let file = File::from(fd);
        let backing_len = file.metadata().map_err(|error| CaptureTransferError::SharedMemory {
            operation: "stat-read-only",
            message: error.to_string(),
        })?;
        if len as u64 > backing_len.len() {
            return Err(CaptureTransferError::SharedMemory {
                operation: "mmap-read-only",
                message: format!("requested map length {len} exceeds backing file length {}", backing_len.len()),
            });
        }
        // SAFETY: mmap is called with a valid fd, non-zero length, and read-only
        // shared permissions. The mapping is released in Drop.
        let raw = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if raw == libc::MAP_FAILED {
            return Err(CaptureTransferError::SharedMemory {
                operation: "mmap-read-only",
                message: std::io::Error::last_os_error().to_string(),
            });
        }
        Ok(Self {
            ptr: NonNull::new(raw.cast::<u8>()).expect("mmap returned null without MAP_FAILED"),
            len,
            writable: false,
            _file: file,
        })
    }

    pub fn map_read_write(fd: OwnedFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }
        let file = File::from(fd);
        let backing_len = file.metadata().map_err(|error| CaptureTransferError::SharedMemory {
            operation: "stat-read-write",
            message: error.to_string(),
        })?;
        if len as u64 > backing_len.len() {
            return Err(CaptureTransferError::SharedMemory {
                operation: "mmap-read-write",
                message: format!("requested map length {len} exceeds backing file length {}", backing_len.len()),
            });
        }
        // SAFETY: mmap is called with a valid fd, non-zero length, and
        // read/write shared permissions. The mapping is released in Drop.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(CaptureTransferError::SharedMemory {
                operation: "mmap-read-write",
                message: std::io::Error::last_os_error().to_string(),
            });
        }
        Ok(Self {
            ptr: NonNull::new(raw.cast::<u8>()).expect("mmap returned null without MAP_FAILED"),
            len,
            writable: true,
            _file: file,
        })
    }

    pub fn try_clone_fd(&self) -> Result<OwnedFd> {
        self._file
            .try_clone()
            .map(OwnedFd::from)
            .map_err(|error| CaptureTransferError::SharedMemory {
                operation: "clone-fd",
                message: error.to_string(),
            })
    }
}

#[cfg(unix)]
impl Drop for SharedMemorySegment {
    fn drop(&mut self) {
        // SAFETY: ptr/len describe the mapping created in new. The kernel keeps
        // the anonymous backing object alive while any other fd or mapping
        // (including in other processes) still references it.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

#[cfg(windows)]
impl SharedMemorySegment {
    /// Creates an unnamed, pagefile-backed section of `len` bytes and maps it
    /// read/write. The kernel zero-fills the section, and it lives until every
    /// handle and view of it (in any process) is gone.
    pub fn new(len: usize) -> Result<Self> {
        use std::os::windows::io::FromRawHandle;

        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::Memory::{CreateFileMappingW, PAGE_READWRITE},
        };

        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }
        let size = len as u64;
        // SAFETY: INVALID_HANDLE_VALUE requests a pagefile-backed section. Null
        // security attributes give a non-inheritable handle, and a null name
        // keeps the section out of every object namespace: the handle is the
        // only way to reach it.
        let raw = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                std::ptr::null(),
            )
        };
        if raw.is_null() {
            return Err(CaptureTransferError::SharedMemory {
                operation: "create-file-mapping",
                message: std::io::Error::last_os_error().to_string(),
            });
        }
        // SAFETY: raw is a fresh section handle owned by nothing else.
        let mapping = unsafe { OwnedFd::from_raw_handle(raw) };
        Self::map_view(mapping, len, true, "map-view")
    }

    /// A new segment plus a section handle with only `FILE_MAP_READ`: for a
    /// ring no reader may corrupt.
    pub fn with_read_only_fd(len: usize) -> Result<(Self, OwnedFd)> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};

        use windows_sys::Win32::{
            Foundation::DuplicateHandle,
            System::{Memory::FILE_MAP_READ, Threading::GetCurrentProcess},
        };

        let segment = Self::new(len)?;
        let mut handle = std::ptr::null_mut();
        // SAFETY: the source is this segment's live section handle; the
        // duplicate is a new, non-inheritable handle in this process.
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                segment.mapping.as_raw_handle(),
                GetCurrentProcess(),
                &mut handle,
                FILE_MAP_READ,
                0,
                0,
            )
        };
        if duplicated == 0 {
            return Err(CaptureTransferError::SharedMemory {
                operation: "duplicate-read-only",
                message: std::io::Error::last_os_error().to_string(),
            });
        }
        // SAFETY: DuplicateHandle succeeded, so handle is owned by nothing else.
        Ok((segment, unsafe { OwnedFd::from_raw_handle(handle) }))
    }

    /// Maps `len` bytes of the section read-only. Like the macOS guard (whose
    /// shm objects are page-rounded), the length check is page-granular: `len`
    /// may exceed the created size up to the next page boundary, where the
    /// kernel-zeroed tail of the last page is visible.
    pub fn map_read_only(handle: OwnedFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }
        Self::map_view(handle, len, false, "mmap-read-only")
    }

    /// Maps `len` bytes of the section read/write, with the same page-granular
    /// length check as [`Self::map_read_only`].
    pub fn map_read_write(handle: OwnedFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CaptureTransferError::InvalidSharedMemoryLength);
        }
        Self::map_view(handle, len, true, "mmap-read-write")
    }

    /// Borrows the section handle that identifies this mapping, for example to
    /// `DuplicateHandle` it (possibly with reduced `FILE_MAP_*` access) into a
    /// verified peer process. The segment keeps ownership of the handle.
    #[must_use]
    pub fn mapping_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        use std::os::windows::io::AsHandle;

        self.mapping.as_handle()
    }

    /// Duplicates the section handle within this process with the same access:
    /// the Windows counterpart of cloning the backing fd on Unix.
    pub fn try_clone_fd(&self) -> Result<OwnedFd> {
        self.mapping.try_clone().map_err(|error| CaptureTransferError::SharedMemory {
            operation: "clone-fd",
            message: error.to_string(),
        })
    }

    /// Maps the whole section, checks that the first `len` bytes are committed
    /// with the requested access, and exposes them. The size check is
    /// page-granular because a section handle has no documented size query.
    fn map_view(mapping: OwnedFd, len: usize, writable: bool, operation: &'static str) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::System::Memory::{
            FILE_MAP_READ, FILE_MAP_WRITE, MEM_COMMIT, MEMORY_BASIC_INFORMATION, MapViewOfFile, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
        };

        let access = if writable { FILE_MAP_READ | FILE_MAP_WRITE } else { FILE_MAP_READ };
        // SAFETY: mapping is a valid section handle; a zero length maps the
        // whole section. The view is released in Drop, or below on error.
        let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), access, 0, 0, 0) };
        let Some(ptr) = NonNull::new(view.Value.cast::<u8>()) else {
            return Err(CaptureTransferError::SharedMemory {
                operation,
                message: std::io::Error::last_os_error().to_string(),
            });
        };

        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::uninit();
        // SAFETY: info is a writable buffer of the size passed; ptr is the base
        // of the view mapped above.
        let written = unsafe { VirtualQuery(ptr.as_ptr().cast(), info.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>()) };
        if written == 0 {
            let message = std::io::Error::last_os_error().to_string();
            unmap_view(ptr);
            return Err(CaptureTransferError::SharedMemory {
                operation: "query-view",
                message,
            });
        }
        // SAFETY: VirtualQuery returned non-zero, so it filled info.
        let info = unsafe { info.assume_init() };
        // MapViewOfFile can succeed for SEC_RESERVE sections without committing
        // any pages. VirtualQuery groups pages with the same state/protection,
        // so these access checks and the length check cover the entire range.
        let allowed_protection = if writable {
            // Writes must reach shared storage, not a private copy-on-write page.
            PAGE_READWRITE | PAGE_EXECUTE_READWRITE
        } else {
            PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
        };
        if info.State != MEM_COMMIT || info.Protect & PAGE_GUARD != 0 || info.Protect & allowed_protection == 0 {
            unmap_view(ptr);
            return Err(CaptureTransferError::SharedMemory {
                operation,
                message: format!(
                    "section view is not committed with the requested access (writable={writable}, state={:#x}, protection={:#x})",
                    info.State, info.Protect
                ),
            });
        }
        let region_len = info.RegionSize;
        if len > region_len {
            unmap_view(ptr);
            return Err(CaptureTransferError::SharedMemory {
                operation,
                message: format!("requested map length {len} exceeds page-rounded section view length {region_len}"),
            });
        }
        Ok(Self {
            ptr,
            len,
            writable,
            mapping,
        })
    }
}

#[cfg(windows)]
fn unmap_view(base: NonNull<u8>) {
    use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};

    // SAFETY: base is the address MapViewOfFile returned for a view that has
    // not been unmapped yet; callers unmap each view exactly once.
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
            Value: base.as_ptr().cast(),
        });
    }
}

#[cfg(windows)]
impl Drop for SharedMemorySegment {
    fn drop(&mut self) {
        // The section outlives this view while any other handle or view
        // (including in other processes) references it; `mapping` closes this
        // segment's handle after the view is gone.
        unmap_view(self.ptr);
    }
}

/// Creates the anonymous memory object backing a segment.
///
/// The object must never appear in a filesystem namespace once this returns:
/// the fd (and fds passed to consumers) is the only handle, so a killed
/// process leaks nothing, and pages are swap-backed rather than written back
/// to disk by the pager.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn create_anonymous_backing(len: usize, read_only: bool) -> Result<(File, Option<File>)> {
    use std::{
        ffi::CString,
        os::fd::FromRawFd,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_SEGMENT_ID: AtomicU64 = AtomicU64::new(1);

    for _ in 0..64 {
        let id = NEXT_SEGMENT_ID.fetch_add(1, Ordering::Relaxed);
        // POSIX shm names are capped at PSHMNAMLEN (31) bytes on macOS; hex
        // pid + id stays within it. The name only exists between shm_open and
        // shm_unlink below; uniqueness just avoids EEXIST against strays.
        let name = CString::new(format!("/js.{:x}.{id:x}", std::process::id())).expect("shm name contains no NUL");
        // SAFETY: name is a valid NUL-terminated string; mode is passed for O_CREAT.
        let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600 as libc::c_uint) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EEXIST) {
                continue;
            }
            return Err(CaptureTransferError::SharedMemory {
                operation: "shm-open",
                message: error.to_string(),
            });
        }
        // SAFETY: fd was just returned by shm_open and is owned by nothing else.
        let file = unsafe { File::from_raw_fd(fd) };
        // A read-only open while the name exists is the only route to a
        // descriptor that can never map the object writable.
        let read_only = read_only
            .then(|| {
                // SAFETY: name is the valid NUL-terminated string opened above.
                let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY) };
                // SAFETY: a non-negative fd was just returned and is owned by nothing else.
                (fd >= 0)
                    .then(|| unsafe { File::from_raw_fd(fd) })
                    .ok_or_else(std::io::Error::last_os_error)
            })
            .transpose();
        // Drop the name immediately: the kernel refcounts the object (xnu holds
        // a usecount reference per fd and mapping), so only handles keep it
        // alive from here on.
        // SAFETY: name is the valid NUL-terminated string opened above.
        let _ = unsafe { libc::shm_unlink(name.as_ptr()) };
        // ftruncate is only honoured once for a macOS shm object; segments are
        // sized exactly once at creation and pools are replaced, never resized.
        file.set_len(len as u64).map_err(|error| CaptureTransferError::SharedMemory {
            operation: "resize",
            message: error.to_string(),
        })?;
        let read_only = read_only.map_err(|error| CaptureTransferError::SharedMemory {
            operation: "shm-open-read-only",
            message: error.to_string(),
        })?;
        return Ok((file, read_only));
    }
    Err(CaptureTransferError::SharedMemory {
        operation: "shm-open",
        message: "could not find an unused shm name".to_string(),
    })
}

#[cfg(target_os = "linux")]
fn create_anonymous_backing(len: usize, read_only: bool) -> Result<(File, Option<File>)> {
    use std::os::fd::FromRawFd;

    // The name is purely diagnostic (/proc/self/fd); memfds are anonymous.
    let name = c"jackstay-segment";
    // SAFETY: name is a valid NUL-terminated string.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(CaptureTransferError::SharedMemory {
            operation: "memfd-create",
            message: std::io::Error::last_os_error().to_string(),
        });
    }
    // SAFETY: fd was just returned by memfd_create and is owned by nothing else.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(len as u64).map_err(|error| CaptureTransferError::SharedMemory {
        operation: "resize",
        message: error.to_string(),
    })?;
    // Segments are sized once; no peer holding the fd may truncate it under a
    // mapping (SIGBUS) or grow it.
    seal(&file, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW)?;
    let read_only = read_only
        .then(|| file.try_clone())
        .transpose()
        .map_err(|error| CaptureTransferError::SharedMemory {
            operation: "clone-fd",
            message: error.to_string(),
        })?;
    Ok((file, read_only))
}

#[cfg(target_os = "linux")]
fn seal(file: &File, seals: libc::c_int) -> Result<()> {
    // SAFETY: fcntl with F_ADD_SEALS takes an integer argument and a live fd.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(CaptureTransferError::SharedMemory {
            operation: "seal",
            message: std::io::Error::last_os_error().to_string(),
        });
    }
    Ok(())
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "linux"))))]
fn create_anonymous_backing(_len: usize, _read_only: bool) -> Result<(File, Option<File>)> {
    Err(CaptureTransferError::SharedMemory {
        operation: "create",
        message: "anonymous shm backing is only implemented for macOS and Linux".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use crate::{CaptureTransferError, shm::SharedMemorySegment};

    #[test]
    fn mapped_segment_roundtrips_bytes() {
        let mut segment = SharedMemorySegment::new(4).unwrap();

        segment.as_mut_slice().copy_from_slice(&[1, 2, 3, 4]);

        assert_eq!(segment.len(), 4);
        assert_eq!(segment.as_slice(), &[1, 2, 3, 4]);
    }

    #[test]
    fn zero_length_segment_is_rejected() {
        assert!(SharedMemorySegment::new(0).is_err());
    }

    #[test]
    fn zero_length_read_only_mapping_is_rejected() {
        let segment = SharedMemorySegment::new(4).unwrap();

        let error = SharedMemorySegment::map_read_only(segment.try_clone_fd().unwrap(), 0).unwrap_err();

        assert_eq!(error, CaptureTransferError::InvalidSharedMemoryLength);
    }

    #[test]
    fn slice_at_returns_bounded_subrange() {
        let mut segment = SharedMemorySegment::new(8).unwrap();
        segment.as_mut_slice().copy_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);

        assert_eq!(segment.slice_at(2, 3), &[2, 3, 4]);
    }

    #[test]
    fn write_at_updates_bounded_subrange() {
        let segment = SharedMemorySegment::new(8).unwrap();

        segment.write_at(2, &[7, 8, 9]);

        assert_eq!(segment.slice_at(0, 6), &[0, 0, 7, 8, 9, 0]);
    }

    #[test]
    fn with_slice_at_mut_updates_bounded_subrange() {
        let segment = SharedMemorySegment::new(8).unwrap();

        segment.with_slice_at_mut(3, 2, |slice| slice.copy_from_slice(&[5, 6]));

        assert_eq!(segment.slice_at(0, 6), &[0, 0, 0, 5, 6, 0]);
    }

    #[test]
    fn read_only_mapping_clones_contents_from_fd() {
        let mut segment = SharedMemorySegment::new(4).unwrap();
        segment.as_mut_slice().copy_from_slice(&[1, 2, 3, 4]);
        let clone = SharedMemorySegment::map_read_only(segment.try_clone_fd().unwrap(), 4).unwrap();

        assert_eq!(clone.as_slice(), &[1, 2, 3, 4]);
    }

    #[test]
    fn read_only_mapping_rejects_len_larger_than_backing_file() {
        let segment = SharedMemorySegment::new(4).unwrap();

        // Anonymous shm objects are page-rounded by the kernel, so the guard
        // is page-granular: overshoot by far more than any page size.
        let error = SharedMemorySegment::map_read_only(segment.try_clone_fd().unwrap(), 1 << 21).unwrap_err();

        assert!(matches!(
            error,
            CaptureTransferError::SharedMemory {
                operation: "mmap-read-only",
                ..
            }
        ));
    }

    #[test]
    fn read_write_mapping_rejects_len_larger_than_backing_file() {
        let segment = SharedMemorySegment::new(4).unwrap();

        let error = SharedMemorySegment::map_read_write(segment.try_clone_fd().unwrap(), 1 << 21).unwrap_err();

        assert!(matches!(
            error,
            CaptureTransferError::SharedMemory {
                operation: "mmap-read-write",
                ..
            }
        ));
    }

    #[test]
    fn new_segment_is_zero_filled() {
        let segment = SharedMemorySegment::new(4096 + 17).unwrap();

        assert!(segment.as_slice().iter().all(|&byte| byte == 0));
    }

    #[test]
    fn mappings_share_storage_and_outlive_the_creating_segment() {
        let segment = SharedMemorySegment::new(8).unwrap();
        let peer = SharedMemorySegment::map_read_write(segment.try_clone_fd().unwrap(), 8).unwrap();

        peer.write_at(1, &[4, 5]);
        assert_eq!(segment.slice_at(0, 4), &[0, 4, 5, 0]);

        segment.write_at(6, &[9]);
        drop(segment);

        assert_eq!(peer.slice_at(0, 8), &[0, 4, 5, 0, 0, 0, 9, 0]);
    }

    #[cfg(windows)]
    #[test]
    fn mappings_reject_uncommitted_sections() {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};

        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::Memory::{CreateFileMappingW, PAGE_READWRITE, SEC_RESERVE},
        };

        // SAFETY: this creates an unnamed section with reserved, uncommitted
        // pages. Neither mapping attempt below dereferences those pages.
        let raw = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE | SEC_RESERVE,
                0,
                4096,
                std::ptr::null(),
            )
        };
        assert!(!raw.is_null(), "{}", std::io::Error::last_os_error());
        // SAFETY: raw is a fresh valid section handle owned by nothing else.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };

        for (result, expected_operation) in [
            (
                SharedMemorySegment::map_read_only(handle.try_clone().unwrap(), 4096),
                "mmap-read-only",
            ),
            (SharedMemorySegment::map_read_write(handle, 4096), "mmap-read-write"),
        ] {
            assert!(
                matches!(
                    result,
                    Err(CaptureTransferError::SharedMemory { operation, .. }) if operation == expected_operation
                ),
                "{expected_operation} accepted an uncommitted section: {result:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn borrowed_mapping_handle_identifies_the_section() {
        let segment = SharedMemorySegment::new(4).unwrap();
        segment.write_at(0, &[1, 2, 3, 4]);

        let handle = segment.mapping_handle().try_clone_to_owned().unwrap();
        let mapped = SharedMemorySegment::map_read_only(handle, 4).unwrap();

        assert_eq!(mapped.as_slice(), &[1, 2, 3, 4]);
    }
}
