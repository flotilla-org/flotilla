use std::{io::ErrorKind, path::PathBuf};

use rigging_stream::local::{LocalListener, connect};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A fresh endpoint name: a socket in a private directory, or a pipe name.
fn endpoint(directory: &tempfile::TempDir, name: &str) -> PathBuf {
    #[cfg(windows)]
    let path = PathBuf::from(format!(r"\\.\pipe\rigging-stream-{}-{name}", std::process::id()));
    #[cfg(not(windows))]
    let path = directory.path().join(name);
    let _ = directory;
    path
}

// Streams reach the listener in both directions, one per connection, and a
// second listener for the same endpoint is refused while the first holds it.
#[tokio::test]
async fn one_listener_serves_each_connection() {
    let directory = tempfile::tempdir().expect("directory");
    let path = endpoint(&directory, "serve");
    assert_eq!(connect(&path).await.err().map(|error| error.kind()), Some(ErrorKind::NotFound));
    let mut listener = LocalListener::bind(&path).expect("bind");
    assert!(LocalListener::bind(&path).is_err(), "a second listener for one endpoint");
    let serving = tokio::spawn(async move {
        for _ in 0..3 {
            let mut stream = listener.accept().await.expect("accept");
            tokio::spawn(async move {
                let mut byte = [0];
                stream.read_exact(&mut byte).await.expect("read");
                stream.write_all(&[byte[0] + 1]).await.expect("write");
            });
        }
    });
    for value in 0..3u8 {
        let mut stream = connect(&path).await.expect("connect");
        stream.write_all(&[value]).await.expect("write");
        let mut reply = [0];
        stream.read_exact(&mut reply).await.expect("read");
        assert_eq!(reply[0], value + 1);
    }
    serving.await.expect("listener");
}

// Shutting down one end's writes reaches the other end, after the bytes
// written before it, from either side: on a pipe too, which has no half-close.
#[tokio::test]
async fn shutdown_reaches_the_other_end() {
    let directory = tempfile::tempdir().expect("directory");
    let path = endpoint(&directory, "shutdown");
    let mut listener = LocalListener::bind(&path).expect("bind");
    for client_ends in [true, false] {
        let (accepted, connected) = tokio::join!(listener.accept(), connect(&path));
        let (server, client) = (accepted.expect("accept"), connected.expect("connect"));
        let (mut ending, mut reading) = if client_ends { (client, server) } else { (server, client) };
        ending.write_all(b"last").await.expect("write");
        ending.shutdown().await.expect("shutdown");
        let mut bytes = Vec::new();
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), reading.read_to_end(&mut bytes)).await;
        read.expect("the end arrives").expect("read");
        assert_eq!(bytes, b"last");
    }
}
