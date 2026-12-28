//! Addresses: one way for any service to name a thing by its natural key.
//!
//! An address is one or more `kind:value` segments joined by `/`
//! (`host:kiwi/session:9f2c`). Each value is percent-encoded canonically, so one address has
//! exactly one spelling, and its canonical text is its identity.
//!
//! - A [`Kind`] is open: any publisher declares its own as a constant, and a reader meets kinds
//!   it has never heard of. An [`Address`] of them still parses, prints and compares.
//! - An address may end with one qualifier, `about:<subject>`, which says what the segment before
//!   it is about. It is never a kind: the address's kind is that segment's ([`Qualifier`]).
//! - A publisher with rules of its own (which kind follows which, what a value may be) checks
//!   them through a [`Grammar`], when building and when parsing. [`Open`] has none.
//! - [`kind_of`], [`parts`] and [`below`] read address text as it comes, without checking it.
//!
//! ```
//! use rigging_address::{Address, Kind};
//!
//! const SURFACE: Kind = Kind::new("surface");
//!
//! let surface = Address::root(SURFACE, "main window")?;
//! assert_eq!(surface.as_str(), "surface:main%20window");
//! assert_eq!(surface.as_str().parse::<Address>()?.kind(), SURFACE);
//! # Ok::<(), rigging_address::Error>(())
//! ```

mod address;
mod encoding;
mod error;
mod grammar;
mod kind;
mod text;

pub use address::{Address, Segment};
pub use encoding::{decode_canonical, decode_lenient, encode};
pub use error::Error;
pub use grammar::{Grammar, Open};
pub use kind::{Kind, Qualifier};
pub use text::{below, kind_of, parts};
