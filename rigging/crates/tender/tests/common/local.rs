//! Local Endpoints for tests: a socket path, or on Windows a pipe name, for a
//! test's own services, and ordinary clients of them.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use rigging_process::EnvVars;
use rigging_stream::local::{LocalListener, connect};
use tempfile::{Builder, TempDir};
use tender::paths;
#[cfg(windows)]
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, split},
    spawn,
    task::JoinHandle,
    time::timeout,
};

/// A private directory to serve as `TENDER_ROOT`.
pub fn private_root(prefix: &str) -> TempDir {
    let mut builder = Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        builder.permissions(Permissions::from_mode(0o700));
    }
    builder.tempdir().expect("root")
}

/// A Local Endpoint for a service of the test's own: a socket in `root`, or a
/// pipe named after it, which no other test shares.
pub fn endpoint(root: &Path, name: &str) -> PathBuf {
    #[cfg(unix)]
    return root.join(name);
    #[cfg(windows)]
    return PathBuf::from(format!(r"\\.\pipe\tender-test-{}-{name}", root.file_name().expect("root name").to_string_lossy()));
}

/// The runtime directory a daemon under `TENDER_ROOT=root` uses.
pub fn runtime(root: &Path) -> PathBuf {
    struct Root<'a>(&'a Path);
    impl EnvVars for Root<'_> {
        fn get(&self, key: &str) -> Option<String> {
            (key == "TENDER_ROOT").then(|| self.0.to_string_lossy().into_owned())
        }
    }
    paths::runtime_dir(&Root(root)).expect("runtime directory")
}

/// An ordinary service at `path` that echoes each connection's bytes.
pub fn echo(path: &Path) -> JoinHandle<()> {
    let mut listener = LocalListener::bind(path).expect("echo listener");
    spawn(async move {
        loop {
            let Ok(mut stream) = listener.accept().await else { break };
            spawn(async move {
                let (mut reader, mut writer) = split(&mut stream);
                let _ = copy(&mut reader, &mut writer).await;
            });
        }
    })
}

pub async fn round_trip(path: &Path, message: &[u8]) -> bool {
    let Ok(mut stream) = connect(path).await else { return false };
    if stream.write_all(message).await.is_err() {
        return false;
    }
    let mut reply = vec![0; message.len()];
    matches!(timeout(Duration::from_secs(5), stream.read_exact(&mut reply)).await, Ok(Ok(_))) && reply == message
}

/// Whether anything is at `path`: a file there, or on Windows a pipe that
/// answers. Looking for a pipe connects to it.
pub fn present(path: &Path) -> bool {
    #[cfg(unix)]
    return std::fs::symlink_metadata(path).is_ok();
    #[cfg(windows)]
    return ClientOptions::new().open(path).map_or_else(|error| error.kind() != ErrorKind::NotFound, |_| true);
}

/// A connection the Binding, which must be there, refuses: no connection at
/// all, or one closed at once without a byte.
pub async fn refused_promptly(path: &Path) -> bool {
    let mut stream = match connect(path).await {
        Ok(stream) => stream,
        Err(error) if error.kind() == ErrorKind::NotFound => return false,
        Err(_) => return present(path),
    };
    let _ = stream.write_all(b"x").await;
    let mut bytes = Vec::new();
    matches!(timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes)).await, Ok(Ok(0)) | Ok(Err(_)))
}
