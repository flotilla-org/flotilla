use std::{
    io::Write,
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
