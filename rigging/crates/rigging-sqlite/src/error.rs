use std::io;

/// Why a store could not be opened, read or written.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// What is there belongs to something else. It was left as it was.
    #[error("this is not a {store} store: {reason}")]
    NotThisStore { store: &'static str, reason: String },
    /// A later build wrote it. It was left as it was.
    #[error("this {store} store is version {found}, and this build knows versions up to {known}")]
    Later { store: &'static str, found: i64, known: u32 },
    /// There is no room for the copy made before an upgrade, so the store was not upgraded.
    #[error("no room to copy this {store} store ({bytes} bytes) before upgrading it from version {from} to {to}, so it was not upgraded")]
    NoRoomToUpgrade { store: &'static str, bytes: u64, from: u32, to: u32 },
    /// There is no room left. Nothing of the write was kept; reads carry on, and a later write works
    /// once there is room.
    #[error("no room left to write: {0}")]
    Full(String),
    /// Another process kept writing for longer than this one waits.
    #[error("another process is writing: {0}")]
    Busy(String),
    /// A constraint of the store's own tables refused the write.
    #[error("{0}")]
    Constraint(String),
    #[error("the store is damaged: {0}")]
    Damaged(String),
    /// Something this driver cannot do, and another may.
    #[error("{0}")]
    Limit(String),
    /// A read tried to write.
    #[error("a read cannot write: {0}")]
    ReadOnly(String),
    #[error("column {column} holds {found}, not {wanted}")]
    Type { column: usize, found: &'static str, wanted: &'static str },
    #[error("{0} is too large to store as an integer")]
    TooLarge(u64),
    /// Anything else SQLite says.
    #[error("{0}")]
    Sql(String),
    #[error("{what}: {source}")]
    Io { what: String, source: io::Error },
}
