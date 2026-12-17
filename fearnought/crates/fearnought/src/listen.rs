#[cfg(unix)]
pub use socket::Endpoint;

#[cfg(unix)]
mod socket {
    use std::future::Future;
    use std::io;
    use std::path::Path;

    use axum::Router;
    use rigging_http_serve::{Caller, UnixServer};

    /// The Local Endpoint, owner-only: it runs prompts, answers approvals and
    /// starts feeders.
    pub struct Endpoint(UnixServer);

    impl Endpoint {
        pub async fn bind(path: &Path) -> io::Result<Endpoint> {
            UnixServer::bind(path, 0o600).await.map(Endpoint)
        }

        pub async fn serve(self, router: Router, shutdown: impl Future<Output = ()> + Send + 'static) -> io::Result<()> {
            self.0.serve(router, Caller::<()>::Unix, shutdown).await
        }
    }
}

#[cfg(windows)]
pub use pipe::Endpoint;

#[cfg(windows)]
mod pipe {
    use std::future::Future;
    use std::io;
    use std::mem::replace;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use axum::serve::Listener;
    use axum::Router;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use tokio::time::sleep;

    /// rigging-http-serve listens on Unix only; this is its named-pipe twin
    /// until it grows one. It stays owner-only without a descriptor of its
    /// own: a pipe's default DACL gives full control to its creator, SYSTEM
    /// and Administrators, and Everyone only read, which can't send a
    /// request; remote clients are refused by default.
    pub struct Endpoint {
        path: PathBuf,
        next: NamedPipeServer,
    }

    impl Endpoint {
        pub async fn bind(path: &Path) -> io::Result<Endpoint> {
            let next = ServerOptions::new().first_pipe_instance(true).create(path)?;
            Ok(Endpoint { path: path.to_owned(), next })
        }

        pub async fn serve(self, router: Router, shutdown: impl Future<Output = ()> + Send + 'static) -> io::Result<()> {
            axum::serve(self, router).with_graceful_shutdown(shutdown).await
        }
    }

    impl Listener for Endpoint {
        type Io = NamedPipeServer;
        type Addr = ();

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            loop {
                if self.next.connect().await.is_ok() {
                    if let Ok(next) = ServerOptions::new().create(&self.path) {
                        return (replace(&mut self.next, next), ());
                    }
                }
                sleep(Duration::from_millis(10)).await;
            }
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            Ok(())
        }
    }
}
