//! The platform's Local Endpoint for tests: a Unix socket in a private
//! directory, or on Windows the owner-only named pipe drydock names after
//! that directory. Tests of drydock's behaviour over a local endpoint use
//! these and run on both; tests of Unix behaviour itself stay gated.
#![allow(dead_code)]
use std::path::{Path, PathBuf};

/// `dir` made one only this user may enter, as Unix socket servers require.
pub fn private(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = dir;
}
/// A new directory only this user may enter.
pub fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    private(dir.path());
    dir
}

/// A reference host serving at the endpoint `reference` in `dir`, made
/// private, once it answers.
pub async fn reference(dir: &Path) -> (PathBuf, tokio::task::JoinHandle<()>) {
    private(dir);
    let path = endpoint(dir, "reference");
    let socket = path.clone();
    let task = tokio::spawn(async move {
        serve_host(drydock_host::Host::new(drydock_host::reference::registry()), socket, std::future::pending()).await.unwrap();
    });
    for _ in 0..200 {
        if drydock::api::ProviderApi::hello(&drydock::client::Client::local(&path).unwrap()).await.is_ok() {
            return (path, task);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("reference did not start");
}

/// The endpoint `name` in `dir`: `dir/<name>.sock`, or a pipe on Windows.
pub fn endpoint(dir: &Path, name: &str) -> PathBuf {
    drydock::local::endpoint(dir, name)
}

/// Binds `endpoint` now, and gives back the server for `router`, to spawn.
pub async fn bind(
    router: axum::Router,
    endpoint: &Path,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<impl Future<Output = std::io::Result<()>> + Send + 'static> {
    #[cfg(unix)]
    let server =
        rigging_http_serve::UnixServer::bind(endpoint, 0o600).await?.serve(router, rigging_http_serve::Caller::<()>::Unix, shutdown);
    #[cfg(windows)]
    let server = rigging_http_serve::PipeServer::bind(endpoint)?.serve(router, rigging_http_serve::Caller::<()>::Custom(()), shutdown);
    Ok(server)
}

/// Serves `host` on `endpoint` until `shutdown`, as drydock-host does there.
pub async fn serve_host(
    host: drydock_host::Host,
    endpoint: PathBuf,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    #[cfg(unix)]
    return host.serve_unix(endpoint, shutdown).await;
    #[cfg(windows)]
    return host.serve_pipe(endpoint, shutdown).await;
}
