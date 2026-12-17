//! Following a file as it grows, through the client against a real agent on
//! a real filesystem.
mod support;
use drydock_agent::{Download, ErrorKind};
use std::{io::Write, path::Path, time::Duration};
use support::*;

fn append(path: &Path, bytes: &[u8]) {
    std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(bytes).unwrap();
}
/// Exactly `n` more bytes, however the agent chunks them, each within a second.
async fn receive(download: &mut Download, n: usize) -> Vec<u8> {
    let mut received = Vec::new();
    while received.len() < n {
        let chunk = tokio::time::timeout(Duration::from_secs(1), download.chunk()).await.expect("bytes within a second");
        received.extend_from_slice(&chunk.unwrap().expect("the follow still open"));
    }
    assert_eq!(received.len(), n, "no more than was written");
    received
}
async fn ends(download: &mut Download) {
    let end = tokio::time::timeout(Duration::from_secs(1), download.chunk()).await.expect("an end within a second");
    let end = end.unwrap();
    assert!(end.is_none(), "a clean end, not {end:?}");
}

#[tokio::test]
async fn a_follower_receives_each_append_in_order() {
    let h = harness(false, "test-build").await;
    let path = h.vessel().join("log");
    append(&path, b"");
    let (_, etag) = h.client.head(&path).await.unwrap();
    let mut download = h.client.follow_file(&path, 0, None).await.unwrap();
    assert_eq!(download.etag, etag);
    for line in 0..5 {
        let line = format!("line {line}\n");
        append(&path, line.as_bytes());
        assert_eq!(receive(&mut download, line.len()).await, line.as_bytes());
    }
    let large = pattern(7, 700_000);
    append(&path, &large);
    assert_eq!(receive(&mut download, large.len()).await, large);
}

#[tokio::test]
async fn a_follower_resumes_from_an_offset() {
    let h = harness(false, "test-build").await;
    let path = h.vessel().join("log");
    append(&path, b"first\nsecond\n");
    let mut download = h.client.follow_file(&path, 6, None).await.unwrap();
    assert_eq!(receive(&mut download, 7).await, b"second\n");
    let mut at_end = h.client.follow_file(&path, 13, None).await.unwrap();
    append(&path, b"third\n");
    assert_eq!(receive(&mut download, 6).await, b"third\n");
    assert_eq!(receive(&mut at_end, 6).await, b"third\n");
    let past = failed(h.client.follow_file(&path, 20, None).await);
    assert_eq!(kind(&past), ErrorKind::RangeNotSatisfiable);
}

#[tokio::test]
async fn a_follow_ends_cleanly_when_the_file_is_replaced() {
    let h = harness(false, "test-build").await;
    let root = h.vessel();
    let path = root.join("log");
    append(&path, b"old\n");
    let mut download = h.client.follow_file(&path, 0, None).await.unwrap();
    assert_eq!(receive(&mut download, 4).await, b"old\n");
    append(&path, b"last\n");
    append(&root.join("new"), b"replacement\n");
    std::fs::rename(root.join("new"), &path).unwrap();
    assert_eq!(receive(&mut download, 5).await, b"last\n", "bytes written before the replacement");
    ends(&mut download).await;
}

#[tokio::test]
async fn a_follow_ends_cleanly_when_the_file_shrinks() {
    let h = harness(false, "test-build").await;
    let path = h.vessel().join("log");
    append(&path, b"0123456789");
    let mut download = h.client.follow_file(&path, 0, None).await.unwrap();
    assert_eq!(receive(&mut download, 10).await, b"0123456789");
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(4).unwrap();
    ends(&mut download).await;
}
