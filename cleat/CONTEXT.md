# Cleat

Cleat is a terminal session control plane: it owns terminal sessions (PTY, VT
state, and the running program) and exposes them to clients — a local UI shell,
remote attaches, agents — over a hosting-agnostic API.

## Language

### Program status

**Program status record**:
A session-attributed report of what a program is doing: idle, working, done,
blocked or error. Its optional hierarchical id identifies a task within that session;
records from different sources may describe the same task.
_Avoid_: screen activity, update packet.

**Program status source**:
The origin of a program status record: a program's explicit OSC 7501 report,
a title-derived inference, or a recognizer's inference.

**Acknowledgement**:
A user's recognition of the session's completed or failed work, dismissing its
done and error records while preserving live work. Controlling attachment typing
acknowledges work; scripts and focus-aware clients can acknowledge explicitly.
_Avoid_: focus, watcher input, render acknowledgement.

**Status re-emission**:
An attachment's presentation of the live session's program status to its outer
terminal, using the program's original task ids.
_Avoid_: raw forwarding, history replay.

### Sessions & hosting

**Session**:
A first-class, named, persistable terminal — its PTY, VT state, and the program
running in it. Identity and lifetime are independent of where it currently runs.
_Avoid_: terminal (the on-screen widget), tab, pane.

**Hosting**:
Where a session's VT engine currently runs. A property *of the session* that can
change over its life — not a global mode of the client or provider.
_Avoid_: mode, backend (the code-level term, not the domain concept).

**Placement**:
A client's requested hosting target or policy for a session, such as embedded,
daemon, or a remote target. A placement request may be exact or advisory. When
advisory, Cleat may fall back to a different hosting when policy, capability, or
availability requires it at Ensure Session time. Both the requested placement
and the actual hosting are discoverable by clients.
_Avoid_: backend, provider mode.

**Id**:
A session's single durable identity. Client-assignable at create (cleat
generates a uuid only as a fallback) and **reused across recreations** — so it is
the cross-restart handle a client persists in its layout, and it keys the
session's recording directory. There is no separate ephemeral handle.
_Avoid_: name (a human-friendly display alias is a deferred nicety, not a second
identity).

**Host** (hosting):
A process that owns the VT + PTY for one *or more* sessions, running each session's
runtime actor. The two hostings below are the same host shape differing only in
whether it carries the UI and a socket; a session can move between them by Transfer.
Per-session faults are contained inside a host (a panicking VT engine unwinds its
own session without killing siblings; the PTY fd survives in-process).

**Embedded** (hosting):
A host running inside the client's own process (e.g. uishell), which may hold many
sessions. Lowest latency; a session ends with the client unless recovered from its
recording. The client reaches it as it does a daemon, with the same messages, but
handed over in memory rather than encoded: there is one way to use a session.
Where a session's bytes come from is replaceable: a system PTY, or a program built
into the app on a device that allows no other.

**Daemon** (hosting):
A standalone host process — an embedded host minus the UI, reachable over a socket.
Owns one *or more* sessions and **outlives any single session** (lifetime is no
longer pinned to one child process). Survives client restarts.
_Avoid_: "one daemon per session" (the historical 1:1 model; a daemon now hosts a
set of sessions).

Daemons are **named** (default: `default`), and the name is the whole address: a
daemon has one directory, `<root>/<name>/`, and one public `socket` in it. While
an update runs, more than one **process** serves the daemon: the newest answers
at the address, takes over the sessions of the older ones, and relays requests
for any session that has yet to move or can't. Processes are told apart by pid
only, inside Cleat; no address or environment names one.
_Avoid_: "generation" (the number that used to be part of a daemon's name, and
still appears in the import of roots that have `<name>@N` directories).
A daemon auto-starts on first use of its name and, when it hosts no sessions, lingers
for a grace period before exiting (kills the empty-teardown race without leaving a
resident process forever). A daemon is an **isolation boundary** — analogous to a
k8s namespace: separate project checkouts, an agent loop's process backing, test
scratch space. It is *not* an organizational grouping mechanism.

**Hosting epoch**:
A session's hosting incarnation, distinct from the process that hosts it. Stored as
a positive integer in `<session directory>/epoch`, initially 1 and interpreted
as 1 when absent. Each Transfer advances it by one at commit; a holder that
states an older epoch is stale and its mutating operations are refused.

**Ambient daemon**:
The daemon a command targets when none is named: the daemon hosting the session
the command runs *inside* (carried by the session environment), falling back to
the daemon named `default` outside any session. Equivalently: "the daemon a new
session would be created in." Uniform across all verbs — listing, launching,
addressing. Daemon *discovery* (enumerating daemons at well-known state roots
plus the ambient root) is best-effort convenience, never exhaustive: private
daemons (e.g. temp-dir state in a test suite) legitimately exist outside it, and
each daemon's Directory remains the only authority on its sessions.

**Sibling session**:
A session launched into the same daemon as an existing source session, thereby
sharing that daemon's **initial** execution context — container, namespace,
environment. "Sibling of S" names the shared starting point (the daemon's
context); S is just how you name the daemon. A sibling does not inherit S's
*current* state (its cwd changes, exported variables).
_Avoid_: a per-sibling daemon (a sibling is not an isolation decision); "exact
context of the session" (the shared context is the daemon's, not the session's).

**Tag**:
A flat label on a session, used to organize and select sessions *within* a daemon —
analogous to k8s labels inside a namespace. A session may carry many tags; clients
select subsets by tag. Tags are the answer to grouping; daemons are the answer to
isolation.
_Avoid_: hierarchical groups / paths (a hierarchy forces each session into exactly
one grouping; sessions legitimately belong to several).

**Directory**:
The live set of sessions a daemon hosts, with their metadata (tags, liveness,
control state, recreatability). Frontend-relevant state like any other: a
multi-pane client **subscribes** to it (optionally through a tag selector) and
receives the current set plus pushed changes; a one-shot listing is a single read
of the same state, never a separate polling mechanism. A session's address is
`(daemon, id)` — unqualified means the default daemon; tag selectors select *sets*,
never address a single session.

**Client connection shapes**: a multi-pane client (e.g. uishell) holds one
multiplexed connection to a daemon carrying the directory subscription and one
attachment per session it shows, with one view per place it shows it; single-session tools (`cleat attach`, `cleat watch`, one-shot CLI
commands) keep their simple per-session surface. Both are first-class; the
single-session shape is not collapsed into the multiplexed one.

**Attach**:
A client resuming a session that already exists — the program is still running,
so it is lossless and live. Distinct from recreation. Attaching creates an
attachment with one view; `cleat attach` and `cleat watch` never hold more.
_Avoid_: connect, open.

**Attachment**:
One client's subscription to one session over one connection: a single update
stream, with its clipboard effects and image transfer, shared by the attachment's
views. Presence counts attachments: one drives while any of its views does, and
one showing no view is not present.
_Avoid_: channel (the transport's word for it), view.

**View**:
One place an attachment shows its session, with its own role, window size and
history position. Live views share the attachment's update stream; a view browsing
history gets its own. Roles, size votes, focus and take control belong to views.
An attachment may hold none, showing nothing until its first view opens.
_Avoid_: pane, window, attachment.

**History**:
The rows that have scrolled off a screen. Each has a **position**, counted from the
first row the history ever had, so eviction does not renumber the rest. Its
**identity** changes when its rows are no longer the same ones: after a clear, a
reset, another width or another screen. Rows a client keeps stand only for the
identity they came with.
_Avoid_: scrollback offset (which every new line changes).

**Ensure Session**:
Making a durable session id usable for a client by attaching to the live session,
recreating it from recording, or creating it fresh. Attach is one possible
outcome; it is not the umbrella term for the whole operation.
_Avoid_: ensure attached, attach-or-create.

**Session Handle**:
A client's live reference to a session returned by Ensure Session. Multiple
clients may hold handles to the same session; the handle is not the session's
identity and does not determine where the session is hosted.
_Avoid_: session id, attach.

**Update Packet**:
The single self-contained, serializable unit by which a session surfaces its
current state to a client: cell/cursor deltas, scrollback extent, images and
placements, and every frontend-relevant scalar (modes, title, cwd, palette,
selection). It is the *one* attach transport — the same unit whether it crosses a
thread, a socket, or an ssh tunnel. There is no separate "raw byte-stream" attach;
a thin client that paints to a dumb terminal is just the simplest renderer of this
stream.
_Avoid_: frame, render frame (a packet is state, not a video frame), side-channel
query (frontend-relevant state rides the packet, never a query).

**Capability-complete packet**:
The Update Packet carries everything the VT engine knows at full fidelity. Each
client **downsamples** the packet to what its own renderer can express, so a weak
host terminal never limits what a richer client attached to the same session can
render. Client capability is therefore a one-way client-side concern, not a
negotiation.
_Avoid_: capability negotiation (it is downsampling, not negotiation).

**Capability policy** (what the child sees):
What the session advertises *to the PTY child* in answer to its capability queries
(DA/DSR/kitty/XTGETTCAP/…) is not fixed:
- **Default**: the engine answers with full (ghostty) capabilities.
- **Passthrough**: the child's queries pass through to the real attached terminal,
  so a recording faithfully reproduces what the program does in that emulator (e.g.
  xterm). This is the capability-policy sense of "passthrough" — distinct from the
  test-only placeholder VT engine of the same name. Passthrough binds to the
  **primary controller** (below); with no controller it falls back to the default.

**Controller**:
A view allowed to drive the session — its input reaches the PTY. Whether its size
counts is a separate right (see Size vote). In the
first cut a session has at most one controller (see Take control); concurrent
co-controllers are a **deferred** extension, and when they arrive, interference
between them is the controllers' own responsibility, not cleat's.

**Size vote**:
A controller view's say in the grid geometry. A view may ask to type without one,
as a phone does, and then leaves the size alone. A vote **lapses** while the view's
client is silent, and counts again once it is heard. The view is told of both.
_Avoid_: resize permission.

**Limit**:
The most that one connection may do, stated as it opens: which sessions, and
whether to watch, type, or type and size. The daemon refuses what is past it, and
refuses the connection if it cannot read the limit.
_Avoid_: role (a view's, which the limit caps), filter.

**Refusal**:
Why a daemon turned something down, from a closed set that clients put into words.
_Avoid_: error message (the daemon's own text, for a log).

**Watcher**:
A view that consumes the Update Packet read-only. It renders the session
but its input does not reach the PTY. The basis for "you are not in control"
indication.

**Primary controller**:
The first controller to attach in an activation. The query target for Passthrough
capability policy, independent of which attachment's input is currently reaching
the PTY. The designation is **sticky**: it does not move when control is taken —
the demoted attachment remains the query target as a watcher, because Passthrough
exists to give the child coherent capability answers from *one* emulator across
the session (launch in xterm, drive from a remote attachment, xterm still answers
queries), not from whoever currently drives. Only if the primary's attachment
detaches entirely does Passthrough fall back to the default (engine) policy.

**Grid geometry** (what size the child sees):
The PTY grid is one `(rows, cols)` the child lays out to. Who decides it:
- **Control-driven** (default): the grid is sized by control. With one controller
  view the grid is that view's size; with several it is the **intersection** (min
  rows, min cols) of every size that counts (see Size vote), across all attachments, so every
  driver can see and type into every cell. Two controller views of one attachment
  each vote.
- **Watchers never vote.** A watcher view reconciles its own window against the grid
  client-side from the full grid in the Update Packet — letterbox/center if larger,
  pan a viewport or show a "too small" indicator if smaller.
- **Pinned** (optional): an explicit fixed geometry set at launch or by resize;
  overrides control, so the child never reflows just because someone attached.
  Intended for headless/agent sessions that want a deterministic layout.
Taking control resizes the grid to the new controller (unless pinned).
_Avoid_: "smallest client wins" across *all* attachments — a watcher must never
shrink the grid the controller is driving.

**Take control**:
A watcher promoting itself to controller. In the first cut a session has at most
one controller, so taking control is a **forced reassignment**: the requester
becomes controller and the previous controller is **demoted to watcher** (not
detached), which it learns from its own control state. Concurrent co-controllers
are a deferred extension; until then, interference is impossible because control
is exclusive. Control state (own role, who holds control) rides the Update Packet
like any other frontend-relevant state — never a side-channel query.
_Avoid_: handoff (reserved as Transfer's alias — moving a session's PTY between
hostings; taking control reassigns a *role between attachments* on the same
hosting).

**Recording**:
The append-only log of a session's output (asciicast v3), optionally with VT
snapshots for seek. The basis for recreation. It can be **paused**, which keeps
its history, or **discarded**, which deletes it; the program runs on either way.

**Recreation**:
Rebuilding a gone session from its recording — replaying the recorded history as
scrollback, then re-invoking the command as a fresh process. **Lossy**: the
original running process is not preserved. Distinct from attach.
_Avoid_: restore, reattach (reattach implies the live process survived).

**Transfer** (a.k.a. handoff):
Moving a running session's PTY between hostings via FD transfer, preserving the
running process (e.g. promoting an embedded session to a daemon before the client
exits). Lossless. Daemon-to-daemon transfer (`cleat transfer`) exists on Unix: the
source releases, the target adopts, attachments follow a redirect, and the hosting
epoch fences stale holders. On Unix, the C provider's `cleat_session_transfer`
and `cleat_session_adopt` switch one stable handle between in-process and daemon
hosting. An embedded target holds a kernel lease on the daemon-owned directory;
the daemon lists it as `hosted-elsewhere` and refuses recreation until the holder
exits. A fresh embedded source starts the daemon recording at its transfer
snapshot. In-process provider recordings live beneath the runtime root's
`.embedded/` namespace so they cannot collide with daemon-owned sessions.
