//! Parts of a program that it loads from files while it runs. A file is a native library
//! ([`native`]) or a WebAssembly component (`rigging-part-wasm`); what is here serves both.
//!
//! A program starts copies of a part. A copy takes calls, streams go both ways, and a call can be
//! cancelled. A copy that fails ends its open calls and streams with [`Gone`].
mod interface;
#[cfg(not(target_family = "wasm"))]
pub mod native;
mod stream;
pub use interface::{built_for, check};
use std::{fmt, io, sync::Arc};
pub use stream::{End, Joined, Reader, Writer, ended_by, pipe};

/// Why a copy takes no more calls, and why those it had did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone(pub Arc<str>);
impl fmt::Display for Gone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "this copy has gone: {}", self.0)
    }
}
impl std::error::Error for Gone {}
impl From<Gone> for io::Error {
    fn from(gone: Gone) -> Self {
        Self::new(io::ErrorKind::ConnectionAborted, gone)
    }
}
