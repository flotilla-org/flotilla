# Tender

Moved from flotilla at `2378973cbcbad2b4a265ec8015db23e902184948`
([flotilla-org/flotilla#4365](https://github.com/flotilla-org/flotilla/issues/4365)),
with no change in behaviour: its SSH adapter now drives SSH through
`rigging-ssh`, and its byte types are `rigging-stream`'s.

## Publications and Bindings

The model follows the [flotilla#3995 resolution](https://github.com/flotilla-org/flotilla/issues/3995#issuecomment-6953784738)
and the Publication and Binding entries in flotilla's `CONTEXT.md`; the
contract suite in `tests/contracts.rs` states each rule against both adapters.

- **Identity is scope and name.** A `PublicationId` is a `Scope` (a vessel, or
  the publishing instance for a host endpoint) plus a name chosen by whoever
  asks. The publisher and its route are not part of it. A `Grant` names who may
  publish under a scope. The host publishes on its own authority under its
  instance scope, `tender/<fingerprint>` (`Scope::instance`), and under
  `vessel/…` scopes; any other scope needs a grant, which the host may hold
  too. Only the instance a `tender/<fingerprint>` scope names ever publishes
  under it, whatever grants say. Both kinds of scope are part of Tender's
  identity model (flotilla#3995), not a convention of one consumer. Tender
  cannot tell which vessels a host holds: what it checks is that only the
  host's own key publishes as the host, which in a daemon means the host
  account's own control socket. Publishing an identity whose publisher is
  unavailable or withdrawn takes it over at a new generation, whoever was
  there before; a live incumbent wins with `LivePublisher`. Withdrawal is not
  terminal: any publisher granted the scope may publish a withdrawn identity
  again, including one that is not the publisher that withdrew it, since
  withdrawal ends a publisher's claim rather than the identity. The authority
  forgets a withdrawn publication after `WITHDRAWN_RETENTION` (a minute), and
  generations come from one counter, so none is ever reissued. Once forgotten,
  it reads as never published, to callers that had bound it too. Streams already
  open stay on the old route and break with it; nothing is replayed or moved.
- **Bindings.** An adapter's `bind` gives a Local Endpoint over its one route,
  keyed by publication identity and the instance that bound it. It is a
  building block: the daemon's Bindings choose among the Trusted Group's
  instances and live at a computed path. Its streams are authorised as that
  instance, and every local client of the instance shares it. Its `BindingState` is available
  (with its `Route`: the carrying instance and any relay), unavailable (with
  an `UnavailableReason`) or revoked (the audience or grant no longer admits
  the caller). The state is for display; an unavailable or revoked Binding
  keeps its endpoint, which closes fresh connections promptly without
  injecting bytes.
- **Labels.** Each publication carries a protocol `Label` and display text.
  Tender never interprets either; the application's handshake checks the label.
- **Changing the audience.** The publisher holding the lease replaces the
  audience it asked for with `MemoryTender::set_audience`, within the grant's
  ceiling as when it published. The generation and the route stay, and so do
  the streams of every caller still admitted; those of a caller left out close
  at once. The last audience asked for is what a change to the Trusted Group or
  the grant is applied to.
- **Default audience.** A request with no audience gets the host's Trusted
  Group (`MemoryTender::set_trusted_group`), within the grant's ceiling, and
  follows the group as it changes. The host's own publications never reach
  beyond its group.

## The daemon

`tender serve` runs one instance per OS account (`daemon::serve`), on Unix
and on Windows. Directories come from `daemon::Paths::from_env`: configuration
and state follow `rigging-paths` (`TENDER_ROOT`, then XDG), and Local Endpoints
live in the runtime directory, `tender_types::paths::runtime_dir`. On Unix that
is `rigging_paths::runtime_dir("tender", uid, env)`: `$TENDER_ROOT/runtime`,
else `$XDG_RUNTIME_DIR/tender` when this user owns it, else
`/run/user/<uid>/tender` when this user owns `/run/user/<uid>`, else
`tender-<uid>` in the temporary directory. Clients use the same function, so
a cron job or a `sudo -u` shell finds the same daemon. All three are created
0700.

On Windows the runtime directory is a prefix of named pipes, keyed on the
account's SID, as pipes share one namespace per machine:
`\\.\pipe\tender-<sid>`, or `\\.\pipe\tender-<sid>-<hash>` with `TENDER_ROOT`
set, the hash being the first 16 hex digits of the root's SHA-256. Each pipe
admits this account alone, never from another machine; a pipe name another
account holds first is refused as in use rather than shared. Configuration
and state directories take their access from their parent, as they do in the
account's own profile. `tender serve` runs until Ctrl+C, or until its console
closes or the system shuts down.

- **State:** the instance key (`identity`) and the authority store, as for
  `ssh::Server::open`. The key is the instance's identity for as long as the
  state directory lasts.
- **`runtime/peer`:** the Tender protocol socket other instances reach, over
  SSH or on this machine. Trusted Group members may browse and connect, hold
  links, and relay callers to this instance; anyone else is refused.
- **`runtime/control`:** the control API, HTTP over the Local Endpoint
  (`rigging-http-serve`), with JSON or CBOR bodies (`rigging-http-wire`). Its
  paths and bodies are in `api` (`tender_types::api`):

  | Route | Body | Answer |
  |---|---|---|
  | `GET /v1/identity` | | `Instance`: public key, fingerprint, peer socket |
  | `POST /v1/identity/sign-device` | `SignDevice` | this instance's signature on a Muster device's first change or offer, and on nothing else: 400 when the bytes are not one that says this instance's key is how the device connects |
  | `GET /v1/publications` | | `PublicationList`: the start `epoch` and every `PublicationEntry` this instance hosts |
  | `POST /v1/publish` | `PublishEndpoint` | the `Publication`, unavailable when the endpoint does not answer yet; 400 `relative_endpoint`; 409 `live_publisher` while one is live |
  | `POST /v1/withdraw` | `PublicationId` | withdraws a publication this instance published, again harmlessly; 403 `denied` once another publisher has taken it over; 404 when the authority has no such publication |
  | `POST /v1/audience` | `SetAudience` | the live `Publication`, its audience replaced in place; 403 `denied` once another publisher has taken it over; 404 `unknown_publication` when the authority has no such publication; 410 `withdrawn` |
  | `GET /v1/trusted` | | the Trusted Group, as `TrustedMember`s |
  | `POST /v1/trusted` | `TrustedInstance` | adds or replaces a member |
  | `POST /v1/trusted/remove` | `Untrust` | also takes out the `authorized_keys` line that approving its reply added; 404 `not_member` when there is neither; 503 `line_stays` when it is no longer trusted but the line can't be taken out |
  | `POST /v1/invites` | `MakeInvite` | the `Invite`, whose `link` is the message (see [Joining by an invite](#joining-by-an-invite)) |
  | `POST /v1/invites/open` | `OpenInvite` | this machine's `Reply`, with its `link` and `check` number; trusts nobody |
  | `POST /v1/invites/confirm` | `ConfirmInvite` | the inviting `TrustedMember`, now trusted with its route; 409 `check_mismatch` |
  | `POST /v1/replies/read` | `ReadReply` | what a `Reply` to an invite made here says, with the `check` number; changes nothing; 404 `unknown_invite` |
  | `POST /v1/replies/approve` | `ApproveReply` | the `TrustedMember`, trusted and with its line, or neither; 409 `check_mismatch` |
  | `GET /v1/bindings` | | this machine's `BindingEntry`s |
  | `GET /v1/diagnostics` | | `Diagnostics`, with each member's `PeerStatus` |
  | `GET /v1/callers/<client socket>` | | `Caller` behind one open connection to a published endpoint (see [Who is calling](#who-is-calling)); 404 `unknown_caller` otherwise |
  | `GET /v1/events` | | a JSON Lines or CBOR sequence of `Event`s: the current state, then each change (see [Events](#events)) |

- **`config.toml`** (read at start) lists `[[publication]]`s, each with an
  optional `scope` (default `tender/<fingerprint>`), `name`, `label`,
  `display`, `endpoint` (an absolute path) and optional `audience`, and `[[grant]]`s letting
  another instance's key publish into this one under a `scope`, for the
  Trusted Group. Grants no longer configured are revoked at start.
- **`trusted.toml`** holds the Trusted Group as `[[instance]]`s with `key`,
  `name` and an optional `route`. The daemon rewrites it when the group
  changes through the control API.

A `PublicationEntry` of this instance's own gives `requested_audience`, the
audience asked for, beside the publication's `audience`, the part of it the
Trusted Group admits now. It is left out when the request named none, which is
the whole group. A Tender from before `/v1/audience` answers it 404 with no
code, and never lists `requested_audience`; a publisher there withdraws and
publishes again.

The daemon publishes a local socket as itself and never starts or stops the
service behind it. It probes the endpoint first: one that does not answer is
published unavailable, never announced as available. A connection that cannot
open the endpoint after a few tries over about half a second makes the
publication unavailable. A local socket cannot say when it answers again, so
the daemon probes an unavailable endpoint from the moment it becomes
unavailable, backing off from 100 ms to eight seconds, and publishes again, at
a new generation, once it answers. Nothing is probed while every own
publication is live. A publication taken over by another publisher, or
withdrawn, is no longer the daemon's.
Shutting down leaves its publications unavailable. The next start publishes
the `config.toml` entries again and withdraws every other publication this
instance made, including all from the control API, which do not persist; the
new `epoch` in the listing tells their publisher to publish them again.

```toml
# config.toml
[[publication]]
name = "cleat"
label = "cleat"
display = "Desktop cleat"
endpoint = "/run/user/1000/cleat/default/socket"

[[grant]]
grantee = "<helper fingerprint>"
scope = "vessel/7"
```

### Who is calling

A published service can ask who is behind a connection. Tender adds nothing
to the stream: no header, no framing. The service receives exactly the bytes
the caller sent.

- On Unix the daemon opens each connection to a published endpoint from a
  client socket of its own, `runtime/c/<16 hex digits>`, one per connection.
  The service reads that path with `getpeername` and asks
  `GET /v1/callers/<client socket>`. `api::caller_path` builds the request
  path: the socket's path follows `/v1/callers`, with each byte outside
  `[A-Za-z0-9._~/-]` written `%XX`.
- The answer is an `api::Caller`: `instance`, the calling instance's
  fingerprint, authenticated end to end; `via`, the relay that delivered it,
  if any; `publication`, the identity it connected to; and `protection`, how
  the connection is protected from this instance's end (see
  [How a connection is protected](#how-a-connection-is-protected)).
- It answers only while the connection is open. A closed connection, or a
  path that was never one, is 404 `unknown_caller`, never a guess. The
  daemon's own probes of the endpoint come from no named socket.
- A local client of this instance's own publication reaches the socket
  through its Binding's link, without the daemon, so there is no caller to
  ask about.
- **A service that needs its callers named** says so as it is published, with
  `needs_caller` in `PublishEndpoint`; flotillad and drydockd do. Tender then
  refuses each connection it can't name the caller of, rather than carry it
  with no record. The publication is unavailable, and its `unnamed` says why:
  `no_room` (the runtime directory's path is too long for a client socket) or
  `platform` (Windows). Every `BindingEntry` of it carries the same, and
  `tender-client` gives it as `Reason::Unnamed`, whose words say what to do.
  A service that doesn't say so is connected to all the same, with no caller
  recorded. `tender publish` and `config.toml` don't say so.
- Tender checks the length of its runtime directory as it starts, and logs a
  warning when its client sockets or the longest Bindings don't fit: a client
  socket needs a runtime directory of at most 84 bytes.
- **Versions mix.** Both fields are optional, and older builds pass over them.
  A service older than `needs_caller` is carried as before. A Tender older than
  it still connects without a record where it can't name a caller, whatever
  the service asks. A client, or a client's Tender, older than `unnamed` is
  refused too, and reads only that the publication is unavailable.
- The caller is the calling instance. Tender knows nothing of a person or
  crew acting through it.
- Windows: Unix only for now. A named pipe's server learns only its client's
  process (`GetNamedPipeClientProcessId`), and that is the daemon for every
  connection; a pipe client has no name of its own to look up. The route is
  there and answers 404, and a service that needs its callers named is refused
  to everyone, this instance's own Binding of it included, which Tender carries
  there.

### How a connection is protected

A `BindingEntry` that is available, a `Caller` and each connection that
`tender-client` opens carry a `protection::Protection`. It gives
facts, never a score:

- **`path`**: the links between the two instances, nearest first, each with
  its `carrier` (`local`, a socket on this machine; `ssh`; others later) and
  its `protection`: whether the carrier encrypts it, and what it accepted the
  far machine by (the route's `pinned` host key, or this account's
  `ssh_config`). An empty path is this instance's own publication.
- **`source`** on each link: `observed`, a link of this instance's own;
  `told`, `by` the relay whose routes named it; or `not_known`.
- **`end_to_end`**: whether the two ends encrypt the stream themselves, so that
  nobody between them can read it: `true` on a connection that is
  [encrypted from end to end](#encrypted-from-end-to-end), and `false` over SSH,
  where a relay reads what it passes on.
- **`readers`**: the relays between them, which can read the stream, and
  whether there are `others`.

What is absent is not known, and is neither safe nor unsafe:

- An instance sees its own links alone, so every link past the first has no
  carrier and no protection.
- It sees what carries a link only where it dialed it. A link the other end
  dialed arrives at the peer socket, whether a local client or SSH's `tender
  bridge` connected there.
- A `Caller` through a relay has a second link that is `not_known`: the relay
  does not say how the caller reached it.
- A Tender older than the field sends none.

`tender bindings` prints the same facts as each Binding's last column.

### Events

`GET /v1/events` is one long-lived stream of `api::Event`s, as JSON Lines
(`application/jsonl`, the default) or a CBOR sequence
(`application/cbor-seq`), as `Accept` asks. It ends when the daemon stops.

- **Current state first:** `epoch`; a `peer` for each Trusted Group member;
  a `publication` for each publication this instance hosts; a `binding` for
  each of this machine's Bindings; then `current`.
- **Then each change,** as the same events: a member's `PeerStatus` changes
  (it is reachable while `following`), or it is `peer_removed`; a hosted
  publication is published, unavailable, withdrawn, taken over at a new
  generation, or `publication_removed` once forgotten; a Binding appears,
  changes state or is `binding_removed` after its grace.
- The feed reads the daemon's state again when the authority or the Bindings
  change, and sends what differs. Changes in quick succession may arrive as
  one; the latest state of each thing always arrives.
- A daemon that starts again has a new `epoch` and has withdrawn every API
  publication, so a client that reconnects and sees a new epoch publishes
  again.
- Liveness is the links': a member goes unreachable when its link closes,
  such as on SSH keepalive. The feed adds no heartbeat and may stay quiet for
  a long time, so a client must not set a read timeout on it.

### Eager Bindings

The daemon follows the publication list of every Trusted Group member it
has a route to, and keeps a Binding for every publication that admits this
instance, its own included, for as long as the publication exists. Nothing
asks for a Binding, and binding never starts anything on either side.

- **Where.** A Binding's Local Endpoint is
  `tender_types::paths::binding_path(runtime, id)`: `runtime/b/<scope>,<name>`
  with every byte outside `[a-z0-9._-]` written `%XX`, or `~` and a hash
  when that would pass the 103-byte socket-path limit. On Windows it is the
  pipe `<runtime>\b\<scope>,<name>`, hashed past a pipe name's 256
  characters. Clients compute it; `tender path` prints it and
  `GET /v1/bindings` lists it.
- **Own publications.** When this instance publishes the identity from a
  local socket, the Binding is a symbolic link to that socket, with nothing
  in between, so it has exactly the socket's own access control; the
  publisher is this account. When the publication is withdrawn or taken over,
  the link gives way to a listener. A pipe cannot be linked to another, so on
  Windows the Binding's own pipe carries each connection straight to the
  published endpoint, without the authority, and admits this account alone.
  Other publications hosted here, such as a granted helper's, are
  served through this instance's authority.
- **Others.** A listener at the path opens each connection's stream into the
  publisher as it arrives. While the publication is unavailable, withdrawn or
  revoked, connections are closed at once with no bytes; nothing is injected
  into the application's stream.
- **Links and routes.** A member's configured `route` is what this instance
  dials: with `route.socket` alone it is on this machine; with `route.ssh` the
  daemon runs `tender bridge` on the member's machine over SSH, which finds the
  peer socket there itself (see [Over SSH](#over-ssh)). Either way the daemon holds a link
  there (see [Links and routes](#links-and-routes)), restored with backoff
  through a fresh SSH route. A member is followed over whatever route the
  links have learned to it: a link either end dialed, or a next hop that
  relays, so a member with no configured route, such as a laptop that only
  dials out, is followed over its own link. While no route leads to a member
  it shows `no_route` (or why its configured link fails), and its Bindings
  report `RouteUnavailable`. `GET /v1/diagnostics` lists each learned route
  as a `RouteStatus`: next hop, hops and fallbacks.
- **Which carrier.** One identity may be published by several instances, as
  when a vessel moves host; each viewer chooses for itself. A Binding takes
  this instance's own copy while it is live, else keeps its current carrier
  while that copy is live, else moves to another live copy, keeping its Local
  Endpoint. Streams already open stay on the old route. A
  `tender/<fingerprint>` publication is followed from that instance alone,
  never from another instance that lists it.
- **Ending.** A Binding whose identity is withdrawn everywhere, or that no
  member offers any more (`Revoked`), closes connections for a grace period,
  `binding_grace_seconds` in `config.toml` (a minute by default, which covers
  a move), and is then removed. Publishing the identity again brings it back
  at the same computed path.
- Bindings belong to a running daemon: it clears `runtime/b` at start. A
  pipe ends with the daemon that made it.

### Keeping it running

`tender service install` has the system keep this account's daemon running:

| System | What it sets up | Ends by itself |
|---|---|---|
| Linux | `tender.service`, a systemd user unit, enabled | started again after a failure |
| macOS | `~/Library/LaunchAgents/work.flotilla.tender.plist`, logging to `~/Library/Logs/work.flotilla.tender.log` | started again |
| Windows | the task `Tender-<sid>`, at logon, with no window | started again within a minute |

It runs the `tender` on PATH, such as an installer's launcher, or the one
`--tender` names. Run it from a login shell: the service gets that shell's
`PATH` (not on Windows), `TENDER_ROOT` and the XDG directories Tender reads,
and nothing else of it. A Windows task can hold no variables, so there
`TENDER_ROOT` must be set for the account (`setx`), not for one shell.
If the service starts and Tender still does not answer, its log says why:
`journalctl --user -u tender` or the file above.
Installing again picks up a changed path or environment; an unchanged service
is left running.

`tender service status` says whether it is installed and running, and the
binary it runs. `tender service uninstall` stops and removes it, and keeps
Tender's identity and trust.

It changes only what it wrote itself. A `tender.service` written by hand, the
one flotilla's `fleet-install` keeps, or Tender.app's agent is described, and
the command stops there. A systemd user unit stops when the account's last
session ends, unless `loginctl enable-linger` is on for it.

The work is `rigging-service`'s, which any daemon can use.

### The `tender` command

`tender serve` runs the daemon; the other commands are clients of its control
API, found through the runtime directory exactly as the daemon finds it.
`--json` prints JSON for scripts.

```text
tender identity | publications | bindings | diagnostics
tender publish <scope> <name> --label L --endpoint SOCKET [--display D] [--audience FP]...
                                               # SOCKET relative to this shell's directory,
                                               # or on Windows a pipe name
tender withdraw <scope> <name>
tender path <scope> <name>                     # computed, no daemon needed; warns if too long
tender trust list | add <key> [ROUTE] | remove <fingerprint>
                                               # ROUTE: --socket S on this machine, or
                                               # --ssh DEST [--remote-tender CMD]
                                               # [--ssh-key FILE --ssh-host-key KEY]
tender invite <address> [--name N] [--host-key KEY] [--part NAME=TEXT]...
tender join <invite> [--name N] [--part NAME=TEXT]... | --check NUMBER
tender approve <reply> [--check NUMBER] [--tender PATH]
tender trust pair <ssh-destination> [--return DEST] [--expect-fingerprint FP] [--remote-tender CMD]
tender service install [--tender PATH] | uninstall | status
tender authorized-key <public key> [--name WHOSE] [--tender PATH]
tender bridge                                  # run by SSH, never by hand
```

`tender trust pair` pairs the two instances over a working SSH destination,
so each trusts the other's key and follows the other. It first asks the far
side for its identity and shows its fingerprint, which a person confirms at
the prompt or a script names with `--expect-fingerprint`; nothing is trusted
on either side before that. It then runs `tender trust accept <own key>`
there and trusts the far key, dialing it at the destination it paired with.
The destination need only be reachable one way: both follow each other over
the link this side holds. `--return DEST` also gives the far side a route
to dial back. SSH carries the exchange; each side's trust is the other's key.
The far side runs `tender` through a POSIX shell, as a Unix host's login
shell is. From Windows each exchange is its own `ssh`, since OpenSSH for
Windows keeps no master.

### Joining by an invite

A machine joins with one message each way and no login to the other side. One
person has a machine in the fabric; the other has the machine that joins, with
`tender serve` running.

```text
in the fabric     $ tender invite home.example          prints tender://invite/1/…
                                                        → send it
the new machine   $ tender join tender://invite/1/…     prints tender://reply/1/… and a check number
                                                        ← send the reply back
in the fabric     $ tender approve tender://reply/1/…   shows whose machine it says it is, its
                                                        fingerprint and the check number
```

The two people then compare the check number by voice or in person, and each
answers `y`. On the inviting side that trusts the new machine and adds its line
to `~/.ssh/authorized_keys`. On the new machine it trusts the inviting one, with
its route. It keeps dialing, so it connects whichever answers first.
`tender join --check NUMBER` finishes later, or from a script, and
`tender approve --check NUMBER` approves without asking.

**What the messages hold.** Each is a link over one CBOR map in base64url, some
300 characters long. If a chat wrapped it, put it in quotes.

| | Invite | Reply |
|---|---|---|
| Name | what the inviting machine is called | whose machine it says it is |
| Tender key | the inviting machine's | the new machine's |
| SSH | `user@host:port` and its host key | the new machine's public key, for these routes alone |
| Ties them | | the invite's SHA-256, and 16 random bytes |
| `parts` | a caller's own | a caller's own |

Neither holds a secret, so a leaked one gives nothing away. Neither proves
anything either: whoever carries them can alter them. A message from another
version of the format is refused by that name.

**The check number** is what shows that nobody did. It is 24 digits of a SHA-256
over every byte of both messages, so over all four keys. Each machine works it
out from the message it made itself and the one it was given.

- **An altered invite** leads the new machine to somebody else's. Its person
  notices because the numbers differ, or because the reply is refused as an
  answer to no invite made there. Until they say the numbers match, the new
  machine trusts nobody and dials nobody.
- **An altered reply, or a stranger's reply to a leaked invite,** shows the
  approver another number than the one the new machine's person reads out.
- **Finding a different key that shows the same number** takes some 2^80
  hashes. The random bytes are made after the invite is opened, so nobody can
  look for a matching pair of messages ahead, which would be far cheaper.
- It only works if the number does not travel the way the messages did.
  Someone who can alter the messages in a chat can alter a number there too.

**Approving is both or neither.** The line goes in first, and is taken out, or
what it replaced put back, if trusting fails. Approving again changes nothing.
If the machine stops between the two, the line alone lets its key reach a Tender
that refuses it, and approving again finishes.

**Removing.** `tender trust remove <fingerprint>` undoes both and closes what
the machine has open. The line ends in `tender:<fingerprint>@<start of this
instance's own>`, which is how it is found. Lines without that are left alone.

**A caller's own part.** `--part NAME=TEXT`, or `parts` in the API, carries what a
program built on Tender needs, such as which fleet the invite is for: printable
text, under a name of `a-z` and `-`. Tender covers it with the check number but
never reads it, and only says that it is there. A program that shows it must keep
it apart from the check number, as its sender could write another one in it. For
the same reason a machine's name has at most 12 digits. A whole message is at most
8 KiB.

**Already trusted.** Confirming an invite gives the inviting machine the invite's
route in place of one it had. Approving a reply keeps the route the new machine had.

The daemon finds `authorized_keys` through `HOME`, and by default names this
account and the host key in `/etc/ssh`. `state/joining.json` keeps the
messages, and `state/ssh_key` is the key a machine joins with. The
new machine needs `ssh-keygen`. Windows can join, but not yet invite.

### Over SSH

There is one way to reach a member over SSH. The dialing daemon runs `ssh DEST
tender bridge`, and that one command carries every stream: it greets with
`tender-bridge/1`, then serves HTTP/2 over its stdio, where each `CONNECT` is
one connection to that account's peer socket. It finds the socket through the
runtime directory, takes no argument, and reads none of what it carries.
Reaching the peer socket is not trust: every stream is still Tender's own
signed handshake, and an instance outside the Trusted Group gets nowhere.

An ordinary login runs the command. A key that can only open Tender has it
forced, whatever is asked for. The dialing side cannot tell which, and has no
setting for it.

**A key that can only open Tender.** Approving a reply adds the line for one (see
[Joining by an invite](#joining-by-an-invite)). By hand, on the machine to be
reached and as the account its Tender runs as, `tender authorized-key` prints the
line for `~/.ssh/authorized_keys`. It changes no file:

```text
$ tender authorized-key "$(cat ada.pub)" --name "Ada's Mac"
restrict,command="/home/fleet/.local/bin/tender bridge" ssh-ed25519 AAAA… Ada's Mac
```

sshd then refuses that key a shell, any other command, `scp`, `sftp`, a
terminal, and TCP, socket, agent and X11 forwarding. The line names the
`tender` on PATH, such as an installer's launcher, so it outlives an upgrade;
`--tender` names another. With `TENDER_ROOT` set, the line carries it.

sshd reads the line only as a connection starts. Removing it refuses the next
connection and leaves one already open. `tender trust remove <fingerprint>` on
the same machine closes that at once, and takes out a line that approving a reply
added. A line added by hand has to be taken out too.

**A route's own key.** `--ssh-key` and `--ssh-host-key` make a route depend on
nothing in the person's ssh_config, agent or known hosts. Its destination is
then `user@host` or `user@host:port`. Without them it is an ssh_config
destination, as before. To join a machine by hand rather than by an invite, with
no login on the far side:

```sh
# On the joining machine: its two public keys go to the far side.
ssh-keygen -t ed25519 -N '' -f ~/.ssh/tender && cat ~/.ssh/tender.pub
tender identity
# On the far side, as Tender's account.
tender authorized-key 'ssh-ed25519 AAAA…' --name "Ada's Mac" >> ~/.ssh/authorized_keys
tender trust add <joining key> --name ada
tender identity; cat /etc/ssh/ssh_host_ed25519_key.pub
# On the joining machine again.
tender trust add <far key> --name fleet --ssh fleet@b0.example \
    --ssh-key ~/.ssh/tender --ssh-host-key 'ssh-ed25519 AAAA…'
```

**What the far shell runs.** Without `--remote-tender` it is `tender` on the
account's PATH, or in `~/.local/bin`, since a command over SSH does not get a
login shell's PATH. `tender trust pair --remote-tender` keeps the command in the route.

**Losing it.** `ssh` probes a silent connection every 15 seconds and gives up
after about a minute; the link then closes and is dialed afresh. The far
command ends with its connection. If the network goes without a word, it
leaves within two minutes by its own probe, though sshd may keep the
connection itself for longer.

**An older far side.** A Tender without `bridge` is still reached by the
forward it expects, when its route has the far socket, as `tender trust pair`
records. The daemon logs that it did so. This is for one roll
([#5377](https://github.com/flotilla-org/flotilla/issues/5377) removes it).

Cleat needs no layout from Tender: `cleat attach --socket "$(tender path vessel/<id> cleat/default)"`.

## The protocol

What one instance says to another is in `tender-protocol`: how each proves its
key, the requests, the answers and refusals, and how they are framed. The daemon
brings the streams, the clock, random numbers and the key file. A message must
go on reading as it did, since a fleet's daemons are never all of one age:
`tender-protocol/tests/recorded.rs` holds the bytes to what they were.

### Encrypted from end to end

SSH protects what passes between two machines. A hub between them has nothing
like it, so over such a way the two instances encrypt everything themselves, the
service asked for included, and whoever runs it can neither read nor change it.
`tender-tunnel` is both ends:

- **TLS 1.3 with the two Tender keys,** as raw public keys (RFC 7250): no
  certificates, and no TLS older. The caller takes only the key it expects.
  The machine learns the caller's.
- **The greeting still runs in each stream,** so a service learns which device
  calls. Its key must be the one that encrypts the connection: otherwise that
  one could be reading another's stream as it passes it on. Whether the key is
  trusted stays the authority's to say, and refusals read as they do elsewhere.
  Until it is, a connection has 64 KiB in flight, 16 streams and 10 seconds.
- **Many streams share the connection,** as HTTP/2 `CONNECT`s with a window
  each. Losing it ends them all at once, with the reason, and the next dial
  makes another.
- **Nothing less is taken.** Neither end accepts an unencrypted connection in
  its place, and no setting allows one.

`Tunnel` is a `Dial` over another, and `Server::serve_tunnel` takes what it
sends. An app with no Tender beside it uses `tender-client`'s `Machine::encrypted`.
In a browser it isn't built yet. No route uses it yet: that comes with the hub
(flotilla-org/rigging#123).

It uses one key for TLS and for the greeting. Each signs bytes that the other
never does: TLS 1.3's start with 64 spaces (RFC 8446, section 4.4.3), and the
greeting's with `tender-ssh-v1` or `caller`.

## SSH adapter

`ssh::Server` hosts the slice-1 publication authority behind a private Unix
listener inside a required mode-0700 parent directory, or on Windows a pipe
only this account opens. `Server::publish_endpoint` publishes an existing Local Endpoint and pumps
ordinary application bytes; it never starts or cleans the application's daemon.
`Server::open(socket, private_state_directory, clock)` owns a durable authority:
it loads or creates `identity`, locks `authority.lock`, and loads the versioned
`authority.json`. The state directory must exist with mode 0700. `Server::bind`
remains the explicit ephemeral adapter/test constructor. Host-side grants,
browse/connect policy and the Trusted Group are controls on `server.policy`;
they return errors if durable policy cannot be saved.

`ssh::Identity::load_or_create` persists a separate Ed25519 instance key with
mode 0600, atomically installing a complete synced file without replacement. Existing readable-by-group keys are refused. Enrolment supplies the remote key's SHA-256 fingerprint out of band.
SSH host authentication is additional transport authentication, not that pin.
The bounded, version-labelled handshake proves possession of both instance
keys with fresh challenges. Every channel authenticates before processing a
control request; callers cannot send a Session identity assertion to the host.

`ssh::SshDial::start(target, tender)` is a dialer over SSH, the same on every
platform: a `rigging_ssh::RemoteCommand` running `tender bridge`, with
`bridge::Bridge` over its stdio. The `rigging_ssh::Target` uses ordinary SSH
account and ProxyJump configuration, or a pinned host key and identity.
Dropping it closes that SSH connection and every stream on it.

`ssh::SshTender` implements `Tender` over any `Dial`
(`SshTender::with_dial`). A dialer opens one fresh byte stream toward a named
instance; it only carries bytes, so the handshake still authenticates whatever
answers. `LocalDial` dials one Local Endpoint, such as a daemon's peer socket. Supply only the
caller identities this client may use, and the pinned host fingerprint. Control records
are capped at 64 KiB and the server admits at most 256 live channels; after an authorized Open response each connection becomes
a raw bidirectional stream. Each accepted Binding connection authenticates and
checks host authority anew. HTTP/2 over one SSH channel provides multiplexing and
flow control; local byte pumps use bounded buffers and preserve directional EOF.
No control/error bytes enter an ordinary bound application connection.
A publisher receives each stream as an `Incoming`, with the caller and any
relay as the host authenticated them; a remote publisher's `Accept` answer
carries both before the raw bytes.

`bind` creates one private, user-only Unix socket, or pipe, per caller and publication
identity. It stays bound for the adapter's lifetime,
including while the publication is unavailable, withdrawn or revoked, and then
closes fresh connections promptly. Expiry permits established streams to
finish; explicit revocation closes streams at the host. Returned addresses
belong to this adapter's lifetime.
The hosting runtime persists policy and identity, never routes or streams.
Consumer restart-persistent binding configuration remains the hosting
application's responsibility.

After SSH loss, retained browse/watch metadata becomes Unavailable rather than
Withdrawn. Watch retries its control subscription with backoff from 100 ms to
eight seconds, and at once when `replace_route` supplies a restored route;
fresh connects use that route. Existing application
streams are never migrated or replayed. A remote publisher holds a separate
registration control channel: transient Accept failures retry with backoff from
100 ms to eight seconds while that lease is healthy, but losing it reserves the identity and closes its Published
receiver. The owner explicitly publishes again to obtain the new generation's
Lease; an automatic republish would silently stale the caller's existing Lease.
Every connection to a Binding checks admission at the host as it opens. Endpoint-open failure marks the publication Unavailable and closes its
streams; it does not manage the application process. The host's
publication authority and the route are separate, so a consumer SSH outage does
not withdraw a healthy host-side publication.

A session naming a relay in `Session::via` dials that relay, pins it with the
caller's own handshake, and asks it to carry the stream to the pinned host.
The relay admits callers holding connect authority in its own policy, then
authenticates to the next instance as itself. A server relays along the routes
its links learn; `Server::route_relays` may supply the hosting application's
own `Router` instead, which names each next hop and dials it. Routes are never
stored. A single-path `LocalDial` cannot reach a distinct relay, so relayed
sessions need a dialer that resolves instances, such as `links::Links`.

The host accepts only a relay it trusts (`trust_intermediary`), records it as
the session's `via` from the relay's own handshake, and then authenticates the
caller end to end over the splice. In a chain the host sees only the relay that
delivered the caller; trusting an earlier relay is not enough. A chain is
bounded at eight hops, so a routing loop fails as Unavailable. Refusals reach
the caller unchanged, while a hop that stalls surfaces as the caller's own
Deadline. Like a direct connect, an open relayed stream has no idle bound and
holds a channel permit until either side closes; idle policy belongs to the
hosting application. Relays see plaintext: each link's transport, such as SSH,
provides confidentiality.

Container outward publication is slice 3. Flotilla resource consumption is a
later slice. Cleat reaches a Tender Binding only
through its connect-only `packets --socket` and `attach --socket` clients
([flotilla-org/cleat#303](https://github.com/flotilla-org/cleat/pull/303)). Its
other commands select a daemon by runtime layout and may start one, so they
cannot target an arbitrary socket. `ci/tender/README.md` describes the real-SSH proof.

## Links and routes

`links::Links` (`Server::links`) holds an instance's links and the routes
learned over them, as flotilla's peer layer does with its peer connections and
`RouteState`. The contract suite in `tests/link_contracts.rs` states each rule
over the in-memory transport (`Server::in_process` and `Server::dialer`) and
over Unix sockets.

- **A link is symmetric.** `Links::connect` dials an instance, which admits
  only a caller it lets connect, and holds the stream as the link's control
  stream (`Request::Link`); a link never runs through a relay. Once up, either
  end opens streams to the other over it, whoever dialed: `Links` is a `Dial`.
  The dialer opens a stream as it opened the link; the end that accepted sends
  `Open(token)` on the link, and the dialer opens a fresh stream to it,
  authenticates, and hands it over as `Request::Adopt(token)`, then serves it
  as its own listener's; one it cannot open it answers with `Refused(token)`,
  so the open fails at once. Every stream still authenticates end to end and keeps
  its own channel and flow control. A stream opened over a link ends when the
  link closes, as an SSH session's channels end with it.
- **Routes are learned from live links.** Each end sends the other, on the
  link, its whole table of the instances it reaches and the path to each
  (`Routes`; only the latest is written to a slow peer); a new table
  replaces the last, so leaving one out withdraws it,
  and a link that closes withdraws everything learned over it. A path that
  passes back through the receiver, or would run past eight hops, is not a
  route; a malformed table closes the link. For each instance the primary
  route is the shortest path, ties keeping the current next hop; every other
  next hop is a fallback, and takes over when the primary's link goes. Each
  peer is told the best path that does not pass through it. An instance with
  no route is unavailable: nothing is guessed or configured.
- **Following and connecting** use `Links::route`: a direct link, or the
  primary next hop as `Session::via`. Relay authentication is unchanged: the
  relay needs the caller to hold connect authority, and the host accepts only
  a relay it trusts (`trust_intermediary`, `set_intermediaries`).
- A `Routes` table is one control frame, so it is bounded at 64 KiB: some
  hundreds of instances. A table past that closes the link, logged as a warning.

## Hosting clocks and storage

Inject `runtime::Clock` into `MemoryTender::hosted` or `Server::open`. Ticks are
milliseconds within the clock's opaque epoch; a grant is invalid at
`expires_at <= current_tick`. Sample the injected clock to issue a deadline,
using checked addition for the desired lifetime. `Clock::read` is fallible;
a clock error refuses work and closes streams without poisoning the authority
lock. Restore the clock and reopen the host to resume. Every publish, connect and
Binding open samples the clock under the authority lock, without publisher or
operator activity. Browse/watch also observe expiry, and the socket server
wakes at the earliest deadline, a publication's expiry or the end of a
withdrawn one's retention, so watchers and the publisher's lease hear of it
without any activity. A manually ticked authority has no deadline;
`advance_to` tells them itself. Mere expiry retires the identity and refuses new work while established
streams finish. Explicit revocation closes even streams grandfathered by expiry.

On Linux use `runtime::BootClock::new()`: its boot ID and `CLOCK_BOOTTIME` ticks
survive process restarts and include suspend time. Reboot changes the epoch and
expires prior grants. On other platforms inject an equivalent boot-scoped clock,
or use `ProcessClock` with conservative expiry of all prior grants on restart.
Epoch mismatch or clock regression fails closed, never rebases deadlines into a
fresh lifetime.

The record holds the tick of the last save, not of the last sample: a call that
finds nothing changed but the time saves nothing. A restart therefore checks the
clock against the last save alone. That is enough because neither clock goes back
within an epoch: `CLOCK_BOOTTIME` does not within a boot, and `ProcessClock`
takes a new epoch at every start. A `Clock` that could go back would have to
change its epoch when it did.

`runtime::Store` has memory and atomic file adapters. File saves sync a private
temporary file, atomically replace the record, and sync the directory before
acknowledgment. One host owns each store; an advisory file lock rejects competing
processes. Storage failure refuses subsequent work and closes live streams;
operators must restore storage and reopen the authority. Unreadable, malformed,
unsupported-version, or identity-mismatched state is refused, never overwritten
as an empty authority.

The version-2 Tender-owned document stores host fingerprint, grants, capability
sets, intermediary trust, the Trusted Group, publication metadata keyed by scope
and name, requested audiences, expiry, reserved/withdrawn state and generations.
Available records are written as reserved Unavailable. No live route,
registration sender, stream or application-domain type is serialized. The
independent instance key stays in `identity`. The fixed
`tests/fixtures/authority-v1.json` and `authority-v2.json` are compatibility
contracts: future decoders must read both; add defaults/aliases when evolving
stored records rather than replacing a fixture. Version 1's numeric identities
load as scope and name, keeping each name's latest record at the highest
generation any reached; its replacement assignments are dropped, since a grant
for the scope now admits a takeover. Slice 2 stored only the key, whose format
is unchanged; an absent policy document bootstraps empty, default-deny policy.
