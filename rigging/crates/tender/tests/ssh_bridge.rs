//! Reaching another account's Tender over a real sshd, with an ordinary login
//! and with a key that can only open Tender.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;
#[allow(dead_code)]
#[path = "common/node.rs"]
mod node;
#[path = "common/ssh.rs"]
mod ssh_fixture;

use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

use node::{Node, SshAlias, eventually};
use rigging_ssh::Target;
use ssh_fixture::Sshd;
use tender::{BindingState, PublicationId, paths};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, split},
    join,
    net::{TcpListener, UnixListener, UnixStream},
    process::Command,
    spawn,
    task::JoinHandle,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(15);

fn echo(path: &Path) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).expect("echo service");
    spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            spawn(async move {
                let (mut reader, mut writer) = split(stream);
                let _ = copy(&mut reader, &mut writer).await;
            });
        }
    })
}

async fn answers(stream: &mut UnixStream, text: &[u8]) -> bool {
    let mut back = vec![0; text.len()];
    stream.write_all(text).await.is_ok() && matches!(timeout(DEADLINE, stream.read_exact(&mut back)).await, Ok(Ok(_))) && back == text
}

async fn reaches(path: &Path) -> bool {
    match UnixStream::connect(path).await {
        Ok(mut stream) => answers(&mut stream, b"hello").await,
        Err(_) => false,
    }
}

/// How `far`'s account runs its Tender: sshd's shell has none of this test's
/// environment.
fn tender(far: &Node) -> String {
    format!("env TENDER_ROOT={} {}", far.root.path().display(), env!("CARGO_BIN_EXE_tender"))
}

/// Far publishes a service; near trusts it over the fixture's sshd by a route
/// with its own key and host key.
struct Pair {
    sshd: Sshd,
    alias: SshAlias,
    far: Node,
    near: Node,
    id: PublicationId,
    _service: JoinHandle<()>,
}

impl Pair {
    async fn start() -> Self {
        let sshd = Sshd::start().await;
        let alias = SshAlias::new(&sshd);
        let far = Node::start("").await;
        let near = Node::start_with("", alias.env.clone()).await;
        let service = far.endpoint("echo");
        let echo = echo(&service);
        let id = PublicationId::new("vessel/1", "cleat/default");
        far.cli(&["publish", "vessel/1", "cleat/default", "--label", "cleat", "--endpoint", service.to_str().expect("path")]).await;
        far.cli(&["trust", "add", &near.instance.key.0, "--name", "near"]).await;
        Self { sshd, alias, far, near, id, _service: echo }
    }

    fn authorize(&self, line: &str) {
        fs::write(self.sshd.directory.path().join("authorized_keys"), line).expect("authorized_keys");
    }

    fn public_key(&self) -> String {
        fs::read_to_string(self.sshd.directory.path().join("client.pub")).expect("public key")
    }

    /// The line `tender authorized-key` prints on the far side.
    async fn restricted(&self) -> String {
        let public = self.sshd.directory.path().join("client.pub");
        let binary = env!("CARGO_BIN_EXE_tender");
        let line = self.far.cli(&["authorized-key", public.to_str().expect("path"), "--name", "Ada's Mac", "--tender", binary]).await;
        String::from_utf8(line.stdout).expect("UTF-8")
    }

    async fn trust(&self) {
        let Target::Pinned { host, port, user, host_key, identity_file } = &self.sshd.target else { panic!("pinned fixture") };
        let destination = format!("{user}@{host}:{port}");
        let identity = identity_file.to_str().expect("path");
        let route = ["--ssh", &destination, "--ssh-key", identity, "--ssh-host-key", host_key, "--remote-tender", &tender(&self.far)];
        self.near.cli(&[&["trust", "add", &self.far.instance.key.0, "--name", "far"], &route[..]].concat()).await;
    }

    fn binding(&self) -> PathBuf {
        paths::binding_path(&self.near.runtime(), &self.id)
    }

    async fn bound(&self) {
        eventually("near binds far's publication", || async {
            self.near.binding(&self.id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
        })
        .await;
    }

    /// An operator's own `ssh`, or `scp` or `sftp`, with the same key.
    async fn openssh(&self, program: &str, args: &[&str]) -> Output {
        let command = Command::new(program)
            .arg("-F")
            .arg(self.sshd.directory.path().join("ssh_config"))
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        timeout(DEADLINE, command).await.expect("OpenSSH deadline").expect("OpenSSH client")
    }
}

/// `tender bridge` processes serving `far`, known by its root in their
/// environment.
fn bridges(far: &Node) -> Vec<String> {
    let root = format!("TENDER_ROOT={}", far.root.path().display()).into_bytes();
    fs::read_dir("/proc")
        .expect("processes")
        .flatten()
        .filter(|entry| {
            let read = |name| fs::read(entry.path().join(name)).unwrap_or_default();
            read("cmdline").split(|&byte| byte == 0).any(|word| word == b"bridge")
                && read("environ").split(|&byte| byte == 0).any(|word| word == root)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Everything a login is good for besides Tender, each tried for real: what
/// got through.
async fn beyond_tender(pair: &Pair) -> Vec<&'static str> {
    let directory = pair.sshd.directory.path();
    let mut open = Vec::new();
    let marker = |name: &str| directory.join(format!("probe-{name}"));

    let touched = marker("command");
    pair.openssh("ssh", &["tender-peer", &format!("touch {}", touched.display())]).await;
    if touched.exists() {
        open.push("command");
    }
    // A login shell reads its commands from its input.
    let touched = marker("shell");
    let mut shell = Command::new("ssh")
        .arg("-F")
        .arg(directory.join("ssh_config"))
        .args(["-T", "tender-peer"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("ssh");
    let _ = shell.stdin.take().expect("stdin").write_all(format!("touch {}\n", touched.display()).as_bytes()).await;
    timeout(DEADLINE, shell.wait()).await.expect("shell deadline").expect("ssh");
    if touched.exists() {
        open.push("shell");
    }
    let source = directory.join("probe-source");
    fs::write(&source, b"x").expect("source");
    let copied = marker("scp");
    pair.openssh("scp", &[source.to_str().expect("path"), &format!("tender-peer:{}", copied.display())]).await;
    if copied.exists() {
        open.push("scp");
    }
    let batch = directory.join("probe-batch");
    let copied = marker("sftp");
    fs::write(&batch, format!("put {} {}\n", source.display(), copied.display())).expect("batch");
    pair.openssh("sftp", &["-b", batch.to_str().expect("path"), "tender-peer"]).await;
    if copied.exists() {
        open.push("sftp");
    }

    // Each of these would greet whoever a forward let through.
    let greeting = b"through the forward";
    let tcp = TcpListener::bind("127.0.0.1:0").await.expect("TCP service");
    let address = tcp.local_addr().expect("address").to_string();
    let socket = directory.join("probe.sock");
    let unix = UnixListener::bind(&socket).expect("socket service");
    let greeters = [
        spawn(async move {
            while let Ok((mut stream, _)) = tcp.accept().await {
                let _ = stream.write_all(greeting).await;
            }
        }),
        spawn(async move {
            while let Ok((mut stream, _)) = unix.accept().await {
                let _ = stream.write_all(greeting).await;
            }
        }),
    ];
    for (name, target) in [("TCP forward", address.as_str()), ("socket forward", socket.to_str().expect("path"))] {
        if pair.openssh("ssh", &["-W", target, "tender-peer"]).await.stdout == greeting {
            open.push(name);
        }
    }
    for greeter in greeters {
        greeter.abort();
    }
    // `-O exit` is not needed: with a command, ssh ends with it, and a refused
    // listener fails before it.
    let remote_socket = directory.join("probe-remote.sock");
    let remote_socket = format!("{}:{}", remote_socket.display(), socket.display());
    for (name, forward) in [("remote TCP forward", "0:127.0.0.1:1"), ("remote socket forward", remote_socket.as_str())] {
        let forwarded = pair.openssh("ssh", &["-o", "ExitOnForwardFailure=yes", "-R", forward, "tender-peer", "true"]).await;
        if !String::from_utf8_lossy(&forwarded.stderr).contains("remote port forwarding failed") {
            open.push(name);
        }
    }
    if !String::from_utf8_lossy(&pair.openssh("ssh", &["-tt", "tender-peer", "true"]).await.stderr)
        .contains("PTY allocation request failed")
    {
        open.push("terminal");
    }
    // sshd says what the key's line leaves on, which covers what has nothing
    // here to probe with: an agent and X11.
    let verbose = pair.openssh("ssh", &["-v", "tender-peer", "true"]).await;
    let verbose = String::from_utf8_lossy(&verbose.stderr).into_owned();
    let options = verbose.lines().find_map(|line| line.split_once("key options:")).expect("sshd reports the key's options").1.to_owned();
    for (name, option) in [("agent forwarding", "agent-forwarding"), ("X11 forwarding", "x11-forwarding")] {
        if options.split_whitespace().any(|word| word == option) {
            open.push(name);
        }
    }
    open
}

const BEYOND_TENDER: [&str; 11] = [
    "command",
    "shell",
    "scp",
    "sftp",
    "TCP forward",
    "socket forward",
    "remote TCP forward",
    "remote socket forward",
    "terminal",
    "agent forwarding",
    "X11 forwarding",
];

// The same near side, given the same route, reaches the same Bindings whether
// its key is an ordinary login's or can only open Tender, over one command
// that carries more streams than sshd allows sessions. The restricted key is
// good for nothing else; the ordinary login shows that each attempt would
// have worked.
#[tokio::test]
async fn one_route_serves_a_login_and_a_key_that_only_opens_tender() {
    let case = |restricted| async move {
        let pair = Pair::start().await;
        if restricted {
            let line = pair.restricted().await;
            assert!(line.starts_with("restrict,command=\"env TENDER_ROOT="), "{line}");
            assert!(line.ends_with(" Ada's Mac\n") && line.lines().count() == 1, "{line}");
            pair.authorize(&line);
        } else {
            pair.authorize(&pair.public_key());
        }
        pair.trust().await;
        pair.bound().await;
        let mut streams = Vec::new();
        for _ in 0..40 {
            streams.push(UnixStream::connect(pair.binding()).await.expect("Binding"));
        }
        for (index, stream) in streams.iter_mut().enumerate() {
            assert!(answers(stream, format!("stream {index}").as_bytes()).await, "stream {index}, restricted {restricted}");
        }
        assert_eq!(bridges(&pair.far).len(), 1, "one command carries them all");
        let open = beyond_tender(&pair).await;
        assert_eq!(open, if restricted { Vec::new() } else { BEYOND_TENDER.to_vec() });
    };
    join!(case(false), case(true));
}

// sshd reads the line only as a connection starts. Without it nothing new
// connects, while a link already up stays up until the far side stops
// trusting the instance, or it drops for any other reason.
#[tokio::test]
async fn removing_the_line_ends_new_connections() {
    let pair = Pair::start().await;
    pair.authorize(&pair.restricted().await);
    pair.trust().await;
    pair.bound().await;
    let mut held = UnixStream::connect(pair.binding()).await.expect("Binding");
    assert!(answers(&mut held, b"before").await);
    pair.authorize("");
    let refused = pair.openssh("ssh", &["tender-peer"]).await;
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Permission denied"), "{refused:?}");
    assert!(answers(&mut held, b"still open").await);
    assert!(reaches(&pair.binding()).await, "the link already up opens streams");

    pair.far.cli(&["trust", "remove", &pair.near.instance.fingerprint.0]).await;
    assert_eq!(timeout(DEADLINE, held.read(&mut [0])).await.expect("the held stream ends").unwrap_or(0), 0);
    eventually("nothing of near's is left on the far machine", || async { bridges(&pair.far).is_empty() }).await;
    eventually("near says why it is shut out", || async {
        let diagnostics = pair.near.cli(&["diagnostics"]).await;
        String::from_utf8_lossy(&diagnostics.stdout).contains("Permission denied")
    })
    .await;
}

// Losing the connection ends its streams and leaves no command behind, and the
// next connection is a fresh one.
#[tokio::test]
async fn a_lost_connection_leaves_nothing_behind() {
    let pair = Pair::start().await;
    pair.authorize(&pair.restricted().await);
    pair.trust().await;
    pair.bound().await;
    let mut held = UnixStream::connect(pair.binding()).await.expect("Binding");
    assert!(answers(&mut held, b"before").await);
    pair.alias.sever();
    assert_eq!(timeout(DEADLINE, held.read(&mut [0])).await.expect("the held stream ends").unwrap_or(0), 0);
    eventually("the far command is gone", || async { bridges(&pair.far).is_empty() }).await;
    pair.alias.restore();
    pair.bound().await;
    assert!(reaches(&pair.binding()).await);
}

// Without a daemon there, near says so rather than that SSH failed.
#[tokio::test]
async fn a_far_side_with_no_daemon_is_named() {
    let pair = Pair::start().await;
    let empty = pair.sshd.directory.path().join("empty");
    fs::create_dir(&empty).expect("empty root");
    pair.authorize(&pair.restricted().await.replace(pair.far.root.path().to_str().expect("path"), empty.to_str().expect("path")));
    pair.trust().await;
    eventually("near says no daemon listens", || async {
        let diagnostics = pair.near.cli(&["diagnostics"]).await;
        String::from_utf8_lossy(&diagnostics.stdout).contains("no Tender daemon is listening at")
    })
    .await;
}

// During a roll the far side may still have a `tender` without `bridge`. A
// route that was paired before keeps working over a forward to its socket,
// and moves to the bridge by itself once the far side has one. The stand-in
// refuses the word as the older command does.
#[tokio::test]
async fn an_older_far_side_is_reached_until_it_is_replaced() {
    let pair = Pair::start().await;
    let far_tender = pair.sshd.directory.path().join("far-tender");
    let install = |script: String| {
        fs::write(far_tender.with_extension("new"), script).expect("far tender");
        fs::set_permissions(far_tender.with_extension("new"), Permissions::from_mode(0o700)).expect("executable");
        fs::rename(far_tender.with_extension("new"), &far_tender).expect("installed");
    };
    let current = tender(&pair.far);
    install(format!(
        "#!/bin/sh\n[ \"$1\" = bridge ] && {{ echo \"error: unrecognized subcommand 'bridge'\" >&2; exit 2; }}\nexec {current} \"$@\"\n"
    ));
    let expect = &pair.far.instance.fingerprint.0;
    let far_tender_path = far_tender.to_str().expect("path");
    pair.near.cli(&["trust", "pair", "tender-peer", "--remote-tender", far_tender_path, "--expect-fingerprint", expect]).await;
    pair.bound().await;
    assert!(reaches(&pair.binding()).await, "over a forward");
    assert!(bridges(&pair.far).is_empty());

    install(format!("#!/bin/sh\nexec {current} \"$@\"\n"));
    pair.alias.sever();
    pair.alias.restore();
    eventually("the link moves to the bridge", || async { bridges(&pair.far).len() == 1 }).await;
    pair.bound().await;
    assert!(reaches(&pair.binding()).await, "over the bridge");
}
