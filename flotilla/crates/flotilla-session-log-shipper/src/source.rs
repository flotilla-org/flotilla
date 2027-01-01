//! Where a thread's transcript bytes come from.

use std::io;

use async_trait::async_trait;

use crate::follow::Followed;

/// A thread's transcript as its source sees it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    /// The path under the harness home. A different path is a different file: a replacement.
    pub path: String,
    pub len: u64,
}

/// The bytes of one thread's transcript: a file read through its vessel's agent, or what a store holds.
#[async_trait]
pub trait ByteSource: Send + Sync {
    /// The thread's transcript now, or none while it has none.
    async fn transcript(&self) -> io::Result<Option<SourceFile>>;
    /// The thread's session did something since the last look, so its transcript may be another file
    /// now, wherever its harness writes that.
    fn acted(&self) {}
    /// Up to `len` bytes of `file` from `offset`, fewer only where the file ends.
    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    /// What is appended to `file` from its length on, as it lands; it ends once `file` is another
    /// file, or none. By default nothing ever is.
    async fn follow(&self, _file: &SourceFile) -> io::Result<Followed> {
        Ok(Box::pin(futures::stream::pending()))
    }
}
