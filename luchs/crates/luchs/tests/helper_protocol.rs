mod common;

use luchs::{
    helper::{CommandOutcome, Helper, HelperEvent, MAX_PENDING_COMMANDS},
    protocol::{self, Record, read_record},
};
use serde_json::json;
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(3);

fn python(script: &str) -> Helper {
    Helper::spawn(&mut common::python(script)).unwrap()
}

#[test]
fn fake_helper_streams_split_and_coalesced_control_records() {
    // Unix: occupy low descriptors so the inherited socket gets a high number.
    #[cfg(unix)]
    let _occupied: Vec<_> = (0..16)
        .map(|_| std::fs::File::open("/dev/null").unwrap())
        .collect();
    let bytes = common::control(3, json!({"revision":7}));
    let (send, receive) = mpsc::channel();
    let script = format!(
        "{}time.sleep(0.01)\n{}",
        common::raw_write(&bytes[..2]),
        common::raw_write(&bytes[2..])
    );
    let mut helper = Helper::spawn_with_state(&mut common::python(&script), move |state| {
        send.send(state).unwrap();
    })
    .unwrap();
    assert_eq!(receive.recv_timeout(TIMEOUT).unwrap()["revision"], 7);
    helper.finish().unwrap();
}

#[test]
fn per_id_acks_can_arrive_out_of_order_after_state() {
    let mut helper = python(
        r#"
a = command()
b = command()
assert a['type'] == 'reload' and b['type'] == 'ping'
# State must never block control dispatch.
for _ in range(10): control(3, {"revision":7})
ack(b, 'unsupported')
control(3, {'url': 'test'})
ack(a)
"#,
    );
    let a = helper.send_command("reload", TIMEOUT).unwrap();
    let b = helper.send_command("ping", TIMEOUT).unwrap();
    assert_ne!(a.id(), b.id());
    assert_eq!(a.wait(), CommandOutcome::Executed);
    assert_eq!(b.wait(), CommandOutcome::Unsupported);
    helper.finish().unwrap();
}

#[test]
fn timeout_and_late_ack_never_execute_another_command() {
    let mut helper = python(
        r#"
a = command()
time.sleep(0.15)
ack(a)
b = command()
ack(b, 'unsupported')
"#,
    );
    assert_eq!(
        helper.command("ping", Duration::from_millis(50)),
        CommandOutcome::Uncertain
    );
    assert_eq!(
        helper.command("future-input", TIMEOUT),
        CommandOutcome::Unsupported
    );
    helper.finish().unwrap();
    assert_eq!(helper.ignored_acks(), 1);
    assert_eq!(
        CommandOutcome::Uncertain.execution_outcome(),
        jackstay::input::Outcome::Uncertain
    );
}

#[test]
fn duplicate_and_unknown_acks_are_counted_and_cannot_satisfy_a_waiter() {
    let mut helper = python(
        r#"
a = command()
ack(a)
ack(a)
control(2, {'id': 9000, 'outcome': 'executed'})
b = command()
ack(b, 'unsupported')
"#,
    );
    assert_eq!(helper.command("ping", TIMEOUT), CommandOutcome::Executed);
    assert_eq!(
        helper.command("future", TIMEOUT),
        CommandOutcome::Unsupported
    );
    helper.finish().unwrap();
    assert_eq!(helper.ignored_acks(), 2);
}

#[test]
fn waiting_after_deadline_does_not_accept_a_late_ack() {
    let mut helper = python("command_record = command()\ntime.sleep(0.15)\nack(command_record)\n");
    let pending = helper
        .send_command("ping", Duration::from_millis(50))
        .unwrap();
    helper.finish().unwrap();
    assert_eq!(pending.wait(), CommandOutcome::Uncertain);
}

#[test]
fn unknown_command_and_failed_command_preserve_outcomes() {
    let mut helper = python(
        r#"
a = command()
assert a['type'] == 'future-command'
ack(a, 'unsupported')
ack(command(), 'failed', 'no view')
"#,
    );
    assert_eq!(
        helper.command("future-command", TIMEOUT),
        CommandOutcome::Unsupported
    );
    assert_eq!(
        helper.command("reload", TIMEOUT),
        CommandOutcome::Failed(Some("no view".into()))
    );
    helper.finish().unwrap();
}

#[test]
fn state_event_is_delivered_to_callback() {
    let (send, receive) = mpsc::channel();
    let script = common::raw_write(&common::control(
        3,
        json!({"url":"file:///page", "nested":{"revision":7}}),
    ));
    let mut helper = Helper::spawn_with_state(&mut common::python(&script), move |state| {
        send.send(state).unwrap();
    })
    .unwrap();
    let state = receive.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(state["nested"]["revision"], 7);
    helper.finish().unwrap();
}

#[test]
fn invalid_records_are_rejected_before_reading_payloads() {
    let cases = vec![
        vec![0, 0, 0, 0],
        vec![1],
        common::envelope(&[99]),
        common::envelope(&[1, 0, 0, 0, 0]),
        common::control(2, json!({"id":1,"outcome":"imagined"})),
        common::control(2, json!({"id":-1,"outcome":"executed"})),
        common::control(3, json!([])),
        common::envelope(&[2, b'{']),
    ];
    for bytes in cases {
        assert!(
            read_record(&mut bytes.as_slice()).is_err(),
            "accepted {bytes:?}"
        );
    }
    let bytes = common::frame(1, b"rgba");
    for end in 1..bytes.len() {
        assert!(read_record(&mut &bytes[..end]).is_err());
    }
    assert!(read_record(&mut &b""[..]).unwrap().is_none());
}

#[test]
fn oversized_records_and_retired_pixel_tag_are_rejected() {
    for (len, tag) in [
        (u32::MAX, 1),
        ((protocol::MAX_CONTROL_BYTES + 1) as u32, 2),
        ((protocol::MAX_CONTROL_BYTES + 1) as u32, 3),
    ] {
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.push(tag);
        assert_eq!(
            read_record(&mut bytes.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    let bytes = common::frame(1, b"rgba");
    assert_eq!(
        read_record(&mut bytes.as_slice()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(protocol::encode_command(1, &"x".repeat(protocol::MAX_CONTROL_BYTES)).is_err());
}

#[test]
fn command_ids_preserve_the_full_u64_range() {
    let bytes = protocol::encode_command(u64::MAX, "ping").unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes[4..]).unwrap();
    assert_eq!(json["id"].as_u64(), Some(u64::MAX));
    let bytes = common::control(2, json!({"id":u64::MAX,"outcome":"executed"}));
    let Record::Ack(ack) = read_record(&mut bytes.as_slice()).unwrap().unwrap() else {
        panic!()
    };
    assert_eq!(ack.id, u64::MAX);
}

#[test]
fn malformed_record_stops_and_reaps_without_waiting_for_drop() {
    let dir = tempfile::tempdir().unwrap();
    let pid_path = dir.path().join("pid");
    let helper = python(&format!(
        "{}{}time.sleep(60)\n",
        common::record_pid(&pid_path),
        common::raw_write(&common::envelope(&[99]))
    ));
    assert_eq!(
        helper.receive_event(TIMEOUT).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_reaped(&pid_path);
}

#[test]
fn panicking_state_callback_fails_and_reaps_helper() {
    let dir = tempfile::tempdir().unwrap();
    let pid_path = dir.path().join("pid");
    let script = format!(
        "{}{}time.sleep(60)\n",
        common::record_pid(&pid_path),
        common::raw_write(&common::control(3, json!({})))
    );
    let helper =
        Helper::spawn_with_state(&mut common::python(&script), |_| panic!("test callback"))
            .unwrap();
    let error = helper.receive_event(TIMEOUT).unwrap_err();
    assert!(error.to_string().contains("state callback panicked"));
    assert_reaped(&pid_path);
    drop(helper);
}

fn assert_reaped(path: &std::path::Path) {
    let pid = std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(common::gone(pid), "helper {pid} was not reaped");
}

#[test]
fn dropping_a_blocked_helper_terminates_and_reaps_it() {
    let dir = tempfile::tempdir().unwrap();
    let pid_path = dir.path().join("pid");
    let helper = python(&format!(
        "{}time.sleep(60)\n",
        common::record_pid(&pid_path)
    ));
    let deadline = Instant::now() + TIMEOUT;
    while !pid_path.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(helper);
    assert_reaped(&pid_path);
}

#[test]
fn helper_exit_disconnects_pending_acks_as_uncertain() {
    let mut helper = python("command()\nsys.exit(7)\n");
    assert_eq!(helper.command("ping", TIMEOUT), CommandOutcome::Uncertain);
    assert!(helper.finish().unwrap_err().to_string().contains('7'));
}

#[test]
fn terminating_a_helper_that_closed_its_stream_keeps_its_exit_status() {
    // A draw sent just after the helper crashed fails on the closed stream,
    // and dropping its reservation terminates the helper (#5097). A crashing
    // interpreter closes its socket before it exits: this helper stays alive,
    // stream closed, until terminate is already waiting on it.
    let dir = tempfile::tempdir().unwrap();
    let release = dir.path().join("release");
    let mut helper = Helper::spawn(
        common::python(
            "wire.close(); transport.close()\n\
         while not os.path.exists(os.environ['RELEASE']): time.sleep(0.01)\n\
         sys.exit(23)\n",
        )
        .env("RELEASE", &release),
    )
    .unwrap();
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Closed)
    ));
    let sender = helper.command_sender();
    let terminating = std::thread::spawn(move || sender.terminate());
    std::fs::write(&release, b"").unwrap();
    terminating.join().unwrap();
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Closed)
    ));
    assert!(helper.finish().unwrap_err().to_string().contains("23"));
}

#[test]
fn pending_slots_and_blocked_command_writes_are_bounded() {
    let mut helper = python("for _ in range(64): command()\ncontrol(3, {})\ntime.sleep(60)\n");
    let pending: Vec<_> = (0..MAX_PENDING_COMMANDS)
        .map(|_| helper.send_command("ping", TIMEOUT).unwrap())
        .collect();
    assert_eq!(
        helper.send_command("ping", TIMEOUT).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(pending);
    // Confirm the helper has consumed all small commands and stopped reading.
    let _ = helper.receive_event(TIMEOUT);
    let start = Instant::now();
    for _ in 0..16 {
        match helper.send_command(&"x".repeat(120 * 1024), Duration::from_millis(100)) {
            Ok(pending) => drop(pending),
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert!(start.elapsed() < Duration::from_secs(2));
                let error = helper.receive_event(TIMEOUT).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert!(error.to_string().contains("command write timed out"));
                return;
            }
        }
    }
    panic!("nonreading helper pipe never filled");
}

#[test]
fn socket_eof_disconnects_commands() {
    let mut helper = python("wire.close()\ntransport.close()\ntime.sleep(0.1)\n");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(helper.command("ping", TIMEOUT), CommandOutcome::Uncertain);
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Closed)
    ));
}

#[test]
fn stdout_is_unused_and_cannot_corrupt_socket_framing() {
    let mut helper = python("print('not a protocol record')\nack(command())\n");
    assert_eq!(helper.command("ping", TIMEOUT), CommandOutcome::Executed);
    helper.finish().unwrap();
}

#[test]
fn idle_event_wait_sleeps_and_host_ack_and_state_wake_it() {
    let mut helper = python(
        r#"
a = raw_command()
ack(a)
time.sleep(.1)
control(3, {'capture_changed': True})
raw_command()
"#,
    );
    let start = Instant::now();
    assert!(matches!(
        helper.receive_event(Duration::from_millis(500)),
        Ok(HelperEvent::Timeout)
    ));
    assert!(
        start.elapsed() >= Duration::from_millis(450),
        "idle receive kept waking"
    );
    let wake = helper.wake_handle();
    let notify = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        wake.notify();
    });
    let start = Instant::now();
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Wake)
    ));
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "presentation did not interrupt sleep"
    );
    notify.join().unwrap();
    let pending = helper.send_command("ping", TIMEOUT).unwrap();
    let start = Instant::now();
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Wake)
    ));
    assert_eq!(pending.wait(), CommandOutcome::Executed);
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "ack did not wake scheduler"
    );
    let start = Instant::now();
    assert!(matches!(
        helper.receive_event(TIMEOUT),
        Ok(HelperEvent::Wake)
    ));
    assert!(
        start.elapsed() < Duration::from_millis(300),
        "page activity did not wake scheduler"
    );
}

// Unix-only: it checks that the inherited descriptor avoids 0..=2. Windows
// helpers inherit nothing; they open the pipe by name.
#[cfg(unix)]
#[test]
fn inherited_socket_survives_closed_parent_stdio() {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "child_closed_stdio"])
        .env("LUCHS_CLOSED_STDIO_CHILD", "1")
        .status()
        .unwrap();
    assert!(
        status.success(),
        "closed-stdio helper transport failed: {status}"
    );
}

#[cfg(unix)]
#[test]
#[ignore = "spawned by inherited_socket_survives_closed_parent_stdio"]
fn child_closed_stdio() {
    assert_eq!(std::env::var("LUCHS_CLOSED_STDIO_CHILD").unwrap(), "1");
    // Isolated process: force socketpair to allocate descriptors 0 and 1.
    unsafe {
        for fd in 0..=2 {
            libc::close(fd);
        }
    }
    let mut helper = python(
        r#"
assert transport.fileno() > 2
cmd = raw_command()
ack(cmd)
"#,
    );
    let pending = helper.send_command("ping", TIMEOUT).unwrap();
    assert_eq!(pending.wait(), CommandOutcome::Executed);
    helper.finish().unwrap();
    std::process::exit(0);
}

#[test]
fn cloned_command_ports_share_ids_without_holding_writer_while_waiting() {
    let mut helper = python(
        r#"
commands=[command() for _ in range(8)]
assert len({c['id'] for c in commands})==8
for _ in range(4): control(3, {})
for c in reversed(commands): ack(c)
"#,
    );
    let workers: Vec<_> = (0..8)
        .map(|i| {
            let sender = helper.command_sender();
            std::thread::spawn(move || {
                sender
                    .send_json_command(json!({"type":"ping", "caller":i}), TIMEOUT)
                    .unwrap()
                    .wait()
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), CommandOutcome::Executed);
    }
    helper.finish().unwrap();
}
