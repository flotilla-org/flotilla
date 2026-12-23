//! What the system says about a running process, asked of a real child.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{
    env::current_exe,
    fs::canonicalize,
    io::Read,
    os::unix::net::{UnixListener, UnixStream},
    process::Command,
};

use rigging_process::running;

const SOCKET: &str = "RIGGING_TEST_RUNNING_SOCKET";
const CHILD: [&str; 3] = ["--exact", "connect_as_child", "--nocapture"];

// A daemon knows who called it from the socket alone: the kernel names the
// connecting process, and that process's executable, arguments and environment
// can be read while it lives, as it was started with them.
#[tokio::test]
async fn a_socket_peer_is_read_as_it_was_started() {
    // Directly beneath /tmp: macOS's TMPDIR can exceed a socket path's length.
    let directory = tempfile::tempdir_in("/tmp").expect("socket directory");
    let path = directory.path().join("peer.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let executable = current_exe().expect("test executable");
    let mut child = Command::new(&executable)
        .args(CHILD)
        .env(SOCKET, &path)
        .env("RIGGING_TEST_EQUALS", "a=b=c")
        .env("RIGGING_TEST_EMPTY", "")
        .spawn()
        .expect("spawn child");
    let (stream, _) = listener.accept().expect("accept child");
    stream.set_nonblocking(true).expect("set nonblocking");
    let stream = tokio::net::UnixStream::from_std(stream).expect("tokio stream");

    let peer = stream.peer_cred().expect("peer credentials").pid().expect("peer PID");
    let pid = u32::try_from(peer).expect("positive PID");
    assert_eq!(pid, child.id());

    let read = running::executable(pid).expect("executable");
    assert_eq!(canonicalize(read).expect("read executable"), canonicalize(executable).expect("own executable"));
    assert_eq!(running::arguments(pid).expect("arguments")[1..], CHILD);
    let environment = running::environment(pid).expect("environment");
    assert_eq!(environment.get(SOCKET).map(String::as_str), path.to_str());
    assert_eq!(environment.get("RIGGING_TEST_EQUALS").map(String::as_str), Some("a=b=c"));
    assert_eq!(environment.get("RIGGING_TEST_EMPTY").map(String::as_str), Some(""));

    drop(stream);
    assert!(child.wait().expect("wait for child").success());

    // Once it has exited and been reaped, nothing answers for it.
    assert_eq!(running::executable(pid), None);
    assert_eq!(running::arguments(pid), None);
    assert_eq!(running::environment(pid), None);
}

/// The child of the test above; without the socket it does nothing.
#[test]
fn connect_as_child() {
    let Ok(path) = std::env::var(SOCKET) else { return };
    let mut stream = UnixStream::connect(path).expect("connect to the test");
    assert_eq!(stream.read(&mut [0]).expect("wait for the test to finish"), 0);
}
