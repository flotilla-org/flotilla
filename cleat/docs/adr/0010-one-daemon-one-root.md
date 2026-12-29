# One daemon has one name and one root; an update is two processes on it for a while

Status: accepted, 2026-12-27, for [#439](https://github.com/flotilla-org/cleat/issues/439). Changes decisions 1, 2, 6 and 8 recorded in [#8](https://github.com/flotilla-org/cleat/issues/8), and refines [ADR 0004](0004-daemon-hosts-a-set-of-sessions.md).

An update used to give the new process its own directory, `<root>/<name>@N/`, and report that directory as the daemon's name. The number was saved outside Cleat and went stale at the next update ([flotilla#4811](https://github.com/flotilla-org/flotilla/issues/4811)). The number goes. `<root>/<name>/` is a real directory and every process that serves the daemon works in it.

## Decision

1. **Layout.** `sessions/`, `termination.jsonl` and the public `socket` live in `<root>/<name>/`. Each process listens on a private `s.<pid>` beside them. `socket` points at the newest process's private socket: a relative symlink on Unix, and on Windows the pipe marker file it already is. Publishing is one atomic rename. A process is alive while its private socket accepts a connection; there is no generation, journal or sidecar.
2. **One update path.** `server handover` starts a process that takes the root lock, publishes itself and lists the older processes. It tells each one to stop taking new sessions, then pulls their sessions one by one. A client that was already connected to a stopped process when it asks to create a session is told to ask again: the client connects to the same address once more, which now leads to the new process. The same answer covers any request for a session that has left. It also covers a list, which from a stopped process would lack the sessions that left; only the newest process is told what is still there. A process of the previous release answers with its own refusal, which the client treats alike. The path is the same for one older process or several, and for today's layout. A repeated handover retries whatever stayed.
3. **Lookup.** The newest process answers for its own sessions. It relays requests and viewer channels for the others to the process that has them. While a session moves, requests for it are parked and released by the event that ends the move. Nothing polls.
4. **Viewers.** An updated daemon closes its viewers' connections once its successor is published. They reconnect to the same address, which relays or serves, and later moves happen behind that connection. A client's whole rule is "reconnect where you were", including for a command transport, which is started again when it ended without an error. The redirect to another address goes: `cleat transfer` to a daemon of another name ends viewers with a message that gives the name.
5. **Exit status.** The adopter holds a pidfd, waits for the hang-up that follows reaping, and reads the code with `PIDFD_GET_INFO`. Linux keeps the code for any holder of a pidfd from 6.15 on. Where the kernel can't say, the status is unknown. No process stays to forward one, so an old process exits when its last session leaves.
6. **A failed move** leaves the session with the old process, still reachable through decision 3, and the handover reports it.

## Upgrading from `<name>@N`

The processes already running can't be changed, and each has a session directory of its own. The new process, on its first start in a root that has any `<name>@N`:

1. replaces the `<name>` symlink (a text file on Windows) with the real directory, under the lock the old release also takes;
2. treats every live `<name>@N` process as an older process, reached at its own `socket`;
3. asks each to transfer its sessions. The old release only transfers to a name containing `@` and moves the session directory there itself. So for the length of the import the new process keeps one symlink, `<name>@M` to `<name>`, with M above any in use;
4. ends an old process once it lists no sessions. It would otherwise stay for days to forward exit codes;
5. moves the recordings of dead processes into `sessions/`. Nothing is overwritten: if the id is taken, the older recording gets a free id derived from it;
6. removes the emptied `<name>@N` directories, the import symlink, `.<name>.current`, the journal and the lock files.

Tried with a binary built from the base commit: it transferred a live session through such a symlink, and the program kept running after that process was ended.

**If the new process dies halfway.** Before it publishes itself, the address leads to the old process, as if nothing had started. After that, a session is in one of two places. One it had taken over ends with it, as in any crash of a daemon: its recording is kept and it is listed as recreatable, which Flotilla recovers a crew from. One it had not taken over keeps running in its old process, but nothing at the address leads there. The next command or viewer that finds the address dead and an older process alive starts another process, which finishes the import. A viewer of a session that still runs reconnects and stays attached. Each step of the import can be repeated.

**What stays, and what retires it.** Steps 1 to 6 are one module, `numbered_layout.rs`, that turns `<name>@N` directories into entries in the list of older processes. After the import, nothing else knows the number. Until the import, commands of this release also look into the numbered directories, and change nothing there. The module is deleted when no host in the fleet has a `<name>@N` directory: each host's first handover to this release does that, except where a session stayed. #270 ends here. A process from before generations that still owns a plain `<name>/` is refused with a message, and its sessions keep running.

## The other questions

- **Sessions held by Wheelhouse.** Between two processes of this release, the connection to the holder and the record move like a session, so the old process can exit. A process of the previous release can't send that connection. It stays, reachable through the relay, until the holder returns or ends the session. A return goes to the newest process.
- **Windows.** Sessions don't move, so handover reports them as stayed. The old process serves them behind the relay and exits after the last one. The public `socket` is a marker file, so no symlink is needed.
- **Containers.** Flotilla starts Docker vessels with `--init`, and PID 1 in a running crew vessel is `docker-init`. Drydock's guest init reaps every orphan. Without a reaping PID 1 an exit is still noticed, but its code is unknown.
- **Dead processes.** All recordings are in the one `sessions/`, so recreation happens in place. A session is dead when no live process lists it.

## Consequences

- The import is one-way. An older release sees the new root as a daemon from before generations and can still use it, but going back means moving sessions out of it again.
- The first update to this release is carried out by viewers and an old process that can't be changed. The old process redirects its viewers to the import symlink. A viewer of the previous release on the same machine follows it at best until the next update. It often closes at the first one while somebody types, without a message, as it does at an update of the previous release: then it has to be reopened. One connected through another machine refuses the redirect and is detached at this first update: its session keeps running and it has to be reopened. From then on, with this release at both ends, both kinds stay attached.
- `cleat server drain` goes: handover is the only update path.
- `CLEAT_OUTPUT_DAEMON` goes: `CLEAT_DAEMON` names the same daemon for the session's whole life.
- Flotilla prunes the recordings of crews it recovered. It used to look only in dead `<name>@N` directories. It now also reads what a running daemon lists as lost, and the marked recordings of sessions that ended, which Cleat does not list but notes with an `ended` file, and keeps the old way as the shim `cleat-numbered-daemons` until the import is deleted.
