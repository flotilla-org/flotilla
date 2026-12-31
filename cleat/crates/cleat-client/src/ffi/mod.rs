//! The client's C interface (`include/cleat_client.h`).
//!
//! `cleat` adds hosting to the same handles: a provider that starts daemons,
//! or is joined to a host in this process that runs terminals itself. A build
//! that links only this crate has neither.

mod clipboard;
mod input;
mod provider;
mod session;
mod text;
mod types;
mod view;

pub use clipboard::*;
pub use provider::*;
pub use session::*;
pub use text::{copy_whole, read_optional_utf8, read_strings, str_to_ffi};
pub use types::*;
pub use view::*;

#[cfg(test)]
mod tests;
