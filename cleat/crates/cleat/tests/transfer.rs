//! Daemon-to-daemon Transfer (#254). Every daemon here is started by the CLI
//! under a private runtime root, so the environment each command passes is
//! the environment its auto-started daemon inherits.
#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

use cleat::{asciicast::EventCode, cast_reader::read_all_events_since, runtime::RuntimeLayout, server::SessionService};
use cleat_protocol::{
    protocol::{InspectResult, TransferResult},
    vt::VtEngineKind,
};

struct Root {
    temp: tempfile::TempDir,
    env: Vec<(String, String)>,
    daemons: std::sync::Mutex<Vec<std::process::Child>>,
}

impl Root {
    fn new() -> Self {
        let mut env = Vec::new();
        // Without a functional VT the replay-probe engine stands in: it
        // produces replay snapshots, so transfer works on no-VT builds too.
        if !cfg!(feature = "ghostty-vt") {
            env.push(("CLEAT_TEST_VT_ENGINE".to_string(), "replay-probe".to_string()));
        }
        Self { temp: tempfile::tempdir().unwrap(), env, daemons: Default::default() }
    }

    fn path(&self) -> &Path {
        self.temp.path()
    }

    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cleat"));
        command.arg("--runtime-root").arg(self.path()).env_remove("CLEAT_DAEMON").env_remove("CLEAT_SESSION").args(args);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command
    }

    fn run_with(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        self.command(args, extra_env).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        self.ok_with(args, &[])
    }

    fn ok_with(&self, args: &[&str], extra_env: &[(&str, &str)]) -> String {
        let output = self.run_with(args, extra_env);
        assert!(output.status.success(), "cleat {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn err_with(&self, args: &[&str], extra_env: &[(&str, &str)]) -> String {
        let output = self.run_with(args, extra_env);
        assert!(!output.status.success(), "cleat {args:?} unexpectedly succeeded: {}", String::from_utf8_lossy(&output.stdout));
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// Start the source daemon (`default`) with extra environment, once.
    fn start_source(&self, extra_env: &[(&str, &str)]) {
        let socket = self.path().join("default").join("socket");
        if socket.exists() {
            return;
        }
        let daemon = self
            .command(&["--server", "default", "serve"], extra_env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        self.daemons.lock().unwrap().push(daemon);
        wait_until("the source daemon's socket", Duration::from_secs(15), || std::os::unix::net::UnixStream::connect(&socket).is_ok());
    }

    /// Launch a recorded shell on the source daemon. The library path works on
    /// no-VT builds too, where the CLI refuses to launch.
    fn launch_shell_with(&self, id: &str, extra_env: &[(&str, &str)]) {
        self.start_source(extra_env);
        let engine = if cfg!(feature = "ghostty-vt") { VtEngineKind::Ghostty } else { VtEngineKind::Passthrough };
        let service = SessionService::new(RuntimeLayout::new(self.path().to_path_buf()));
        service.create(Some(id.into()), Some(engine), None, Some("sh".into()), true).unwrap();
    }

    fn launch_shell(&self, id: &str) {
        self.launch_shell_with(id, &[]);
    }

    fn inspect(&self, args: &[&str]) -> InspectResult {
        let mut all = args.to_vec();
        all.push("--json");
        serde_json::from_str(&self.ok(&all)).unwrap()
    }

    fn transfer(&self, id: &str, to: &str, extra: &[&str], extra_env: &[(&str, &str)]) -> Result<TransferResult, String> {
        let mut args = vec!["transfer", id, "--to", to, "--json"];
        args.extend_from_slice(extra);
        let output = self.run_with(&args, extra_env);
        if output.status.success() {
            Ok(serde_json::from_slice(&output.stdout).unwrap())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    fn session_dir(&self, daemon: &str, id: &str) -> PathBuf {
        self.path().join(daemon).join("sessions").join(id)
    }

    fn cast(&self, daemon: &str, id: &str) -> PathBuf {
        self.session_dir(daemon, id).join("session.cast")
    }

    fn listed(&self, daemon: &str) -> String {
        self.ok(&["--server", daemon, "list"])
    }

    /// SIGKILL the source daemon and reap it.
    fn kill_source(&self) {
        let mut daemons = self.daemons.lock().unwrap();
        let mut daemon = daemons.remove(0);
        daemon.kill().unwrap();
        daemon.wait().unwrap();
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        for mut daemon in self.daemons.lock().unwrap().drain(..) {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        // Stop every daemon this test started; sessions die with them.
        let Ok(entries) = std::fs::read_dir(self.path()) else { return };
        for entry in entries.flatten() {
            if let Ok(pid) = std::fs::read_to_string(entry.path().join("daemon.pid")) {
                if let Ok(pid) = pid.trim().parse::<i32>() {
                    if pid != std::process::id() as i32 {
                        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
                    }
                }
            }
        }
    }
}

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn recorded_output(cast: &Path) -> String {
    read_all_events_since(cast, 0)
        .map(|events| events.into_iter().filter(|event| event.code == EventCode::Output).map(|event| event.data).collect())
        .unwrap_or_default()
}

fn markers(cast: &Path) -> Vec<serde_json::Value> {
    read_all_events_since(cast, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.code == EventCode::Marker)
        .filter_map(|event| serde_json::from_str(&event.data).ok())
        .collect()
}

fn wait_for_output(cast: &Path, text: &str) {
    wait_until(&format!("{text:?} in {}", cast.display()), Duration::from_secs(10), || recorded_output(cast).contains(text));
}

#[test]
fn transfer_moves_a_live_shell_between_daemons() {
    let root = Root::new();
    root.launch_shell("moving");
    root.ok(&["send", "moving", "echo before-$((40+2))"]);
    wait_for_output(&root.cast("default", "moving"), "before-42");
    let before = root.inspect(&["inspect", "moving"]);
    assert_eq!(before.hosting_epoch, 1);

    let result = root.transfer("moving", "other", &[], &[]).unwrap();
    assert_eq!(result.address, "daemon:other");
    assert_eq!(result.hosting_epoch, 2);
    assert!(result.dropped_clients.is_empty());

    // The id resolves to its new host even through the old daemon's name.
    let after = root.inspect(&["inspect", "moving"]);
    assert_eq!(after.hosting_epoch, 2);
    assert_eq!(after.process.leader_pid, before.process.leader_pid, "the shell keeps running");
    assert_eq!(root.inspect(&["--server", "other", "inspect", "moving"]).hosting_epoch, 2);
    assert!(!root.listed("default").contains("moving"), "the source no longer lists it");
    assert!(root.listed("other").contains("moving"));
    assert!(!root.session_dir("default", "moving").exists());

    // Typing continues on the new host, into the same recording.
    root.ok(&["send", "moving", "echo after-$((50+5))"]);
    let cast = root.cast("other", "moving");
    wait_for_output(&cast, "after-55");
    let output = recorded_output(&cast);
    assert!(output.find("before-42").unwrap() < output.find("after-55").unwrap());
    let header_lines = std::fs::read_to_string(&cast).unwrap().lines().filter(|line| line.starts_with('{')).count();
    assert_eq!(header_lines, 1, "one recording across the move");
    assert_eq!(markers(&cast), vec![serde_json::json!({"event": "transferred", "epoch": 2, "address": "daemon:other"})]);
    if cfg!(feature = "ghostty-vt") {
        let screen = root.ok(&["capture", "moving"]);
        assert!(screen.contains("before-42") && screen.contains("after-55"), "{screen}");
    }
    root.ok(&["kill", "moving"]);
}

/// An attached packet watcher, driven directly over the daemon protocol.
struct Watcher {
    client: cleat_protocol::packet::PacketClient<std::os::unix::net::UnixStream>,
}

impl Watcher {
    const CHANNEL: u32 = 1;

    fn attach(root: &Root, id: &str) -> Self {
        let service = SessionService::new(RuntimeLayout::new(root.path().to_path_buf())).for_session(id).unwrap();
        let (mut client, _) = service.connect_packets(id).unwrap();
        client.get_ref().set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        client.open_channel(Self::CHANNEL, id, cleat_protocol::packet::ChannelRole::Watcher).unwrap();
        let mut watcher = Self { client };
        watcher.render();
        watcher
    }

    /// Read until the next render on the channel, acknowledging it.
    fn render(&mut self) -> cleat_protocol::packet::RenderPacket {
        let render = self.client.read_render(Self::CHANNEL).expect("channel stays open");
        self.client.ack(Self::CHANNEL, render.update.render_generation).unwrap();
        render
    }

    /// Read until the channel or its connection closes, returning the reason
    /// when one was given.
    fn closed(&mut self) -> Option<String> {
        use cleat_protocol::packet::{ControlError, RenderPacket, CHANNEL_CONTROL, MSG_CONTROL_ERROR, MSG_SESSION_RENDER};
        loop {
            let frame = self.client.read_frame().ok()?;
            if frame.channel == CHANNEL_CONTROL && frame.msg_type == MSG_CONTROL_ERROR {
                let error = frame.decode::<ControlError>().unwrap();
                if error.channel == Self::CHANNEL {
                    return Some(error.message);
                }
            } else if frame.channel == Self::CHANNEL && frame.msg_type == MSG_SESSION_RENDER {
                let render = frame.decode::<RenderPacket>().unwrap();
                let _ = self.client.ack(Self::CHANNEL, render.update.render_generation);
            }
        }
    }
}

/// The session is still hosted where it was, unchanged, and still live.
fn assert_left_in_place(root: &Root, id: &str, before: &InspectResult, probe: &str) {
    let now = root.inspect(&["--server", "default", "inspect", id]);
    assert_eq!(now.hosting_epoch, 1);
    assert_eq!(now.process.leader_pid, before.process.leader_pid);
    assert!(root.listed("default").contains(id));
    let cast = root.cast("default", id);
    assert!(markers(&cast).is_empty(), "no transferred marker: {:?}", markers(&cast));
    root.ok(&["send", id, &format!("echo {probe}-$((1+1))")]);
    wait_for_output(&cast, &format!("{probe}-2"));
}

#[test]
fn a_manifest_version_nack_leaves_the_session_and_its_clients_undisturbed() {
    let root = Root::new();
    // The source daemon sends a manifest version outside the target's window.
    root.launch_shell_with("kept", &[("CLEAT_TEST_TRANSFER_MANIFEST_VERSION", "99")]);
    let before = root.inspect(&["inspect", "kept"]);
    let mut watcher = Watcher::attach(&root, "kept");

    let err = root.transfer("kept", "other", &[], &[]).unwrap_err();
    assert!(err.contains("unsupported manifest version 99"), "{err}");
    assert_left_in_place(&root, "kept", &before, "after-version-nack");
    watcher.render();
    assert!(root.listed("other").is_empty());
}

#[test]
fn an_adoption_nack_leaves_the_session_and_its_clients_undisturbed() {
    let root = Root::new();
    root.launch_shell("kept");
    let before = root.inspect(&["inspect", "kept"]);
    let mut watcher = Watcher::attach(&root, "kept");

    let err = root.transfer("kept", "picky", &[], &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today")]).unwrap_err();
    assert!(err.contains("refused adoption: not today"), "{err}");
    assert_left_in_place(&root, "kept", &before, "after-adoption-nack");
    watcher.render();
    assert!(root.listed("picky").is_empty());
}

/// A daemon that answers the transfer probe, then accepts every further
/// connection and never says another word.
struct StallingTarget {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StallingTarget {
    fn start(root: &Root, name: &str) -> Self {
        let dir = root.path().join(name);
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.join("socket")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let mut held = Vec::new();
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // macOS refuses socket options once the peer has gone.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                        let mut request = Vec::new();
                        let mut byte = [0u8; 1];
                        while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                            request.push(byte[0]);
                        }
                        if request.starts_with(b"GET / ") {
                            let body = serde_json::json!({
                                "service": "cleat-session",
                                "packet_protocol": {
                                    "version": cleat_protocol::packet::PROTOCOL_VERSION,
                                    "min_supported_version": cleat_protocol::packet::PROTOCOL_VERSION,
                                },
                            })
                            .to_string();
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        } else {
                            held.push(stream);
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for StallingTarget {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn a_stalled_target_never_blocks_the_servicing_loop_and_leaves_the_session() {
    let root = Root::new();
    root.launch_shell("stuck");
    root.launch_shell("bystander");
    let before = root.inspect(&["inspect", "stuck"]);
    let mut watcher = Watcher::attach(&root, "stuck");
    let _target = StallingTarget::start(&root, "stall");

    let started = Instant::now();
    let transfer = root
        .command(&["transfer", "stuck", "--to", "stall", "--timeout", "3s"], &[])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // While the handshake stalls, the source keeps serving every session.
    std::thread::sleep(Duration::from_millis(300));
    let mut probes = 0;
    while started.elapsed() < Duration::from_millis(2500) {
        let begun = Instant::now();
        root.ok(&["inspect", "stuck", "--json"]);
        root.ok(&["send", "bystander", "echo alive-$((2+3))"]);
        assert!(begun.elapsed() < Duration::from_secs(1), "servicing loop stalled for {:?}", begun.elapsed());
        probes += 1;
    }
    assert!(probes >= 3);
    wait_for_output(&root.cast("default", "bystander"), "alive-5");
    // Control operations wait while the session is frozen.
    let err = root.err_with(&["tag", "stuck", "+frozen"], &[]);
    assert!(err.contains("transferring"), "{err}");

    let output = transfer.wait_with_output().unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_left_in_place(&root, "stuck", &before, "after-stall");
    watcher.render();
    root.ok(&["tag", "stuck", "+thawed"]);
}

#[test]
fn transfer_across_runtime_roots_copies_the_session_directory() {
    let root = Root::new();
    let elsewhere = Root::new();
    root.launch_shell("travelling");
    root.ok(&["send", "travelling", "echo here-$((1+2))"]);
    wait_for_output(&root.cast("default", "travelling"), "here-3");
    let before = root.inspect(&["inspect", "travelling"]);

    let destination = elsewhere.path().to_str().unwrap();
    let result = root.transfer("travelling", "other", &["--to-runtime-root", destination], &[]).unwrap();
    assert_eq!((result.address.as_str(), result.hosting_epoch), ("daemon:other", 2));
    assert!(!root.session_dir("default", "travelling").exists(), "the source directory is removed after the copy");
    let moved = elsewhere.inspect(&["--server", "other", "inspect", "travelling"]);
    assert_eq!((moved.hosting_epoch, moved.process.leader_pid), (2, before.process.leader_pid));
    elsewhere.ok(&["--server", "other", "send", "travelling", "echo there-$((2+2))"]);
    let cast = elsewhere.cast("other", "travelling");
    wait_for_output(&cast, "there-4");
    assert!(recorded_output(&cast).contains("here-3"), "the copied recording keeps its history");
}

#[test]
fn stale_holders_are_refused_and_never_reach_the_pty() {
    let root = Root::new();
    root.launch_shell("fenced");
    let source_socket = root.path().join("default").join("socket");
    root.transfer("fenced", "other", &[], &[]).unwrap();

    let err = root.err_with(&["--hosting-epoch", "1", "send-keys", "-l", "fenced", "stalemarker"], &[]);
    assert!(err.contains("stale holder") && err.contains("epoch 2"), "{err}");

    // The daemon it left no longer knows it, whatever the caller holds.
    let raw = |epoch: Option<u64>| {
        use std::io::{Read, Write};
        let mut stream = std::os::unix::net::UnixStream::connect(&source_socket).unwrap();
        let body = br#"{"bytes":[115,116,97,108,101]}"#;
        let epoch = epoch.map(|epoch| format!("x-cleat-hosting-epoch: {epoch}\r\n")).unwrap_or_default();
        write!(stream, "POST /sessions/fenced/keys HTTP/1.1\r\nHost: cleat\r\nContent-Length: {}\r\n{epoch}\r\n", body.len()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    for epoch in [Some(1), None] {
        let response = raw(epoch);
        assert!(response.starts_with("HTTP/1.1 404"), "{response}");
    }

    root.ok(&["--hosting-epoch", "2", "send", "fenced", "echo current-$((3+4))"]);
    let cast = root.cast("other", "fenced");
    wait_for_output(&cast, "current-7");
    let recorded: String = read_all_events_since(&cast, 0).unwrap().into_iter().map(|event| event.data).collect();
    assert!(!recorded.contains("stalemarker") && !recorded.contains("stale"), "stale input reached the PTY: {recorded}");
}

fn wait_for_exit(cast: &Path) -> cleat::asciicast::Event {
    let mut exit = None;
    wait_until("the session's exit", Duration::from_secs(10), || {
        exit = read_all_events_since(cast, 0).ok().and_then(|events| {
            events.into_iter().rev().find(|event| {
                event.code == EventCode::Exit || (event.code == EventCode::Marker && event.data.contains(r#""event":"exit""#))
            })
        });
        exit.is_some()
    });
    exit.unwrap()
}

/// Linux 6.15 and later tell whoever holds a process's pidfd how it ended,
/// parent or not. Elsewhere only the parent learns that, and the recording
/// says so.
fn assert_exit(exit: &cleat::asciicast::Event, code: i32) {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let version: Vec<u32> = release.split(['.', '-']).take(2).filter_map(|part| part.parse().ok()).collect();
    if cfg!(target_os = "linux") && version >= vec![6, 15] {
        assert_eq!((exit.code.clone(), exit.data.clone()), (EventCode::Exit, code.to_string()));
    } else if exit.code != EventCode::Exit {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&exit.data).unwrap(),
            serde_json::json!({"event": "exit", "status": "unknown"})
        );
    }
}

/// The state of a discarded recording, and its offsets, move with the session.
#[test]
fn a_discarded_recording_moves_and_resumes_on_the_new_host() {
    use cleat_protocol::protocol::RecordingState;

    let root = Root::new();
    root.launch_shell("moving");
    root.ok(&["send", "moving", "echo before-$((40+2))"]);
    wait_for_output(&root.cast("default", "moving"), "before-42");
    let old = root.ok(&["mark", "moving", "old"]).trim().to_string();
    root.ok(&["recording", "discard", "moving"]);
    let discarded = root.inspect(&["inspect", "moving"]).recording;
    assert_eq!(discarded.state(), RecordingState::Discarded);

    root.transfer("moving", "other", &[], &[]).unwrap();
    assert_eq!(root.inspect(&["inspect", "moving"]).recording, discarded);
    root.ok(&["recording", "resume", "moving"]);
    let new = root.ok(&["mark", "moving", "new"]).trim().to_string();
    root.ok(&["send", "moving", "echo after-$((50+5))"]);
    wait_for_output(&root.cast("other", "moving"), "after-55");

    // And one that has started again.
    root.transfer("moving", "third", &[], &[]).unwrap();
    let status = root.inspect(&["inspect", "moving"]).recording;
    assert_eq!((status.state(), status.starts_at), (RecordingState::Active, discarded.starts_at));
    assert!(root.err_with(&["transcript", "moving", "--since", &old], &[]).contains("discarded"));
    for since in [["--since", new.as_str()], ["--since-marker", "new"]] {
        let text = root.ok(&["transcript", "moving", since[0], since[1]]);
        assert!(text.contains("after-55") && !text.contains("before-42"), "{text}");
    }
    root.ok(&["kill", "moving"]);
}

#[test]
fn child_exit_after_the_move_records_its_status() {
    let root = Root::new();
    root.launch_shell("exiting");
    root.transfer("exiting", "other", &[], &[]).unwrap();
    root.ok(&["send", "exiting", "exit 7"]);
    assert_exit(&wait_for_exit(&root.cast("other", "exiting")), 7);
}

#[test]
fn child_exit_after_the_source_died_records_its_status() {
    let root = Root::new();
    root.launch_shell("orphaned");
    root.transfer("orphaned", "other", &[], &[]).unwrap();
    root.kill_source();
    root.ok(&["send", "orphaned", "exit 7"]);
    assert_exit(&wait_for_exit(&root.cast("other", "orphaned")), 7);
}

// A transfer to a daemon of another name changes the session's address, so its
// viewers end with that address: only the person watching knows whether to go.
#[test]
fn a_transfer_to_another_name_ends_viewers_with_the_new_address() {
    let root = Root::new();
    root.launch_shell("moved");
    let mut watcher = Watcher::attach(&root, "moved");
    let result = root.transfer("moved", "other", &[], &[]).unwrap();
    assert_eq!(result.dropped_clients.len(), 1, "{result:?}");
    let reason = watcher.closed().expect("a reason");
    assert!(reason.contains("daemon:other"), "{reason}");
}

// An established local attachment may recover on a fresh connect when the
// daemon is gone, or the session's address is another.
#[cfg(feature = "ghostty-vt")]
#[test]
fn local_attach_and_watch_ask_for_a_fresh_connect_when_the_session_leaves() {
    for ending in ["another-name", "daemon-gone"] {
        let root = Root::new();
        root.launch_shell("moved");
        let mut children: Vec<_> = ["attach", "watch"]
            .into_iter()
            .map(|verb| {
                root.command(&[verb, "moved"], &[])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        wait_until("both attachments", Duration::from_secs(5), || root.inspect(&["inspect", "moved"]).attachments.len() == 2);
        if ending == "daemon-gone" {
            root.kill_source();
        } else {
            root.transfer("moved", "other", &[], &[]).unwrap();
        }
        for child in &mut children {
            wait_until("attachment exits", Duration::from_secs(5), || child.try_wait().unwrap().is_some());
            let mut stderr = String::new();
            std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(75), "ending={ending}: {stderr}");
            assert_eq!(stderr.contains("daemon:other"), ending == "another-name", "{stderr}");
        }
    }
}

const PREVIOUS_BUILD: &[(&str, &str)] = &[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")];

impl Root {
    fn handover(&self) -> serde_json::Value {
        serde_json::from_str(&self.ok(&["server", "handover", "--json"])).unwrap()
    }

    /// Whether the daemon process this test started has exited.
    fn source_exited(&self) -> bool {
        self.daemons.lock().unwrap()[0].try_wait().unwrap().is_some()
    }
}

// Viewers on this machine and ones that reach the daemon through a forwarded
// socket keep their screen, their role and their input across an update.
#[cfg(feature = "ghostty-vt")]
#[test]
fn viewers_stay_attached_across_an_update() {
    use std::io::Write;
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    root.launch_shell("followed");
    let socket = root.path().join("default/socket");
    let output = || tempfile::NamedTempFile::new().unwrap();
    let outputs = [output(), output(), output()];
    let spawn = |args: &[&str], output: &tempfile::NamedTempFile| {
        root.command(args, &[])
            .stdin(std::process::Stdio::piped())
            .stdout(output.as_file().try_clone().unwrap())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut attach = spawn(&["attach", "followed"], &outputs[0]);
    let mut watch = spawn(&["watch", "followed"], &outputs[1]);
    let mut remote = Command::new(env!("CARGO_BIN_EXE_cleat"))
        .args(["watch", "followed", "--socket"])
        .arg(&socket)
        .env_remove("CLEAT_DAEMON")
        .env_remove("CLEAT_SESSION")
        .stdin(std::process::Stdio::piped())
        .stdout(outputs[2].as_file().try_clone().unwrap())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let attached = || root.inspect(&["inspect", "followed"]).attachments.len();
    wait_until("three attachments", Duration::from_secs(10), || attached() == 3);

    let report = root.handover();
    assert_eq!(report["moved"][0]["address"], "daemon:default", "{report}");
    wait_until("the old process to exit", Duration::from_secs(10), || root.source_exited());
    wait_until("three attachments again", Duration::from_secs(10), || attached() == 3);

    let mut stdin = attach.stdin.take().unwrap();
    stdin.write_all(b"echo typed-$((6*7))\r").unwrap();
    let shows = |file: &tempfile::NamedTempFile, text: &str| {
        // Every cell comes with its colours.
        let output = String::from_utf8_lossy(&std::fs::read(file.path()).unwrap()).into_owned();
        let mut chars = output.chars();
        let mut plain = String::new();
        while let Some(char) = chars.next() {
            if char != '\x1b' {
                plain.push(char);
            } else if chars.next() == Some('[') {
                chars.by_ref().find(|char| ('@'..='~').contains(char));
            }
        }
        plain.contains(text)
    };
    wait_for_output(&root.cast("default", "followed"), "typed-42");
    for file in &outputs {
        wait_until("the typed output on every screen", Duration::from_secs(10), || shows(file, "42"));
    }
    let roles: Vec<_> = root.inspect(&["inspect", "followed"]).attachments.into_iter().map(|attachment| attachment.role).collect();
    assert_eq!(roles.iter().filter(|role| *role == "controller").count(), 1, "{roles:?}");

    root.ok(&["kill", "followed"]);
    drop(stdin);
    // Over a forwarded socket only the near end can tell whether to retry.
    for (child, code) in [(&mut attach, 0), (&mut watch, 0), (&mut remote, 75)] {
        wait_until("the viewer to end with the session", Duration::from_secs(5), || child.try_wait().unwrap().is_some());
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
        assert_eq!(status.code(), Some(code), "{stderr}");
    }
}

#[test]
fn a_second_transfer_still_records_how_the_program_ended() {
    let root = Root::new();
    root.launch_shell("hopping");
    root.transfer("hopping", "second", &[], &[]).unwrap();
    let result = root.transfer("hopping", "third", &[], &[]).unwrap();
    assert_eq!((result.address.as_str(), result.hosting_epoch), ("daemon:third", 3));
    let cast = root.cast("third", "hopping");
    let transfers: Vec<_> = markers(&cast).into_iter().map(|marker| marker["address"].clone()).collect();
    assert_eq!(transfers, vec![serde_json::json!("daemon:second"), serde_json::json!("daemon:third")]);
    root.ok(&["send", "hopping", "exit 9"]);
    assert_exit(&wait_for_exit(&cast), 9);
}

#[test]
fn an_update_moves_every_session_and_the_old_process_exits_while_they_run() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    let ids = ["one", "two", "three"];
    let mut before = Vec::new();
    for id in ids {
        root.launch_shell(id);
        root.ok(&["send", id, "echo before-$((40+2))"]);
        wait_for_output(&root.cast("default", id), "before-42");
        before.push(root.inspect(&["inspect", id]));
    }
    let mut watcher = Watcher::attach(&root, "one");
    let report = root.handover();
    assert_eq!(report["moved"].as_array().unwrap().len(), 3, "{report}");
    assert!(report["stayed"].as_array().unwrap().is_empty());
    for moved in report["moved"].as_array().unwrap() {
        assert_eq!(moved["address"], "daemon:default");
    }
    assert_eq!((&report["old"]["name"], &report["current"]["name"]), (&"default".into(), &"default".into()));
    assert_ne!(report["old"]["pid"], report["current"]["pid"]);
    // Its viewer asks at the same address again.
    assert!(watcher.closed().is_none_or(|reason| !reason.contains('@')));

    wait_until("the old process to exit", Duration::from_secs(10), || root.source_exited());
    let entries: Vec<_> = std::fs::read_dir(root.path()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert!(entries.contains(&"default".to_string()) && entries.iter().all(|name| !name.contains('@')), "{entries:?}");
    let daemons: serde_json::Value = serde_json::from_str(&root.ok(&["daemons", "--json"])).unwrap();
    let ours: Vec<_> =
        daemons.as_array().unwrap().iter().filter(|daemon| daemon["runtime_root"] == root.path().to_str().unwrap()).collect();
    assert_eq!(ours.len(), 1, "{daemons}");
    assert_eq!((&ours[0]["name"], &ours[0]["alive"], &ours[0]["drain_state"]), (&"default".into(), &true.into(), &"serving".into()));

    for original in before {
        let id = &original.session.id;
        let after = root.inspect(&["inspect", id]);
        assert_eq!(after.process.leader_pid, original.process.leader_pid);
        assert_eq!(after.hosting_epoch, original.hosting_epoch + 1);
        root.ok(&["send", id, "echo after-$((50+5))"]);
        let cast = root.cast("default", id);
        wait_for_output(&cast, "after-55");
        assert!(recorded_output(&cast).contains("before-42"));
        assert_eq!(std::fs::read_to_string(&cast).unwrap().lines().filter(|line| line.starts_with('{')).count(), 1);
    }
    assert!(root.ok(&["server", "handover"]).contains("nothing to hand over"));
    for id in ids {
        root.ok(&["send", id, "exit 3"]);
        assert_exit(&wait_for_exit(&root.cast("default", id)), 3);
    }
}

// Whoever asks for a session while it moves gets its answer: from the process
// that still has it, or from the one that has it now.
#[test]
fn every_lookup_during_an_update_finds_the_session() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    let ids: Vec<_> = (0..12).map(|index| format!("s{index:02}")).collect();
    for id in &ids {
        root.launch_shell(id);
    }
    let (stop, lookups) = (AtomicBool::new(false), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let (root, ids, stop, lookups) = (&root, &ids, &stop, &lookups);
            scope.spawn(move || {
                let service = SessionService::new(RuntimeLayout::new(root.path().to_path_buf()));
                let mut index = thread * 3;
                while !stop.load(Ordering::SeqCst) {
                    let id = &ids[index % ids.len()];
                    service.for_session(id).and_then(|service| service.inspect(id)).unwrap_or_else(|err| panic!("{id}: {err}"));
                    let listed = service.list().unwrap();
                    let running: Vec<_> = listed.iter().filter(|session| session.error.is_none()).map(|session| &session.id).collect();
                    assert_eq!(running, ids.iter().collect::<Vec<_>>());
                    index += 1;
                    lookups.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        let asked = |more: usize| {
            let target = lookups.load(Ordering::SeqCst) + more;
            wait_until("lookups", Duration::from_secs(20), || lookups.load(Ordering::SeqCst) >= target);
        };
        asked(20);
        let report = root.handover();
        assert_eq!(report["moved"].as_array().unwrap().len(), ids.len(), "{report}");
        asked(20);
        stop.store(true, Ordering::SeqCst);
    });
}

// Flotilla takes a session listed with an error for lost, and recovers it.
#[test]
fn an_ended_session_stays_ended_across_updates_and_a_lost_one_stays_lost() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    root.launch_shell("cut");
    root.kill_source();
    let sessions = || -> Vec<(String, bool)> {
        let listed: Vec<serde_json::Value> = serde_json::from_str(&root.ok(&["list", "--json"])).unwrap();
        listed.iter().map(|session| (session["id"].as_str().unwrap().into(), session["error"].is_string())).collect()
    };
    assert_eq!(sessions(), [("cut".to_string(), true)]);
    root.start_source(PREVIOUS_BUILD);
    let ended = ["exited", "failed", "killed", "removed"];
    for id in ended.iter().chain(&["running"]) {
        root.launch_shell(id);
    }
    root.ok(&["send", "exited", "exit 0"]);
    root.ok(&["send", "failed", "exit 7"]);
    root.ok(&["send", "killed", "kill -9 $$"]);
    root.ok(&["kill", "removed"]);
    let expected = [("cut", true), ("running", false)].map(|(id, lost)| (id.to_string(), lost));
    wait_until("the sessions to end", Duration::from_secs(10), || sessions() == expected);
    for update in 0..3 {
        let process = root
            .command(&["--server", "default", "serve", "--replace"], &[])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        root.daemons.lock().unwrap().push(process);
        wait_until("the process before to exit", Duration::from_secs(20), || {
            root.daemons.lock().unwrap()[update].try_wait().unwrap().is_some()
        });
        assert_eq!(sessions(), expected);
    }
    for id in ended {
        assert!(root.cast("default", id).is_file(), "{id} keeps its recording");
    }
    // With no process left, the one that ran is lost too, and still no other.
    let mut last = root.daemons.lock().unwrap().pop().unwrap();
    last.kill().unwrap();
    last.wait().unwrap();
    assert_eq!(sessions(), [("cut", true), ("running", true)].map(|(id, lost)| (id.to_string(), lost)));
}

// What Flotilla does: it runs `cleat list` and takes a session that is not in it
// for gone, which ends the crew's program (flotilla-org/flotilla#5614).
#[test]
fn every_list_during_repeated_updates_has_every_session() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    const SESSIONS: usize = 24;
    const UPDATES: u64 = 8;
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    let ids: Vec<_> = (0..SESSIONS).map(|index| format!("s{index:02}")).collect();
    for id in &ids {
        root.launch_shell(id);
    }
    let (stop, lists) = (AtomicBool::new(false), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        let listers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    while !stop.load(Ordering::SeqCst) {
                        let listed: serde_json::Value = serde_json::from_str(&root.ok(&["list", "--json"])).unwrap();
                        let running = |session: &&serde_json::Value| session["error"].is_null();
                        let found: Vec<_> =
                            listed.as_array().unwrap().iter().filter(running).map(|session| session["id"].as_str().unwrap()).collect();
                        assert_eq!(found, ids);
                        lists.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for update in 0..UPDATES {
            let process = root
                .command(&["--server", "default", "serve", "--replace"], &[])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            root.daemons.lock().unwrap().push(process);
            wait_until("the process before to exit", Duration::from_secs(20), || {
                listers.iter().any(|lister| lister.is_finished())
                    || root.daemons.lock().unwrap()[update as usize].try_wait().unwrap().is_some()
            });
        }
        stop.store(true, Ordering::SeqCst);
    });
    assert!(lists.load(Ordering::SeqCst) > UPDATES as usize);
    // Each update moved each session once.
    for id in &ids {
        assert_eq!(root.inspect(&["inspect", id]).hosting_epoch, 1 + UPDATES);
    }
}

// A client can reach a process just before a newer one takes its place, and be
// answered just after. What that process has left is not the daemon's list: to
// Flotilla, a session missing from a list is gone (flotilla-org/flotilla#5614).
#[test]
fn a_replaced_process_sends_a_list_to_the_newest_one() {
    use std::io::{Read, Write};
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    // The one that stays keeps the replaced process running.
    for id in ["kept", "moved"] {
        root.launch_shell(id);
    }
    let replaced = std::fs::read_link(root.path().join("default/socket")).unwrap();
    root.run_with(
        &["server", "handover", "--json"],
        &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "kept")],
    );
    let mut client = std::os::unix::net::UnixStream::connect(root.path().join("default").join(replaced)).unwrap();
    client.write_all(b"GET /sessions HTTP/1.1\r\nHost: cleat\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 421 "), "{answer}");
    // The newest process still learns from it what stayed.
    let listed = root.listed("default");
    assert!(listed.contains("kept") && listed.contains("moved"), "{listed}");
}

#[test]
fn a_session_that_stays_is_reachable_at_the_same_address() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    for id in ["one", "kept", "three"] {
        root.launch_shell(id);
    }
    let output = root.run_with(
        &["server", "handover", "--json"],
        &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "kept")],
    );
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["moved"].as_array().unwrap().len(), 2, "{report}");
    assert_eq!(report["stayed"][0]["session_id"], "kept");
    assert!(report["stayed"][0]["reason"].as_str().unwrap().contains("not today"));
    for (id, epoch) in [("one", 2), ("kept", 1), ("three", 2)] {
        assert_eq!(root.inspect(&["inspect", id]).hosting_epoch, epoch);
        assert!(root.listed("default").contains(id));
        let mut watcher = Watcher::attach(&root, id);
        root.ok(&["send", id, "echo still-$((1+1))"]);
        wait_for_output(&root.cast("default", id), "still-2");
        watcher.render();
    }
    assert!(!root.source_exited(), "it still hosts a session");
    // Its session ends as any other, and then it has nothing left to do.
    root.ok(&["send", "kept", "exit 3"]);
    let exit = wait_for_exit(&root.cast("default", "kept"));
    assert_eq!((exit.code, exit.data.as_str()), (EventCode::Exit, "3"));
    wait_until("the old process to exit", Duration::from_secs(10), || root.source_exited());
}

// The newest process takes over from both. The one between them has nothing
// left, and must not hold on to the oldest.
#[test]
fn a_session_that_stays_twice_keeps_its_viewer_and_the_process_between_exits() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    root.launch_shell("kept");
    let refuse = [("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "kept")];
    let mut between = root
        .command(&["--server", "default", "serve", "--replace"], &[&refuse[..], PREVIOUS_BUILD].concat())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let published = root.path().join(format!("default/s.{}", between.id()));
    wait_until("the second process", Duration::from_secs(10), || std::os::unix::net::UnixStream::connect(&published).is_ok());
    root.ok(&["inspect", "kept"]);
    let output = root.run_with(&["server", "handover", "--json"], &refuse);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["stayed"].as_array().unwrap().len(), 1, "{report}");
    wait_until("the process between to exit", Duration::from_secs(10), || between.try_wait().unwrap().is_some());

    let mut watcher = Watcher::attach(&root, "kept");
    root.ok(&["send", "kept", "echo still-$((1+1))"]);
    wait_for_output(&root.cast("default", "kept"), "still-2");
    watcher.render();
    assert!(!root.source_exited(), "it still hosts the session");
    root.ok(&["send", "kept", "exit 0"]);
    wait_until("the oldest process to exit", Duration::from_secs(10), || root.source_exited());
}

// A process may die at any point of an update. What it had taken over dies
// with it, as in any crash; everything else is found again by the next command.
#[test]
fn the_next_command_finishes_an_update_whose_new_process_died() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    for id in ["taken", "kept"] {
        root.launch_shell(id);
        root.ok(&["send", id, "echo before-$((40+2))"]);
        wait_for_output(&root.cast("default", id), "before-42");
    }
    root.run_with(
        &["server", "handover", "--json"],
        &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not yet"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "kept")],
    );
    let pid: i32 = std::fs::read_to_string(root.path().join("default/daemon.pid")).unwrap().trim().parse().unwrap();
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL).unwrap();
    let address = root.path().join("default/socket");
    wait_until("the new process to die", Duration::from_secs(5), || std::os::unix::net::UnixStream::connect(&address).is_err());

    root.ok(&["send", "kept", "echo after-$((50+5))"]);
    wait_for_output(&root.cast("default", "kept"), "after-55");
    let listed: serde_json::Value = serde_json::from_str(&root.ok(&["list", "--json"])).unwrap();
    let lost = |id: &str| listed.as_array().unwrap().iter().find(|session| session["id"] == id).unwrap()["error"].is_string();
    assert!(lost("taken") && !lost("kept"), "{listed}");
    assert!(recorded_output(&root.cast("default", "taken")).contains("before-42"));
    wait_until("the old process to exit", Duration::from_secs(10), || root.source_exited());
    assert_eq!(root.inspect(&["inspect", "kept"]).hosting_epoch, 2);
}

#[test]
fn an_update_detaches_a_viewer_of_the_older_stream_and_says_so() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    root.launch_shell("legacy");
    let _watcher = cleat::session::watch_foreground(
        &RuntimeLayout::new(root.path().into()),
        "legacy",
        cleat_protocol::protocol::AttachmentIdentity { name: "legacy-watcher".into(), ..Default::default() },
    )
    .unwrap();
    let report = root.handover();
    let dropped = report["moved"][0]["dropped_clients"].as_array().unwrap();
    assert!(dropped.len() == 1 && dropped[0].as_str().unwrap().contains("legacy-watcher"), "{report}");
}

#[cfg(feature = "ghostty-vt")]
#[test]
fn an_update_of_a_recreated_session_leaves_nothing_blocking_a_return_transfer() {
    let root = Root::new();
    root.start_source(PREVIOUS_BUILD);
    root.launch_shell("recreated");
    root.ok(&["send", "recreated", "exit 0"]);
    wait_for_exit(&root.cast("default", "recreated"));
    let service = SessionService::new(RuntimeLayout::new(root.path().into()));
    wait_until("session retirement", Duration::from_secs(5), || service.inspect("recreated").is_err());
    let (_, attachment) =
        service.attach(Some("recreated".into()), Some(VtEngineKind::Ghostty), None, None, false, Default::default()).unwrap();
    drop(attachment);
    wait_until("the attachment to close", Duration::from_secs(5), || service.inspect("recreated").unwrap().attachments.is_empty());
    root.ok(&["server", "handover"]);
    root.transfer("recreated", "other", &[], &[]).unwrap();
    assert!(!root.session_dir("default", "recreated").exists());
    root.transfer("recreated", "default", &[], &[]).unwrap();
    assert!(root.session_dir("default", "recreated").is_dir());
}

// Accepted controller activity must remain monotonic across a real daemon-to-daemon transfer.
#[cfg(feature = "ghostty-vt")]
#[test]
fn controller_activity_survives_live_transfer() {
    let root = Root::new();
    root.launch_shell("controller-history");
    let drive = |generation| {
        let service = SessionService::new(RuntimeLayout::new(root.path().to_path_buf())).for_session("controller-history").unwrap();
        let (mut client, _) = service.connect_packets("controller-history").unwrap();
        client.get_ref().set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        client.open_channel(1, "controller-history", cleat_protocol::packet::ChannelRole::Controller).unwrap();
        let render = client.read_render(1).unwrap();
        client.ack(1, render.update.render_generation).unwrap();
        client.input(1, cleat_protocol::provider::TerminalInputEvent::RawBytes(b"echo controller-history\n".to_vec())).unwrap();
        wait_until("controller generation", Duration::from_secs(5), || {
            service.inspect("controller-history").unwrap().controller_input_generation == generation
        });
    };
    drive(1);
    let before = root.inspect(&["inspect", "controller-history"]);
    root.transfer("controller-history", "other", &[], &[]).unwrap();
    let after = root.inspect(&["inspect", "controller-history"]);
    assert_eq!(after.controller_input_generation, before.controller_input_generation);
    assert_eq!(after.last_controller_input_at, before.last_controller_input_at);
    drive(2);
    root.ok(&["kill", "controller-history"]);
}

// A live host transfer preserves records (including their original timestamps), not just the rendered screen.
#[cfg(feature = "ghostty-vt")]
#[test]
fn program_status_survives_transfer() {
    let root = Root::new();
    root.launch_shell("status");
    root.ok(&["send", "status", "printf '\\033]7501;state=blocked:kind=question:id=task\\007'"]);
    wait_until("reported status", Duration::from_secs(10), || !root.inspect(&["inspect", "status"]).program_status.is_empty());
    let before = root.inspect(&["inspect", "status"]).program_status;
    root.transfer("status", "other", &[], &[]).unwrap();
    assert_eq!(root.inspect(&["inspect", "status"]).program_status, before);
    root.ok(&["kill", "status"]);
}

// A vanished observational add-on must not reject adoption or interrupt the
// existing PTY. The new host exposes the recognizer failure in inspect.
#[cfg(feature = "ghostty-vt")]
#[test]
fn transfer_survives_a_vanished_recognizer_addon() {
    let root = Root::new();
    let addons = root.path().join("recognizers");
    std::fs::create_dir(&addons).unwrap();
    let path = addons.join("addon.toml");
    std::fs::write(&path, "id='addon'\nrevision=1\nmin_engine='0.1.0'\nverified=[]\n").unwrap();
    let environment = [("CLEAT_RECOGNIZERS_DIR", addons.to_str().unwrap())];
    root.start_source(&environment);
    let service = SessionService::new(RuntimeLayout::new(root.path().to_path_buf()));
    service
        .create_with_options(
            Some("moving".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some("sh".into()),
            cleat::session::SessionStartOptions { record: true, tags: vec!["recognizer:addon".into()], ..Default::default() },
        )
        .unwrap();
    let before = root.inspect(&["inspect", "moving"]);
    assert_eq!(before.recognizer.unwrap().revision, 1);
    std::fs::remove_file(&path).unwrap();
    root.transfer("moving", "other", &[], &environment).unwrap();
    let after = root.inspect(&["inspect", "moving"]);
    assert_eq!(after.process.leader_pid, before.process.leader_pid);
    let recognizer = after.recognizer.unwrap();
    assert_eq!(recognizer.id, "addon");
    assert!(recognizer.error.is_some());
    root.ok(&["send", "moving", "echo still-$((40+2))"]);
    wait_for_output(&root.cast("other", "moving"), "still-42");
    root.ok(&["kill", "moving"]);
}

// Real daemon/PTY boundaries: transfer every fence state without losing timestamps,
// causes or refusal classification. Settling may naturally expire during transfer.
#[cfg(feature = "ghostty-vt")]
#[test]
fn controller_fence_states_survive_live_transfer() {
    use cleat_protocol::{
        protocol::{ControllerFenceCause, ControllerFenceState as State},
        provider::{TerminalInputEvent as Event, TerminalKey, TerminalKeyAction, TerminalKeyEvent, TerminalModifiers},
    };
    for (state, cause) in [
        (State::Clear, None),
        (State::Pending, None),
        (State::Unverifiable, Some(ControllerFenceCause::NoKnownText)),
        (State::Unverifiable, Some(ControllerFenceCause::Oversized)),
        (State::Settling, None),
    ] {
        let root = Root::new();
        root.start_source(&[]);
        let service = SessionService::new(RuntimeLayout::new(root.path().to_path_buf()));
        let ready = root.path().join("ready");
        let command =
            format!("stty raw -echo; touch '{}'; {}", ready.display(), if state == State::Settling { "cat" } else { "cat >/dev/null" });
        service.create(Some("fence".into()), Some(VtEngineKind::Ghostty), None, Some(command), true).unwrap();
        wait_until("child input mode", Duration::from_secs(5), || ready.exists());
        let service = service.for_session("fence").unwrap();
        let (mut client, _) = service.connect_packets("fence").unwrap();
        client.get_ref().set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        client.open_channel(1, "fence", cleat_protocol::packet::ChannelRole::Controller).unwrap();
        let render = client.read_render(1).unwrap();
        client.ack(1, render.update.render_generation).unwrap();
        let event = || {
            if cause == Some(ControllerFenceCause::Oversized) {
                Event::RawBytes(vec![b'x'; 64 * 1024 + 1])
            } else if state == State::Unverifiable {
                Event::Key(TerminalKeyEvent {
                    key: TerminalKey::UnicodeScalar('a' as u32),
                    action: TerminalKeyAction::Press,
                    modifiers: TerminalModifiers::CTRL,
                    consumed_modifiers: TerminalModifiers::empty(),
                    generated_text: None,
                    platform_keycode: 0,
                    physical_key: None,
                })
            } else {
                Event::RawBytes(b"private-transfer-input".to_vec())
            }
        };
        let mut before = service.inspect("fence").unwrap();
        // Settling lasts a tenth of a second, so a busy machine can look too late: then send again.
        // The state is kept from the look that saw it, never asked for a second time.
        let deadline = Instant::now() + Duration::from_secs(20);
        while before.controller_fence.state != state {
            let sent_after = before.controller_input_generation;
            client.input(1, event()).unwrap();
            loop {
                assert!(Instant::now() < deadline, "timed out waiting for {state:?}, last saw {:?}", before.controller_fence);
                before = service.inspect("fence").unwrap();
                let fence = before.controller_fence.state;
                if fence == state || (state == State::Settling && fence == State::Clear && before.controller_input_generation != sent_after)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if state == State::Unverifiable {
            assert_eq!(before.controller_fence.cause, cause);
        }
        root.transfer("fence", "other", &[], &[]).unwrap();
        let after = root.inspect(&["inspect", "fence"]);
        assert_eq!(after.controller_input_generation, before.controller_input_generation);
        assert_eq!(after.last_controller_input_at, before.last_controller_input_at);
        if state == State::Settling && after.controller_fence.state == State::Clear {
            assert_eq!(after.controller_fence.since, before.controller_fence.settles_at);
        } else {
            assert_eq!(after.controller_fence, before.controller_fence);
        }
        if state == State::Settling {
            wait_until("settling expires", Duration::from_secs(5), || {
                root.inspect(&["inspect", "fence"]).controller_fence.state == State::Clear
            });
        }
        let output = root.run_with(&["send", "fence", "probe", "--no-enter", "--controller-idle", "0"], &[]);
        match state {
            State::Pending | State::Unverifiable => {
                assert_eq!(output.status.code(), Some(1));
                let diagnostic = String::from_utf8_lossy(&output.stderr);
                assert!(diagnostic.contains(if state == State::Pending { "fence-pending" } else { "fence-unverifiable" }));
                assert!(!diagnostic.contains("private-transfer-input"));
            }
            _ => assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr)),
        }
        root.ok(&["kill", "fence"]);
    }
}

// Accepted keys move with the session, so a repeat after the transfer writes nothing.
#[test]
fn submitted_keys_survive_live_transfer() {
    let root = Root::new();
    root.launch_shell("keyed-moving");
    let ran = root.path().join("ran");
    let append = |name: &str| format!("echo {name} >> {}", ran.display());
    let lines = || std::fs::read_to_string(&ran).unwrap_or_default();
    root.ok(&["send", "keyed-moving", &append("once"), "--key", "once"]);
    wait_until("first keyed write", Duration::from_secs(10), || lines() == "once\n");
    root.transfer("keyed-moving", "other", &[], &[]).unwrap();
    let repeat = root.ok(&["send", "keyed-moving", &append("once"), "--key", "once"]);
    assert!(repeat.starts_with("already "), "{repeat}");
    root.ok(&["send", "keyed-moving", &append("twice"), "--key", "twice"]);
    wait_until("later keyed write", Duration::from_secs(10), || lines().contains("twice"));
    assert_eq!(lines(), "once\ntwice\n", "the repeat wrote nothing after the transfer");
    root.ok(&["kill", "keyed-moving"]);
}

// A cleared draft is the session's until it is typed back: once, into an empty composer, with no
// Enter. It moves with the session, no report shows its text, and it goes when the program ends.
#[cfg(feature = "ghostty-vt")]
#[test]
fn a_set_aside_draft_is_typed_back_once_and_moves_with_its_session() {
    let root = Root::new();
    // Stands in for Claude Code: each screen is drawn once the input before it has been read.
    let program = root.path().join("composer.sh");
    std::fs::write(
        &program,
        r"stty raw -echo
rule=$(printf '%80s' '' | sed 's/ /─/g')
frame() {
  printf '\033[2J\033[H\r\n%s\r\n❯ %s\r\n%s\r\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\033[3;%sH' $rule $1 $rule $2
}
frame draft 8
dd bs=1 count=25 >/dev/null 2>&1
frame theirs 9
dd bs=1 count=1 >/dev/null 2>&1
printf '\033[2J\033[H\r\n%s\r\n❯ \r\n%s\r\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\033[3;3H' $rule $rule
printf '\033[10;1Htyped:%s:' $(dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -d ' \n')
dd bs=1 count=1 >/dev/null 2>&1
frame draft 8
sleep 100
",
    )
    .unwrap();
    root.start_source(&[]);
    root.ok(&["launch", "crew", "--recognizer", "claude-code", "--cmd", &format!("sh {}", program.display())]);
    let shows = |value: &str| root.ok(&["wait", "crew", "--select", &format!("composer[value='{value}']"), "--timeout", "10"]);
    let set_aside = || {
        let listed: serde_json::Value = serde_json::from_str(&root.ok(&["list", "--json"])).unwrap();
        assert_eq!(listed[0]["draft_set_aside"].as_bool().unwrap_or(false), root.inspect(&["inspect", "crew"]).draft_set_aside);
        root.inspect(&["inspect", "crew"]).draft_set_aside
    };
    let clear = ["clear-composer", "crew", "--draft", "draft", "--controller-idle", "0s", "--set-aside"];
    let restore = ["restore-composer", "crew", "--controller-idle", "0s"];

    shows("draft");
    assert!(!set_aside());
    root.ok(&restore);
    root.ok(&clear);
    shows("theirs");
    assert!(set_aside());
    assert_eq!(root.run_with(&clear, &[]).status.code(), Some(1), "another draft is not this one");
    let refused = root.run_with(&restore, &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).starts_with("not-matched"), "what they typed is left alone");

    root.transfer("crew", "other", &[], &[]).unwrap();
    assert!(root.inspect(&["inspect", "crew"]).draft_set_aside, "it moved with the session");
    root.ok(&["send", "crew", "n", "--no-enter"]);
    shows("");
    root.ok(&restore);
    root.ok(&restore);
    root.ok(&["send", "crew", "!", "--no-enter"]);
    // "draft" once, then the probe byte: neither Enter nor a second copy came between.
    root.ok(&["wait", "crew", "--text", "typed:647261667421:", "--timeout", "10"]);
    assert!(!root.inspect(&["inspect", "crew"]).draft_set_aside);

    root.ok(&["send", "crew", "n", "--no-enter"]);
    shows("draft");
    root.ok(&clear);
    assert!(root.inspect(&["inspect", "crew"]).draft_set_aside);
    root.ok(&["kill", "crew"]);
    assert!(!root.ok(&["--server", "other", "list", "--json"]).contains("draft_set_aside"), "it goes with the session");
}
