//! What a panic says, for an agent shipped without its symbols (README.md, "Reading a crash").
use sha2::{Digest, Sha256};
use std::{ffi::c_void, fmt::Write as _, io::Write as _};

unsafe extern "C" {
    fn _Unwind_Backtrace(each: extern "C" fn(*mut c_void, *mut c_void) -> i32, frames: *mut c_void) -> i32;
    fn _Unwind_GetIP(context: *mut c_void) -> usize;
    /// Where the linker put the start of this program.
    static __ehdr_start: u8;
}

const FRAMES: usize = 64;

/// The calls that led here, as addresses within the program's file, latest first.
fn calls() -> String {
    extern "C" fn each(context: *mut c_void, frames: *mut c_void) -> i32 {
        // SAFETY: `frames` is the vector below, and `context` the unwinder's.
        let (frames, address) = unsafe { (&mut *frames.cast::<Vec<usize>>(), _Unwind_GetIP(context)) };
        if frames.len() == FRAMES {
            return 5; // _URC_END_OF_STACK: any other than 0 stops it.
        }
        frames.push(address);
        0
    }
    let mut frames: Vec<usize> = Vec::with_capacity(FRAMES);
    // SAFETY: the unwinder calls `each` with the vector, which outlives the call.
    unsafe { _Unwind_Backtrace(each, (&raw mut frames).cast()) };
    let start = (&raw const __ehdr_start).addr();
    frames.iter().fold(String::new(), |mut calls, address| {
        // A return address is the one after the call.
        let _ = write!(calls, " {:#x}", address.wrapping_sub(start + 1));
        calls
    })
}

/// Of the file this process runs, which an upgrade may have taken the name of since.
fn fingerprint() -> String {
    std::fs::read("/proc/self/exe").map_or_else(|error| format!("({error})"), |program| format!("{:x}", Sha256::digest(program)))
}

/// Follow every panic's message with this agent's fingerprint, by which its symbols are found, and its calls.
pub fn report() {
    let message = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        message(panic);
        // Not `eprintln`, which panics when stderr can't be written.
        let _ = writeln!(std::io::stderr(), "drydock-agent {} calls:{}", fingerprint(), calls());
    }));
}
