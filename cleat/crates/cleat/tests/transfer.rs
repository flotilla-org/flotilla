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
        let socket = self.path().join("default@1").join("socket");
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
    wait_for_output(&root.cast("default@1", "moving"), "before-42");
    let before = root.inspect(&["inspect", "moving"]);
    assert_eq!(before.hosting_epoch, 1);

    let result = root.transfer("moving", "other", &[], &[]).unwrap();
    assert_eq!(result.address, "daemon:other@1");
    assert_eq!(result.hosting_epoch, 2);
    assert!(result.dropped_clients.is_empty());

    // The id resolves to its new host even through the old daemon's name.
    let after = root.inspect(&["inspect", "moving"]);
    assert_eq!(after.hosting_epoch, 2);
    assert_eq!(after.generation, Some(1));
    assert_eq!(after.process.leader_pid, before.process.leader_pid, "the shell keeps running");
    assert_eq!(root.inspect(&["--server", "other", "inspect", "moving"]).hosting_epoch, 2);
    assert!(!root.listed("default").contains("moving"), "the source no longer lists it");
    assert!(root.listed("other").contains("moving"));
    assert!(!root.session_dir("default@1", "moving").exists());

    // Typing continues on the new host, into the same recording.
    root.ok(&["send", "moving", "echo after-$((50+5))"]);
    let cast = root.cast("other@1", "moving");
    wait_for_output(&cast, "after-55");
    let output = recorded_output(&cast);
    assert!(output.find("before-42").unwrap() < output.find("after-55").unwrap());
    let header_lines = std::fs::read_to_string(&cast).unwrap().lines().filter(|line| line.starts_with('{')).count();
    assert_eq!(header_lines, 1, "one recording across the move");
    assert_eq!(markers(&cast), vec![serde_json::json!({"event": "transferred", "epoch": 2, "address": "daemon:other@1"})]);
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

    /// Read until the channel closes, returning the redirect that preceded it.
    fn redirected(&mut self) -> cleat_protocol::packet::SessionRedirect {
        let mut redirect = None;
        loop {
            let frame = self.client.read_frame().expect("redirect before close");
            match (frame.channel, frame.msg_type) {
                (cleat_protocol::packet::CHANNEL_CONTROL, cleat_protocol::packet::MSG_CONTROL_REDIRECT) => {
                    let message = frame.decode::<cleat_protocol::packet::ChannelRedirect>().unwrap();
                    assert_eq!(message.channel, Self::CHANNEL);
                    redirect = Some(message.redirect);
                }
                (cleat_protocol::packet::CHANNEL_CONTROL, cleat_protocol::packet::MSG_CONTROL_ERROR) => {
                    let error = frame.decode::<cleat_protocol::packet::ControlError>().unwrap();
                    if error.channel == Self::CHANNEL {
                        assert!(error.message.contains("moved to"), "{}", error.message);
                        return redirect.expect("redirect precedes the close");
                    }
                }
                (channel, cleat_protocol::packet::MSG_SESSION_RENDER) if channel == Self::CHANNEL => {
                    let render = frame.decode::<cleat_protocol::packet::RenderPacket>().unwrap();
                    self.client.ack(Self::CHANNEL, render.update.render_generation).unwrap();
                }
                _ => {}
            }
        }
    }
}

/// The session is still hosted where it was, unchanged, and still live.
fn assert_left_in_place(root: &Root, id: &str, before: &InspectResult, probe: &str) {
    let now = root.inspect(&["--server", "default@1", "inspect", id]);
    assert_eq!(now.hosting_epoch, 1);
    assert_eq!(now.process.leader_pid, before.process.leader_pid);
    assert!(root.listed("default").contains(id));
    let cast = root.cast("default@1", id);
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
        let dir = root.path().join(format!("{name}@1"));
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        // No registration: a daemon without a pid file counts as starting up,
        // so the CLI routes to this socket instead of starting a real one.
        std::os::unix::fs::symlink(format!("{name}@1"), root.path().join(name)).unwrap();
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
    wait_for_output(&root.cast("default@1", "bystander"), "alive-5");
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
    wait_for_output(&root.cast("default@1", "travelling"), "here-3");
    let before = root.inspect(&["inspect", "travelling"]);

    let destination = elsewhere.path().to_str().unwrap();
    let result = root.transfer("travelling", "other", &["--to-runtime-root", destination], &[]).unwrap();
    assert_eq!((result.address.as_str(), result.hosting_epoch), ("daemon:other@1", 2));
    assert!(!root.session_dir("default@1", "travelling").exists(), "the source directory is removed after the copy");
    let moved = elsewhere.inspect(&["--server", "other", "inspect", "travelling"]);
    assert_eq!((moved.hosting_epoch, moved.process.leader_pid), (2, before.process.leader_pid));
    elsewhere.ok(&["--server", "other", "send", "travelling", "echo there-$((2+2))"]);
    let cast = elsewhere.cast("other@1", "travelling");
    wait_for_output(&cast, "there-4");
    assert!(recorded_output(&cast).contains("here-3"), "the copied recording keeps its history");
}

#[test]
fn stale_holders_are_refused_and_never_reach_the_pty() {
    let root = Root::new();
    root.launch_shell("fenced");
    let source_socket = root.path().join("default@1").join("socket");
    root.transfer("fenced", "other", &[], &[]).unwrap();

    let err = root.err_with(&["--hosting-epoch", "1", "send-keys", "-l", "fenced", "stalemarker"], &[]);
    assert!(err.contains("stale holder") && err.contains("epoch 2"), "{err}");

    // The old host keeps answering with the redirect during its grace window.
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
    let response = raw(Some(1));
    assert!(response.starts_with("HTTP/1.1 421"), "{response}");
    assert!(response.contains(r#""stale_holder":true"#) && response.contains("daemon:other@1"), "{response}");
    let response = raw(None);
    assert!(response.starts_with("HTTP/1.1 421") && response.contains(r#""stale_holder":false"#), "{response}");

    root.ok(&["--hosting-epoch", "2", "send", "fenced", "echo current-$((3+4))"]);
    let cast = root.cast("other@1", "fenced");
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

#[test]
fn child_exit_after_the_move_records_the_forwarded_status() {
    let root = Root::new();
    root.launch_shell("exiting");
    root.transfer("exiting", "other", &[], &[]).unwrap();
    root.ok(&["send", "exiting", "exit 7"]);
    let exit = wait_for_exit(&root.cast("other@1", "exiting"));
    assert_eq!((exit.code, exit.data.as_str()), (EventCode::Exit, "7"));
}

#[test]
fn child_exit_after_the_source_died_records_status_unknown() {
    let root = Root::new();
    root.launch_shell("orphaned");
    root.transfer("orphaned", "other", &[], &[]).unwrap();
    root.kill_source();
    root.ok(&["send", "orphaned", "exit 7"]);
    let exit = wait_for_exit(&root.cast("other@1", "orphaned"));
    assert_eq!(exit.code, EventCode::Marker);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&exit.data).unwrap(), serde_json::json!({"event": "exit", "status": "unknown"}));
}

#[test]
fn the_compatibility_gate_refuses_then_drops_incompatible_clients() {
    let root = Root::new();
    root.launch_shell("gated");
    let before = root.inspect(&["inspect", "gated"]);
    let mut watcher = Watcher::attach(&root, "gated");
    let newer = [("CLEAT_TEST_PACKET_PROTOCOL_VERSION", "99")];

    let err = root.transfer("gated", "newer", &[], &newer).unwrap_err();
    assert!(err.contains("1 attached client(s) cannot follow") && err.contains("watcher") && err.contains("--drop-incompatible"), "{err}");
    assert_left_in_place(&root, "gated", &before, "after-gate");
    watcher.render();

    let result = root.transfer("gated", "newer", &["--drop-incompatible"], &newer).unwrap();
    assert_eq!(result.dropped_clients.len(), 1, "{result:?}");
    let redirect = watcher.redirected();
    assert_eq!(redirect.address, "daemon:newer@1");
    assert_eq!(redirect.hosting_epoch, 2);
    let reason = redirect.incompatibility(cleat_protocol::packet::PROTOCOL_VERSION).expect("the client cannot follow");
    assert!(reason.contains("speaking protocol 99"), "{reason}");
}

// An established local attachment may recover on a fresh connect when the
// transport is lost, automatic redirect is incompatible, or the one-follow
// limit is exhausted.
#[cfg(feature = "ghostty-vt")]
#[test]
fn local_attach_and_watch_require_fresh_connect_when_redirect_cannot_be_followed() {
    for ending in ["incompatible", "second-redirect", "transport-loss"] {
        let root = Root::new();
        root.launch_shell("moved");
        let mut children: Vec<_> = ["attach", "watch"]
            .into_iter()
            .map(|verb| {
                root.command(&[verb, "moved"], &[])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        wait_until("both attachments", Duration::from_secs(5), || root.inspect(&["inspect", "moved"]).attachments.len() == 2);
        if ending == "transport-loss" {
            root.kill_source();
        } else if ending == "incompatible" {
            root.transfer("moved", "newer", &["--drop-incompatible"], &[("CLEAT_TEST_PACKET_PROTOCOL_VERSION", "99")]).unwrap();
        } else {
            root.transfer("moved", "second", &[], &[]).unwrap();
            wait_until("both redirected attachments", Duration::from_secs(5), || {
                root.inspect(&["--server", "second", "inspect", "moved"]).attachments.len() == 2
            });
            root.transfer("moved", "third", &[], &[]).unwrap();
        }
        for child in &mut children {
            wait_until("attachment exits", Duration::from_secs(5), || child.try_wait().unwrap().is_some());
            assert_eq!(child.wait().unwrap().code(), Some(75), "ending={ending}");
        }
    }
}

#[cfg(feature = "ghostty-vt")]
#[test]
fn cleat_attach_and_watch_follow_the_move_with_a_notice() {
    assert_cli_clients_follow(false);
}

#[cfg(feature = "ghostty-vt")]
#[test]
fn cleat_attach_and_watch_follow_handover_with_a_notice() {
    assert_cli_clients_follow(true);
}

#[cfg(feature = "ghostty-vt")]
fn assert_cli_clients_follow(handover: bool) {
    use std::io::Write;
    let root = Root::new();
    if handover {
        root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    }
    root.launch_shell("followed");
    let spawn = |verb: &str, output: &std::fs::File| {
        root.command(&[verb, "followed"], &[])
            .stdin(std::process::Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let attach_output = tempfile::NamedTempFile::new().unwrap();
    let watch_output = tempfile::NamedTempFile::new().unwrap();
    let mut attach = spawn("attach", attach_output.as_file());
    let mut watch = spawn("watch", watch_output.as_file());
    let rendered = |file: &tempfile::NamedTempFile| std::fs::metadata(file.path()).unwrap().len() > 0;
    wait_until("the initial renders", Duration::from_secs(10), || rendered(&attach_output) && rendered(&watch_output));

    // A socket attachment cannot use host-local redirect coordinates. Handover
    // must return 75 so its caller can resolve a new forwarding address.
    let mut socket_attach = handover.then(|| {
        Command::new(env!("CARGO_BIN_EXE_cleat"))
            .args(["attach", "followed", "--socket"])
            .arg(root.path().join("default@1/socket"))
            .env_remove("CLEAT_DAEMON")
            .env_remove("CLEAT_SESSION")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    });
    if socket_attach.is_some() {
        wait_until("socket attachment", Duration::from_secs(5), || root.inspect(&["inspect", "followed"]).attachments.len() == 3);
    }
    let target = if handover {
        root.ok(&["server", "handover"]);
        "default@2"
    } else {
        root.transfer("followed", "other", &[], &[]).unwrap();
        "other@1"
    };
    if let Some(child) = socket_attach.as_mut() {
        wait_until("socket attachment exits", Duration::from_secs(5), || child.try_wait().unwrap().is_some());
        assert_eq!(child.wait().unwrap().code(), Some(75));
    }
    let noticed = |file: &tempfile::NamedTempFile| {
        String::from_utf8_lossy(&std::fs::read(file.path()).unwrap()).contains(&format!("session moved to daemon:{target}"))
    };
    wait_until("the move notices", Duration::from_secs(10), || noticed(&attach_output) && noticed(&watch_output));

    // The attachment kept its controller role on the new host.
    let mut stdin = attach.stdin.take().unwrap();
    stdin.write_all(b"echo typed-$((6*7))\r").unwrap();
    wait_for_output(&root.cast(target, "followed"), "typed-42");
    let roles: Vec<_> =
        root.inspect(&["--server", target, "inspect", "followed"]).attachments.into_iter().map(|attachment| attachment.role).collect();
    assert!(roles.contains(&"controller".to_string()) && roles.contains(&"watcher".to_string()), "{roles:?}");
    assert!(attach.try_wait().unwrap().is_none() && watch.try_wait().unwrap().is_none(), "both clients stay attached");

    // A followed channel still closes cleanly when the session ends.
    root.ok(&["kill", "followed"]);
    drop(stdin);
    for child in [&mut attach, &mut watch] {
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "client did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
        assert!(status.success(), "{status:?}: {stderr}");
    }
}

#[test]
fn a_second_transfer_keeps_the_forked_hosts_status_forwarding() {
    let root = Root::new();
    root.launch_shell("hopping");
    root.transfer("hopping", "second", &[], &[]).unwrap();
    let result = root.transfer("hopping", "third", &[], &[]).unwrap();
    assert_eq!((result.address.as_str(), result.hosting_epoch), ("daemon:third@1", 3));
    let cast = root.cast("third@1", "hopping");
    let transfers: Vec<_> = markers(&cast).into_iter().map(|marker| marker["address"].clone()).collect();
    assert_eq!(transfers, vec![serde_json::json!("daemon:second@1"), serde_json::json!("daemon:third@1")]);
    root.ok(&["send", "hopping", "exit 9"]);
    let exit = wait_for_exit(&cast);
    assert_eq!((exit.code, exit.data.as_str()), (EventCode::Exit, "9"));
}

#[test]
fn handover_moves_three_sessions_and_keeps_the_draining_reaper_alive() {
    let root = Root::new();
    root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    let mut before = Vec::new();
    for id in ["one", "two", "three"] {
        root.launch_shell(id);
        root.ok(&["send", id, "echo before-$((40+2))"]);
        wait_for_output(&root.cast("default@1", id), "before-42");
        before.push(root.inspect(&["inspect", id]));
    }
    let mut watcher = Watcher::attach(&root, "one");
    let report: serde_json::Value = serde_json::from_str(&root.ok(&["server", "handover", "--json"])).unwrap();
    assert_eq!(report["moved"].as_array().unwrap().len(), 3);
    assert!(report["stayed"].as_array().unwrap().is_empty());
    assert_eq!(report["old"]["generation"], 1);
    assert_eq!(report["current"]["generation"], 2);
    assert_eq!(watcher.redirected().address, "daemon:default@2");
    let daemons: serde_json::Value = serde_json::from_str(&root.ok(&["daemons", "--json"])).unwrap();
    for (generation, state) in [(1, "draining"), (2, "serving")] {
        assert!(daemons
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["generation"] == generation && d["drain_state"] == state && d["alive"] == true));
    }
    for original in before {
        let id = &original.session.id;
        let after = root.inspect(&["inspect", id]);
        assert_eq!(after.process.leader_pid, original.process.leader_pid);
        assert_eq!(after.hosting_epoch, original.hosting_epoch + 1);
        assert_eq!(after.generation, Some(2));
        root.ok(&["send", id, "echo after-$((50+5))"]);
        let cast = root.cast("default@2", id);
        wait_for_output(&cast, "after-55");
        assert!(recorded_output(&cast).contains("before-42"));
        assert_eq!(std::fs::read_to_string(&cast).unwrap().lines().filter(|line| line.starts_with('{')).count(), 1);
        assert!(!root.session_dir("default@1", id).exists());
    }
    assert!(root.ok(&["server", "handover"]).contains("nothing to hand over"));
    // Outlive the redirect grace: only the live child forwarders now keep @1 alive.
    std::thread::sleep(Duration::from_secs(31));
    assert!(root.daemons.lock().unwrap()[0].try_wait().unwrap().is_none());
    for id in ["one", "two", "three"] {
        root.ok(&["send", id, "exit 7"]);
        let exit = wait_for_exit(&root.cast("default@2", id));
        assert_eq!((exit.code, exit.data.as_str()), (EventCode::Exit, "7"));
    }
    wait_until("the draining reaper to exit", Duration::from_secs(10), || root.daemons.lock().unwrap()[0].try_wait().unwrap().is_some());
}

#[test]
fn handover_checks_all_attachments_before_moving_any_session() {
    let root = Root::new();
    root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    for id in ["free", "blocked-one", "blocked-two"] {
        root.launch_shell(id);
    }
    let mut first = Watcher::attach(&root, "blocked-one");
    let mut second = Watcher::attach(&root, "blocked-two");
    let newer = [("CLEAT_TEST_PACKET_PROTOCOL_VERSION", "99")];
    let error = root.err_with(&["server", "handover"], &newer);
    assert!(
        error.contains("blocked-one:")
            && error.contains("blocked-two:")
            && error.contains("watcher")
            && error.contains("--drop-incompatible"),
        "{error}"
    );
    assert_eq!(RuntimeLayout::new(root.path().into()).generation(), Some(1));
    for id in ["free", "blocked-one", "blocked-two"] {
        assert_eq!(root.inspect(&["inspect", id]).hosting_epoch, 1);
        assert!(markers(&root.cast("default@1", id)).is_empty());
    }
    let report: serde_json::Value =
        serde_json::from_str(&root.ok_with(&["server", "handover", "--drop-incompatible", "--json"], &newer)).unwrap();
    let moved = report["moved"].as_array().unwrap();
    assert_eq!(moved.len(), 3);
    assert_eq!(moved.iter().map(|session| session["dropped_clients"].as_array().unwrap().len()).sum::<usize>(), 2);
    assert_eq!(first.redirected().address, "daemon:default@3");
    assert_eq!(second.redirected().address, "daemon:default@3");
}

#[test]
fn handover_reports_a_nack_without_rolling_back_other_sessions() {
    let root = Root::new();
    root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    for id in ["one", "kept", "three"] {
        root.launch_shell(id);
    }
    let output = root.run_with(
        &["server", "handover", "--json"],
        &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "kept")],
    );
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["moved"].as_array().unwrap().len(), 2);
    assert_eq!(report["stayed"].as_array().unwrap().len(), 1);
    assert_eq!(report["stayed"][0]["session_id"], "kept");
    assert!(report["stayed"][0]["reason"].as_str().unwrap().contains("not today"));
    for (id, epoch, generation) in [("one", 2, 2), ("kept", 1, 1), ("three", 2, 2)] {
        let inspect = root.inspect(&["inspect", id]);
        assert_eq!(inspect.hosting_epoch, epoch);
        assert_eq!(inspect.generation, Some(generation));
        root.ok(&["send", id, "echo still-$((1+1))"]);
        wait_for_output(&root.cast(&format!("default@{generation}"), id), "still-2");
    }
    assert!(root.ok(&["server", "handover"]).contains("nothing to hand over"));
}

#[test]
fn handover_refuses_legacy_stream_clients_until_drop_is_requested() {
    let root = Root::new();
    root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    root.launch_shell("legacy");
    let _watcher = cleat::session::watch_foreground(
        &RuntimeLayout::new(root.path().into()),
        "legacy",
        cleat_protocol::protocol::AttachmentIdentity { name: "legacy-watcher".into(), ..Default::default() },
    )
    .unwrap();
    let error = root.err_with(&["server", "handover"], &[]);
    assert!(error.contains("legacy-watcher"), "{error}");
    assert_eq!(RuntimeLayout::new(root.path().into()).generation(), Some(1));
    let report: serde_json::Value = serde_json::from_str(&root.ok(&["server", "handover", "--drop-incompatible", "--json"])).unwrap();
    assert_eq!(report["moved"][0]["dropped_clients"].as_array().unwrap().len(), 1);
}

#[cfg(feature = "ghostty-vt")]
#[test]
fn handover_of_a_recreated_session_leaves_no_husk_blocking_a_return_transfer() {
    let root = Root::new();
    root.start_source(&[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
    root.launch_shell("recreated");
    root.ok(&["send", "recreated", "exit 0"]);
    wait_for_exit(&root.cast("default@1", "recreated"));
    let service = SessionService::new(RuntimeLayout::new(root.path().into()));
    wait_until("session retirement", Duration::from_secs(5), || service.inspect("recreated").is_err());
    let (_, attachment) =
        service.attach(Some("recreated".into()), Some(VtEngineKind::Ghostty), None, None, false, Default::default()).unwrap();
    drop(attachment);
    wait_until("legacy attachment disconnect", Duration::from_secs(5), || service.inspect("recreated").unwrap().attachments.is_empty());
    root.ok(&["server", "handover"]);
    assert!(!root.session_dir("default@1", "recreated").exists());
    root.transfer("recreated", "other", &[], &[]).unwrap();
    assert!(!root.session_dir("default@2", "recreated").exists());
    root.transfer("recreated", "default", &[], &[]).unwrap();
    assert_eq!(root.inspect(&["inspect", "recreated"]).generation, Some(2));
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
    wait_for_output(&root.cast("other@1", "moving"), "still-42");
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
        if state != State::Clear {
            let event = if cause == Some(ControllerFenceCause::Oversized) {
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
            };
            client.input(1, event).unwrap();
            wait_until("fence state", Duration::from_secs(5), || service.inspect("fence").unwrap().controller_fence.state == state);
        }
        let before = service.inspect("fence").unwrap();
        assert_eq!(before.controller_fence.state, state);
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
