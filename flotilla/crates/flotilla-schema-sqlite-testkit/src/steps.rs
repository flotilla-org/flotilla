//! What a read costs SQLite, counted: the steps its statements ran, which grow with each row a
//! statement visits, those it does not answer with included.

use std::{
    cell::Cell,
    ffi::{c_char, c_int, c_uint, c_void},
    ptr,
    sync::Once,
};

use rusqlite::ffi;

thread_local! {
    static STEPS: Cell<u64> = const { Cell::new(0) };
}

/// Counts the steps of every connection opened from now on. Call before opening the store a test
/// measures.
pub fn count_steps() {
    static COUNTING: Once = Once::new();
    COUNTING.call_once(|| {
        // SAFETY: `trace_opened` is an extension entry point as SQLite declares one.
        let registered = unsafe { ffi::sqlite3_auto_extension(Some(trace_opened)) };
        assert_eq!(registered, ffi::SQLITE_OK, "every new connection is traced");
    });
}

/// `work`'s result, and the steps the statements it ran on this thread took.
pub fn steps_of<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let before = STEPS.get();
    let value = work();
    (value, STEPS.get() - before)
}

unsafe extern "C" fn trace_opened(db: *mut ffi::sqlite3, _error: *mut *mut c_char, _api: *const ffi::sqlite3_api_routines) -> c_int {
    // SAFETY: SQLite hands the connection it is opening.
    unsafe { ffi::sqlite3_trace_v2(db, ffi::SQLITE_TRACE_PROFILE as c_uint, Some(finished), ptr::null_mut()) }
}

/// A statement ran to its end, or was reset.
unsafe extern "C" fn finished(_event: c_uint, _context: *mut c_void, statement: *mut c_void, _nanoseconds: *mut c_void) -> c_int {
    // SAFETY: a profile event's third argument is the statement it is about.
    let steps = unsafe { ffi::sqlite3_stmt_status(statement.cast(), ffi::SQLITE_STMTSTATUS_VM_STEP, 1) };
    STEPS.set(STEPS.get() + u64::try_from(steps).unwrap_or(0));
    0
}
