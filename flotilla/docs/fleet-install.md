# Fleet installation and macOS privacy

A host follows a release channel: `fleet-install follow <channel>` runs as its
own user service and installs each generation the channel moves to (see
[Release channels](#release-channels)). `scripts/fleet-install channel <channel>`
installs what a channel names once, and `scripts/fleet-install <generation>`
installs a named generation by hand, from the source the follower's configuration
names: Forgejo with the configured fleet reader credential, or the release store or
directory of `source_url` or `source_dir`. `--from DIR` wins over it.
`scripts/fleet-install rollback` restores the previous verified generation and confirms its daemon's health as an install does; a daemon that
fails the confirmation leaves the rollback in place and exits non-zero, naming
the refusal. `status` reports the current generation, what the followed channel
names, and each host's interface versions.

`scripts/setup-fleet-host` writes a new host's configuration first
([Setting up a fleet's host](host-setup.md)). On macOS, write `fleet = "<its fleet>"` at the top
of `~/.config/flotilla/daemon.toml` yourself. An install on a host whose `daemon.toml` names no
fleet is refused, naming the missing key, before any generation is switched.

## Release channels

A roll is one dispatch. A successful `fleet-candidates` run wakes raclette's
promote follower (`ci/fleet-candidates/lab-fleet-promote-follow`), which starts
the promotion chain; the chain's finalize commits channel `candidate`; the
canary runner probes that generation and, on a pass, commits channel `dev` to
the same generations (see [The canary stage](#the-canary-stage)); each host's
follower sees the `dev` commit and installs.

The channel file is the authority. `channels/<channel>.json` on the `main`
branch of `lab/fleet-channels` on the lab Forgejo names, for each platform, one
generation and the sha256 of its `generation.json`:

```json
{
  "schema": 1,
  "channel": "dev",
  "sequence": 1002,
  "flotilla": "<full commit>",
  "generations": {
    "linux-x86_64":   {"generation": "<generation>", "manifest_sha256": "<sha256 of that generation.json>"},
    "darwin-aarch64": {"generation": "<generation>", "manifest_sha256": "<sha256>"}
  }
}
```

The manifest digest pins the exact `generation.json`; everything below it is
verified as for a named install (archive digests, the Darwin Developer ID
signature, data validation, health, and the commit descending from live).
`sequence` only rises: a host records the channel and the sequence it last acted
on in `~/.local/opt/flotilla-fleet/channel.json`, and refuses a lower one.
Moving a channel needs push permission on `lab/fleet-channels`; there is no
signing key. Keep the file at `schema: 1` and the `__activate` handoff unchanged
across installer generations: an installer of any generation reads both.

`fleet-install channel <channel>` reads the channel, installs the generation it
names for this platform, and from then on writes and starts the follower beside
flotillad and Tender on every activation. When that generation is already
current, it records the channel and starts the follower without reinstalling:
flotillad and Tender keep running.

### The follower

`fleet-install follow <channel>` runs as `fleet-follow.service` (a systemd user
unit) on Linux and the `work.flotilla.fleet-follow` launch agent on macOS,
independent of flotillad. Both run `current/install.sh`, so after an install the
follower continues as the new generation's installer. It:

1. subscribes to the ntfy topic `fleet-channels` (`/fleet-channels/json`, with
   `?since=<last message id>` once it has seen one);
2. reads the channel file with a conditional GET on the Forgejo raw-file API;
3. when this platform's generation differs from current and the sequence is
   newer, runs the install path, then posts the result to the ntfy topic
   `fleet-status`: `HEALTHY`, with any [`ATTENTION` lines](#host-refusal-and-startup-confirmation) of the
   install, or `UNHEALTHY` with the tail of the install log;
4. waits for the next message, and reads the channel again on each one.

A dropped stream ends the process and its service manager reconnects it after
a few seconds; every connect reads the channel again. There is no timer and no
fixed poll. A failed install is not retried until the channel moves: the
sequence is recorded once the install has succeeded or failed. One stopped by a
signal before it switched has done neither, so the next message or restart starts
it again. While the hold file exists the follower reads nothing and installs
nothing. A hold placed during a step stops that step too: the follower reads the
file again after [a canary](#the-canary-stage), before it moves `to`, and after an
install's validation, before it activates the generation. It then says so in its
log, leaves the channel and the current generation as they are, and carries on
from there once released. Remove the file and restart the
follower (`systemctl --user restart fleet-follow.service`, or `launchctl
kickstart -k gui/$(id -u)/work.flotilla.fleet-follow`), or the next channel
message resumes it. An install run by hand ignores the hold. A manual install
while following restarts the follower so it runs the installer now current; the
follower does not move the host until the channel moves again.

Configuration is `~/.config/flotilla/fleet-follow.json` (override the path with
`FLEET_INSTALL_FOLLOW_CONFIG`), a JSON object whose keys all default:

| Key | Default |
| --- | --- |
| `ntfy_url` | `https://ntfy.lab.flotilla.work` |
| `ntfy_token_file` | `~/.config/flotilla/fleet-ntfy-token` (subscribes to `fleet-channels`, publishes to `fleet-status`) |
| `channels_topic` | `fleet-channels` |
| `status_topic` | `fleet-status` |
| `candidates_topic` | `fleet-candidates` (raclette's promote follower) |
| `channel_token_file` | `~/.config/flotilla/fleet-channel-token` (a Forgejo token that reads `lab/fleet-channels`) |
| `channel_repository` | `lab/fleet-channels` |
| `channel_ref` | `main` |
| `hold_file` | `~/.config/flotilla/fleet-follow.hold` |
| `canary` | absent; on the canary runner, an object (see [The canary stage](#the-canary-stage)) |
| `source_dir` | absent; a local directory to follow instead of Forgejo and ntfy (see below) |
| `source_url` | absent; a flotilla.work release store to follow instead of Forgejo and ntfy (see [Following flotilla.work](#following-flotilla-work)) |
| `source_token_file` | `~/.config/flotilla/fleet-relay-token` (the install's relay consumer token; read only with `source_url`) |
| `after_install` | absent; a command run after each healthy install by the follower |

Token files hold one token and have mode `0600`. ntfy is called with
`Authorization: Bearer <token>`; the channel is read from
`$FLEET_INSTALL_API_URL/repos/<channel_repository>/raw/channels/<channel>.json?ref=<channel_ref>`.

With `source_dir` set, the follower reads `<source_dir>/channels/<channel>.json`
and installs from `<source_dir>/packages/<generation>/` (laid out as `--from`
reads it), and needs no token. Whoever moves the channel file wakes it with SIGUSR1
(`systemctl --user kill --kill-who=main --signal=SIGUSR1 fleet-follow.service`);
it also reads the channel each time it starts, so a move while it was down is not
missed. It appends its status to `$FLEET_ROOT/follow-status.log` instead of
posting to ntfy. `fleet-install
channel <name>` and `status` read the same directory. Tests and a lane without
Forgejo credentials follow this way; the staging lane follows Forgejo
([Staging lane](staging-lane.md)). An installer older than these keys
refuses the configuration. Before rolling such a host back below the generation
that introduced them, disable its follower (`systemctl --user disable --now
fleet-follow.service`): the older installer starts an enabled follower after it
installs, and that follower fails on every restart.

### Following flotilla.work

A host outside the lab follows a channel on flotilla.work. `source_url` is its
install on the relay, `https://api.flotilla.work/i/<install>` (printed by
`relay-admin channel follow <install> <channel>`), with the same layout as
`source_dir`: `<source_url>/channels/<channel>.json` and
`<source_url>/packages/<generation>/<file>`. Every request carries
`Authorization: Bearer <token>` from `source_token_file`; nothing reads Forgejo or
ntfy. That holds for a generation named by hand too, with `--offline --start` or `--canary`
as well: such a host needs no lab package token. `source_url` is HTTPS (plain HTTP only to
this host), and a configuration setting both `source_url` and `source_dir` is refused.

The wake is the install's relay stream, a websocket on `<source_url>/stream`
filtered to this channel's moves (`source=release`, `subject_prefix=channel/<channel>`).
Each move of the channel is one event on every install that follows it; the
follower reads the channel again on each, exactly as on an ntfy message. It keeps
its stream cursor, with the `source_url` it belongs to, in
`$FLEET_ROOT/.follow-cursor`, and every connect reads the channel again. There is no
poll. Two clocks remain, each failing loudly: a request to the store fails after
60 seconds without data, and while the stream is quiet the follower sends `ping`
every 30 seconds (the relay answers `pong` without waking the install's object),
treating 90 seconds of silence as a dropped stream. A dropped stream ends the
process and the service manager reconnects it, as with ntfy.

Status goes to the install's log (`POST <source_url>/status/<host>`), readable
by the install's consumers as `release` deliveries with subject `status/<host>`.

A token that is missing, revoked or another install's is reported as that:
`the relay refused the install token in <file> (revoked, wrong, or another
install's); nothing was read`. The stream is closed when the token is revoked, so
the follower stops, and each restart says the same until a valid token is in the
file. A channel the install does not follow reads as `not served to this install`,
never as an empty channel.

`lab-fleet-publish` (in `ci/fleet-candidates/`) moves a flotilla.work channel. It
runs only when someone runs it, never from the chain:

```sh
lab-fleet-publish --relay-url https://api.flotilla.work \
  --operator-token-file ~/.config/flotilla/relay/production-operator-token \
  --to stable [--from dev]
```

It reads the lab channel (`dev` by default) with the channel token, fetches each
platform's `generation.json` and archive with the package reader token and checks
them against the channel's pin and the manifest's digests, uploads them to the
release store in 32 MiB content-addressed chunks (skipping chunks already held),
then moves the flotilla.work channel to the same generations at the next sequence,
conditional on the sequence it replaces. It refuses to move a channel to an older
run. Running it again uploads only what is missing; when the channel already names
these generations it only notifies the followers again. It exits non-zero, naming
each, when an install could not be notified.

`after_install` runs after each `HEALTHY` follower install, with
`FLEET_GENERATION`, `FLEET_CHANNEL` and `FLEET_SEQUENCE` set. Its exit status and
output tail are appended to the status (`after-install passed:` or
`after-install FAILED:`); it never rolls the host back.

### Components

Each platform's `manifest.json` and its `generation.json` platform entry record
`components`: per component, the SHA-256 over its files' sorted
`path, sha256, size` lines, and the number of files. The components are
`flotilla` (flotilla, flotillad, flotilla-vessel and every sibling binary,
which must match), `tender`, `fearnought`, `cleat` (with libghostty-vt and its
terminfo), `drydock-agent`, `drydockd`, `drydock-host` (with the TypeScript host's tree),
`skills`, `codex-home`, `guest-tools`, `installer` (install.sh, the validator and
the canary) and `other`. A validator refuses a release whose recorded components
disagree with its files; one without them (any generation built before the
field) is computed from its `files`, so every generation can be compared.

An install compares the incoming release's components with the current one's:

- at staging, files of an unchanged component are hard links to the current
  release's, after each is hashed again and its mode matches; nothing is
  extracted twice into the store;
- at activation on Linux, an unchanged `tender` is left running
  (`systemctl --user start tender.service` instead of a restart), and so is
  drydockd when neither `drydockd` nor `drydock-host` changed;
- the activation prints `fleet-install: components changed: ...; unchanged: ...;
  skipped: ...` and both steps append a line to
  `~/.config/flotilla/fleet-components.log` (time, `stage` or `activate`, the two
  generations, then the shared, changed, unchanged and skipped lists). A rollback
  records the same comparison.

The archive is still downloaded whole: a generation is one artifact. flotillad
restarts on every install, since every build embeds its commit. Older installers
ignore the field, and this installer reads generations without it.

### The promote follower and the channel commit

On raclette, `lab-fleet-promote-follow` subscribes to `fleet-candidates`, fed by
a Forgejo `action_run_success` webhook on `lab/flotilla`. The message is only a
wake-up: on every connect and every message it lists recent successful
`workflow_dispatch` runs with its actions-read token, so a missed message costs
latency only. The newest successful `fleet-candidates.yml` run above every run
already handled starts its chain with the command it is given (`{run}` is the
run id); older ones are superseded. A run is handled once it has a promoted
record (`lab-fleet-promote --record-generation-file <records>/<run id>`) or a
start marker in the follower's state directory, so it starts at most once, even
if the start fails. Its `--hold-file` pauses it as the chain's hold does.

`lab-fleet-finalize-darwin --channel candidate --channel-repository <ssh url>
--channel-deploy-key <key> --channel-known-hosts <file>` commits the channel
file on success: the Linux entry is the promoted generation, the Darwin entry
the finalized one, and the sequence the committed one plus one. It pushes with a
deploy key that can push only to `lab/fleet-channels`. Finalizing the same
generations again commits nothing, and it refuses to move a channel to an older
run than the one it names.

### An older installer and a newer generation

Every follower runs the *installed* generation's `install.sh`, so an older
installer installs each newer generation. It checks what it can judge itself
with its own `generation_validation.py`: the generation manifest (and, on a
channel install, its pinned digest), the archive's size and digest, the
archive's member paths and links, and Darwin signatures. It then verifies the
unpacked payload (`release ROOT MANIFEST PLATFORM`) with the incoming
generation's own validator, once its own validator has matched that file
against the incoming `manifest.json` (`payload-file`). A new skill manifest
schema or payload path therefore installs without a hand crossing (#4862). The
archive digest already pins every byte the incoming validator reads, and the
incoming installer runs the activation anyway, so this trusts nothing more.

Keep `release` in every validator, with these arguments, as the activation
handoff (`__activate`) is kept. An installer predating #4862 still verifies the
payload with its own validator: to cross a payload change onto such a host, run
the incoming generation's own `install.sh`, or point `FLEET_GENERATION_VALIDATOR`
at the incoming validator.

## Sibling binaries

`flotilla` hands some commands to sibling binaries named `flotilla-<command>`
(#4249). It runs them only from its own directory, with symlinks resolved, and
only those on the allowlist compiled into it
(`crates/flotilla-client/src/sibling.rs`). Each generation ships every
allowlisted sibling whose crate has landed:

| Sibling | `flotilla` command | Status |
| --- | --- | --- |
| `flotilla-table` | `flotilla table` | shipped |
| `flotilla-mcp` | `flotilla mcp` | shipped |
| `flotilla-people` | `flotilla people` | shipped |
| `flotilla-tui` | `flotilla` with no subcommand, `flotilla view` (and the hidden `flotilla tui` the checks below run) | shipped |

The candidate build reads the allowlist from that file, builds the siblings with
the generation's build id, and refuses a bundle whose siblings differ from it.
`//flotilla:sibling-builds` checks in a pull request, on macOS, that each reports
that build.
They are verified like `flotilla`, and signed with it on macOS. On Linux they
sit in the generation directory, where the `current` symlink resolves; on macOS
they are copied beside `flotilla` into `tcc/bin/` (below). A rollback restores
the previous generation's siblings with it, and drops one it did not ship.

After activation and after `rollback`, fleet-install runs
`flotilla <command> --version` through the managed launcher for each sibling the
selected generation ships. The sibling must be found beside `flotilla` and pass
its build-id check (`FLOTILLA_PARENT_BUILD`), and report the generation's build.
A failure names the sibling and leaves the generation active; reinstall it.

Vessels and the crew image get `flotilla-table` and `flotilla-mcp` beside their
CLI through the `table` and `mcp` members of the guest tool composition
(`stdlib/guest-layers`), and never `flotilla-tui` or
`flotilla-people`: a person acts from a device of theirs.

The first generation carrying a sibling was a payload-boundary crossing: an
installed validator older than it refused `bin/flotilla-table` as an unexpected
path. That validator accepts any `bin/flotilla-<command>`, so later siblings
need no further crossing, and from #4862 on no payload change needs one (see
[An older installer and a newer generation](#an-older-installer-and-a-newer-generation)).

## Conversation commands

The candidate carries `bin/fearnought`, built from this tree's `fearnought/crates/fearnought`:
the commands that list, read and drive a crew's conversation from a shell on the host
([Fearnought's README](../../fearnought/README.md#reading-and-driving-a-conversation)).
Candidate production refuses a bundle without it, and a generation built before it shipped
still validates as a rollback target. No service runs it, and nothing checks its health.

`fleet-install` puts it on PATH beside `flotilla` while the selected generation ships it, and
takes it off again when an install or a rollback selects one that doesn't. The exception is an
older generation installed by name: that one's own installer runs the activation and doesn't know
the launcher, so `fearnought` then fails with "No such file or directory" until the next roll
forward. A `fearnought` of the user's own in the same directory is reported and left alone. A
launcher that can't be written or removed is only a warning: the install or rollback goes on.

## Tender daemon

Every fleet host runs one [Tender](../../rigging/crates/tender)
daemon per account, installed beside flotillad. The candidate carries `bin/tender`, built
from this tree's `rigging/crates/tender`; candidate production
refuses a bundle without it, while a generation built before it shipped still validates
as a rollback target. `fleet-install` runs it as its own service, under the same account
as flotillad: `tender.service` (a systemd user unit running `tender serve`) on Linux, and
the `work.flotilla.tender` launchd agent (from the stable Darwin root) on macOS. It
restarts it with every activation and rollback, then requires `tender identity` to answer.
An unhealthy Tender is reported but never rolls flotillad's generation back.

The installer does not touch Tender's state directory (identity key, authority store,
`trusted.toml`), so the instance keeps its identity across rolls. A restart withdraws
the API publications; the epoch changes and publishers publish again.

Pairing is manual. After the roll, confirm each host's fingerprint with `tender identity`,
then pair each pair of hosts, and each host with the person's own machine:

```sh
tender trust pair <ssh-destination> --expect-fingerprint <fingerprint>
```

Run it on one side; it trusts the far key and has the far side trust this one, and both
follow each other over the one connection this side dialled. Pairing sets up no return
route: never pass `--return`, since everything works over one connection and a host the far
side cannot dial still reaches it over that link. Nothing is trusted before the fingerprint
is confirmed, which is why pairing is not part of the roll. Pairing alone opens nothing:
each home's front door, terminals and conversations reach the homes and people its fleet's charter lists
([The fleet's homes and people](configuration.md#the-fleets-homes-and-people)).

Pairing this way needs an ordinary login. A person's machine that should reach the home and
do nothing else there joins with a key that can only open Tender: see "Over SSH" in
[Tender's README](../../rigging/crates/tender/README.md#over-ssh). Both are dialled the same
way, by running `tender bridge` on the far host. During the roll that brings that command, a
host still without it is reached the old way, and its log on the dialling side says
`reaching an older Tender by its socket`.

flotillad publishes each vessel's Cleat daemon through the Tender instance of the account it
runs as (#4401), which may be a service account rather than the person's own: identity
`vessel/<Vessel resource name>` plus `cleat/<daemon>`, label `cleat`. The daemon of a host's
sessions in no vessel is published under that instance's own scope, `tender/<fingerprint>`
plus `cleat/<home>/<daemon>`, where the home is the node id of the daemon running them. The
`terminal_session` table names each session's publication: a vessel's scope and name, or for
a session in no vessel the name alone, whose scope a viewer reads from the home's front door
(`flotilla/http/<fleet>/<home>`) Binding, which that same instance publishes. A viewer reaches the daemon at that Binding's path
(`tender path <scope> <name>`). These, and each vessel's Fearnought server
(`agent-view/fearnought`, label `agent-view`), reach the homes and people the fleet's charter
lists and nobody else, as the front door does. A viewer must be both listed and trusted, so pair the
flotillad account's instance with the person's machines once, as above, running
`tender trust pair` as the account flotillad runs as (for a service account, for example
`sudo -u <account> tender trust pair …`). While flotillad finds no Tender instance it
publishes nothing, the host reports a `Tender` condition saying why, and vessels still open
with `flotilla attach`.

## drydock daemon

drydockd runs as its own service beside flotillad, under the same account, on every
Linux host; flotillad drives it as a client over drydock's API. The candidate carries
`bin/drydockd`, built from this tree's `drydock/crates/drydock`; candidate production
refuses a bundle without it, while a generation built before it shipped (whose flotillad
embeds drydock) still validates as a rollback target. `fleet-install` writes two systemd
user units:

- `drydockd.socket` holds drydock's API socket, `~/.config/drydock/run/drydock.sock`.
  systemd keeps it across drydockd restarts, so flotillad's connections wait for the next
  drydockd instead of failing.
- `drydockd.service` runs `current/bin/drydockd` on `~/.config/drydock/drydock.toml`. It is
  `Type=notify`: a start returns once drydockd serves. `systemctl --user reload
  drydockd.service` makes drydockd read its configuration again; a configuration it
  refuses leaves the old one serving. Its provider hosts and the agent it pushes into
  vessels are found through `current`, so a drydockd left running across rolls spawns the
  current generation's identical companions.

Both units are conditioned on drydock's configuration: a host without one runs no
drydockd, and flotillad drives none unless `daemon.toml` names it under `[drydock]`. No
configuration is made for a host that does not declare one. Such a host is stated as running
without drydockd rather than skipped silently: the install prints `fleet-install: drydockd:
none; this host runs without drydockd (it has no …/drydock.toml)`, `fleet-install status`
prints the same line (or `drydockd: configured by …` on a host that has one), and the roll's
components line records `drydockd-unconfigured` among what it skipped. Nothing starts
drydockd's units there; they stay enabled, so a configuration added later runs at the next
install.
Neither unit binds flotillad's: an activation restarts flotillad (every build embeds its
commit), then restarts drydockd only when its `drydockd` or `drydock-host` component
changed, and otherwise only starts it. A drydockd that does not start is reported as
`UNHEALTHY` and never rolls flotillad's generation back. Before any switch, the candidate's
`drydockd --config … --check` reads the configuration drydockd will serve, and the install
stops if it refuses it. macOS hosts carry `bin/drydockd` but run no drydockd service yet.

A host whose flotillad embedded drydock keeps that configuration in
`~/.config/flotilla/drydock.toml`. The first activation of a generation with drydockd moves
it:

- drydock's part (everything but `[flotilla]`, with `[provider.*]` spelt `[providers.*]`)
  becomes `~/.config/drydock/drydock.toml`, unless that file exists; one that differs
  stops the install;
- `daemon.toml` gains a `[drydock]` table naming the standalone drydockd's socket with the
  old `[flotilla] publication`, the other drydockds it named and the instances' `lab_reach`
  and `capture`, unless it already has one;
- the embedded drydockd's keys and exposure records, under
  `~/.local/state/flotilla/drydock/keys`, are copied to `~/.config/drydock/run/keys`;
- the original is kept as `drydock.toml.before-drydockd`, and `drydock.toml` is rewritten to
  configure no providers and to name the standalone drydockd by its socket and publication.

Each step is skipped once done, so rolling forward again moves nothing. Rolling back to a
generation built before drydockd leaves drydockd's units and process alone: the older
flotillad reads the rewritten `drydock.toml`, embeds no drydockd, and drives the standalone
one through its socket, so the two never contend for the socket or the keys. An older
flotillad needs a publication to name a drydockd; where the embedded configuration had none,
after such a rollback it drives no drydockd until the host rolls forward again. If drydockd
stops while an older generation is current, its unit cannot start it again until a
generation with `bin/drydockd` is current.

## Stable Darwin executables

On macOS, fleet-install copies the selected generation's signed `flotillad`,
`flotilla`, `cleat` and sibling binaries into
`~/.local/opt/flotilla-fleet/tcc/bin/`. These are regular files, not symlinks.
The executable-relative libraries are copied into `tcc/lib/`. Launchd and the
managed CLI launchers execute these fixed paths; activation, reinstall, recovery
and rollback all refresh the copies from the selected verified release, and
remove a sibling copy the selected release does not ship. Linux retains its
generation symlinks.

Keep `FLEET_INSTALL_ROOT` unchanged between installs: changing it changes the
privacy identity. Signing remains the existing comte signing contract (team
`973L4GV58R`) with a stable `work.flotilla.<name>` signing identifier per binary
and library, so the designated requirement does not change between rolls.
The owner deferred app bundles for #2798; fixed-path copies are the chosen
identity mechanism for this roll.

The first install at these paths needs a one-time privacy grant. If configured
checkouts or charter sources live in Documents, Desktop, Downloads, or on
removable/network volumes, grant the corresponding Files and Folders access.
For access to protected application data, or a daemon that manages repositories
in several protected locations, the operator can instead add
`tcc/bin/flotillad` to System Settings → Privacy & Security → Full Disk Access.
Add `tcc/bin/flotilla` and `tcc/bin/cleat` too if their work requires that access.
Use the file picker’s “Go to Folder” to enter the hidden `.local` path. Restart
the daemon after changing grants. Old generation-specific grants may be removed
once the fixed-path installation has been accepted.

## Host refusal and startup confirmation

Before downloading or stopping a daemon, installation and explicit rollback
refuse when the filesystem containing the daemon state directory has less than
5 GiB available, or memory pressure is critical. The state directory follows
`XDG_STATE_HOME` (default `~/.local/state/flotilla`); a missing directory uses
its nearest existing ancestor. The check runs again before activation, so
staging and canary work cannot consume the headroom unnoticed. Automatic
recovery remains available after a failed activation.

Override the floor with `--min-free-bytes N` (default `5368709120`) or
`FLEET_INSTALL_MIN_FREE_BYTES`. On macOS, the read-only
`kern.memorystatus_vm_pressure_level` sysctl supplies memory pressure (normal=1, warning=2, critical=4); critical
refuses. On Linux, `MemAvailable` at or below 5% of `MemTotal` refuses.
This Linux check reads host memory from `/proc/meminfo`; it does not inspect
cgroup `memory.current` or `memory.max`. Running the installer inside a
memory-limited container therefore does not establish cgroup memory headroom.
Linux kernels without `MemAvailable` cannot pass admission; changing the disk
floor does not bypass the memory check. Missing or malformed pressure
observations refuse with a diagnostic. Relieve the reported pressure or free
space, then retry the installer.

Beside the store validation, and while the old daemon still runs, the
candidate reads this host's configuration as its start would:
`flotillad --config-dir … --state-dir … --check-config` loads `daemon.toml`,
`hosts.toml` and the blob stores, and asks each drydockd `daemon.toml` names
for its providers, without opening the store or binding a socket. It exits 1 with
the error the start would print (a drydock instance named like a built-in
environment provider, `docker` or `host-direct`, say), and the install stops
with no generation switched. A start makes the same checks before it opens the
store, so a start refused on its configuration leaves the store as the previous
generation wrote it, and rollback can start that generation over it.

A charter needing attention never rolls a host back, and nor does a missing
program. `flotilla fleet check` exits 3, not 1, when the daemon serves the host
and only its charter is refused, or a program that the host's projects need
(`git`, or `gh` for GitHub) is not installed. It names the document, the
source's error or the program. A charter whose source could not be fetched it
names and exits 0, since what was last applied stands.
Confirmation takes each as a running build: it prints each as
`fleet-install: ATTENTION: …`, keeps the new generation and goes on. It prints
what the daemon has recorded by then; run `flotilla fleet check` later for a
refusal the new build makes after it. The follower's `HEALTHY` status carries
these lines, or, when they are too long for ntfy, how many there are.

A controller that has given up (`controller stopped: …`) exits 1, whatever else
is wrong: what it does is not done, and the build may be why. A probe that finds
one counts as failed. `flotilla host list` and `flotilla fleet` name it too.

Normal health confirmation waits 90 seconds, allowing the daemon's first
60-second pending-phase warning to arrive. A structured
`daemon startup phase remains pending` warning written since this activation
extends confirmation up to `--max-wait-seconds N` (default `600`), also settable
as `FLEET_INSTALL_MAX_WAIT_SECONDS`. Historical warnings cannot extend a new
attempt, including when a caller supplies no timestamp (the wait captures the
current time). A clock-probe failure is reported and refuses confirmation.
Only the last 1 MiB is polled; a warning pushed outside that window before it is
observed cannot extend the ordinary deadline. A zero maximum allows one
immediate health probe with no retries or startup extension. The maximum caps
the entire health wait even if warnings continue or the health CLI hangs; each probe also has a five-second cap. A permanently
pending startup eventually fails confirmation and follows the existing rollback
path. Recovery gets a separate bounded health wait and ignores candidate logs.
`FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS` still overrides the ordinary window;
setting it below 60 seconds can expire before the first pending warning.
Flags precede `--canary` or the operation, for example:

```sh
scripts/fleet-install --min-free-bytes 8589934592 --max-wait-seconds 900 channel dev
```

### No automatic rollback

`--no-rollback` turns the automatic rollback off. A failed health confirmation
is then reported as `UNHEALTHY`, the new generation stays installed and
current, the roll is recorded, and nothing is pruned. The cleat drain does not
run, and the installer exits non-zero. Fix forward: install a fixed generation
with `--no-rollback`, or rerun `fleet-install --no-rollback <generation>` once
its daemon is healthy, which confirms it and drains cleat.

Without the flag, the previous generation is restored, as before. That stays
the default for ordinary rolls. A restore is only as safe as the previous
build's reading of what the candidate wrote: ADR 0047 promises N+1 reads N,
not the reverse. Use `--no-rollback` for any roll whose candidate writes a
store the previous generation cannot open or would ignore. The engine cut-over
is such a roll: the old generation runs on `resources.sqlite` and ignores
`decided.sqlite`. So is the roll onto the engine's log, below.

### The roll onto the engine's log (#5081)

The first generation that keeps the engine's records in a log moves the host's
store as it first starts, before it serves anything:

1. it checks for room beside the store: twice the store's size and 64 MiB;
2. it reads `decided.sqlite` and writes `engine.sqlite` under a temporary name;
3. it reads that back and compares every record and entry with the old store;
4. it renames it into place, keeps the old file as
   `decided.sqlite.before-5081`, and leaves a small marker at
   `decided.sqlite`, which an earlier generation refuses to open.

A start without the room, or that finds a difference, refuses and leaves the
old store as it was. One stopped at any step begins again at the next. The
daemon's log says how long each step took. Nothing removes the kept file:
delete it by hand once every host has run on the log for a week.

Roll it with `--no-rollback`: the previous generation cannot open the marker,
and the kept file lacks what was written since. Rehearse it first on a copy of
each host's store:

```sh
# on the host, whose daemon may be running
mkdir -p /var/tmp/rehearsal
sqlite3 <state-dir>/decided.sqlite ".backup /var/tmp/rehearsal/decided.sqlite"
# the candidate's binary; the copy is only read, and the log must not exist yet
flotillad store rehearse-move /var/tmp/rehearsal/decided.sqlite /var/tmp/rehearsal/engine.sqlite
```

It prints each log's position and counts, each step's time and the two sizes,
then `every record and entry matches`, and exits 0. For a difference it prints
where it is and of what sort, never what either store holds, and exits
non-zero. The steps' times are what the first start takes longer than others:
give `--max-wait-seconds` that much more than its default if they come near it.

### Installing onto a stopped host

`--offline` installs onto a host whose daemon an operator has stopped
(`systemctl --user stop flotillad.service`, or `launchctl bootout
gui/$(id -u)/work.flotilla.flotillad`). It refuses a running daemon, an active
unit or a loaded launch agent, and changes nothing in that case. In place of
the live-store validation, the candidate validates the stores on disk. To run
the same check by hand, with `R` the staged generation's directory:

```sh
R=~/.local/opt/flotilla-fleet/releases/<generation>
"$R/bin/flotillad" \
  --config-dir "${XDG_CONFIG_HOME:-$HOME/.config}/flotilla" \
  --state-dir "${XDG_STATE_HOME:-$HOME/.local/state}/flotilla" \
  validate --from-store \
  --skill-sources "$R/share/flotilla/skills" \
  --skill-catalog "$R/share/flotilla/skills/.flotilla-skill-catalog.json"
```

The two skill options name the generation's own skills. Without them the check
refuses a store that holds a crew with frozen skills. For a copy of a store,
give `--state-dir` the directory the copy is in. This check:

- reads every kept snapshot and every entry of the engine's log, on a copy, and
  says how many;
- opens that copy (`engine.sqlite`, or the `decided.sqlite` of a host not yet
  moved, which the copy's own start moves) with a daemon composed as the
  candidate composes one, with none of its controllers, and reads it
  through the resource API `--from-daemon` reads, so the checks are the same:
  every record decoded, the workflow-retirement preview, the frozen-reference
  check over the environments the store holds, the skill catalog, every
  registered Project's operational entries in this host's observation roots,
  and the bound charter inputs of manifest roots.

The store on disk is only copied. A state directory with neither file
has nothing to check.

After validation, `--offline` switches `current` and `previous`, writes the
unit or launch agent and the Darwin `tcc` copies, records the roll, and does
not start flotillad. `--offline --start` also starts it and then confirms
health and drains cleat as an online install does. Rerunning it for an
installed generation starts that generation without a second roll record.
For the stop-all cut-over:

```sh
scripts/fleet-install --offline --no-rollback <generation>          # each stopped host
scripts/fleet-install --offline --start --no-rollback <generation>  # then start each
```

The flags travel as `FLEET_INSTALL_OFFLINE`, `FLEET_INSTALL_START` and
`FLEET_INSTALL_NO_ROLLBACK`, so they reach the
incoming generation's installer and the health watchdog.

## Probe audit and configuration

| Probe | Locations and policy |
| --- | --- |
| Free-space admission/heartbeat | Queries only the requested filesystem with `statvfs` on Unix. Does not enumerate other mounts, removable media, or network volumes. Missing checkout paths use the nearest existing ancestor; permission errors do not fall back. |
| Host tool discovery | PATH binaries and known `.claude`/`.codex` dotfiles; version probes run from `/` rather than inheriting a checkout/HOME working directory. No scan of other apps' `~/Library/Application Support` or containers. |
| Repository discovery and Git config inspection | Only configured observation roots, adopted checkouts, and their Git metadata/ancestors. Register a root explicitly to opt into observing a protected checkout; keep roots outside protected folders when that access is unnecessary. |
| Charter and operational-entry reads | Explicit `CharterSource`/manifest and Project ops configuration. Repository charters read committed blobs; local-directory charters reject symlinks. Do not configure HOME or another app's data directory as a charter source. |
| Authentication | `.codex/auth.json`, configured `CODEX_HOME`, and explicitly configured Forge credentials/token paths (or the existing `.config` token discovery). Configuring a protected token location opts into accessing it; ordinary dotfile locations avoid that need. |

There is no default Documents/Desktop/Downloads/Library/Volumes crawl. The
existing explicit root, charter, and credential configuration is the access
gate for those locations; no extra blanket protected-directory probe is added.

Filesystem probes run in blocking tasks with a five-second caller deadline.
At most eight such probes can remain outstanding, including timed-out OS calls;
a pending TCC prompt cannot exhaust the async workers or accumulate an unlimited
retry queue. This capacity is shared by filesystem callers; saturation makes
new probes fail immediately with a distinct capacity-exhausted error, including
git guards and path resolution, until an outstanding OS call completes. Discovery bounds each detector/factory independently and retains
other capabilities. Subprocess discovery deadlines kill their process groups.
A timed-out OS filesystem call itself cannot be cancelled: answering the prompt
releases its blocking task and capacity. A failed space probe publishes unknown
space and a degraded host condition while preserving the heartbeat and alarms.

## Controller recovery

An exhausted controller publishes a `Controller/<kind>` host condition with
reason `RestartBudgetExhausted`, visible in `flotilla fleet`. It retries with a
fresh budget after five minutes. The alarm remains during backoff and clears
only after a restarted run survives sixty seconds (or shuts down cleanly).
The daemon need not be restarted to resume provisioning.

## The canary stage

The canary is a promotion stage between channels, run once per generation by
the host configured as the canary runner, never chosen by host name. Its
`fleet-follow.json` has a `canary` object, every key required:

```json
{"canary": {"from": "candidate", "to": "dev",
            "push_url": "git@<forgejo>:lab/fleet-channels.git",
            "deploy_key": "~/.config/flotilla/fleet-channel-deploy-key",
            "known_hosts": "~/.config/flotilla/fleet-channel-known_hosts"}}
```

Its follower, still following its own channel, also reads `from` on every
message. When `from` names a generation at a sequence it has not probed (the
sequence is recorded in `~/.local/opt/flotilla-fleet/canary.json` once the
canary has its result, so a failure is not retried until `from` moves or an
operator [runs it again](#running-a-refused-canary-again)), it
stages that generation without activating it and runs the generation's own
`fleet-canary.py`. On a pass it commits `channels/<to>.json` to `push_url`
naming the same generations at its next sequence, with the deploy key (one that
can push only to `lab/fleet-channels`) and the pinned host keys; every host
following `to`, the runner included, then installs it. On a failure `to` stays
put. It stays put too when the hold file appeared while the canary ran; once
released, the runner probes that generation again. Either result is posted to `fleet-status` as `fleet-canary <host>`, a failure as
`UNHEALTHY` with the tail of the log. Hosts installing a generation run no canary. The runner needs the existing package reader token, the registry credential
its crews' images are pulled with, and a drydockd that makes its crews' containers
(see [What the canary runs](#what-the-canary-runs)).

### What the canary runs

The probe starts one scripted crew as the host's crews start: `flotillad` asks
`drydockd` for a vessel, `drydockd` makes a container on the host's Docker engine,
and the crew runs there under the vessel agent. Every program is the generation's
own: `flotillad`, `drydockd` and its provider host, the vessel agent and guest
tools, `flotilla` and `cleat`. A pass says that the generation can start a crew
this way, that the crew reaches flotilla from its vessel, and that its container
goes when it settles. The host's own `flotillad`, `drydockd` and Tender are
neither used nor restarted.

**The provider.** The canary's `drydockd` has a configuration of its own with one
instance, a copy of the host's under a new name, `fleet-canary-<8 hex digits>`. It
is read from the host's `~/.config/drydock/drydock.toml`: the `docker_engine`
instance whose endpoint is a Unix socket of this machine. Its `settings` (the
engine's socket and the slice among them), `egress`, `semantics` and `overcommit`
are taken as they are. An instance whose `storage_host` is its host's id mounts the
host's worktree, so where the host's instance has one, the canary's names the id of
the canary's own `flotillad`. `ownership` is never taken: the canary's
instance must see only its own containers. With no such instance the canary
refuses, since this host runs no crews in Docker; with several, name the one to
use with `FLEET_CANARY_PROVIDER=<instance>`. `FLEET_CANARY_DRYDOCK_CONFIG=<file>`
reads another file of the same form, to try an engine the host's `drydockd` does not
have. `[docker_vessels]` in `daemon.toml`
is not read. The canary's instance counts only its own vessel against the
machine's memory, not the crews already there; the vessel takes 1 CPU and 2 GiB.

**The image.** The canary probes with the image flotilla's own crews run: through
the installed host client it reads this host's vessels of the `flotilla` project's
convoys and takes the newest one's registry reference, pinned by digest. Another
project's vessels are never used. Where none shows one, it takes the `image` of the
host's instance. `FLEET_CANARY_IMAGE` selects another. drydock pulls every image
it runs, so a local image ID is refused, and with no image the canary says so before
it starts anything. An image in the registry of `lab-forgejo-registry-pull` is
pulled with that credential, which the canary's daemon declares and grants for
image pulls on this host alone; one from another registry is pulled without a
credential, and the token file need not exist.

**Isolation.** Both daemons have private configuration, state, HOME, sockets and
`CLEAT_RUNTIME_DIR` under a short `/tmp/fleet-canary.*` path. The probe is not part
of the fleet: its `TENDER_ROOT` is a private directory where no Tender runs, because
the account's Tender is found by uid (`/run/user/<uid>/tender`) whatever `HOME`
says, and every fleet daemon follows any home published there. So the probe never
publishes its front door, follows a fleet home or routes a command to one. Its
`daemon.toml` names its host `fleet-canary`, never the machine's name, which a fleet
host already has.

**No Docker of its own.** The canary's `flotillad` must find no Docker engine: a
daemon removes, after ten minutes, every flotilla container on its engine that it
has no record of, and to the canary's those are the live crews'. It finds an engine
by the `docker` on its PATH, so one that only refuses comes first there, and
no `DOCKER_HOST` or context of the host's is passed on. The canary fails if its daemon advertises
a container engine all the same. Its `drydockd` reaches the engine by the socket
in its instance's settings.

**Time.** The canary has five minutes in all, and two more to clean up, which begins
by stopping its `flotillad`. No step waits longer than `--timeout` (180 seconds).

**The repository.** The crew's scratch repository needs no forge, and none is asked
for it. `git daemon` serves it on a loopback port while the canary runs. A vessel
that cannot mount the host's worktree, as on a rootless engine, clones it through
drydock, at the lab service name flotilla exposes in a vessel (`lab_reach`, pointed
at that port). The canary prints which the crew got: `on a worktree`, or `on a
clone` and why. A clone fails the canary where the crew was to have the worktree:
the host's instance has a `storage_host`, and its engine mounts this machine's files
without mapping users to others.

**The crew.** The `fleet-canary` adapter is available only when
`FLOTILLA_FLEET_CANARY=1` is discovered. It uses normal agent provisioning and skill
staging, with a private config home and no model or login. It stores its launch
environment, effective Git configuration, staged skills and toolchain as a
`test-report` artifact. The canary reads that through its daemon and checks that
`cargo` and `rustc` run, the author and committer identity from `git var`
(including environment overrides), `push.default` on a mounted worktree, skills,
and absence of model and forge token variables. It then sends the crew a message
(`flotilla crew supervise … resume`), which the crew acknowledges before it
settles. So the report and the message both pass through the vessel agent, and
nothing runs through `docker exec`. Real Cleat rejects its managed session
coordinates supplied via `--env`; a Realised session proves that launch boundary
accepted the declared environment. The gate waits for the convoy to be Delivered
and Retired and its records released.

**What it leaves.** Nothing, whether it passes, fails or is stopped. After a pass it
asks its own `drydockd` for environments and the engine for containers, and fails if
either still has one. Every run then removes the environments through its
`drydockd`, stops both daemons and `git daemon`, and removes any container left on
the engine and the short name `flotillad` keeps in `/tmp` for its state directory. It asks the engine last because a service manager that stops the canary
stops its `drydockd` too. Its containers are those with the label
`drydock.provider=fleet-canary-<8 hex digits>`, which it prints as it starts; it never
prunes, and never touches another's. The keeper
then ends what is left of its processes, such as the host Cleat daemon that discovery
starts: those with the canary's private `HOME`, held by a pidfd as that is read (Linux
5.3+ and Python 3.9+), so that a reused PID is never signalled.

SIGTERM, SIGINT and SIGHUP stop the canary: it cleans up, removes its scratch
directory and exits with 128 and the signal's number, even where something could not
be removed: it says what, and keeps the scratch directory. That is no result, so the
follower does not record it and probes the generation again. Something can stay only
after a SIGKILL or a crash of the machine, or when the engine was still creating a
container as everything stopped. After a SIGKILL that is its containers, its scratch
directory and `flotillad`'s short name in `/tmp`, never a process: the kernel kills
both daemons with the canary, and a small process beside it, the keeper, then kills
whatever else has the canary's private `HOME`. List every canary's containers:

```sh
docker -H unix://<engine socket> ps -a --filter label=drydock.provider \
  --format '{{.ID}} {{.Label "drydock.provider"}}' | grep ' fleet-canary-'
```

Once no canary is running (`pgrep -af '[f]leet-canary'` prints nothing), remove each
by its ID, with `docker -H unix://<engine socket> rm -f -v <ID>`. Another crew's
container has another label and is not listed.

**What a pass does not cover.** The crew is a script, so no harness, login or model
is tried, and nothing starts `flotilla-mcp`.

**A failure** names the step and the reason, for example `the candidate's drydockd
answers: the candidate's drydockd exited (1): …` or `vessel Realised: … its
environment first failed: …`, and the log directory, which stays. Failed commands
include both stdout (including CLI JSON errors) and stderr; no active generation is
switched. Inspect `drydockd.log`, `flotillad.log`, `commands.log` and
`crew-report.json` when present. After inspection, remove that canary's
`/tmp/fleet-canary.*` directory.

A home that joined the fleet and went (as a canary did before it had its own
Tender root, #4708) leaves its records replicated on every host that followed it,
and nothing deletes a replica record by record. Once its front door is gone,
`flotilla fleet forget-home <home>` removes every record of that home from the
store of the host it runs on; run it on each host that holds them. It refuses this
host's own home, a home still followed through its front door, and a home the host
holds nothing of. The daemon's resident views follow each home's log forward and do
not see a home reset behind them, so restart flotillad afterwards
(`systemctl --user restart flotillad.service` on Linux) for its reads, host-name
resolution and placement to drop the forgotten records. `flotilla table <table>` names each row's home in
`resource.home`.

### Running a refused canary again

On the canary runner, once the cause of a failure is gone:

```sh
~/.local/opt/flotilla-fleet/current/install.sh rerun-canary
```

It probes the generation `from` names now, whether or not this host has probed it,
and does what the follower does with the result: it moves `to` on a pass and posts
to `fleet-status`. It exits non-zero unless `to` moved. The probe inherits its
environment, so `FLEET_CANARY_IMAGE=<registry/name@sha256:…>` or
`FLEET_CANARY_PROVIDER=<instance>` before the command holds for that one run. No file needs editing. It runs, and moves `to`, even while
following is held.

`fleet-install --canary <generation>` stages and probes a named generation
without activation, for an operator, and moves no channel. Rollback does not run a canary. The real-Codex optional probe is not implemented.

`buck2 test //flotilla:fleet-install` drives the canary runner through
`fleet-install follow`, and includes `scripts/test-fleet-canary.sh`, which
covers the probe's lifecycle scenarios through injected process and socket seams. It
also runs the whole canary with the programs Buck builds
(`scripts/test-fleet-canary-real.py`): drydock's `local` module makes the vessel, a
directory in place of a container, and a stand-in answers for the Docker engine. It
passes with an image of the lab's registry and with another's, never calls the
host's `docker`, fails on a vessel agent or a crew that does not start, and is stopped
and killed with a crew running. It chooses the crew image from the tables of a daemon running a dummy fleet
(`scripts/test-fleet-canary-tables.py`). The suite is each part in `scripts/fleet-install-tests/` as a test
of its own (`//flotilla:fleet-install-linux` and so on), side by side, and a new
part without being listed. `scripts/fleet-install-tests/linux.sh` runs one part
by hand. Real
Docker runs on the canary runner are the operator's acceptance after merge. This gate replaces the manual
post-roll "does a fresh crew launch" check.

## Bootstrap helpers and synchronization

The bootstrap must work before a healthy, trusted generation exists and when
rolling back to an older generation without new installer subcommands. Its
lock-owner release, secure nonce, token-mode inspection, launcher realpath
check, atomic selection-link replacement, service-file rendering, Darwin
fixed-path copying and confirmation disarming are commands in the existing
`generation_validation.py` module. They must remain available independently
of candidate daemon health and of the previous generation's CLI interface.
Each generation ships the pair as `install.sh` and `generation_validation.py`.
There is no additional bootstrap module or required generation payload path.

`~/.local/bin/fleet-install` is a managed launcher, written on every activation
beside those of `flotilla`, `flotillad`, `cleat` and `tender`, that runs
`current/install.sh`: the bootstrap is always the current generation's
installer. Activation replaces a copy of the installer placed there by hand;
any other unmanaged file there is refused. A host's first install runs a
reviewed checkout's `scripts/fleet-install`, which uses that checkout's
`ci/fleet-candidates/generation_validation.py`. To cross a payload boundary that
the current generation's validator refuses, install the crossing generation
the same way on every consumer. Keep the validator compatible
with the retained rollback generations: rollback re-verifies the previous
release using the current generation's validator, so rolling the binaries back
does not repair an incompatible validator. Pruning does not synchronize or roll back that module.
The old-generation fixtures in `ci/fleet-candidates/test-generation-validation.sh`
exercise this rule.

This extraction removes all twelve remaining Python heredocs from
`fleet-install`: lock cleanup and stale-owner release, two nonces, token mode,
two realpath checks, atomic link replacement, systemd path escaping, launchd
plist rendering, Darwin fixed-path copying and confirmation disarming.
The shell test's Python fixtures and assertions are ordinary functions in
`scripts/fleet_install_test_support.py`; it no longer extracts and executes
source text from the installer. Pruning, fleet diagnostics, health checks and
post-install Cleat turnover already delegate to the selected generation's CLI.
The shell retains download, verification, selection, service control and handoff.

Run `ci/fleet-candidates/test-generation-validation.sh` and
`buck2 test //flotilla:fleet-install` for local acceptance. The helper unit tests
inject filesystem and entropy boundaries; the shell suite exercises bootstrap
and handoff with fixture commands, and includes the canary contracts. For live
operator acceptance on the canary runner after merge, run (with
`FLEET_CANARY_IMAGE` or `FLEET_CANARY_PROVIDER` where the host needs one):

```bash
scripts/fleet-bootstrap-acceptance.sh ~/.local/opt/flotilla-fleet/current/install.sh <generation>
```

This operator script selects the adjacent validator before invoking `--canary`. It runs the finalized
generation's canary without changing `current`; inspect retained
diagnostics on failure before proceeding with a normal install. No Docker or
live fleet is needed for the local tests.

## Automatic pre-roll refusals

Before any consumer install, use a checkout of the **exact generation source
revision**, after finalization. Run the operator gate from that checkout:

```bash
scripts/fleet-preroll-checks.sh <generation> --manifest <generation.json>
```

A successful gate is required before proceeding to the existing candidate
record/ops validation, canary and install/health-check steps. Run it again
if lab tools change. The script never installs or changes the active
generation.

The gate also refuses a generation whose manifest (`generation.json`) pins a
Cleat other than the one built with its Flotilla: one tree commit builds every
program, so `sources.cleat` must equal `sources.flotilla`. Promotion of a run
without a `cleat_sha` input records the tree commit as its Cleat source, and
generation manifests keep their four-source shape for older readers and the
Darwin finalization, which rewrites `generation.json`.

The release tools no longer depend on hand-installed copies (#4862). Raclette
and comte keep only `lab-release-bootstrap`, which runs promote, finalize and
sign from each run's own orchestration commit (see "Provisioning the release
hosts" in `ci/fleet-candidates/README.md`). `build-candidate.sh` also records
the digest of each release tool (`generation_validation.py` and every `lab-*`
script) at that commit in the candidate's `manifest.json` as `release_tools`.
`lab-fleet-promote` refuses a candidate whose record does not match:
- its own bytes;
- its `generation_validation.py`;
- the bootstrap beside it;
- the `lab-fleet-promote-follow` and `lab-fleet-finalize-darwin` installed beside it.

It refuses before it publishes anything. `lab-darwin-sign` checks itself, its
validator and the bootstrap the same way before it signs. A refusal names each
stale file, both digests and the commit to reinstall from. Candidates built
before the record are not checked.

The read-only gate hashes raclette's `/usr/local/sbin/lab-release-bootstrap`,
`lab-fleet-promote-follow`, and `generation_validation.py` via
`ssh silo 'qm guest exec 106 ...'`, and comte's
`~/.local/libexec/lab-release-bootstrap` via `ssh comte`.
Each must match `ci/fleet-candidates/` in the generation source checkout.
A refusal names the remote file and installed and generation SHA256 values.
Missing files and remote failures refuse too. SSH uses a ten-second connect
timeout, with a 120-second total command deadline. The gate collects every
failure in one refusal list. Lab copies are operator-owned: this gate never
pushes or repairs them. Sync lab tools through the existing operator deployment
procedure and rerun.

For live operator acceptance, run the read-only command above. On a lab tool
mismatch, confirm the diagnostic names both hashes, sync the operator-owned tool
and rerun. Then run `scripts/fleet-bootstrap-acceptance.sh` on the canary runner before
normal installation.

Local coverage is `python3 scripts/test-fleet-preroll-checks.py`, also included
in `buck2 test //flotilla:fleet-install`. `--host-command /path/to/executable` injects
the process boundary: it receives `HOST COMMAND` as two arguments, a Python
program on stdin, and returns a JSON array of hashes on stdout. Production
uses batch-mode SSH and Proxmox guest-exec; tests use no SSH or live fleet.
Every target needs `python3` on its non-interactive SSH/guest-exec PATH,
including comte on macOS; an interactive shell-only PATH setup is insufficient.

## Release-chain rehearsal

Before a generation moves a channel the fleet follows, rehearse its chain on a
rehearsal host (b3, b5) running the live generation (#4862):

```bash
scripts/rehearse-release-chain.py <generation> --source-root <checkout of its source> \
  --project-map-url https://forgejo.lab.flotilla.work/robert/project-map.git
```

It runs every leg and fails naming each one that failed:

| Leg | What runs |
| --- | --- |
| `old-installer` | The live generation's own `install.sh --canary <generation>`: the installer the fleet's followers run stages the generation and runs its canary, without activating it. |
| `live-store` | The generation's flotillad validates this host's records through the running daemon (`flotillad validate --from-daemon`), as an install does before it switches. |
| `project-map` | The generation's CLI validates the real project-map's manifests (`--project-map-ref`, default `main`; `--project-map-path`, default `flotilla-manifests`) against its skill catalog. |
| `release-hosts` | The pre-roll gate above checks the release hosts' installed bootstrap. |

Promote, sign and finalize need no leg of their own here: they run from the
run's own commit through `lab-release-bootstrap`. `FLEET_INSTALL_ROOT` and
`XDG_CONFIG_HOME` select the fleet root and daemon configuration as for
`fleet-install`. Local coverage is `python3 scripts/test-rehearse-release-chain.py`,
also included in `buck2 test //flotilla:fleet-install`.

## Declared-query SQLite indexes and rollback (#3057)

The declared-query migrations preserve resource bodies and support ordinary
fleet-install rollback without index cleanup. Persisted tables and indexes do
not reference custom functions. Native writers maintain canonical field values
with connection-local TEMP triggers, like the digest index.

Older binaries and plain SQLite connections can write without registering query
functions. Such writes can leave the new derived values stale; each native open
repairs them from authoritative local and replica bodies in one transaction,
including changed values and deleted records. Resource bodies are not rewritten.
Existing native readers are not refreshed by concurrent unconfigured writes;
reopening the native store performs the repair. No writer inventory, function
registration, or derived-schema cleanup is required before rollback.

The new field-value tables and lookup indexes are additive named migrations.
Superseded built-in indexes may be retired after the rollback retention window;
that housekeeping is separate from rollback itself. Native open also removes
function-dependent objects from pre-release #3057 schemas automatically.

### Crew-image cut-over rollback boundary

The candidate validator accepts the retired `crew-image-baseline.yaml` payload
through the compatibility roll so previous generation **bundles** remain valid.
This does not guarantee that the previous binary can decode resources written
by the candidate. Its `ImageComposition` decoder denies unknown fields and
rejects new `literal_base` snapshots. ADR 0047 guarantees N→N+1 decoding only.
After new stored writes, rollback needs a decoder-compatible build or explicit
stored-data recovery. The pre-activation canary uses a private temporary store
and does not cross that boundary in the live fleet store.

## Contained tools on a roll

The candidate packages cleat's prepared `.tools/ghostty-install/share/terminfo/`
verbatim, including its license. A missing `x/xterm-ghostty` entry refuses the
candidate. This depends on cleat #337; the fleet cleat source pin must select
that change. No image builds Ghostty or supplies Flotilla binaries.

Docker vessel provisioning requires a complete Linux tools install, including
cleat's prepared terminfo database next to the resolved library prefix. Desk
builds must run cleat prepare and supply that tree, or install a fleet candidate;
missing assets refuse provisioning with the expected path and build guidance.
There is no per-file fallback: it would silently create vessels that cannot
upgrade in place. The delivered library uses the Linux SONAME
`libghostty-vt.so.0`, including when its source resolves to a versioned filename.
A native macOS dylib is not a Linux Docker vessel runtime asset.

Local Docker binds the provider-owned `environment-tools/fleet` directories
`tools`, `bin`, `lib`, and `share/terminfo` to matching `/opt/flotilla` children,
read-only to the vessel. This preserves the image's sibling harness paths. The
provider publishes immutable `tools/<version>/` trees containing
`bin`, `lib` and `share/terminfo`. A version is named by the
checksums in the release's guest catalog, which the installer verified, so one
already published is not read or copied again. Relative entries in the stable real delivery
directories follow one atomically replaced `tools/current` link. CLI invocations see the new generation immediately. Cleat's candidate RPATH
(`$ORIGIN/../lib`) selects its own generation's library even during a link flip;
tool delivery does not override that with a current-link library search path. A per-root filesystem
lock serializes publication and pruning. Mounting a resolved child directory
would pin Docker to that inode and is forbidden by the tools contract.

A vessel elsewhere (drydock, SSH hosts, the cloud) cannot share those directories,
nor can a container made before #5626. Its agent is asked which version
`/opt/flotilla/tools/current` names. If it is not the published one, that version's
files are streamed there and `current` is replaced last.

`fleet post-install` publishes the complete incoming tools before invoking
`cleat server handover --json` through every registered local environment runner.
It never requests incompatible-client drops or kills sessions. Failed handovers
leave the old daemon and its sessions running, preserve diagnostics, and report
advisory `CleatBuildSkew` until retry or environment relaunch. Vessels created
before this tools contract retain their old mounts and may refuse handover;
relaunch those vessels to acquire the generation parent mount.

Vessels are turned over eight at a time, so one that does not answer does not hold up
the others. A vessel released meanwhile is reported as gone, not as a failed
handover. The command waits for the report however long the vessels take. Cleat tries
a terminal again whose move was held up, and within two minutes reports which ones have
not moved; those are named here with the reason.

After each post-install, local pruning checks host kernel file identities across
process executables, mapped libraries, and open descriptors for the host UID
that Docker uses for vessel tools. Unrelated system UIDs are outside that
provider contract. It preserves the
current generation and any generation still in use, including old cleat child
reapers. Incomplete process visibility defers pruning; a later roll retries.
Other providers must supply their own unused-generation evidence. k8s can fill a
shared volume from an init container; sandboxes can upload the complete tree
before replacing its link. Those adapters are outside this change.

The candidate-build host gate runs
`ci/fleet-candidates/test-tools-handover.sh <tree>` before
packaging. Cleat's real three-session handover scenario transfers PTY descriptors
and redirects an attached watcher, verifies unchanged child PIDs, and sends input
before and after the roll. It also proves the old daemon continues reaping those
children. The passthrough engine isolates descriptor ownership from VT rendering;
there is no Docker or live fleet in this gate.
