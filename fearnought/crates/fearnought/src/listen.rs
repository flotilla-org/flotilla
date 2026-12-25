#[cfg(unix)]
pub use socket::Endpoint;

#[cfg(unix)]
mod socket {
    use std::future::Future;
    use std::io;
    use std::path::Path;

    use axum::Router;
    use rigging_http_serve::{Caller, UnixServer};

    /// A Local Endpoint, owner-only: one runs prompts and answers approvals,
    /// the other starts feeders.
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
    use std::path::Path;

    use axum::Router;
    use rigging_http_serve::{Caller, PipeServer};

    /// A Local Endpoint, for this account alone. `PipeServer` keeps a second
    /// pipe instance waiting: with one, two requests arriving together find
    /// every instance busy while the next is made, and reqwest does not retry
    /// that, so the second fails to send.
    pub struct Endpoint(PipeServer);

    impl Endpoint {
        pub async fn bind(path: &Path) -> io::Result<Endpoint> {
            PipeServer::bind(path).map(Endpoint)
        }

        pub async fn serve(self, router: Router, shutdown: impl Future<Output = ()> + Send + 'static) -> io::Result<()> {
            self.0.serve(router, Caller::Custom(()), shutdown).await
        }
    }
}
