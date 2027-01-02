# drydock-agent

Drydock's vessel binary and Rust host client, without a dependency on flotilla.
Implements ADR 0070's control API, forwards, agent versioning, and guest egress
capture. The agent forwards traffic; the kind and upstream enforce policy.

## Runtime and trust

A provider starts `drydock-agent [--socket /run/drydock/agent.sock]
[--vsock-port PORT] [--store DIR] [--tcp ADDR:PORT --tcp-token-file PATH]` alongside the image's own processes. It must not be PID 1.
On upload bootstrap drydockd puts the binary at `/opt/drydock/drydock-agent`
and starts it with `--supervise --socket /run/drydock/agent.sock`, plus
`--tcp 127.0.0.1:PORT --tcp-token-file /run/drydock/tcp-token --print-token`
when the provider declares `agent_tcp_port`;
`--supervise --store DIR --socket PATH` passes the store on to every agent the
supervisor starts, and `--tcp ADDR:PORT --tcp-token-file PATH` before the
socket passes on the TCP listener below. The socket comes last: every process of one agent ends its
argv with `--socket PATH`, so a host can find them all.
Namespace runs it as a devbox service (its own agent is PID 1, and restarts
the service on boot). `drydock-agent --bridge [--socket PATH]` joins its stdin
and stdout to a running agent's socket and exits when the agent closes; the end
of stdin half-closes the socket. It is how a provider whose only way in is a
command channel (Namespace's SSH gateway refuses Unix-socket forwards) relays
drydock's connection; the image needs nothing else.
This detaches a singleton supervisor alongside the provider's init; the supervisor
holds an OS file lock and restarts the agent after a crash, without guest Python
or util-linux. Repeated startup failures back off from 250 ms to four seconds;
a run of at least 30 seconds resets the delay. Bootstrap must run again after
stop/start or resume, since the supervisor dies with the sandbox; on upload
bootstrap drydockd does that.
If the supervisor itself is killed (including by OOM), agent crash recovery is
unavailable until the next bootstrap; the provider's init does not restart it.
The agent creates its dedicated run directory with mode 0700 and protects its
Unix sockets with mode 0600, correcting existing owned directory permissions.
Symlink, foreign-owned and sticky run directories are refused. The provider
protects vsock access where used. The socket and vsock take no token.
Every connection to the socket (and to vsock, Linux-only) is plain HTTP/1.1 or
HTTP/2 without TLS, from its first byte, so `curl --unix-socket
/run/drydock/agent.sock http://agent/hello` works as well as drydock's client.
All listeners share one state. The agent never opens a connection towards the
host: it tells drydockd what happens through `/events`, and drydockd claims
the vessel's outward connections from there. Agents from before the frozen
upgrade path below (#152), in images prepared before it, cannot be relied
on to take an upgrade; those images are prepared again, once. Live provider
isolation and startup/supervision are verified in the provider integration
work (#54).

### The TCP listener

Some providers reach only a guest TCP port, through a port proxy (E2B) or a
tunnel (Runtime, Tensorlake). `--tcp ADDR:PORT` listens there: loopback where
the provider's tunnel delivers to loopback, another address where its proxy
needs one. A guest TCP port is open to every guest user, crew included, so the
listener requires the vessel's token (`drydock_agent::tcp`).
`--tcp-token-file PATH` is required with `--tcp` and names a regular file
owned by the agent's user, mode 0600 exactly, holding at least 32 random bytes
as base64url (`Token::generate`). The agent refuses to start on anything else;
`--supervise` instead replaces it before it detaches (below). The token is never on argv or in the agent's
environment, which other users read through `/proc`; the module writes the file
through its root exec or file push before starting the agent, and reads it back
the same way on re-adoption. Or the agent does that itself:
`--supervise ... --tcp-token-file PATH [--token-from-env VAR] [--print-token] --socket PATH`
first makes PATH's directory (as `private_directory` does: owned, mode 0700),
then keeps a valid file, whatever `$VAR` holds. A missing, malformed,
wrong-mode, wrong-owner or symlinked file is replaced, written complete under a
lock file beside it and renamed into place at mode 0600, with the token in
`$VAR` (base64url, at least 32 bytes) or a fresh one. `--print-token` then
writes `drydock-tcp-token <token>`, the file's token, to stdout before the
supervisor detaches. The variable is not passed on to the supervisor or agent.
`drydock-agent --print-token --tcp-token-file PATH` reads the token back later
under the agent's own checks, replacing nothing; that standalone form takes
exactly those arguments in that order, unlike `--supervise`, where the flags
may come in any order before `--socket`. The agent reads the file once at startup (and
again on each re-exec); a new token takes effect when the agent restarts.
Under `--supervise` the path must be absolute. Keep the file in a private directory such
as `/run/drydock`: the agent checks the file, not its parent, so in a directory
other users can write to, they could swap it out (the swapped file then fails
the owner check and the agent refuses to start). `Token`'s `Debug` output is redacted.

Each TCP connection starts with one HTTP/1.1 request:

```text
GET /v1/connect HTTP/1.1
Host: <anything>
Connection: Upgrade
Upgrade: drydock-agent          (or websocket, for proxies that pass only that)
Authorization: Bearer <token>
```

The agent answers `101 Switching Protocols` with the `Upgrade` token the client
chose, and the connection then carries exactly what the Unix socket carries,
raw, with no WebSocket framing whichever token was used. A missing or wrong
token gets `401` with `{"error":"unauthorized"}`, a warning naming the peer, and
a closed connection; any other request gets `404` and is closed. The token is
compared in constant time, and a connection that has not finished its handshake
within 10 seconds is closed. Refusals are logged at most once a second, with
a count of those left out. The listener speaks no TLS: the provider's tunnel or
proxy carries the token encrypted up to the guest, and inside the guest it
travels in plaintext, so the agent warns at startup when `--tcp` binds beyond
loopback. A token file's padded or unpadded form is accepted either way. `tcp::connect` is the client's side: it takes a
connection to the listener, direct or inside a provider's tunnel, and returns
one [`Client::connect`] accepts. `scripts/live-tcp-listener.py` checks it
live through a provider tunnel.

### The frozen upgrade path

The upgrade path's requests and their meanings are frozen in the one agent.
Every agent serves them exactly so, over plain HTTP/1.1 on its socket,
whatever else changes:

```
GET   /hello                        → 200 {"fingerprint", "features", "platform", "boot_id", "probation", "versions", …}
PUT   /blobs/{sha256}               → upload a blob (201, Location)
HEAD  /uploads/{sha256}             → current length, to resume
PATCH /uploads/{sha256}             → append
POST  /upgrade?sha256={digest}      → activate that blob as the agent; drains, then re-execs
POST  /upgrade/confirm              → end probation
```

The listed hello fields keep their names and meanings; fields can be added,
none removed or redefined, and readers ignore fields they do not know.
`HEAD /blobs/{sha256}` (present or 404) belongs to the path too, so a host
uploads nothing the agent already holds. Options of `POST /upgrade` travel
in its optional JSON body (`Activation`), which ignores unknown fields; the
query keeps exactly `sha256`. Rollback of an unconfirmed candidate stays as
described under [Upgrade](#upgrade). `tests/frozen.rs` keeps a released
agent (`tests/fixtures/previous-agent.json`, fetched from its tools image
layer and cached under Cargo's target directory, or named by
`DRYDOCK_PREVIOUS_AGENT` offline) and upgrades it with the current client,
so a change that breaks the path fails CI.

A release's build is packed (`rigging/crates/rigging-packed`): one file, a seventh the size, that
puts the agent in its own place the first time it is run. To an older agent it is a build like any
other. That agent takes and activates it by the packed file's digest, and execs it as `.upgrade`;
there it replaces `.upgrade` with the agent and execs that, in the same process. So the candidate
that says hello, is confirmed and is installed is the unpacked agent, and its fingerprint is that
agent's. The host reads that fingerprint from the packed file's end, and compares hello with it. A
build that can't be unpacked exits without touching its file, and is rolled back like any candidate
that dies. An agent with no room to unpack one refuses to activate it (507). An agent from before packed
builds can't tell, and where nothing supervises it the vessel then needs its next start to roll back.

One host decides which agent a vessel runs: the one that installs it, `drydockd`
for the vessels it launches. That host calls `Client::connect_current(open, platform, executable,
timeout)`, where `open` returns a fresh connection to the agent's socket,
passing the platform recorded in the vessel's prepared form and the agent
build for it. It always upgrades the agent to its own build and
activates only that build's digest: an agent already in the image is only a
cache, saving the upload when it matches. Over HTTP/1.1 the handshake reads
hello and compares the fingerprint; on a mismatch it uploads the build
(resuming an earlier partial upload), activates it with a drain of up to
`UPGRADE_DRAIN` (10 seconds, at most half the timeout), reconnects through
the supplied factory, reads hello again and confirms the candidate. A
matching hello avoids the upgrade; a matching candidate still on probation
is confirmed. Then `GET /control` with `Connection: upgrade` and `Upgrade:
drydock-control` (101) turns the same connection into the current wire,
which the client speaks as HTTP/2; this route belongs to the current wire,
so the client asks it only of an agent whose hello matched. Push
configuration after this handshake.

Any other host of the same vessel calls `Client::connect_running(stream,
platform)`, which takes the agent as it is and never uploads, activates or
confirms one, so two hosts on different releases do not replace each other's
agent. Hello's `versions` (`{"oldest": 1, "current": 1}`) are the versions of
the current wire the agent speaks; the client goes on when they overlap its own
(`VERSIONS`), and fails with `Unsupported`, naming both, when they do not. A
change the other side must know of raises `current`. An agent from before
versions counts as version 1 if it lists the `activity` feature, the last change
before them, and is refused otherwise.

Hello's `platform` uses OCI names (`{"os": "linux", "architecture": "arm64"}`).
The agent reports the platform its running executable was built for, not the
kernel's `uname`: the guest is demonstrably running that build, so a replacement
for the same platform runs the same way, natively or under emulation. The hello
platform is only a check: when it differs from the prepared platform,
`connect_current` fails with `Unsupported` naming both and pushes nothing. A
hello with no `platform` comes from an agent older than platform reporting; the
check is skipped and the prepared platform's build is pushed. An empty build is
also `Unsupported`. These failures are final: retrying cannot help until the
vessel or the host's builds change.
The first connection/hello failure returns immediately: provider startup readiness
is the caller's responsibility. Only reconnects after an accepted upgrade are
retried until the deadline. A timeout includes the last observed fingerprint or
connection/hello error to distinguish rollback from reconnect failures.

Low-level `Client::connect(stream, expected_fingerprint)` remains available
for explicit hello/upgrade tooling. Until fingerprints match, its client refuses
every operation except hello and upgrade: generation-specific routes have no
cross-generation compatibility promise. A mismatch is an upgrade trigger for the
normal handshake, not a reason to refuse an older tools pin.

## Control contract

Every route is served on every connection, over HTTP/1.1 or HTTP/2, through
`drydock_transport::http`; the client keeps one HTTP/2 connection per vessel.
File paths in a route are absolute vessel paths, percent-encoded byte by byte,
so any Unix path can be named; relative paths and `.`/`..` components are
refused. Forward IDs are one percent-encoded route segment.

| Method | Route | Body / result |
| --- | --- | --- |
| GET | `/hello` | `Hello { fingerprint, features, platform, boot_id, probation, versions }`; changes nothing |
| GET | `/control` | HTTP/1.1 `Upgrade: drydock-control`: 101, then the connection serves every route, HTTP/1.1 or HTTP/2 |
| GET | `/events?since=<cursor>` | NDJSON `{ cursor, event }` lines from after `since`, held open for new ones |
| GET / PUT | `/configuration` | Read / replace `Configuration`, with an `ETag`; PUT honours `If-Match` |
| GET / PUT | `/configuration/environment` | Read / replace only `Configuration.environment`, with its own `ETag`; PUT honours `If-Match` and leaves capture alone |
| PUT | `/configuration/egress` | Replace only `EgressConfiguration { egress, ca }`, leaving the environment |
| GET / PUT / DELETE | `/forwards/inward/{id}` | Read / upsert / remove one `InwardForward { id, endpoint }`; GET `/forwards/inward` lists them |
| CONNECT | `/forwards/inward/{id}/stream` | One byte stream to the forward's target; 200 once it is reached |
| GET / PUT / DELETE | `/forwards/outward/{id}` | Read / upsert / remove one `OutwardForward { id, unix, tcp, user }`; `user` (`uid:gid`, optional) may connect to `unix`, besides root; GET `/forwards/outward` lists them |
| CONNECT | `/forwards/outward/{id}/connections/{n}` | Claim connection `n`, announced on `/events`, as a byte stream |
| POST / GET | `/processes` | Start an `Exec` (201, `ProcessInfo`) / list processes |
| GET / DELETE | `/processes/{id}` | `ProcessInfo` / kill the group if running and forget the handle |
| GET | `/processes/{id}/output?stdout=N&stderr=M` | Become the reader; framed output from those offsets, then the exit |
| PUT | `/processes/{id}/stdin` | Stream the body to stdin, then close it |
| POST | `/processes/{id}/signals` | `{ "signal": N }` to the process group |
| GET | `/activity` | The latest sample of process activity, as `Activity` |
| GET | `/disk` | The room on the vessel's filesystems, as `DiskReport`: size, used and free bytes, and the space reserved for the system's own writes |
| PUT | `/disk/watch` | `DiskWatch { workspace, low_percent, low_bytes }`: where the vessel's work is and when space is low; answers with a new `DiskReport` |
| GET | `/devices` | The graphics cards the vessel sees, as `Device`s: each one's memory, and whether the vessel's control group limits its use |
| GET | `/services` | Every service the agent has a record of, as `ServiceInfo` |
| GET / PUT / DELETE | `/services/{name}` | `ServiceInfo` / start a `Service` unless it already runs (201 or 200) / stop it and forget it |
| GET / HEAD / PUT | `/files/{path}` | Stream a file (Range, `ETag`, `If-Match`; `?follow=true` stays open for appends) / its size / an atomic streamed write |
| GET / PATCH / DELETE | `/entries/{path}` | Stat without following links / change mode and owner / remove (`?recursive=true`) |
| GET / PUT | `/dirs/{path}` | List a directory / create one |
| PUT | `/links/{path}` | `{ "target": ... }`; create or atomically replace a symlink |
| PUT | `/trees/{path}?sha256=...` | Unpack a streamed tar (optionally gzip) into a new directory |
| POST | `/renames` | `Rename { from, to, exclusive, parents }` |
| HEAD / PATCH / DELETE | `/uploads/{sha256}` | Resumable upload: offset retrieval / append / cancellation |
| HEAD / PUT / DELETE | `/blobs/{sha256}` | A blob's size / upload creation / remove it |
| GET | `/artifacts` | Complete store entries, with the links that use them |
| GET / PUT / DELETE | `/artifacts/{sha256}` | One entry / fetch it by digest (`Fetch`) / remove it unless in use |
| PUT | `/artifacts/{sha256}/links/{path}` | `{ "member": ... }`; place a symlink to the entry atomically |
| POST | `/upgrade?sha256=...` | Optional `Activation { drain_ms }`; activate the completed upload of that digest, drain, and re-exec with the original flags (202, `Activated { sha256, running }`) |
| POST | `/upgrade/confirm` | Confirm the running candidate |

### One error layer

Every refusal is a JSON `AgentError { operation, subject, kind, status,
message, causes }` with a fitting status: missing paths and IDs 404,
permissions 403, malformed input 400, well-formed input of the wrong shape or
a digest mismatch 422, duplicates and wrong-state calls 409, a failed
`If-Match` 412, an unsatisfiable range 416, a wrong content type 415, and a
deliberate size limit 413. `causes` keeps the chain behind the message, such
as the OS error. The framework's own refusals (unknown routes, wrong methods,
JSON bodies, queries and paths it cannot decode, oversized JSON) are the same
structured error; a last-resort layer converts anything else that is not,
and a handler that panics is answered with a structured 500. The client
rebuilds the `AgentError` as the source of its `io::Error`
(`AgentError::of(&error)`), keeping the I/O kind for kinds that have one. HEAD
replies have no body, so a HEAD refusal carries only its status.

### Files

File bytes travel as `application/octet-stream` bodies, streamed to and from
disk; neither side holds a file whole. There is no global body limit: JSON
control bodies are capped at 16 MiB, and nothing else is.

- `PUT /files/{path}` writes a sibling temporary, hashes it while writing,
  fsyncs, renames atomically and fsyncs the parent. Readers see the complete
  old file or the complete new one. The query takes `FileOptions`: `sha256`
  (refuse with 422 and leave nothing behind on a mismatch), `mode`, `uid`,
  `gid`, `parents` (create missing parents, mode 0755, the given owner) and
  `exclusive` (409 if the file exists). New files default to mode 0600, so a
  credential written through the agent is never world-readable. A replaced
  file keeps its mode, and its owner when permitted (an unprivileged agent
  tolerates EPERM there; root and other failures stay strict). A destination
  symlink is replaced, not followed. setuid and setgid bits are never set
  through the agent: they are cleared from requested and preserved modes
  alike. With `If-Match`, the write replaces only a file that still has one
  of the listed tags (412 otherwise, also for an absent file). The reply is
  `Written { sha256, size }` with the new `ETag`; 201 for a new file, 200
  for a replacement.
- `GET /files/{path}` streams the file with `Content-Length`, `ETag` and
  `Accept-Ranges`. A single `Range: bytes=` range returns 206 with
  `Content-Range`; multiple ranges and ranges past the end are 416, as is any
  range of an empty file (a plain GET returns it).
  A `Range` header that is not a byte range is ignored, as RFC 9110 asks.
  `If-Match` refuses (412) a file that changed since its tag was read, so a
  ranged resume never splices two versions; any listed tag may match, and an
  `If-Match` that is not a list of tags is refused (400). The tag is a strong validator of
  inode, size and modification time; writes replace the inode.
- `GET /files/{path}?follow=true` follows a growing file: 200 with the `ETag`
  of the file as opened and no `Content-Length`, the bytes from the offset of
  an optional `Range: bytes=N-` (default 0) to the end, then each append
  within a fraction of a second, until the client closes it. The body ends
  cleanly once the path names a different inode, or nothing, or the file
  shrinks below what was sent; the client re-stats and decides. The kernel
  tells the agent of a change (inotify); on macOS, on a filesystem written to
  from elsewhere (NFS, SMB, 9p, FUSE, virtiofs) and where the kernel allows no
  more watches, the agent looks every 100 ms. A truncation followed by regrowth
  past that point before the agent looks (`copytruncate` rotation) is not seen,
  nor is a symbolic link above the file's directory pointed elsewhere. A broken
  connection is an error, not an end. An offset past the end is 416; a
  missing file and a non-regular one are refused as for any read.
- Stat, list, remove, rename, symlink, mkdir and chmod/chown have their own
  routes, so callers need no shell commands for them. A mode or owner change
  acts on a descriptor opened without following a symlink, so it always
  concerns the entry that was checked; on Linux it is an `O_PATH` descriptor,
  so an owner can change an entry nobody can read. Rename replaces by
  default (`rename(2)`); `exclusive` refuses an existing target atomically.
- `PUT /trees/{path}` unpacks a tar stream (`compression=gzip` for tar.gz)
  into a staging directory beside the target, hashing every archive byte.
  Only if the digest matches, and once its bytes are durable, does the tree
  appear, by rename, or with
  `replace` by an atomic exchange with the existing directory. On a mismatch
  or a malformed archive the target is unchanged. Entries keep their modes,
  masked of setuid and setgid, but not their archived owners; `uid`/`gid` set
  the owner of every entry.

### Resumable uploads and the digest store

Uploads follow [draft-ietf-httpbis-resumable-upload-12][resumable]
(interop version 9). The blob resource is the upload's target and the
upload resource is named after the digest the finished bytes must have:

- **Creation:** `PUT /blobs/{sha256}` with `Upload-Complete`, and
  `Upload-Length` when known. With `?1` the body is the whole blob. With
  `?0` the reply is 201 with `Location: /uploads/{sha256}`, the offset
  reached and `Upload-Limit`. Without `Upload-Complete` it is a conventional,
  still digest-checked upload. A second creation for an existing upload is a
  409: resume it instead.
- **Offset retrieval:** `HEAD /uploads/{sha256}` returns 204 with
  `Upload-Offset`, `Upload-Complete`, `Upload-Length` once declared,
  `Upload-Limit` (`max-age`, the time left before an untouched upload is
  removed) and `Cache-Control: no-store`; 404 for an unknown upload.
- **Append:** `PATCH /uploads/{sha256}` with `Content-Type:
  application/partial-upload`, `Upload-Offset` and `Upload-Complete`
  continues from exactly that offset. Another offset is a 409 carrying the
  right `Upload-Offset`.
- **Cancellation:** `DELETE /uploads/{sha256}`.

Bytes received before a disconnect stay. A request that arrives while another
is still using the upload ends that one first (draft section 4.6), so the
offset a retrieval reports is the one the next append needs. When the client
completes the upload the agent checks the digest once: a match moves it to
`blobs/<sha256>`, and the reply is the blob's (201 with `Written`); a
mismatch discards it (422 with `Upload-Complete: ?1`). There are no per-piece
hashes. Completing short of the declared length is refused (400); a body that
runs past it discards the upload (413). A declared length beyond the store's
free space is refused up front (507), and partial uploads untouched for seven
days are removed at agent startup. Completed blobs are kept until
`DELETE /blobs/{sha256}`: they are content-addressed, so a later install of
the same digest needs no new upload. The agent sends no 104 interim
responses.

[resumable]: https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-resumable-upload-12

`PUT /files/{path}?blob=<sha256>` and `PUT /trees/{path}?blob=<sha256>`
install from a completed blob.

The store lives beside the executable (`<executable>.store`) unless
`--store DIR` names another. Agents may share one store, as vessels on one
host do: each digest also has a lock file under `locks/`, so their uploads,
fetches and entries never interleave, and what one agent fetched is a
lookup for the next.

### Artifacts: fetch by digest

`PUT /artifacts/{sha256}` with a JSON `Fetch { sources, unpack }` makes the
artifact with that digest a store entry, fetching it if need be. Sources are
tried in the caller's order, which is its policy:

- `{"kind": "upstream", "url": ...}`: an `http` or `https` URL, such as a
  release download, following redirects, including from `https` to `http`.
  Integrity comes from the sha256, not from transport security; TLS only
  keeps the transfer private.
- `{"kind": "oci", "registry": ..., "repository": ..., "credential": ...}`:
  the blob `sha256:<digest>` through the OCI distribution API. `registry` is
  a host (HTTPS) or a base URL. A 401 challenge is answered once: a Bearer
  challenge with a token from its realm (anonymous, or with a `basic`
  credential), a Basic one with the `basic` credential. A `bearer`
  credential is sent as is. Credentials go only to HTTPS, never to a host a
  redirect names, and are never stored or logged. As Docker's client does,
  a `basic` credential goes to the token realm the registry's challenge
  names, which may be another HTTPS host (Docker Hub's realm is
  `auth.docker.io`).
- `{"kind": "push"}`: the caller pushes the bytes with the resumable upload
  protocol above. Reaching it without a completed upload is refused as
  `artifact.push` (404), naming how many bytes are staged; the caller
  uploads to `/blobs/{sha256}`, continuing from them, and asks again.
  `Client::fetch_artifact_or_push` does both.

Every source meets the same final check: the bytes stream into the upload
staging (`partial/<sha256>`), hashed as they arrive, and only bytes that
hash to the digest are kept; otherwise nothing is stored. Nothing is held
whole in memory. A body that breaks off or stalls for 60 seconds leaves its
bytes staged: the agent asks again with `Range: bytes=N-`, and restarts from
nothing when the source ignores it, up to five requests per source. Staged
bytes also survive a failed fetch, so the next fetch or push continues
them. A completed upload of the digest is used without asking any source.

`unpack` makes the entry `artifacts/<sha256>`: `{"kind": "file", "mode":
...}` the file itself (default 0555), or `{"kind": "tar"}` / `{"kind":
"tar.gz"}` a directory unpacked from the archive (OCI `tar+gzip` layers are
`tar.gz`). An archive entry whose path is absolute or has `..`, a symlink
resolving outside the tree (as the kernel resolves it, through the tree's
other symlinks), an entry under a symlink the archive made, a hard link to
outside it, a device file or a FIFO is refused (422) before the entry
appears; the verified bytes are then
kept, so asking again reads them instead of downloading. Entries are
read-only: every write, setuid and setgid bit is cleared. A file entry is
the verified blob itself; an archive's blob goes once it is unpacked.
`artifacts/` is readable and searchable by every user, and the store root
gains search permission for group and others (nothing more), so guest
processes can follow links into entries; the rest of the store stays
private. An archive is unpacked without a size limit of its own: it stops
at the filesystem's limit (507), so a pinned archive that expands beyond
the free space fails without an entry, and its partial unpack is removed.

Once an entry is complete, a record in `index/<sha256>` makes a repeat fetch
a lookup that reads and hashes nothing (200, `origin: "index"`); a stored
fetch is 201 with `origin` `blob` or `{"source": N}`. A fetch asking for an
entry already stored another way is a 409. Concurrent fetches of one digest
wait for each other rather than downloading twice. The fetch runs to the
end even if its caller goes away.

Fetches leave through the agent's configured egress like any other guest
traffic. With egress configured, every connection is a `CONNECT host:port`
on a fresh stream of the upstream forward, by name, and TLS is verified
against the configured `ca` bundle; without it, the agent connects directly
and trusts the system's roots (or bundled Mozilla roots when the guest has
none). A destination the upstream refuses fails at the `egress` step (403),
quoting the refusal and its `Proxy-Status` (RFC 9209) when given.

A failure names the digest and, for each source, its position, kind and
URL (without user information or query), the step that failed (`request`,
`egress`, `connect`, `tls`, `http`, `auth`, `download`, `verify`, `unpack`,
`disk`, `push`) and why. With several sources the message says all failed
and `causes` holds one line per source; the last failure gives the kind and
status. A full disk (507, naming the store and its free bytes) or an unpack
refusal stops the fetch, since no other source can help.

`PUT /artifacts/{sha256}/links/{path}` with `{"member": "bin/codex"}` (empty
for the entry itself) and the link query of `/links` places a symlink to
the entry, or to a member inside it, by renaming a new link over the path,
so the path never goes missing. The link is recorded as a use of the entry.
`DELETE /artifacts/{sha256}` refuses an entry while any recorded link still
points into it (409, naming the links); links since removed or pointed
elsewhere no longer count. `GET /artifacts` lists complete entries with
their live links. Links made through plain `/links` are not recorded.

`drydock-agent` records its socket path beside each link it places, as the
link's holder. `drydock-agent --collect --store DIR [--release SOCKET]...
[--idle SECONDS]` is one bounded pass over a store other agents may be
using: it drops the recorded uses of each released holder (an agent retired
for good; its links stay where they are), then removes every entry no
remaining link uses and every completed upload, except those stored, hit or
uploaded within the idle time (600 seconds by default), and prints what it
removed as JSON. It holds each digest as it looks at it, as agents do.
Release only an agent that is stopped, and whose socket no new agent takes
before the collection ends: a holder is matched by name. Uses recorded with
no holder (an agent started without naming itself) are never released;
`DELETE /artifacts/{sha256}` removes what they link. A store that does not
exist yet is reported on stderr and collects nothing. The idle window is
measured by each index record's modification time.

### Processes

A process is a handle. `POST /processes` starts it leading its own process
group, with no terminal; stdin is `/dev/null` unless `stdin: true` gives it a pipe for
`PUT /processes/{id}/stdin`, written once and then closed (a second write, or
a retry after the body broke off, is a 409). `timeout_ms` kills the process
group when it
expires. `user` (`uid:gid`) runs it as that user, without the agent's
supplementary groups where the agent drops privilege; absent, it runs as the
agent does. Every process inherits the configured environment, then fixed
pipeline defaults (`CI=1`, `TERM=dumb`, pagers set to `cat`, no Git terminal
prompt), then the request's own `environment`.

A process started as a named `user` gets that user's login identity, not the
agent's: `HOME`, `USER` and `LOGNAME` come from the user's passwd entry (a
user with no entry gets `HOME=/` and no `USER` or `LOGNAME`). The agent's own
per-user variables are removed: `MAIL` and `XDG_RUNTIME_DIR`,
`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME`. So
a named user's process has none of them unless the request's `environment`
sets them explicitly; the rest of the environment, `PATH` included, is kept.
A variable the request sets, `HOME` among them, wins over the identity. The
passwd lookup runs on a blocking thread, not the async runtime.

Output is read from pipes into a bounded buffer per process (1 MiB by
default). When it is full the agent stops reading, so the process blocks on
its pipe: a process whose client went away never spools output without
limit. `GET /processes/{id}/output` streams frames
(`application/vnd.drydock.process-frames`): a kind byte, a big-endian u32
length and the payload. Stdout and stderr frames carry raw bytes after a u64
offset into their stream; the exit frame carries JSON `ExitStatus { code,
signal, timed_out }` after all drained output. A later attach takes over from
an earlier reader, and the offsets in the query skip bytes the caller already
has. Sent bytes stay in the buffer for a reattach until new output needs the
room, so only bytes pushed out that way are lost, and the offsets show it.
After the process exits, its pipes are drained until EOF, waiting at most
250 ms without new bytes for a descendant still holding one. Signals go to the
process group; only named signals are sent, so a realtime signal number is
refused (400). A process is reaped only after its exit is recorded, so a
signal never reaches a reused PID. Exited handles are kept for their status until removed, at
most 256 of them; running handles are not capped, since the host that starts
them is trusted with the vessel. Where pidfds are unavailable (before Linux
5.3, or off Linux), each running process holds a blocking thread. EOF without an exit frame is `UnexpectedEof` in the client.
`Client::run` starts a process, collects its output and removes the handle,
so callers that only need whole outputs leave nothing held on the agent.

An agent restart or re-exec ends its process handles; run what must outlive
one as a [service](#services). A child that survives
it has lost its output reader: it can keep running and is reaped after it
exits, but writing to stdout or stderr then raises SIGPIPE. On Linux, startup
reaps children inherited across re-exec after they exit. Discovery is best
effort when procfs child lists are unavailable. The provider's init reaps
children orphaned by an agent crash.

### Services

A service is a long-lived process, such as an engine (`dockerd`, Firecracker),
kept running under a name the client chooses: letters, digits, `_`, `.` and
`-`, starting with a letter or digit, at most 64 bytes, one route segment.
Unlike a process, its output never passes through the agent, so unread output
cannot block it, and it outlives agent restarts and re-execs, upgrades
included. After one, the new agent still reports it and can stop it.

```text
PUT /services/dockerd
{"program": "/usr/bin/dockerd", "args": ["--host", "unix:///var/run/docker.sock"],
 "cwd": null, "environment": {"DOCKER_RAMDISK": "1"}, "output": "file"}

201 {"name": "dockerd", "pid": 812, "service": {...as sent...}, "state": "running",
     "log": "/opt/drydock/drydock-agent.services/dockerd.log"}

GET /services/dockerd
200 {"name": "dockerd", "pid": 812, "service": {...}, "state": "exited",
     "status": {"code": 1, "signal": null, "timed_out": false}, "log": "..."}

DELETE /services/dockerd?grace_ms=10000
200 {"name": "dockerd", "pid": 812, "service": {...}, "state": "exited", "status": null, "log": "..."}
```

`PUT` is idempotent on the name: a service of that name still running from the
same `Service` body is left alone (200); one running from a different body is
a 409, so stop it first; otherwise, never started, exited, or gone with an
earlier boot, the service is started (201). Concurrent requests for one name
take turns. The service leads its own process group with stdin `/dev/null` and
the configured environment, then the request's `environment`, without the
pipeline defaults a process gets (`CI=1`, `TERM=dumb`, pagers); only the body
is compared, not the configuration, which a restarted agent no longer holds.
`output: "file"` (the default) sends stdout and stderr, in the order written,
straight to `<name>.log` in the agent's service directory, mode 0600; read it
with `GET /files/{path}`, ranged to follow it. Each start moves a nonempty
previous log to `<name>.log.1`, so a start that fails to spawn, which leaves
an empty log, never displaces the last run's. The agent checks the log every
second and, once it is past 64 MiB, copies it to `<name>.log.1` and empties it
in place (the service holds it open for appending); bytes written between the
copy and the emptying are lost, and a log can pass 64 MiB by what the service
writes in a second. A reader following the log sees it shrink to nothing at
each rotation. Without a running agent nothing rotates it. `output: "discard"`
sends both to `/dev/null`, and `log` is null. A log an earlier `file` run left
stays until a later `file` start moves it.

The service directory is `<executable>.services` beside the installed agent
(`/opt/drydock/drydock-agent.services`), on whatever filesystem holds the
vessel's root. That may be tmpfs: an `ssh_host` vessel lives under
`$XDG_RUNTIME_DIR`, so its logs use memory, bounded by rotation at about
128 MiB per service. Each
service has a record there, `<name>.json`, holding its body, PID and the
process's start time. Where the vessel has [reserved space](#reserved-space) the
record is written there too, and read there first, so a service can be started,
found and stopped while the disk is full, without its output if there is no room
for a log; a copy the disk has no room for is
removed, not left as it was. The agent finds its services again from these records: a
record whose PID still names a process started at that time is running; any
other has exited. So a record left by an earlier boot reads as exited, and a
reused PID never passes for the service. An unreadable record is ignored with
a warning, as if the service had never started, and the next start replaces
it. If the service it named still runs, the agent can no longer find or stop
it. The record keeps the request as sent, `environment` included, and every
reply carries it back, so a secret in a service's environment is readable by
every client of the agent, as it is to the vessel's root. While the agent that
started a service runs it waits for it and keeps its exit status; across a
re-exec the new agent still reaps it but the status is not known (`status:
null`), and after a crash the provider's init reaps it. `pid` is the PID the
service last had; once it has exited it may name another process. Each exit
the agent sees is pushed on `/events` as `{"kind": "service_exited", "name",
"pid", "status"}`. On Linux an agent that finds a running service at startup
watches it through a pidfd, opened after the start-time check, so its exit is
announced too, with `status: null`. Elsewhere only the agent that started a
service announces its exit. Absent and null `status` mean the same: not known.

`DELETE /services/{name}` sends SIGTERM to the service's process group and, if
it is still running after `grace_ms` (10 seconds by default; anything over 60
seconds counts as 60), SIGKILL, waiting at most five seconds more; each signal
goes only to a process group the recorded process still leads, checked just
before. Once the leader has exited the group is not signalled, so descendants
it left running are left alone. It replies with the last `ServiceInfo` once
the service has exited, and removes the record but keeps the log until the
name starts again. An upgrade's drain does not wait for services, and
`Activated.running` does not list them.

### Process activity

`GET /activity` reports facts about process activity in the vessel, so that a
client can judge for itself whether the vessel is idle; the agent holds no
threshold. It samples every ten seconds (`ACTIVITY_PERIOD`) and answers with
the latest sample:

```json
{"observed": true, "sampled_at_ms": 1765400000000, "window_ms": 10002,
 "trees": [{"pid": 412, "started_at_ms": 1765399000000, "argv": ["node", "claude"],
            "process": "7", "processes": 9, "cpu_ms": 81230,
            "window_cpu_ms": 40, "last_active_at_ms": 1765400000000}]}
```

A tree is rooted at a process whose parent is init (PID 1), the agent or one
of its ancestors, or outside the vessel's PID namespace (parent 0). Each
process or service the agent starts is a tree, named by its `process` ID or
`service` name, and so is whatever is detached with `nohup` or by a script
once its starter exits, since the kernel hands orphans to init (or to a
subreaper among the agent's ancestors). Kernel threads, and the processes
roots hang from, are in no tree. `cpu_ms` is the user and system time of the
tree's live processes, and of exited descendants they waited for, so short
commands a script runs between samples count too. `window_cpu_ms` is what the
tree used since the sample before (`window_ms`), absent where its CPU then is
unknown: in the first sample, and for a tree that was part of another one
then. `last_active_at_ms` is the latest sample in which it was above zero;
absent means not seen active since the agent began watching the tree (which
restarts with the agent), so it is unknown, not idle. A sample that fails is
logged and skipped, so `sampled_at_ms` older than a period or two says the
sample shown is stale.

Roots' command lines can carry secrets passed as arguments; like everything
else on the control socket, they reach only drydock, the socket's one trusted
client.

Only Linux is observed, from `/proc`. Elsewhere, and on Linux whenever
`/proc` does not show the agent itself, `observed` is false and `trees` is
empty, which then says nothing about what runs.

### Disk space

`GET /disk` says how much room the filesystems that matter have: the root's,
the workspace's and that of the agent's own state (its executable, store and
service logs). The agent reads them with statvfs(2) every five seconds
(`DISK_PERIOD`) and keeps the last reading in memory:

```json
{"filesystems": [{"path": "/", "holds": ["root", "workspace", "agent_state"],
                  "size_bytes": 10737418240, "used_bytes": 9878424780,
                  "free_bytes": 858993460, "low": true, "low_below_bytes": 1073741824}],
 "reserved": {"path": "/run/drydock-reserved"}}
```

A filesystem is there once, with everything it `holds`. `free_bytes` is what a
user other than root can still write. A size that can't be read is absent, with
the `error`, and never zero; `low` is then absent too. So is that of a filesystem
that does not answer within a second, as one whose server is away; the others
are read all the same.

A filesystem is low when less is free than `low_percent` of its size or than
`low_bytes`, whichever is more: 10 and 512 MiB unless `PUT /disk/watch` says
otherwise, which it does until the agent process ends. `low_bytes` counts for at
most half of a filesystem, so that a small one is not low when empty; both zero
turn the warning off. The `workspace` is `/workspace` unless stated, and one not
made yet is read where it would be. A low filesystem stays so until a tenth more
than the threshold is free, unless the threshold itself changes. Becoming low, and no longer being so, is a
`disk_space` event with the filesystem as above; an agent that starts on a low
one says so at once. It does not know that the disk was low before, so one with
up to a tenth more than the threshold free is no longer low to it. A reading that
fails is no crossing.

#### Reserved space

`reserved.path` is a directory on a small tmpfs apart from the disks above, for
what must be written even when they are full. The agent looks for it when it
starts, and the first of these it can use is the one:

1. the directory `--reserved DIR` names, if that is given; then no other is tried.
2. `/run/drydock-reserved`, for an agent that serves `/run/drydock/agent.sock`
   and so has its vessel to itself: the tmpfs a provider mounted there, or one of
   8 MiB that the agent mounts, for which it needs `CAP_SYS_ADMIN`, or, where it
   may not mount, a directory on `/run` if that is a tmpfs. That one it shares
   with whatever else writes to `/run`.
3. `reserved` beside its socket, if that is on a tmpfs.

A directory below one that any user can write to, as `/dev/shm` is, is refused, and so is a
directory on the filesystem of the root, workspace or agent state. With none,
`path` is absent and `reason` says why. Only Linux has any.

The directory is the agent's user's, and every user can enter it, so a client may
put a file there for another user, unless it is beside the socket, whose directory
is private. `agent/` in it (`RESERVED_AGENT_DIRECTORY`) is for the agent's user
alone: it holds the service records and drydockd's proxy credential. The space is
memory and is empty after a reboot. It is kept from builds by its size and
permissions alone: a build that runs as the agent's user can fill it. The store,
service logs, upgrades and the agent's executable do not fit and stay on disk. So
does the trust bundle at `/opt/drydock/ca.pem`, which programs know by that path:
egress captured for the first time, or with another CA, needs room for it there.

### Configuration, forwards and restarts

`Configuration` replaces egress, CA, enabled features and process environment
together. Invalid configuration leaves the previous state intact. The reply's
`ETag` names the configuration's content and the agent's boot, so it changes
whenever either does. `Hello.boot_id` is fresh for each agent process: a host
that sees a new boot ID, or a configuration tag it did not set, knows the
agent restarted with empty configuration, no forwards and no processes, and
pushes its state again. `PUT` with `If-Match` replaces only the expected
configuration (412 otherwise); any tag in the list may match, and an
`If-Match` that is not `*` or a list of entity tags is refused (400).

Each forward is its own resource. Its ID is one route segment, percent-encoded
by the client, so an ID may contain `/`. `PUT` is an idempotent upsert: an unchanged
forward with a live listener is left alone, streams and all. A changed outward
forward is rebound before the old listener stops; a TCP-only change reuses the
Unix binding, and its live connections survive the rebind. A changed inward
target ends the old target's streams. `DELETE` has no body and ends the
forward's streams. Every forward, inward and outward, can be read back and
listed. The body's `id` must equal the route's. An address held by a
different forward is not transferred (409); move it by removing the old owner
first. Transient accept errors back off; a finished listener is rebuilt by
the next upsert. Refused upserts release anything they bound before
returning, so an immediate retry cannot race socket removal.

Every outward forward needs a host endpoint registered in the client that sets
it, and the client follows `/events` from then on to claim its connections.
The feature list remains descriptive configuration. `egress: null` disables
capture; `egress: {"upstream": "proxy-forward-id"}` activates it. The client
must first register that forward ID against this vessel's dedicated host
endpoint (`register_host_endpoint`); the agent announces each egress
connection on that ID like any outward connection, and needs no
`OutwardForward` for it. While capture is enabled, adding, changing or
removing an outward TCP forward reinstalls the capture table with the new
exemptions in the same call.

### Events

`GET /events` answers `application/x-ndjson`: one `{"cursor": ..., "event":
...}` per line, held open, each new event written as it happens, as drydock's
own `/v1/events` does. Events are tagged by `kind`:

```text
{"cursor":"<boot>:17","event":{"kind":"outward_connection","forward":"crew","connection":4}}
{"cursor":"<boot>:18","event":{"kind":"process_exited","id":"3-812","status":{"code":0,"signal":null,"timed_out":false}}}
{"cursor":"<boot>:19","event":{"kind":"forward_failed","forward":"crew","reason":"connection 5 was not claimed within 30s"}}
{"cursor":"<boot>:20","event":{"kind":"service_exited","name":"dockerd","pid":812,"status":null}}
{"cursor":"<boot>:21","event":{"kind":"disk_space","filesystem":{"path":"/","holds":["root","workspace"],"free_bytes":858993460,"low":true,…}}}
```

A cursor is `<boot_id>:<serial>`. `?since=` resumes after that event while
the agent still retains it (the last 1024). A cursor from another agent
process, one older than what is retained, or none, reads everything retained,
so a reader that reconnects after a restart sees what the new agent has said.
A live reader that falls more than 1024 events behind likewise skips to the
oldest retained event; what fell out is gone. Over HTTP/2 both ends' keepalive
pings notice a dead peer on an idle `/events`; over HTTP/1.1 an idle stream
carries no bytes, so a debugging client such as curl cannot tell an idle agent
from a dead one.
`forward_failed` reports an outward listener that stopped, or a connection
closed because nobody claimed it.

### Reading a crash

A release's agent has no symbols. They are published from the same build, with the same build ID:

| Agent | Its symbols |
|---|---|
| In a tools image, or a release made from one | `drydock-agent.symbols` in the image `ghcr.io/flotilla-org/drydock-tools:agent-<fingerprint>` |
| In a fleet candidate | `drydock-agent.symbols.gz` in the run's artifact `flotillad-symbols-linux-x86_64-gnu2.36`, kept 30 days |
| Built by hand | `buck2 build -c flotilla.release=true //drydock:drydock-agent-static-symbols` |

After a panic's message the agent prints one more line on stderr, with its fingerprint and the calls
that led there as addresses in its file. `addr2line` names them:

```sh
# drydock-agent 3d3d45f2… calls: 0x44eb7 0x2ee79a …
container=$(docker create ghcr.io/flotilla-org/drydock-tools:agent-3d3d45f2… none)
docker cp "$container:/drydock-agent.symbols" . && docker rm "$container"
addr2line -C -f -i -p -e drydock-agent.symbols 0x44eb7 0x2ee79a …
```

For a signal, the kernel's log gives the address in the file (`in drydock-agent[<offset>,…]`), and a
core file opens with `gdb -s drydock-agent.symbols -e drydock-agent -c core`. `readelf -n` prints the
build ID of each, which must match.

### Upgrade

The upgrade image travels as a blob: the host uploads it with the
resumable upload protocol above, so it is digest-checked and an interrupted
push resumes, and the completed upload survives an agent restart.
`POST /upgrade?sha256=` activates the completed upload of that digest (404
without one), copying it out of the store beside the
installed binary and hashing it again as it goes, so a blob changed on disk
is refused (422) and discarded rather than executed. It then drains: the
agent starts no more processes (`POST /processes` is refused with 409) and
waits for the running ones to exit, up to `drain_ms` from the request body
(no wait without one; at most 60 seconds). The reply, 202 `Activated { sha256, running }`, names
the processes still running at the limit; they keep running across the
re-exec, but lose their handles and output reader. The agent then re-execs
with the original flags; the host reconnects with a fresh connection and
verifies the new fingerprint. The agent's processes are short calls: a
long-running service is started as a [service](#services) instead, and an
interactive one belongs under cleat.

The candidate runs on probation: a durable `.probation` marker records it,
and it runs from `.upgrade` while the installed entry point stays the previous
executable. `GET /hello` reports `probation: true` and changes nothing, so a
health probe can never promote a candidate. The host confirms with
`POST /upgrade/confirm`, which moves the candidate to the entry point and
clears the marker; `connect_current` does this once the fingerprint matches.
An unconfirmed candidate can be replaced by activating another; only a
confirmed one ever becomes the entry point. If exec fails immediately,
rollback happens in-process. If the candidate dies unconfirmed (including a
loader failure after a successful exec), the next ordinary provider start
restores `.prev` and clears probation. The previous executable is kept as
`.prev`, and the binary path stays stable across upgrades. A failed
activation keeps its upload and the existing rollback until a new backup is
ready. The activation acknowledgement is advisory: a lost response means
reconnecting and checking hello.

Re-exec drops connections and byte streams, removes owned outward sockets
and resets configuration, forwards and events; the new `boot_id` tells the
host to send them again. The capture table stays in place, so egress stays
enforced across the re-exec: the new process takes it over at startup (when
`nft list table` finds it), and
guest TCP and DNS keep being redirected, to capture ports nobody serves
until the host configures the new agent. The first configuration replaces
the inherited table, also when it disables egress. Stale socket inodes from
a crash are reclaimed only when they refuse a connection; live listeners and
ordinary files are preserved.

## Egress and guest requirements

The agent binds dual-stack TCP capture on port 15001, fake DNS over UDP/TCP on
1053, and an explicit HTTP proxy listener on `127.0.0.1:15002`. UDP DNS is
bound to `127.0.0.1` and `::1`, where the redirect delivers queries, so each
reply leaves from the address its query was redirected to and conntrack maps
it back to the resolver the client asked; a connected socket, as glibc uses,
drops a reply from any other address. TCP needs no such care: an accepted
connection always answers from its own local address. These ports are
reserved while capture is enabled. Set `HTTPS_PROXY=http://127.0.0.1:15002` in
`Configuration.environment`; explicit proxy bytes pass through unchanged, but
for the credential below.
Other TCP connections recover the conntrack original destination and become
ordinary `CONNECT hostname:port` requests on the registered upstream forward.
The agent waits for a successful CONNECT response before relaying application
bytes. Numeric destinations stay numeric. It carries no other UDP or ICMP.

The fake DNS allocator uses 198.18.0.0/15 and advertises a 30-second TTL.
Mappings live for 60 seconds after the last lookup, adding a setup grace period
for connections that start near DNS TTL expiry. Names are normalized and renewed
on repeated queries; an ordered expiry index reuses expired addresses without
scanning the pool under the shared DNS mutex. Allocation, renewal and exhaustion
use the O(log pool size) ordered index. The index holds one
entry per mapping, including after repeated renewals.

Unknown/expired fake destinations fail. A client caching an answer beyond the
lease must resolve again before reconnecting; connection pools, pinned
`/etc/hosts` entries and resolvers ignoring TTLs can otherwise fail. An address
can be reassigned after its lease expires, so callers must not pin fake addresses.
A/AAAA queries never yield real DNS answers: A gets a fake IPv4 address, AAAA and
other types get NODATA. DNS-over-TCP is also captured. Existing TCP sessions
survive lease expiry.

`Egress.authorization` names a file holding the upstream's client credential
as one `user:secret` line; drydockd puts it at `agent/proxy-authorization` in the
[reserved space](#reserved-space), or, where there is none or it takes no more, at
`/run/drydock/proxy-authorization` (`AUTHORIZATION_PATH`), in the agent's private
socket directory, mode 0600. The
agent reads it for every upstream CONNECT (so a replaced file applies to the
next connection) and adds `Proxy-Authorization: Basic <base64(user:secret)>`:
on captured connections, on its own fetches, and on the explicit proxy, where
it replaces any `Proxy-Authorization` the client sent. With a credential the
explicit proxy reads the client's request head, refuses anything but CONNECT
with 405 so that no request reaches the upstream without it, and passes the
rest of the connection through unchanged; without one it passes every byte
through as before. A configuration naming a file the agent cannot read is
refused, and a connection made while the file cannot be read fails.

`ca` is what capture adds to the vessel's trust: the upstream's CA, for the
destinations it terminates. It never replaces the public roots, because an
upstream that tunnels a destination passes on that destination's own
certificate. The public roots are the vessel's system store, or the agent's
bundled ones where the vessel has none. The agent's own fetches trust both.
On an enabled configuration, `ca` followed by those public roots is
atomically written as `/opt/drydock/ca.pem` (`CA_PATH`), readable by guest
processes, so the file serves tools that take it as their whole trust store.
Name this path in the CA environment variables appropriate to each
tool (`SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`, etc.). The
agent never depends on these variables for capture. Without proxy/CA variables,
a process still reaches the upstream and fails TLS if it lacks the required CA.
Disabling capture leaves the bundle on disk so existing processes can read it.

The guest/provider must supply:

- Linux with nftables inet NAT/redirect, conntrack original-destination support
  for IPv4 and IPv6, IPv6 sockets, and loopback up.
- An nft executable with its runtime libraries at `/opt/drydock/bin/nft`, or
  the image's own at `/usr/sbin/nft`, `/sbin/nft` or `/usr/bin/nft` (the first
  found, in that order, when the agent starts). Any drydock-supplied
  binary/libraries belong under `/opt/drydock` in the tools layer;
  tools-image packaging is #53. The agent does not install packages.
- Linux: elsewhere a configuration with egress is refused, saying capture is
  Linux-only.
- `CAP_NET_ADMIN` for the agent to install its vessel-local nft table and mark
  its own outbound TCP sockets. Only the agent holds it: every process and
  service it starts has it removed from all its capability sets, bounding set
  included, in the forked child before exec, so not even a root process can
  regain it. This is not a UID exemption: launched processes with the same UID
  are still redirected. Host-facing connections use Unix/vsock. All TCP
  sockets dialed by inward forwards use `SO_MARK` while capture is enabled. The
  agent never dials the host: drydock connects in, over Unix or vsock. A future
  agent-side TCP connection must apply the same marking before connect to
  avoid capture recursion.
- A writable `/opt/drydock` for the pushed trust bundle, and a resolver entry in
  `/etc/resolv.conf`. UDP/TCP port 53 goes to fake DNS regardless of the named
  resolver. DNS libraries must have a nameserver to contact in the first place.
- Routes sufficient for an initial TCP SYN/DNS packet to reach the output hook,
  even under `--network none`. The provider owns any dummy default route (the
  Firecracker module's init brings one up on a dummy device); the agent does
  not configure interfaces.
- Provider-side isolation/enforcement. The nft table only captures; guest root
  with network-administration privileges can alter it. The kind still prevents
  external bypasses, as required by ADR 0044 P4a.

The agent only replaces its `inet drydock_egress` table, in one nft transaction.
Agent-marked sockets, the local explicit proxy, and configured loopback forward
listeners are exempt to avoid recursion. Forward TCP bind addresses must be
concrete loopback addresses; unspecified (`0.0.0.0`/`::`) and non-loopback binds
are rejected before their configuration is published. Loopback (`127.0.0.0/8`,
`::1`) is never captured: it does not leave the vessel, so a test, dev or
language server on localhost is reached directly. DNS to port 53 is the
exception, redirected to fake DNS whatever resolver address it names, loopback
ones such as `127.0.0.11` included. All other TCP is captured, including RFC1918
destinations and the vessel's own non-loopback addresses; there is no
private-network exemption.
Other guest TCP is captured regardless of environment. Refused configuration cleans up prepared listeners; unchanged
egress listeners, DNS leases and active streams survive configuration pushes.
Disabling capture removes redirects before stopping listeners. Redirects
outlive the agent process that installed them, across a re-exec or a crash
and restart, until the next configuration replaces them: meanwhile guest
connections fail rather than leave uncaptured. Agent re-exec loses DNS
leases; callers must resolve names again.

Capture, explicit-proxy and DNS-TCP connections share a 128-stream budget.
Overflow connections are accepted and immediately closed, preserving descriptor
headroom for the control path. Saturation increments a shared rejection counter
and warns on the first rejection and powers of two, avoiding a log per rejected
connection. Closing a connection releases its slot. Opening an upstream forward,
including its acknowledgment, has a 30-second deadline. Established tunnels have
no idle/lifetime timeout so long-lived SSH/WebSocket/service streams can remain
open; the bounded budget still applies. DNS query frames are capped at 4 KiB
before allocating their payload, matching the UDP receive buffer. DNS TCP
uses a 30-second per-query timeout, renewed after each completed exchange, rather
than a total connection deadline. CONNECT upstreams must send a final 2xx reply
directly; interim 1xx replies are rejected. Fake DNS names must consist of ASCII
letters/digits, hyphens, underscores and dots (including punycode names); URL
delimiters and DNS label escapes cannot become CONNECT authorities.

`buck2 test //drydock:drydock-agent-unittest` covers DNS allocation/expiry and wire replies,
real UDP/TCP DNS listeners, CONNECT forwarding through claimed outward connections,
explicit proxy transparency, the credential on every CONNECT (replacing an
explicit client's own), refused/truncated CONNECT responses and half-closes.
`tools/test-agent-egress.sh` additionally exercises nftables and SO_ORIGINAL_DST,
a launched process without proxy variables, the same-UID capture invariant, CA
installation, the agent socket exemption, and redirects that stay enforced
across an upgrade until the new agent is configured. It requires `sudo`, `nft`, `ip`,
Python 3 and mount/network namespace support, and changes only disposable
namespaces. The live Docker `--network none` operator check remains #3487.

## Byte forwards and endpoint ownership

A byte stream is an upgraded request: an extended CONNECT (RFC 8441) with
`:protocol drydock-forward` on HTTP/2, or on HTTP/1.1 a `GET` with `Connection:
upgrade` and `Upgrade: drydock-forward`, answered 101. Anything else on a
stream route is refused (400). After the 200 or 101 the stream carries raw
bytes, half-close included. The agent performs no HTTP parsing of them, no
header rewriting, token checking, terminal handling or destination policy.
Cleat attach is an ordinary inward forward to a Unix socket.

* Inward (host to vessel): `put_inward_forward` configures a target in the
  vessel, Unix or TCP; TCP port zero is rejected. drydockd opens one
  `CONNECT /forwards/inward/{id}/stream` per client connection
  (`Client::open_inward`). The agent replies 200 only after reaching the
  target, within 10 seconds (`CONNECT_DEADLINE`); otherwise the reply is the structured error of that attempt, its
  kind kept (an unknown ID or a missing socket is 404, a refused connection
  `ConnectionRefused`). Unix targets connect lazily, so the host can register
  a service before its socket exists.
* Outward (vessel to host): `put_outward_forward` reserves a host endpoint in
  this client's registry, then creates a vessel Unix listener and an optional
  loopback TCP listener. The agent accepts each connection, announces it on
  `/events` as `outward_connection` with a number, and holds it, bytes the
  vessel already sent included, until drydockd claims it with `CONNECT
  /forwards/outward/{id}/connections/{n}`. The claim's stream is then that
  connection. A connection is claimed once, under its own forward ID; one not
  claimed within 30 seconds (`CLAIM_DEADLINE`, `Agent::with_claim_deadline`)
  is closed and reported as `forward_failed`. The client claims a connection
  only when the forward ID is in its registry, then dials the endpoint; an
  endpoint it cannot reach closes the connection at once. The vessel sends
  only IDs; it never names a host target.
* `register_host_endpoint` reserves an endpoint without a vessel listener, as
  for the egress upstream; `register_shared_host_endpoint` registers one the
  caller chose without claiming it (drydockd's egress upstream, a proxy other
  vessels share). `Client::closed` resolves when the connection ends, as it
  does when the agent process exits or re-execs. `remove_*_forward` removes a route at runtime,
  closing its live streams in both directions and its vessel listeners;
  unknown IDs return NotFound. Unrelated forwards continue.
* Host Unix endpoints are claimed by stable path and device/inode, including symlink/hardlink
  aliases. Host TCP endpoints require dedicated loopback ports; claims reserve
  the port across loopback addresses, preventing wildcard-listener aliasing.
  Claims are shared across clients in one controller process and retained by
  active streams. A controller that replaces a client calls `Client::retire` on
  the old one: its claims are released at once, whatever calls or streams still
  hold it, and it registers no more endpoints. Dropping a client does the same. Different controller processes must allocate separate host
  endpoints. Shared endpoints and direct multi-controller connections are not
  part of the current contract: every client following `/events` with a
  forward ID registered may claim its connections.

Outward forwards grant vessel-level reach, not per-UID authorization. Unix sockets
use mode 0600 within an agent-owned 0700 directory. A forward naming a `user`
gives its socket to that user, still mode 0600, and its directory, still the
agent's, mode 0710 with the user's group, so no other non-root user reaches
it; the user's process must run with that group. Forwards sharing a directory
must name the same user, or none; another is refused with 409. Removing the
last of them leaves the emptied directory admitting that group until a forward
naming no user resets it to 0700; it holds no socket the group can use. An
unprivileged agent can name only its own uid and a group it is in. The optional
loopback TCP listener is reachable by every guest UID. Providers that need guest
UID separation must omit loopback TCP.
Host endpoints apply their own policy (for example per-terminal hook tokens);
the agent inspects no forwarded bytes and holds no token.

## Verification

`buck2 test //drydock:drydock-agent-unittest` covers the control contract over in-memory and
Unix-socket connections: tagged configuration, forward resources and generated
upsert/removal sequences, byte-transparent HTTP/1.1, WebSocket upgrade frames,
chunked bodies, TCP and Unix endpoints, isolation, an outward connection held
until its HTTP/1.1 claim, an unclaimed one closed at its deadline, and `curl`
reaching `/hello` and following `/events` on the socket (`tests/contract.rs`);
processes with stdin, separate streams, exit codes, signals, kill, timeout,
reattach and bounded output (`tests/processes.rs`); services with unread
output, log rotation, idempotent starts, stops escalating to SIGKILL, and
status, stop and the exit event across a re-exec (`tests/services.rs`);
CPU in the window for a busy tree and none for a sleeping one, and trees for a
service and a detached process (`tests/activity.rs`); filesystem sizes, the
low-space events, and writes to reserved space while the workspace is full, on
stand-in disks that fill (`tests/disk.rs`); file operations, ranges,
modes, digests, resumable uploads and tree unpacks (`tests/files.rs`);
following a growing file from an offset to its replacement or truncation
(`tests/follow.rs`);
fetches by digest from upstream, OCI and push sources against in-process
stand-ins, with resume, fall-through, unpack refusals and links
(`tests/artifacts.rs`); a streamed transfer and a fetch larger than 512 MiB
in bounded memory (`tests/large_files.rs`, `tests/large_fetch.rs`); a panic's calls read back with
`addr2line` (`tests/crash.rs`);
and every refusal as a structured error. `tests/tcp.rs` covers the TCP
listener's handshake, its refusals and the token's absence from `/proc`.
`tests/frozen.rs` upgrades a released
agent through the frozen upgrade path, drains a running process and reports
one past the limit, and reads hello's fields over HTTP/1.1 with curl.
Subprocess tests push a distinct ELF
and verify real re-exec, the new hello and boot ID, explicit confirmation,
rollback of an unconfirmed candidate, a durable upgrade upload, forward socket cleanup,
fingerprint gating and survival/reaping of a child. No cloud provider or cleat
installation is required; `curl` is. `examples/link_throughput.rs` measures
transfers over a shaped high-latency link; the HTTP/2 windows in
`drydock-transport` were sized with it. `examples/program_speed.rs` measures an agent program as it ships:
start time, memory, transfers and relays.

Forward and connection failures emit `tracing` warnings, without logging process
environment or request bodies. Embedders supply their subscriber. The standalone
binary logs warnings to stderr by default and honors standard `RUST_LOG`.
