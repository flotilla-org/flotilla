//! Strings to and from C.
use std::{ptr, slice, str::Utf8Error};

use super::types::CleatStr;

/// `None` for a null pointer or no bytes.
///
/// # Safety
///
/// A non-null `ptr` must point to `len` readable bytes.
pub unsafe fn read_optional_utf8(ptr: *const u8, len: usize) -> Result<Option<String>, Utf8Error> {
    if ptr.is_null() || len == 0 {
        return Ok(None);
    }
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map(|value| Some(value.to_string()))
}

/// # Safety
///
/// A non-null `strings` must point to `count` strings, each as
/// [`read_optional_utf8`] needs.
pub unsafe fn read_strings(strings: *const CleatStr, count: usize) -> Result<Vec<String>, Utf8Error> {
    if count == 0 || strings.is_null() {
        return Ok(Vec::new());
    }
    let slices = unsafe { slice::from_raw_parts(strings, count) };
    slices.iter().map(|string| unsafe { read_optional_utf8(string.ptr, string.len) }.map(|value| value.unwrap_or_default())).collect()
}

/// Copy `text` into `buffer`, cut at a character boundary to fit `capacity`;
/// the number of bytes copied. A null buffer copies nothing.
///
/// # Safety
///
/// A non-null `buffer` must hold `capacity` bytes.
pub(super) unsafe fn copy_text(text: &str, buffer: *mut u8, capacity: usize) -> usize {
    if buffer.is_null() {
        return 0;
    }
    let mut len = text.len().min(capacity);
    while !text.is_char_boundary(len) {
        len -= 1;
    }
    unsafe { ptr::copy_nonoverlapping(text.as_ptr(), buffer, len) };
    len
}

/// Copy `bytes` into `buffer` and say how many there are. A null buffer only
/// asks; false when there is no room for them all.
///
/// # Safety
///
/// `out_len` must be writable; a non-null `buffer` must hold `capacity` bytes.
pub unsafe fn copy_whole(bytes: &[u8], buffer: *mut u8, capacity: usize, out_len: &mut usize) -> bool {
    *out_len = bytes.len();
    if buffer.is_null() {
        return true;
    }
    if capacity < bytes.len() {
        return false;
    }
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len()) };
    true
}

pub fn str_to_ffi(text: &str) -> CleatStr {
    CleatStr { ptr: text.as_ptr(), len: text.len() }
}
