//! Opens and looks after a SQLite store.
//!
//! A store writes its tables and queries once, against [`Database`], and runs on a local file
//! (`file::File`) or in a Cloudflare Durable Object (`durable::Durable`, on wasm32):
//!
//! ```
//! use rigging_sqlite::{params, Database, Error, Store, Write};
//!
//! const NOTES: Store = Store { name: "notes", version: 1, prepare, unmarked: None };
//!
//! fn prepare(write: &Write<'_>, _from: u32) -> Result<(), Error> {
//!     write.script("CREATE TABLE note (id INTEGER PRIMARY KEY, body TEXT NOT NULL) STRICT")
//! }
//!
//! fn add(db: &impl Database, body: &str) -> Result<i64, Error> {
//!     db.write(|write| {
//!         let id = write.first("INSERT INTO note (body) VALUES (?1) RETURNING id", params![body], |row| row.get(0))?;
//!         id.ok_or_else(|| Error::Sql("no id".into()))
//!     })
//! }
//! # #[cfg(not(target_arch = "wasm32"))]
//! # fn main() -> Result<(), Error> {
//! # assert_eq!(add(&rigging_sqlite::file::File::in_memory(&NOTES)?, "hello")?, 1);
//! # Ok(())
//! # }
//! # #[cfg(target_arch = "wasm32")]
//! # fn main() {}
//! ```
//!
//! What a Durable Object cannot do is that driver's to hide or to refuse with [`Error::Limit`]. It
//! is never a rule for the file. `docs/durable-objects.md` lists what was found there.

#[cfg(target_arch = "wasm32")]
pub mod durable;
mod error;
#[cfg(not(target_arch = "wasm32"))]
pub mod file;
// The statements the Durable Object driver sends, kept apart from it so that they are tested here.
#[cfg(any(test, target_arch = "wasm32"))]
mod rewrite;
mod store;
mod value;

pub use error::Error;
pub use store::{BytesAt, Database, Read, Row, Store, Write};
pub use value::{FromValue, ToValue, Value, ValueRef};
