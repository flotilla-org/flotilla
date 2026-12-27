//! A source linked into the program that shows it (jackstay_linked.h).
//!
//! A source in Rust implements [`Source`] and is handed to the host as a
//! [`LinkedSource`], which owns the table, the worker thread and the rules of
//! the exchange. A host reaches any source, from Rust or C, through
//! [`LinkedSource`]'s calls. No panic crosses the table in either direction.

pub mod abi;
mod host;
mod source;

pub use host::{Host, Image};
pub use source::{BadTable, Failure, LinkedSource, Request, Source};
