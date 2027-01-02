//! The program in front of a packed one (`src/lib.rs`): it puts the packed program in its own file's
//! place, whole, and runs it. Every start of a packed file ends in the program running, or in a
//! message, exit status 126 and the packed file as it was.
//!
//! It is sent with each program, so it has no standard library: musl's C library alone, linked into it.
#![no_std]
#![no_main]

extern crate alloc;

#[path = "../src/format.rs"]
mod format;

use alloc::boxed::Box;
use core::{
    alloc::{GlobalAlloc, Layout},
    ffi::{CStr, c_char, c_int},
    fmt::{self, Write},
    mem::MaybeUninit,
    ptr::null_mut,
    slice,
};

use format::{ARM64, NO_FILTER, TRAILER, Trailer, X86, crc32};
use libc::{O_CLOEXEC, O_CREAT, O_EXCL, O_NOFOLLOW, O_RDONLY, O_WRONLY};
use lzma_rust2::{LzmaReader, Read, filter::bcj::BcjReader};

// musl's, from the Rust distribution. The standard library is what asks for it otherwise.
#[link(name = "c", kind = "static", modifiers = "-bundle")]
unsafe extern "C" {}

const THIS: &CStr = c"/proc/self/exe";
/// A shell's status for a program that was found and could not be run.
const CANNOT_RUN: c_int = 126;

struct Malloc;
// SAFETY: malloc's memory has the alignment asked for, as no larger one is given out.
unsafe impl GlobalAlloc for Malloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 16 { null_mut() } else { unsafe { libc::malloc(layout.size()).cast() } }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, _: Layout) {
        unsafe { libc::free(pointer.cast()) }
    }
}
#[global_allocator]
static MALLOC: Malloc = Malloc;

struct Stderr;
impl Write for Stderr {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // SAFETY: the bytes are `text`'s.
        unsafe { libc::write(2, text.as_ptr().cast(), text.len()) };
        Ok(())
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    let _ = Stderr.write_str("cannot unpack: the unpacker failed\n");
    // SAFETY: always sound.
    unsafe { libc::_exit(CANNOT_RUN) }
}
// What the libraries were compiled to call when a panic unwinds, which none does here.
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}
#[unsafe(no_mangle)]
extern "C" fn _Unwind_Resume() {}

/// What could not be done, and the system's reason if it gave one.
struct Failure(&'static str, c_int);

/// `done`, unless it is the -1 of a system call that failed.
fn check(doing: &'static str, done: c_int) -> Result<c_int, Failure> {
    // SAFETY: errno is this thread's.
    if done == -1 { Err(Failure(doing, unsafe { *libc::__errno_location() })) } else { Ok(done) }
}

const PATH: usize = libc::PATH_MAX as usize;

/// A path, with room for the ending of the file written beside it.
struct Path {
    bytes: [u8; PATH + 64],
    length: usize,
}

impl Path {
    /// This program's own. Linux names a file that has been replaced since with ` (deleted)`.
    fn own() -> Result<Self, Failure> {
        let mut path = Self { bytes: [0; PATH + 64], length: 0 };
        // SAFETY: the buffer has more than PATH bytes.
        let length = unsafe { libc::readlink(THIS.as_ptr(), path.bytes.as_mut_ptr().cast(), PATH) };
        path.length = check("find its own file through /proc", length as c_int)? as usize;
        let replaced = b" (deleted)";
        if path.bytes[..path.length].ends_with(replaced) && path.file().is_err() {
            path.length -= replaced.len();
            path.bytes[path.length] = 0;
        }
        Ok(path)
    }
    fn beside(&self, ending: fmt::Arguments) -> Self {
        let mut path = Self { bytes: self.bytes, length: self.length };
        let _ = path.write_fmt(ending);
        path
    }
    fn directory(&self) -> Self {
        let mut path = Self { bytes: self.bytes, length: self.length };
        // The root keeps its slash.
        path.length = path.bytes[..path.length].iter().rposition(|byte| *byte == b'/').unwrap_or(0).max(1);
        path.bytes[path.length] = 0;
        path
    }
    fn pointer(&self) -> *const c_char {
        self.bytes.as_ptr().cast()
    }
    fn file(&self) -> Result<libc::stat, Failure> {
        let mut found = MaybeUninit::uninit();
        // SAFETY: the path ends with a zero, and stat fills what it is given when it succeeds.
        check("look at its own file", unsafe { libc::stat(self.pointer(), found.as_mut_ptr()) })?;
        Ok(unsafe { found.assume_init() })
    }
}
impl Write for Path {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // One byte is kept for the zero at the end.
        let room = self.bytes.len() - 1 - self.length;
        let text = text.as_bytes().get(..text.len().min(room)).unwrap_or_default();
        self.bytes[self.length..][..text.len()].copy_from_slice(text);
        self.length += text.len();
        self.bytes[self.length] = 0;
        Ok(())
    }
}

/// This program's file, which stays the one it was started from whatever its path names now.
struct Own {
    descriptor: c_int,
    file: libc::stat,
}

impl Own {
    fn open() -> Result<Self, Failure> {
        let descriptor = check("open its own file", unsafe { libc::open(THIS.as_ptr(), O_RDONLY | O_CLOEXEC) })?;
        let mut file = MaybeUninit::uninit();
        // SAFETY: fstat fills what it is given when it succeeds.
        check("look at its own file", unsafe { libc::fstat(descriptor, file.as_mut_ptr()) })?;
        Ok(Self { descriptor, file: unsafe { file.assume_init() } })
    }
    fn is(&self, other: &libc::stat) -> bool {
        (self.file.st_dev, self.file.st_ino) == (other.st_dev, other.st_ino)
    }
    fn bytes(&self) -> Result<&[u8], Failure> {
        let length = self.file.st_size as usize;
        // SAFETY: nothing writes to a file that is being run, so the mapping keeps its contents.
        let bytes = unsafe { libc::mmap(null_mut(), length, libc::PROT_READ, libc::MAP_PRIVATE, self.descriptor, 0) };
        if bytes == libc::MAP_FAILED {
            check("read its own file", -1)?;
        }
        Ok(unsafe { slice::from_raw_parts(bytes.cast(), length) })
    }
}

/// Writes the program to `descriptor`, and is an error unless every byte of it is there.
fn unpack(packed: &[u8], descriptor: c_int) -> Result<(), Failure> {
    const INCOMPLETE: Failure = Failure("read the program: this file is damaged or incomplete", 0);
    let (before, end) = packed.split_at(packed.len().saturating_sub(TRAILER));
    let trailer = Trailer::parse(end).ok_or(INCOMPLETE)?;
    let compressed = before.len().checked_sub(trailer.compressed as usize).ok_or(INCOMPLETE)?;
    let lzma = LzmaReader::new_with_props(&before[compressed..], trailer.length, trailer.properties, trailer.dictionary, None);
    let lzma = lzma.map_err(|error| match error {
        lzma_rust2::Error::OutOfMemory(_) => Failure("unpack the program", libc::ENOMEM),
        _ => INCOMPLETE,
    })?;
    let mut program: Box<dyn Read> = match trailer.filter {
        NO_FILTER => Box::new(lzma),
        X86 => Box::new(BcjReader::new_x86(lzma, 0)),
        ARM64 => Box::new(BcjReader::new_arm64(lzma, 0)),
        _ => return Err(INCOMPLETE),
    };
    let mut piece = alloc::vec![0; 64 << 10];
    let (mut length, mut crc) = (0, 0);
    loop {
        let read = program.read(&mut piece).map_err(|_| INCOMPLETE)?;
        if read == 0 {
            break;
        }
        (length, crc) = (length + read as u64, crc32(crc, &piece[..read]));
        let mut left = &piece[..read];
        while !left.is_empty() {
            // SAFETY: the bytes are `left`'s.
            let written = unsafe { libc::write(descriptor, left.as_ptr().cast(), left.len()) };
            left = &left[check("write the program", written as c_int)? as usize..];
        }
    }
    if (length, crc) == (trailer.length, trailer.crc32) { Ok(()) } else { Err(INCOMPLETE) }
}

/// Puts the program in this file's place, unless another start of it has by now.
fn replace(own: &Own, path: &Path) -> Result<(), Failure> {
    // Of several starts of this file at once, the first unpacks and the others wait for it. Where the file
    // system has no such lock each unpacks for itself, to a name of its own, and the last one in place stays.
    // The lock is this file's, so the name is too: another packed file may have been put at the path since,
    // and its start must neither remove what is written here nor have it renamed into place half written.
    let alone = unsafe { libc::flock(own.descriptor, libc::LOCK_EX) } == 0;
    if !own.is(&path.file()?) {
        return Ok(());
    }
    let staged = if alone {
        path.beside(format_args!(".unpacking-{:x}", own.file.st_ino))
    } else {
        let mut random = [0_u8; 8];
        check("name a file", unsafe { libc::getrandom(random.as_mut_ptr().cast(), random.len(), 0) } as c_int)?;
        path.beside(format_args!(".unpacking-{:x}", u64::from_le_bytes(random)))
    };
    // SAFETY: every path ends with a zero, and every descriptor is open.
    unsafe {
        if alone {
            // What a start that was killed left behind.
            libc::unlink(staged.pointer());
        }
        // Nobody can run it before it is whole.
        let descriptor = check("write beside its own file", libc::open(staged.pointer(), O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600))?;
        let put = || {
            unpack(own.bytes()?, descriptor)?;
            check("make the program executable", libc::fchmod(descriptor, own.file.st_mode & 0o777))?;
            // On the disk before it has the name, or a crash of the machine could leave the name on an empty file.
            check("write the program", libc::fsync(descriptor))?;
            // Whatever was put at the path meanwhile is newer than this.
            if !own.is(&path.file()?) {
                check("remove what it wrote", libc::unlink(staged.pointer()))?;
                return Ok(0);
            }
            check("put the program in place", libc::rename(staged.pointer(), path.pointer()))
        };
        let put = put();
        // A file open for writing cannot be run.
        libc::close(descriptor);
        if let Err(failure) = put {
            libc::unlink(staged.pointer());
            return Err(failure);
        }
        // Best effort: without it the packed file may be back after a crash, which is as good.
        let directory = libc::open(path.directory().pointer(), O_RDONLY | O_CLOEXEC);
        libc::fsync(directory);
        libc::close(directory);
    }
    Ok(())
}

/// Ends only if the program could not be run.
fn run(arguments: *const *const c_char, environment: *const *const c_char) -> (Option<Path>, Failure) {
    let path = match Path::own() {
        Ok(path) => path,
        Err(failure) => return (None, failure),
    };
    if let Err(failure) = Own::open().and_then(|own| replace(&own, &path)) {
        return (Some(path), failure);
    }
    // SAFETY: both lists are the ones the system gave this program.
    let Err(failure) = check("run the program", unsafe { libc::execve(path.pointer(), arguments, environment) }) else { unreachable!() };
    (Some(path), failure)
}

#[unsafe(no_mangle)]
extern "C" fn main(_: c_int, arguments: *const *const c_char, environment: *const *const c_char) -> c_int {
    let (path, Failure(doing, reason)) = run(arguments, environment);
    let own = path.as_ref().and_then(|path| core::str::from_utf8(&path.bytes[..path.length]).ok()).unwrap_or("packed program");
    let _ = write!(Stderr, "{own}: cannot unpack: {doing}");
    if reason != 0 {
        // SAFETY: strerror gives a string that ends with a zero.
        let reason = unsafe { CStr::from_ptr(libc::strerror(reason)) };
        let _ = write!(Stderr, ": {}", reason.to_str().unwrap_or("unknown error"));
    }
    let _ = Stderr.write_str("\n");
    CANNOT_RUN
}
