//! A child holds a copy of every descriptor this process has open, so this test has a process of
//! its own: the copies would reach the sockets of any test beside it.
#![cfg(unix)]
use axum::Router;
use rigging_http_serve::{Caller, UnixServer};
use std::{
    fs,
    future::ready,
    io::{PipeWriter, Read, Write, pipe},
    os::{
        fd::AsRawFd,
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    process::Command,
    thread::{self, JoinHandle},
};

/// Starts a child and holds it between `fork` and `exec`, where it has a copy of every
/// descriptor this process has open. It goes on once the writer is dropped.
fn child_before_exec() -> (PipeWriter, JoinHandle<()>) {
    let (mut forked, fork) = pipe().unwrap();
    let (held, release) = pipe().unwrap();
    let release_copy = release.as_raw_fd();
    let mut command = Command::new("true");
    let hold = move || {
        // SAFETY: the child's own copy, which nothing else in the child uses. Left open, it
        // would keep the read below from ending.
        unsafe { libc::close(release_copy) };
        (&fork).write_all(&[0])?;
        (&held).read(&mut [0]).map(drop)
    };
    // SAFETY: the hook only closes, writes and reads descriptors, which a forked child may do.
    unsafe { command.pre_exec(hold) };
    // `spawn` returns only once the child has reached `exec`.
    let child = thread::spawn(move || assert!(command.status().unwrap().success()));
    forked.read_exact(&mut [0]).unwrap();
    (release, child)
}

// A server's lock ends with the server (flotilla-org/flotilla#5238), however it ends, though a
// child this process is starting still has a copy of the lock's descriptor.
#[tokio::test]
async fn a_child_being_started_does_not_keep_an_ended_servers_lock() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let path = |name: &str| dir.path().join(name);
    let dropped = UnixServer::bind(path("dropped"), 0o600).await.unwrap();
    let served = UnixServer::bind(path("served"), 0o600).await.unwrap();
    let handed_on = UnixServer::bind(path("handed-on"), 0o600).await.unwrap();
    let (release, child) = child_before_exec();

    drop(dropped);
    UnixServer::bind(path("dropped"), 0o600).await.expect("a dropped server's path is free");
    served.serve(Router::new(), Caller::<()>::Unix, ready(())).await.unwrap();
    UnixServer::bind(path("served"), 0o600).await.expect("a stopped server's path is free");
    // Its socket is still live, so only the lock can be taken.
    let _listener = handed_on.into_std().unwrap();
    fs::File::open(path("handed-on.lock")).unwrap().try_lock().expect("a handed-on socket's lock is free");

    drop(release);
    child.join().unwrap();
}
