//! What a View's expression names (wheelhouse-core's source.rs).
use super::*;
use wheelhouse_core::source::{self, Source};

pub const WHEELHOUSE_SOURCE_NONE: u32 = 0;
/// The app's own log.
pub const WHEELHOUSE_SOURCE_OUTPUT: u32 = 1;
/// A list; its name was written.
pub const WHEELHOUSE_SOURCE_QUERY: u32 = 2;
/// A file or folder; its path was written.
pub const WHEELHOUSE_SOURCE_FILE: u32 = 3;
pub const WHEELHOUSE_SOURCE_FOLDER: u32 = 4;

/// Writes as much of `bytes` as `out` holds. Returns how many there were.
unsafe fn write(bytes: impl Iterator<Item = u8>, out: *mut u8, capacity: usize) -> usize {
    bytes
        .enumerate()
        .inspect(|(at, byte)| {
            if *at < capacity {
                *out.add(*at) = *byte;
            }
        })
        .count()
}

/// What `expression` names, a WHEELHOUSE_SOURCE_* value, with its name or
/// path written to `out` and its length to `out_len`. Neither is ever longer
/// than `expression`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_source_read(expression: Text, out: *mut u8, capacity: usize, out_len: *mut usize) -> u32 {
    let read = slice(expression.data, expression.len).ok().and_then(source::read);
    let (kind, written) = match read {
        None => (WHEELHOUSE_SOURCE_NONE, 0),
        Some(Source::Output) => (WHEELHOUSE_SOURCE_OUTPUT, 0),
        Some(Source::Query(name)) => (WHEELHOUSE_SOURCE_QUERY, write(name.iter().copied(), out, capacity)),
        Some(Source::File(path)) => (WHEELHOUSE_SOURCE_FILE, write(path.path(), out, capacity)),
        Some(Source::Folder(path)) => (WHEELHOUSE_SOURCE_FOLDER, write(path.path(), out, capacity)),
    };
    *out_len = written;
    kind
}

/// Writes the expression of a View of the file at `path` to `out`. Returns
/// its length, which may be more than `capacity`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_source_of_file(path: Text, out: *mut u8, capacity: usize) -> usize {
    write(source::file(slice(path.data, path.len).unwrap_or_default()), out, capacity)
}
