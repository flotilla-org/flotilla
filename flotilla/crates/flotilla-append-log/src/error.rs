use std::fmt;

use object_store::path::Path;

#[derive(Debug)]
pub enum Error {
    /// The store did not answer, which says nothing of what it holds.
    Store(object_store::Error),
    /// What the store holds under `key` is not what a writer leaves, or is newer than this build reads.
    Refused { key: String, reason: String },
}

impl Error {
    pub(crate) fn refused(key: impl ToString, reason: impl Into<String>) -> Self {
        Self::Refused { key: key.to_string(), reason: reason.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "object store: {error}"),
            Self::Refused { key, reason } => write!(f, "{key}: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<object_store::Error> for Error {
    fn from(error: object_store::Error) -> Self {
        Self::Store(error)
    }
}

/// Why a file a listing named was not read.
#[derive(Debug)]
pub(crate) enum Unread {
    /// It is not there any more.
    Gone(Path),
    Failed(Error),
}

impl Unread {
    pub(crate) fn of(key: &Path, error: object_store::Error) -> Self {
        match error {
            object_store::Error::NotFound { .. } => Self::Gone(key.clone()),
            error => Self::Failed(error.into()),
        }
    }
}

impl From<Error> for Unread {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}
