use std::{
    thread,
    time::{Duration, Instant},
};

use super::*;
use crate::platform::ipc::{bind_session_listener, set_listener_nonblocking};

// Exercise the actual executable before testing updates.
// Capture early process failures instead of reducing them to a missing socket.
#[cfg(windows)]
#[test]
fn daemon_executable_reaches_health_check() {
    use std::process::{Command, Stdio};

    let temp = tempfile::tempdir().unwrap();
    let layout = RuntimeLayout::new(temp.path().to_path_buf()).with_daemon("startup-test".into()).unwrap();
    let service = SessionService::new(layout.clone());
    let mut child = Command::new(crate::platform::daemon::resolve_cleat_executable().unwrap())
        .arg("--runtime-root")
        .arg(temp.path())
        .args(["--server", "startup-test", "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let healthy = loop {
        if service.daemon_build_status().is_ok() {
            break true;
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    assert!(healthy, "daemon exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr));
}

#[test]
fn stalled_status_response_has_a_bounded_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let layout = RuntimeLayout::new(temp.path().to_path_buf());
    layout.ensure_daemon_dirs().unwrap();
    let listener = bind_session_listener(&layout.socket_path()).unwrap();
    set_listener_nonblocking(&listener, true).unwrap();
    let (release, released) = std::sync::mpsc::channel();
    let host = thread::spawn(move || {
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                Err(err) => panic!("accept: {err}"),
            }
        };
        http_uds::read_http_request_for_test(&mut stream);
        // Keep the peer open without responding; the client must time out itself.
        let _ = released.recv_timeout(Duration::from_secs(5));
    });
    let started = Instant::now();
    assert!(SessionService::new(layout).daemon_build_status().is_err());
    assert!(started.elapsed() < Duration::from_secs(4));
    release.send(()).unwrap();
    host.join().unwrap();
}

#[cfg(unix)]
#[test]
fn response_deadline_reader_consumes_a_response_after_peer_close() {
    let (mut reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
    http_uds::write_json(&mut writer, StatusCode::OK, &serde_json::json!({"ok": true})).unwrap();
    drop(writer);
    let response =
        http_uds::read_response(&mut DaemonResponseReader { stream: &mut reader, deadline: Instant::now() + Duration::from_secs(1) })
            .unwrap();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(), serde_json::json!({"ok": true}));
}

#[cfg(unix)]
#[test]
fn response_deadline_is_not_extended_by_trickling_bytes() {
    use std::io::Write;

    use std::io::Read;
    let (mut reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
    let worker = thread::spawn(move || {
        for _ in 0..100 {
            if writer.write_all(b"x").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    let start = Instant::now();
    let mut bytes = Vec::new();
    let error =
        DaemonResponseReader { stream: &mut reader, deadline: start + Duration::from_millis(60) }.read_to_end(&mut bytes).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(!bytes.is_empty());
    assert!(start.elapsed() < Duration::from_millis(500));
    drop(reader);
    worker.join().unwrap();
}

#[cfg(unix)]
fn is_probe(stream: &std::os::unix::net::UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut byte = 0u8;
    // SAFETY: the one byte written to is live for the call.
    (unsafe { libc::recv(stream.as_raw_fd(), (&raw mut byte).cast(), 1, libc::MSG_PEEK) }) == 0
}

// A request can reach a process just before it is replaced. By the time that one
// answers, sessions may have left it (flotilla-org/flotilla#5614).
#[cfg(unix)]
#[test]
fn a_list_from_a_process_that_was_replaced_meanwhile_is_asked_for_again() {
    let temp = tempfile::tempdir().unwrap();
    let layout = RuntimeLayout::new(temp.path().to_path_buf());
    layout.ensure_daemon_dirs().unwrap();
    let publish = {
        let socket = layout.socket_path();
        move |name: &str| {
            let _ = std::fs::remove_file(&socket);
            std::os::unix::fs::symlink(name, &socket).unwrap();
        }
    };
    publish("s.1");
    let serve = |name: &str, mut answering: Box<dyn FnMut() + Send>| {
        let listener = std::os::unix::net::UnixListener::bind(layout.daemon_dir().join(name)).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                // A connection that only sees whether something listens.
                if is_probe(&stream) {
                    continue;
                }
                http_uds::read_http_request_for_test(&mut stream);
                answering();
                let _ = http_uds::write_json(&mut stream, StatusCode::OK, &serde_json::json!({ "sessions": [] }));
            }
        });
    };
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    serve("s.1", Box::new(move || publish("s.2")));
    serve(
        "s.2",
        Box::new(move || {
            let _ = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
    );
    SessionService::new(layout).list().unwrap();
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "the answer is the newer process's");
}

// Flotilla reads this refusal as nothing to update.
#[cfg(unix)]
#[test]
fn updating_a_daemon_that_does_not_run_starts_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
    let error = service.handover(false).unwrap_err();
    assert!(error.starts_with("connect daemon:") && error.contains("No such file or directory"), "{error}");
    assert!(!temp.path().join("default").exists(), "asking starts no daemon");
}
