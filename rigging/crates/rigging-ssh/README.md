# rigging-ssh

`SshSession` covers non-PTY exec, opening remote Unix streams, holding a local
socket forwarded to a remote one, accepting streams on a remote Unix listener,
and session closure. `SshListener` is the accept port.
Both are object-safe async traits. `rigging-stream` owns the shared byte types.
PTY attach remains native `ssh -tt` in the consumer.

The Unix `OpenSsh` backend requires OpenSSH 8.7 or newer
([release notes](https://www.openssh.org/txt/release-8.7)). It explicitly sets
`ForkAfterAuthentication=no` so ambient configuration cannot daemonize the owned
master, and `ControlPersist=no` so it cannot survive session ownership. On
Linux the master also dies with its owning process, even one killed by SIGKILL;
elsewhere a killed owner leaves the master running.

On Windows, OpenSSH has no ControlMaster, so its `OpenSsh` holds no master:
`connect` only checks its target, and each operation runs its own `ssh`, which authenticates
afresh. `exec` and `exec_with_input` behave as on Unix. `open_unix` carries one
stream over `ssh -W <path>`, ending when the stream drops, with ssh's errors on
this process's stderr; a Windows pipe name
is written with forward slashes there, since OpenSSH reads a `-W` target as a
path only when it holds one. `forward_unix` and `listen_unix` are
`Unsupported`, and `closed` never completes.

`RemoteCommand` is one remote command whose stdin and stdout are one byte
stream, over an `ssh` of its own, on every platform. It holds no master and
sets aside whatever an operator's ssh_config says about sharing one, about
forwards, or about a command of its own. A failure to connect reads as end of
stream; `ended` then gives the exit status and what `ssh` said. Dropping it
closes the connection. Tender carries many streams over one.

The backend is seeded from drydock-transport at
`b076dbea24883af99356410c14cff40f44b9fd8a` (drydock#12). It retains its private
socket directory, bounded 8 KiB diagnostic tail, authenticated forward
acknowledgement, and kill/reap-before-directory-removal lifecycle. Routing,
purpose headers, transport multiplexing and project policy stay in consumers.

```rust,no_run
use std::{path::Path, time::Duration};
use rigging_ssh::{OpenSsh, SshSession, Target};
# async fn example() -> std::io::Result<()> {
let session = OpenSsh::connect(
    Target::Ambient { destination: "operator@build-host".into() },
    Duration::from_secs(10),
).await?;
let stream = session.open_unix(Path::new("/run/user/1000/service.sock")).await?;
let output = session.exec("uname -s").await?;
assert!(output.status.success());
# Ok(())
# }
```

`Ambient` reads the operator's ssh_config, including ProxyJump, certificates and
agents. `Pinned` requires an exact raw host public key and readable identity file;
it sets `-F none`, `IdentitiesOnly=yes`, `IdentityAgent=none`, a private
known-hosts file and strict host-key checking. It never prompts interactively.
Host certificates and known-hosts markers are not pinned raw keys. The identity
readability check is a fail-fast preflight, not a TOCTOU guarantee: OpenSSH
reopens the file, so callers must keep its path stable during authentication.

Construct one session per destination and share it (usually via `Arc<dyn
SshSession>`). Each object owns one foreground ControlMaster; no global pool
implicitly shares authentication between destinations. Multiplexed operations
cannot fall back to an independent ambient connection if that master disappears.
The connection budget covers authentication and each forward setup. Exec returns
buffered `std::process::Output` with separate stdout/stderr and remote status;
`exec_with_input` does the same with a caller-owned `AsyncRead` streamed to the
command's stdin and closed at its end (an unread remainder is dropped if the
command exits early; an input read error kills the exec client and fails the
call, so the remote never sees a truncated stream as a clean end). There is no
implicit exec deadline. Callers can use
`tokio::time::timeout(budget, session.exec(command))` to bound their wait.
Cancellation kills the local exec client without closing the session; remote
process termination is governed by SSH and the command. An optional built-in
output/deadline budget is tracked in [#15](https://github.com/flotilla-org/rigging/issues/15).

Each distinct outgoing socket path gets a cached local forward until session
drop. Opening that path creates a new independent SSH channel and dials the
current remote socket, so replacing the remote listener at the same path needs
no cache invalidation. As with ordinary
OpenSSH local forwarding, opening the local socket can succeed before a refused
remote target is observed as stream EOF/reset. `forward_unix` binds a fresh local socket for one remote path and returns it
as a `UnixForward` whose `local_path` clients can dial themselves, such as
Tender's `UnixDial` or a socket-only CLI. Its lifetime is the holder's, not the
cache's: dropping it cancels the forward and removes the socket, while
established streams keep their channels until the session closes. Socket paths must be absolute and
contain no colon, whitespace, or NUL. Remote listener paths must be unique to the
caller; replacing stale sockets is the server/operator's `StreamLocalBindUnlink`
policy. Listener creation waits for remote acknowledgement. Listener drop cancels
the forward asynchronously, preserving accepted streams. Outside a Tokio runtime,
destructors use a best-effort background thread to kill/reap a setup process or
cancel a forward; dropping values after runtime shutdown does not panic. This
rare fallback uses one OS thread per guard; drop large batches while Tokio is
running to use async cleanup tasks instead. Session drop closes all channels and
reaps the master asynchronously; keep Tokio running for teardown.
There is no automatic reconnect. `closed()` completes for all observers when the
master exits. The port compiles on other platforms, but this backend needs Unix
sockets and OpenSSH on PATH.

`args` is for callers that run a forwarding-only `ssh` process with their own
runner instead of `OpenSsh`. It builds forward specifications and the
argument lists for local and reverse stream-local forwards, and its
`wait_for_socket` waits for the forward's local socket, failing early when the
caller's process probe reports an exit. Those callers still own destination,
authentication and the process. The builders do not validate paths, unlike
`OpenSsh`'s forwards.

## Contract suite

`tests/contract.rs` lifts drydock#12's routing, conservation, half-close,
concurrency, stall isolation, key refusal, forward refusal and drop scenarios,
then adds exec status/stderr, cancelled hanging exec, listener and held-forward lifetime, remote
socket replacement and closing notification. Additional regressions delay one
first-open while another completes, and drop setup/listener values after their
runtime shuts down. Routing uses two socket destinations in place of drydock's project-specific purposes.
The generated scenario draws direction, destination, binary payload and length
for every operation and checks the invariant after each step. Assertions exercise
`dyn SshSession`; a future backend changes `Fixture::session` and runs the same
scenarios. The fixture uses disposable loopback sshd, host keys and identity keys,
with no external SSH server or ambient credentials.

On Linux install `openssh-client` and `openssh-server`. Root sshd also requires
`/run/sshd`. Run `buck2 test //rigging:rigging-ssh-unittest`; set `RIGGING_TEST_SSHD` to an absolute
sshd path if it is not `/usr/sbin/sshd`. CI provisions the server and runs the suite
as part of the workspace gates. Tests fail if sshd is unavailable; they never skip
acceptance silently. The fixture runs as the current user and uses an ephemeral
loopback port; it is not a production sshd configuration.
