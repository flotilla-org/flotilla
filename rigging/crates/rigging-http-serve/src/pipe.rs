use std::{future::Future, io, path::Path, time::Duration};

use axum::{Extension, Router, serve::Listener};
use rigging_stream::{ByteStream, local::LocalListener};

use crate::Caller;

/// A bound named pipe that only this account may open, and never from another
/// machine. Dropping it ends the pipe.
pub struct PipeServer {
    listener: LocalListener,
}

impl PipeServer {
    /// The pipe named `name`, such as `\\.\pipe\my-service`. One that already
    /// exists, whoever made it, is `AddrInUse`: a pipe name is never reclaimed.
    pub fn bind(name: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self { listener: LocalListener::bind(name.as_ref())? })
    }

    /// Every client is this account, which the pipe's access control alone
    /// admits, so each request carries `caller`.
    pub async fn serve<C, F>(self, router: Router, caller: Caller<C>, shutdown: F) -> io::Result<()>
    where
        C: Clone + Send + Sync + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        axum::serve(PipeListener(self.listener), router.layer(Extension(caller))).with_graceful_shutdown(shutdown).await
    }
}

struct PipeListener(LocalListener);

impl Listener for PipeListener {
    type Io = ByteStream;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if let Ok(stream) = self.0.accept().await {
                return (stream, ());
            }
            // Retry a failure to make the next instance with backoff rather
            // than end the server.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}
