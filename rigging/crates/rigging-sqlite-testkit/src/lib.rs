//! What a [`Database`] does whatever its driver, as one suite of [`CASES`]: `rigging-sqlite`'s tests
//! run it on files, and `durable/run.py` in a Durable Object under Cloudflare's local runtime.
//!
//! A case is run in steps, and the store is stopped and opened again between one and the next.

mod suite;
#[cfg(target_arch = "wasm32")]
mod worker;

use rigging_sqlite::{Database, Error, Store};
pub use suite::{CASES, STEPS, run};

/// Where one case's store is.
pub trait Place {
    type Db: Database;

    fn open(&self, store: &Store) -> Result<Self::Db, Error>;

    /// Runs `sql` there without the crate under test.
    fn raw(&self, sql: &str) -> Result<(), String>;
}
