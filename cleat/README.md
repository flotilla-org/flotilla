# cleat

Session daemon with a structured control plane for agents and terminal persistence.

See [ROADMAP.md](ROADMAP.md) for the current priorities, decisions and issue links.

## Status

**Ghostty is currently the only functional VT engine.**

Builds without `ghostty-vt` are non-functional placeholder builds for real usage. The current `passthrough` engine is a placeholder/test-only seam, not a real VT engine.

This repository is being split out from the Flotilla monorepo. The first standalone import keeps the existing `cleat` crate, tests, and the optional `ghostty-vt` integration path, but only the Ghostty-backed build is intended for actual terminal use.

A future Rust VT engine may be added later. Until then, treat Ghostty as the only supported functional engine.

## Attachment cycle safety

Daemons reject direct and indirect output cycles across local daemons, including
read-only watchers and packet channels. Acyclic nesting remains available with a
visible containing-session indicator. This requires upgraded clients **and**
daemons; restart old clients, daemons, and containing sessions before claiming
protection. Older clients receive an upgrade-required error. SSH/remote output
subscriptions are admitted untracked, with an acknowledgement warning that cycle
protection does not cover remote relationships. No graph edge is recorded for
them. See [output admission and rollout](docs/output-cycle-admission.md).

## Forwarded and remote daemon sockets

For an SSH exposure or other Unix socket forward, point the client directly at
its endpoint:

```bash
cleat attach --socket /path/to/forwarded.sock SESSION
cleat watch --socket /path/to/forwarded.sock SESSION
cleat packets --socket /path/to/forwarded.sock SESSION --count 3
```

These are connect-only commands: they never discover a runtime layout, read
local session metadata, sweep dead daemons, or start a daemon. Attach and watch require
an existing session ID; neither can create one. Watch attaches read-only: no controller
seat, no size vote, no input. Creation options (`--cmd`, `--cwd`,
`--vt`, recording flags) and local targeting options (`--server`,
`--runtime-root`, `--hosting-epoch`) conflict with `--socket`. Ambient local
session and daemon coordinates do not select the target. `--strict`, `--take` (attach only),
and attachment identity flags work as usual. `--no-create` is accepted by both
and changes nothing here, since socket mode never creates. Packets opens a read-only channel
and prints the requested number of render summaries.

Socket mode declares a **remote output context**, even without SSH environment
variables. Admission validates the declaration and protocol version, but cannot
verify the ultimate client through the forwarder's local process environment.
Remote subscriptions have no local cycle protection; the daemon acknowledges
this with a warning printed to stderr. Access to the socket is the trust
boundary. Local-peer admission remains unchanged. See
[output admission](docs/output-cycle-admission.md) for the complete contract.
Remote image file offers are declined in favor of packet bytes.

Disconnect or channel closure exits with a diagnostic. There is no replay,
automatic reconnect, or transfer redirect following; recovery requires a fresh
connect to the desired exposed socket. A deliberate detach still succeeds.
Unix sockets are supported on Unix platforms; `--socket` reports
“unsupported on this platform” on Windows and other platforms. Named-pipe
endpoints are not supported by this mode. Other commands retain local runtime
targeting.

### Proxy and provider transports

`cleat proxy` bridges its stdin and stdout to a daemon's packet socket, so any
command that carries stdio can reach a remote daemon:

```bash
ssh host cleat proxy [--daemon NAME] [--runtime-root PATH]
```

Proxy never starts a daemon. When the selected daemon is unreachable it exits
non-zero with a one-line reason on stderr and writes nothing to stdout, which
is the data channel.

A provider host chooses its transport with `cleat_provider_open_transport`:

- `CLEAT_TRANSPORT_UNIX_SOCKET` connects to a socket path, such as a forwarded
  socket. It reconnects with backoff, like the local runtime transport.
- `CLEAT_TRANSPORT_COMMAND` runs an argv, such as `ssh host cleat proxy`, whose
  stdio carries the packet stream. The command is the transport: when it fails,
  the provider's sessions disconnect and it is not started again. One that ended
  without an error, as an update of its daemon makes it, is. Its last stderr line
  becomes the reported error.

Both declare a remote output context. The admission warning goes to the
provider's diagnostics rather than to stderr or rendered content.
`cleat_provider_transport_state` reports it as fields, together with whether
the transport is connected, the last error, and whether it is still retrying;
`cleat_provider_transport_state_json` gives the same as JSON with the kind. Sessions over
a remote transport report hosting as `remote:<kind>`. They cannot be created,
ended or adopted.

**Routes.** Cleat chooses no route to a remote daemon. The client, or an
orchestrator that knows the topology, arranges one (ssh, a jump host, an exec
into a VM or container, a forwarded socket, a tunnel) and opens it with
`cleat_provider_open_transport`: a Unix socket path, or a command argv whose far
end runs `cleat proxy`. For routes that hand the far end a shell command,
`cleat_proxy_command` gives that command with each word quoted for a POSIX
shell, so a daemon name or runtime root is always one literal argument. An ssh
route, for example, is the argv `ssh -T -- HOST <command>`, where the command
is something like

```bash
cleat proxy --daemon=work --runtime-root='/srv/my root'
```

Rust callers use `cleat::proxy_command`.

**Trust.** Cleat adds no authentication of its own. Whoever can run the command
or reach the socket controls the sessions behind it: for `ssh host cleat proxy`,
SSH is the authentication, and the remote account's access is the boundary.
Both transports are Unix only.

### The client library

`crates/cleat-client` is the client half of Cleat: connections, attachments and
views, the directory, input and reconnecting. It builds without the daemon or a
terminal engine, and for iOS and the browser.

- `client::Client` is the logic. It takes and gives messages
  (`cleat_protocol::message`) and the time, and does no I/O.
- `wire::Wire` turns one connection's bytes into messages and back, for a
  transport that hands over what arrives, such as a WebSocket.
- `connection::Connection` runs a client over any blocking byte stream
  (`transport::Open`), with a thread that reads, or joined to a host in the same
  process (`transport::Host`), which takes and gives the messages as they are.

Its C interface is `crates/cleat-client/include/cleat_client.h`, which a program
can link alone. `crates/cleat/include/cleat_host.h` includes it and adds, to the
same handles, starting and ending sessions, running terminals in the program's
own process, and moving sessions between the two; that needs `cleat` itself.

Three programs prove it against a real daemon: `tools/test-client.sh` runs a C
program that links the client alone, `tools/test-client-ios.sh` runs the same
one in the iOS simulator (it needs a Mac with Xcode), and `buck2 test
//cleat:client-web-chromium` a page.

## Terminal hyperlinks

Render feeds carry frame-owned OSC 8 destinations, and packet attachment relays
those destinations to the outer terminal. See [terminal hyperlinks](docs/terminal-hyperlinks.md)
for ownership, resource limits and the provider ABI / packet protocol rollout.

## Development

Buck2 builds and tests cleat, Ghostty included. From the tree's root:

```bash
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"   # from the tree's root
buck2 build //cleat:
buck2/lint.py fmt
buck2/lint.py clippy //cleat:
buck2 test //cleat:
buck2 run //cleat:cleat-bin-cleat -- --help
```

In PowerShell run the same targets with `.tools\bin\buck2.exe`.

`tools/cleat` runs this checkout's cleat, and `tools/install.sh` installs a release build into
`~/.local/bin`.

## Ghostty

`cleat/ghostty/BUCK` builds libghostty-vt with a pinned Zig from the Ghostty commit in
[`tools/ghostty-toolchain.toml`](tools/ghostty-toolchain.toml) and links it statically (on Windows,
`ghostty-vt.dll` goes beside the executable). The variants `//cleat:cleat--<variant>` without it use
a Rust-only placeholder engine.

[`tools/prepare-ghostty-vt.sh`](tools/prepare-ghostty-vt.sh) and
[`tools/prepare-ghostty-vt.ps1`](tools/prepare-ghostty-vt.ps1) install the same source's headers,
library and terminfo under `.tools/ghostty-install`, for a build that runs Cargo (coverage) or a
program that links the library itself; `CLEAT_GHOSTTY_PREFIX` names another prefix.

The Unix prepare step requires ncurses `tic` (and `infocmp` for the check) and
also installs the compiled `xterm-ghostty` database and Ghostty LICENSE under `.tools/ghostty-install/share/terminfo/`, using the same
pinned source as the VT library. Check it with
`infocmp -A .tools/ghostty-install/share/terminfo xterm-ghostty`;
`buck2 test //cleat:terminfo` compiles it from the pinned source and checks its 256 colours and byte-identical re-emission.

On Windows, sessions run under the bundled ConPTY ([ADR 0006](docs/adr/0006-bundled-conpty-on-windows.md)) so Kitty graphics and sixel reach the VT engine; the inbox ConPTY drops them. `prepare-ghostty-vt.ps1` also runs `tools\prepare-conpty.ps1`, which fetches the package pinned in [`tools/conpty.toml`](tools/conpty.toml) from nuget.org and verifies its SHA-256. The build copies `conpty.dll`, `OpenConsole.exe` and `conpty-LICENSE.txt` next to the built executables. Without them, sessions fall back to the inbox ConPTY and `cleat list`/`inspect` report the degradation. Set `CLEAT_CONPTY=inbox` in the daemon's environment to force the fallback.

```bash
find .tools/ghostty-install -maxdepth 3 | sort
```

## Session Model

`cleat attach` and `cleat watch` exit with these statuses:

| Status | Meaning |
| --- | --- |
| `0` | Deliberate detach or a clean session end. |
| `75` (`EX_TEMPFAIL`) | The attachment ended or could not be opened, while the session may still be live; a fresh connect could recover it. Resolve the current address before reconnecting. |
| `1` | Refusal, no daemon running here, unknown session, or another error. |

Status 75 means the session may still be running but this client can't reach it:
its daemon went away, before the attachment had opened or since, or does not
answer in time, a `--socket` channel closed or could not be opened (what
forwards the socket may be restarting), or `cleat transfer` moved it to
a daemon of another name, which the message gives. An update of the daemon is
not such a case; the client connects again by itself. Diagnostics remain on
stderr. The session program's exit status is not passed through.

**Deadlines.** A command ends when the daemon has not answered within 60 seconds. `--deadline 5m`, or `CLEAT_DEADLINE`, sets another time. It covers the whole command, on top of what the command itself asks for: `wait --timeout 600` has 660 seconds, and `transfer --timeout` and the moves of `server handover` add theirs. `attach`, `watch`, `list --watch`, `packets` and `proxy` have it only until they are connected. A command that runs out of time names itself and its session on stderr and exits 124; `attach` and `watch` exit 75. When it had asked for a change, the message says that the outcome is unknown: the change may have been made, or may still be. Look before asking again, or give `send` a `--key`, which is never submitted twice.

**Named daemons host sets of sessions.** A daemon has one name and one directory, `<root>/<name>/`, whatever process serves it. Its address is the `socket` there, which leads to the newest process. `cleat daemons`, `CLEAT_DAEMON` and every address Cleat gives out use the name alone. A daemon starts on first use of its name. A recorded session whose process is gone is listed with an error and stays recreatable: `attach` continues its recording. Each session also has a *hosting epoch*, initially 1, which every move advances.

**Updating a daemon.** After installing a new release, run `cleat server handover --server NAME` (`default` when omitted). If the running daemon is another build, by git SHA or packet protocol, this starts a process of the installed one. The new process takes over the daemon's address at once and then moves the sessions over, 16 at a time with 10 seconds each. A move that fails because one of the processes was held up is tried again as soon as that has ended, up to three times in all; until one succeeds, the session stays where it is. Every program keeps running, its recording stays one file, and `cleat attach`, `cleat watch`, library clients and viewers on other machines connect to the same address again and carry on with the role they had. A command that asks for a session during the update is answered whether the session has moved yet or not. When its last session has left, the old process exits.

A session that can't move stays with its old process and is reached at the same address as before. The command lists it with the reason and exits 1; running it again tries again. It waits 60 seconds for the moves. Sessions that have not moved by then are listed too, and go on moving; running the command again waits for them and reports how that ended. The report also names viewers that were detached, which are only those of the older plain stream. `--json` gives `changed`, `installed`, `old`, `current`, `warning`, `moved` and `stayed`. `old` and `current` name the two processes by `pid` and build. An installed client without a known git SHA is refused, so that an unknown revision is never taken for a matching one. If the new process ends without having started, the old one goes on serving. If it has not answered within 30 seconds the command says so, and it moves the sessions once it runs.

If the new process dies during the update, the sessions it had taken over end with it, as in any crash of a daemon, and are listed as recreatable. The others keep running in the old process. The next command or viewer that finds nothing at the address starts another process, which finishes the update.

On Windows sessions don't move between processes: they are all reported as having stayed, and the old process exits after the last one ends.

Once a program's daemon process has been replaced, its exit status is read from the kernel, which Linux offers from 6.15 on. On an older kernel, on macOS, or where PID 1 does not reap orphans, the recording says the status is unknown.

**The first update from a release with `<name>@N` directories** also brings those into `<root>/<name>/`: every session moves, and the recordings of dead processes are gathered in its `sessions/`. Where two of them have the same ID the newest keeps it and the others become `<id>.earlier-1` and so on. This is one-way. See [ADR 0010](docs/adr/0010-one-daemon-one-root.md).

**Transfer moves a live session to a daemon of another name (Unix).** `cleat transfer ID --to NAME` hands over the session's PTY, child process and recording without interrupting the program: its screen is carried over, and the recording stays one file with a `transferred` marker. The session's directory moves too. Session-ID commands find it on its new daemon. Its attached viewers end with a message that names the new daemon, and the result lists them. If the target is unreachable, refuses the session, or is not ready within `--timeout` (10 seconds by default), nothing moves. Holders can state the epoch they expect with `--hosting-epoch N`; mutating commands against a different epoch are refused as stale.

A daemon is the process boundary for one named session set. The default daemon is named `default`; pass `--server NAME` to address a different daemon. Without `--server`, commands target the ambient daemon named by `$CLEAT_DAEMON` when running inside a session, and `default` otherwise. An explicit `--server` always wins. A session address is therefore `(daemon, id)`, with an unqualified ID meaning "this ID in the selected daemon."

**Build identity.** `cleat --version` includes the Git revision, tracked-file dirty status, build profile, optimization level, target, packet protocol version, and VT engine. `cleat version --daemon` also reports the selected running daemon's build without starting or restarting it; add `--json` for structured metadata. Older daemons report an unknown build. Builds made without Git metadata report an unknown revision and dirty status. The daemon exposes the same metadata in the `build` field of `GET /` and `GET /healthz` on its control socket.

**Session IDs.** You choose the ID (`cleat launch my-session`) or let cleat generate one (`session-<uuid>`). An ID is any non-empty text without NUL, such as `terminal-work#12-coder` or `project:a/role:b`; `list` reports it as given. Cleat stores each session in a directory under its daemon's `sessions/` directory, escaping IDs that are not filesystem-safe, so an escaped ID must still fit one 255-byte directory name. An ID that starts with `-` goes after `--`, as in `cleat kill -- -x`; `launch` reads everything after `--` as the program, so it cannot name such a session, but `cleat attach -- -x` creates one. Launching with an ID that already has a live session in the selected daemon reuses that session; it does not create a duplicate.

**Sibling sessions.** `cleat launch [ID] --from SOURCE` resolves the daemon that owns `SOURCE` and applies the normal launch behavior there. The new session shares that daemon's initial execution context, not the source session's current cwd or exported variables. `--from` and `--server` are mutually exclusive; use `--server` directly when the same source ID exists in more than one daemon.

**Session programs.** A session runs one of three programs, fixed at creation:

- No command: the user's login shell (`$SHELL`, else `/bin/sh`; PowerShell on Windows).
- `--cmd CMD`: a command line run by that shell as `$SHELL -lc CMD` (`cmd.exe /D /C CMD` on Windows), so login profiles apply and may change the environment, including `PATH`.
- `cleat launch [ID] [OPTIONS] -- PROGRAM [ARG]...`: an argv executed directly, with no shell and no profile. Each argument arrives unchanged. `PROGRAM` without a path separator is searched on the `PATH` of the session's own environment (after `--env-clear` and `--env`), not the daemon's; a program that is not found fails the launch. On Windows the arguments are quoted for the program's argv parser and a bare name gains `.exe`; one not found on that `PATH` also fails the launch (run batch files as `cmd /D /C file.cmd`). Only a child environment without `PATH` leaves the search to CreateProcessW. `--cmd` and an argv are mutually exclusive.

The HTTP create request (`POST /sessions`, a `SessionMetadata` body) carries the argv as `"argv": ["PROGRAM", "ARG", ...]` alongside `"cmd": null`; `list`/`inspect` JSON reports it in the same field, which is absent for shell sessions. Provider hosts set `cleat_session_desc.argv`/`argc`.

**Screen queries.** `cleat inspect ID --screen` exposes the region tree as JSON (`--json` is optional); add `--select 'region:has(cursor):last-match'` to return matching nodes with cell coordinates and named regex captures. `--text-only` prints physical rows. `cleat wait ID --select SEL` waits until the current screen matches, alongside the existing OR conditions. Selector syntax is stable for version 1; waits are advisory. See [screen queries and the shared CLI/HTTP schema](docs/screen-queries.md).

**Tags.** Sessions may carry flat, opaque tags. Add them at launch with repeated `--tag TAG`, mutate them with `cleat tag <id> +TAG -TAG`, and filter directory reads with repeated `--selector TAG`. Selectors are exact whole-tag matches and are ANDed when repeated. `key=value` is only a client convention; cleat does not interpret tag keys, values, hierarchy, or globs.

**State directory.** The daemon registration, control socket, session state, and recordings share one root, discovered in priority order:

1. `$CLEAT_RUNTIME_DIR` (if set)
2. `$XDG_STATE_HOME/cleat` (if `XDG_STATE_HOME` is an absolute path)
3. `$HOME/.local/state/cleat` on Unix, or `%LOCALAPPDATA%\cleat` on Windows

Discovery fails with an actionable error when no persistent state directory is available; cleat never implicitly stores daemon state or recordings in a temporary directory. `CLEAT_RUNTIME_DIR` retains its historical name as the explicit whole-layout override. Use a short persistent path for this override if the discovered Unix socket path exceeds the platform limit; cleat rejects an unusable socket path before starting a daemon.

Every daemon exports its coordinates into each session child, following the same pattern as tmux's `$TMUX` variable:

- `$CLEAT_RUNTIME_DIR` — the daemon's state root, including private roots
- `$CLEAT_DAEMON` — the daemon name used for ambient command targeting
- `$CLEAT_SESSION` — the current session ID

This makes bare commands inside a session use that session's daemon and state root. `cleat daemons` discovers daemon directories at the ambient root and the well-known XDG/platform roots. Discovery is intentionally best-effort, not exhaustive: private roots that are not ambient can remain undiscoverable, and each daemon's own Directory remains authoritative for its sessions. Use `cleat daemons --json` for structured `{name, runtime_root, alive, drain_state, build}` entries. Build identity is retained for a daemon that no longer runs.

Runtime layout v2 is daemon-scoped:

```text
<state-root>/
  <daemon-name>/
    socket         # leads to the newest process
    s.<pid>        # one for each process
    daemon.pid
    termination.jsonl
    sessions/
      <session-id>/
        session.cast
        foreground
```

`socket` and `daemon.pid` belong to the daemon, not to an individual session. Session directories live under `sessions/`. `session.cast` is the asciicast v3 recording when recording is active. `foreground` is a transient attachment marker.

**Liveness and discovery.** Session liveness is daemon state, not a per-session socket stat. `cleat list` queries the selected daemon. `cleat list --all` enumerates every daemon directory under the state root and queries or sweeps each daemon independently. If a daemon is definitively stale, cleat performs a daemon-scoped sweep: sessions with a non-empty recording are preserved as recreatable, and sessions without a recording are removed.

**Linger and cleanup.** A daemon starts on first use of its name. When it has no live sessions, it lingers for 120 seconds before exiting so a burst of commands does not repeatedly bounce the daemon. When a child process exits, its session is removed unless it has a recording that makes it recreatable.

**Exited programs keep their last frame.** Nothing is left to redraw an exited program's screen, and the alternate screen does not reflow, so once the child has exited a resize no longer changes the session's screen: a smaller client clips the last frame. Library clients read the exit and its status, when known, with `cleat_session_program_state`; daemon sessions receive it just before their channel closes.

**An idle shell is told apart from a busy one.** `cleat_session_at_prompt` is true while the session's program is a shell waiting at its prompt with nothing running under it: a known shell leads the terminal's foreground group, is editing a line itself, and has no child processes. It is false wherever that can't be told, such as on Windows, or for a shell that leaves line editing to the terminal (dash), and from a daemon that predates it. It is read once output has settled, so a background job that ends without any counts until the next. The session directory carries it as `at_prompt`, and the name of what runs as `running`.

**Unix termination.** `cleat kill <id>` (HTTP `DELETE /sessions/{id}`) sends TERM to the session tree, then KILL to surviving processes after a two-second grace period. The CLI waits for session exit and preserves the session metadata and recording as on normal exit (`--purge` explicitly removes them). DELETE acknowledges the request with 204 before the grace period ends; other sessions remain serviceable. Tree signals include the leader group, the foreground job-control group, and discoverable descendants, including children that called `setsid`. Cleanup snapshots identities of descendants and members of the leader and foreground groups, retains them across leader exit, and includes descendants born during grace. Escalation validates process birth stamps and signals individual processes, never a retained group ID that could have been recycled. Discovery is best-effort: children already reparented before the initial snapshot are recoverable only if they remain in one of those groups. `cleat signal <id> TERM` (or `cleat signal <id> TERM --target tree`) delivers exactly the requested signal without escalation. Interactive shells such as sh/zsh can ignore TERM and remain running; use `kill` to terminate them.

**Termination diagnostics (Unix).** Each daemon appends to
`<root>/<name>/termination.jsonl`, independently of session recordings.
Every DELETE grace deadline emits a `termination_escalation` JSON object with
`unix_ms` (UTC epoch milliseconds), `session_id`, `signal: "KILL"`, `delivered`
(PIDs for which the KILL syscall succeeded), and `errors` (non-ESRCH failures).
An empty `delivered` array means no successful deliveries, not a missing event;
syscall success does not prove process exit. The log survives actor retirement,
recording pause, and daemon exit. It is retained with the daemon and
has no automatic rotation. A separate writer syncs each line to disk; servicing
never waits for disk I/O. Orderly shutdown drains the queue. Abrupt daemon death
can lose queued events, and storage failures can prevent persistence. Startup
fails if the log cannot be opened; later write failures are reported to stderr.
No session recording descriptor is retained for diagnostics.

**Recording and recreation.** CLI-created sessions record by default. Use `--no-record` to opt out, and `cleat record <id>` to enable recording on a running session. Recording is the persistence floor: a daemon crash or host reboot loses the PTY and process state, but a preserved recording can seed scrollback when the session is recreated.

**A full disk.** The program goes on, and every entry of its recording stays whole: a write that fails is cut back to the last whole entry, as is one a crash cut short when the recording is next written to. A `recording-write-failed` gap event says where entries began to be lost, if there is room for it, and a `recording-lost` one how many bytes were, before the first entry written again. A damaged line, in any recording, is read past. A session that cannot read its recording at all starts without that history.

**Pausing and discarding a recording.** `cleat recording` acts on a running session, and never on its program:

| Command | Recording | History |
|---|---|---|
| `recording status ID [--json]` | reports `active`, `paused`, `discarded` or `off`, and how much is held | |
| `recording pause ID` | stops taking input and output | kept, as is its file |
| `recording resume ID` | goes on, with a snapshot of the screen as it is now | a gap event (`recording-paused` or `recording-discarded`) marks what is missing |
| `recording discard ID [--restart]` | stops, or with `--restart` begins again at once | deleted, and its disk space freed |

Offsets count on across a discard and are never used twice. `starts_at` in the status is the first one still held. A `transcript`, `replay` or `expect` that names an earlier offset or marker, or is under way during the discard, fails and says that the recording was discarded. Offset 0 always means the start of what is held. After a discard, a cast file's header carries the same number as `cleat.starts_at`, so an offset into the file is a recording offset less that.

Attaching does not resume a paused or discarded recording. A session that was discarded and not resumed leaves no recording when it ends. If its daemon crashes, the session is recreated without the discarded history, and records again unless it is given `--no-record`. Filesystem snapshots may still hold the deleted data. Over HTTP these are `POST /sessions/{id}/record` with `{"enable": true|false}`, and `POST /sessions/{id}/record/discard` with `{"restart": true|false}`.

## Behavioral Model

Four surfaces cooperate during a session. Knowing which surface is authoritative for which behavior is the main thing to internalize before debugging with cleat.

### Surfaces

- **Host terminal** — your real terminal emulator (kitty, ghostty, iTerm, Terminal.app, etc). In play *only while a client is attached*. Renders output to you, supplies keyboard input, and answers the child's capability queries (DA, DSR, kitty/sixel protocol queries) with whatever the host terminal actually supports.
- **VT engine** — cleat's internal terminal emulator (libghostty with `--features ghostty-vt`; the `passthrough` engine is a placeholder for testing). Always active. Parses child PTY output into a structured screen grid, tracks modes/cursor/styles, and — when *detached* — synthesizes replies to capability queries so the child's detection logic doesn't stall.
- **Recording** — default-on raw PTY output tee, stored as asciicast v3 in `session.cast`. Authoritative source for `transcript` and `expect`.
- **Packet surface** — structured multiplexed control/render/directory protocol. Library clients speak its compact format, protocol 17, whose contract is [`compact.cddl`](crates/cleat-protocol/src/compact/compact.cddl); [multiplayer attachments](docs/multiplayer-attachments.md) describes votes on the size, limits on a connection and history kept by the client. `cleat packets` exposes the raw probe surface, and `cleat list --watch` uses the directory subscription to print a snapshot followed by lifecycle deltas. Rust clients can use `SessionService::connect_activity` to subscribe once for every session matching a tag selector: the stream starts with an activity snapshot, then emits threshold-based `active`/`stable` transitions and membership changes with session IDs, tags, and Unix-millisecond timestamps.

Screen activity has one meaning across JSON polling and packet subscriptions: a session is `active` only after PTY output changes its rendered screen, so terminal queries and cursor moves within a row do not count. A never-rendered session starts `stable`, and an engine that cannot observe render damage remains `stable`. JSON uses a fixed one-second stability threshold; each packet subscriber applies its requested threshold to the same render-change timeline. `stable_since` on JSON is when stability was reached, while packet `stable_since_unix_ms` is the beginning of the quiet window that will reach the subscriber's threshold.

This subscription contract starts with packet protocol v4. Version 3 used raw PTY-output timing for subscriptions, so v3 clients and daemons are rejected instead of silently disagreeing about query-only activity. The activity message shapes are otherwise unchanged.

### Command Map

| Command | Exercises | Notes |
|---|---|---|
| `--server NAME` | daemon selection | Explicit daemon selection; otherwise `$CLEAT_DAEMON`, then `default` |
| `daemons [--json]` | daemon discovery | Best-effort discovery across ambient and well-known state roots |
| `launch [--from SOURCE] [--tag TAG]... [--record|--no-record]` | daemon + VT engine + recording | Creates or reuses a session in the selected daemon, or in `SOURCE`'s daemon with `--from` |
| `tag <id> +TAG -TAG` | daemon directory state | Mutates opaque tags; tags are not interpreted by cleat |
| `attach [--socket PATH] [--no-create]` / `detach` | host terminal + daemon | While attached, host terminal is authoritative for query replies |
| `watch [--socket PATH] [--no-create]` | host terminal + daemon | Read-only live view; does not take foreground control |
| `list [--selector TAG]...` | daemon directory state | One-shot read of the selected daemon's directory |
| `list --all` | daemon directory state | Enumerates every daemon directory under the state root |
| `list --watch [--selector TAG]...` | packet directory subscription | Prints a snapshot, then one line per directory delta |
| `packets` | packet protocol | Opens the structured multiplexed probe surface |
| `inspect`, `kill`, `signal` | daemon state | No VT / recording involvement |
| `capture` | VT engine | Renders the current screen grid to text; errors on the `passthrough` engine |
| `transcript`, `expect` | recording | Reads raw bytes from asciicast; no re-rendering |
| `send`, `send --submit`, `send --paste`, `send-keys`, `interrupt`, `escape` | daemon → PTY | Writes to child stdin via the PTY master; `--submit` sends paste/text then Enter; `--paste` sends paste without Enter |
| `record`, `recording`, `mark` | recording | Enables, pauses or discards the recording, or writes a marker |
| `wait --idle-time` | daemon | PTY-output idle timer |
| `wait --text` | VT engine | Consults the rendered screen grid |
| `wait --screen-stable` | VT engine | Waits for the rendered screen grid to stop changing |
| `wait --state working,blocked` | program status store | Level-triggered match on any current OSC 7501 record; ORs with other wait conditions |

### Program status

Programs can report `idle`, `working`, `done`, `blocked`, and `error` through
OSC 7501. The session answers the support query even without an attached client.
`inspect --json` includes the session's `title`, `program_status_available`, and
`program_status` records (`id`, `source`, `state`, `kind`, `progress`, `app`, `msg`,
`title`, `since`). The root id is an empty string; `since` is the last update's
Unix timestamp in milliseconds (wall-clock corrections can move it backwards;
eviction follows actual update order). `title` is null before a title is observed
and an empty string when a known title is cleared. Text is untrusted and belongs to the enclosing
session; invisible formatting is removed from `msg`/`title` before exposure.
Ghostty validates `id`/`app` as ASCII names, so they cannot contain bidi or
invisible formatting and their identities remain unchanged.

Each report replaces its record from the same source. Clear removes that id and its descendants;
clear without an id removes everything. The store holds up to 256 records,
evicting the least recently updated. Prompt start and process exit remove live
states; unacknowledged `done`/`error` results keep an exited session inspectable.
Explicit session deletion disposes of retained results. Full terminal reset
clears all records. A no-VT session reports status as unavailable and rejects
`wait --state` with the existing error exit code (2).

Packet subscribers opt in with `"program_status": true` in `POST /connect`.
Protocol 14 then sends `ProgramStatusChanged` activity events containing the
session id, tags, availability, and whole record list, initially and when changed.
An empty list represents a clear. `SessionService::connect_program_status`
provides the same subscription to Rust clients. Peers without the opt-in keep
their existing hello (12, or 13 with virtual declarations) and activity layouts.
`cleat attach` and `cleat watch` accept `--program-status=auto|on|off`
(default `auto`). Auto sends one OSC 7501 support query on the existing terminal
input read path. A complete reply received within **200 ms** enables re-emission;
late replies are consumed for **3 seconds from probe startup** and never enable
it. An isolated Esc is released on the first **100 ms input idle tick**, using
the existing decoder's idle handling. A reply fragmented immediately after its
leading Esc across an idle tick is indistinguishable from that key and is
forwarded as input; longer identified OSC prefixes remain buffered.
First paint does not wait for the probe. `on` enables without probing; `off`
disables re-emission. A passthrough session forwards queries and reports unchanged
in both directions, keeps no records, and neither probes nor clears on detach.

Every enabled live attachment, including watchers, replays current records,
sends whole replacements on changes, and clears dropped records. History views
emit no program status; returning to live replays the current records. Detach or
session end clears every id the attachment emitted. Ids pass through unchanged,
including under nested cleat. Re-emission rebuilds validated reports within the
4096-byte sequence, 2048-byte message and 192-byte title limits, stripping bidi
and invisible formatting. Raw VT output streams, replay snapshots and transcript
views strip OSC 7501 so the session VT alone answers program queries.
Re-emission omits invalid or over-limit records rather than truncating fields or
changing ids; `inspect --json` exposes stored records for diagnosis.

Recognizer/title fallback uses the root id until the program's first report;
program reports then win until process exit or OSC 133 A. The store retains
sources independently, and attach arbitrates. Clears and acknowledgement do not
restore fallback early. Host transfer preserves this ownership.

Typing through a controlling live attachment acknowledges `done`/`error` results,
and every attachment receives their removal. Watcher input and focus alone do
not acknowledge. `SessionService::acknowledge_program_status(id)` lets clients
acknowledge explicitly, using the `acknowledge_program_status` input request.
`cleat send --ack` opts into acknowledgement; plain `send` preserves results.

Foreground packet clients opt in per admitted channel by sending message 30
(`MSG_SESSION_PROGRAM_STATUS`) with a postcard boolean. The same message returns
whole snapshots (`available`, `records`, `program_reported`) initially and when
the store generation changes, independently of render acknowledgements. Clients
that do not request this message receive no additional frames.
Window title delivery in render updates remains #297.

Retention has no timeout: discarding unacknowledged `done`/`error` results would
break their lifetime contract. Until #328 exposes acknowledgement to consumers,
use `cleat kill <id>` to dispose of a completed session. Unattended jobs that
report results and exit can accumulate daemon-resident sessions and resources;
they remain listed as `exited` and reject input/attachment rather than restarting.

### Queries and capabilities

For Ghostty packet sessions, the session's VT engine answers application queries
whether or not a viewer is attached. CLI and native viewers render that state;
the CLI negotiates keyboard, mouse and image delivery with its outer terminal
separately. See [structured input](docs/structured-keyboard.md).

Child terminal identity also belongs to the engine. Ghostty sessions prefer
`TERM=xterm-ghostty` when the session host can resolve its terminfo entry,
otherwise `xterm-256color`. They set `TERM_PROGRAM=ghostty` and
`COLORTERM=truecolor`; explicit session environment overrides win. The
passthrough test engine uses `TERM=dumb`. See [terminal identity](docs/terminal-identity.md)
for lookup, platform and compatibility details.

### Common surprises

- **Text `capture` reports the VT engine's screen text.** Graphics resources and placements are delivered separately to packet/native viewers; text capture is not an image export.
- **Recording is raw PTY output** with escape sequences intact. `transcript` emits them verbatim; use `capture` to get human-readable text from the current screen state.
- **Non-Ghostty builds return errors** for `capture` and other VT-dependent operations. The `passthrough` engine is a test seam, not a real VT. A functional binary requires `--features ghostty-vt`.

Controller activity and `send --controller-idle` are documented in [Controller input and daemon submission](docs/controller-input-and-submit.md).

Application recognition is opt-in; see [recognizer rules and fixtures](docs/recognizers.md).
