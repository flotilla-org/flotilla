# drydock

The substrate for just launching vessels: isolated environments for AI coding agents, on any provider.

Drydock hosts out-of-process provider adaptors behind one HTTP protocol, reaches an agent inside each vessel over plain HTTP, and carries the vessel's egress. [Flotilla](https://github.com/flotilla-org/flotilla) can embed the crate or delegate to the same provider API; standalone use runs `drydockd`.

Status: design decided ([flotilla-org/flotilla#3503](https://github.com/flotilla-org/flotilla/issues/3503)); protocol workspace, [`drydock-transport`](crates/drydock-transport), the [Rust reference host](crates/drydock-host), [typed client](crates/drydock-client), [daemon/client CLI](crates/drydock), Daytona and local-process modules, and [vessel agent and client](crates/drydock-agent) implemented; additional language hosts, the tools image, and egress capture follow.

See the [transport guide](crates/drydock-transport/README.md) for the API, wire format, lifecycle, and transport test instructions.

Project contents and roadmap:

- the protocol crate: Rust types, the generated OpenAPI document and a drift test;
- the Rust reference host and in-memory module; TypeScript and Python hosts follow, each with its own provider interface;
- provider modules, Daytona first in Rust, and Namespace through the TypeScript SDK;
- a conformance suite runnable against the main server with a provider bridge.

Licensed under either of Apache License 2.0 or MIT, at your option.

## Standalone daemon and CLI

Build and install `drydock`, `drydockd`, `drydock-host` and `drydock-agent` together:

```sh
scripts/build-binaries.sh   # with Buck2, into target/debug (--release: target/release)
# Install the four binaries beside one another on PATH.
```

Each provider declares the platforms its sandboxes run (Daytona: `linux/amd64`;
the reference module: its `platforms` setting). Prepare builds for one of them,
the first unless `--platform os/arch` names another, and the prepared form
records it. `drydockd` upgrades an older vessel agent to the build for that
recorded platform; the agent's hello platform is only checked against it. Install each guest platform's agent beside `drydockd` as
`drydock-agent-<os>-<arch>`, for example `drydock-agent-linux-amd64` and
`drydock-agent-linux-arm64`, or point `DRYDOCK_AGENT_BIN_LINUX_AMD64` and
`DRYDOCK_AGENT_BIN_LINUX_ARM64` at them. The tools-image release artifact carries
both, [packed](../rigging/crates/rigging-packed/README.md): only ever send such a file, as one that is run
becomes the agent, which drydockd then finds changed. The plain `drydock-agent` serves only
guests of the host's own platform, so a macOS host needs the Linux builds. A
platform with no build is refused at launch before anything is provisioned. A
hello reporting a different platform is refused naming both, and nothing is
pushed. A hello without a platform (an agent older than platform reporting) gets
the recorded platform's build.

Create `~/.config/drydock/drydock.toml` (TOML 1.1 multiline inline tables work).
It is the configuration document of `PUT /v1/config`, written in TOML: providers
keyed by an arbitrary instance name, each with `module`, opaque `settings` and the
server-only `credential`. The CLI's launch defaults (`image`, `size`, `egress`)
sit beside them but are not part of that document:

```toml
[providers.daytona]
module = "daytona"
credential = { file = "~/.config/flotilla/credentials/daytona.token" }
image = "ubuntu:24.04"
size = { cpus = 1, memory = "1GiB", disk = "1GiB" }
egress = "open"
settings = {
  organization_id = "YOUR_ORGANIZATION_ID",
  ssh_host_key = "ssh-ed25519 YOUR_VERIFIED_GATEWAY_PUBLIC_KEY",
}
```

Every drydock build uses the checked-in [tools image pin](crates/drydock/tools-image.txt),
including `cargo install` and Git dependencies. `DRYDOCK_TOOLS_IMAGE` can override
it at build time. The pin can lag the host build: the agent in an image is
only a cache, and after hello the host pushes and re-execs its own agent
build when fingerprints differ, through the agent's frozen upgrade path. A fleet
release doesn't use the pin: it names the image built from its own commit. Before the first image
is published the pin reads `unpublished`; publish through the operator workflow
and check in the address it names before using `launch` or `prepare` (or compile
with a published image override). See the [tools image and module guide](ci/tools-image/README.md).
Daytona takes upload bootstrap: prepare makes a snapshot of the base image
alone, keyed without the tools pin, and launch puts drydockd's own agent build
in the sandbox through the toolbox's file API, starts its supervisor, and
returns after the agent's hello. The supervisor restarts the agent after a
crash; drydockd starts it again after resume. No Python, `flock`, or agent
command setting is needed.

```sh
drydock providers
drydock launch daytona
drydock launch daytona --image registry.example/team/agent-image:current --cpus 2
drydock launch PROVIDER --platform linux/arm64   # a provider declaring arm64
drydock list daytona
drydock inspect daytona PROVIDER_ID
drydock shell daytona PROVIDER_ID
drydock destroy daytona PROVIDER_ID
# Optional warming; launch always prepares implicitly.
drydock prepare daytona --egress deny-all
```

`drydock validate` checks the configuration without starting a daemon, for
example before a restart: drydock's own checks, then each provider configured
on the host that would load its module, as drydockd would configure it, so the
module checks its settings. No credential is delivered. It prints a verdict per
provider (`valid`, `refused` with the reason, or `missing_tool` when no
installed host loads its module) and fails unless all are valid.
`--external-host PATH` checks against running hosts instead of installed
companions; there each provider is configured under a name of its own and
removed again.

Other commands connect to the same long-lived daemon, starting the companion `drydockd`
when absent. It keeps hosts, polling, status caching and credential refresh alive
between calls. `drydockd` also runs directly in the foreground. The daemon owns
provider configuration; restart it after edits. Stop its foreground process or
send SIGTERM to the owning `drydockd`; the next CLI command starts it again.
Provider settings are opaque to
drydock and reach only the module. Credentials are `{ env = "NAME" }` or
`{ file = "PATH", json_field = "token" }`; a file holding a JSON object without
`json_field` is the whole object, compacted onto one line (Namespace takes
`{"bearer_token": …}`). Only the resolved value is delivered
by credential refresh on the authenticated host connection.

#### Staging registries

A provider that pulls images over the public internet cannot reach a private
lab registry. Declare a registry it can pull from once, and list it in each
instance's `pull_from`; an unknown name fails at load:

```toml
[registries.ghcr]
repository = "ghcr.io/flotilla-org/drydock-staging"   # host/path; images go under it by digest
push = { username = "flotilla-bot", credential = { file = "~/.config/drydock/ghcr-push.token" } }
pull = { username = "flotilla-bot", credential = { file = "~/.config/drydock/ghcr-pull.token" } }

[providers.e2b]
module = "e2b"
pull_from = ["ghcr"]
```

A registry with `pull` credentials is private. An instance whose module pulls
anonymously only (every registry-pull route it declares is `anonymous`, as
Docker Sandboxes' is) cannot pull from it, so listing one in its `pull_from` is
refused once the module declares that: the instance's readiness says why.

When such an instance prepares by the `registry_pull` route and the image is in
none of its `pull_from` registries (a reference naming the repository or a path
below it), drydockd first copies the platform's manifest, config and layers into
the first one listed, as `<repository>@<digest>`, reading the source with the
request's `image_pull` credential only. The manifest bytes are kept, so the
digest is too, and an image already there is not copied again, whichever
instance asked first. The host is handed the staged reference with the
registry's `pull` credential (anonymous when `pull` is absent) and never learns
staging happened. The tools image is never staged. Staging runs inside the
prepare call, one layer at a time in 4 MiB requests (GHCR's limit; set
`chunk_bytes` on a registry with another), so a cold prepare of a
large image takes as long as the copy; concurrent prepares of one image copy
it once. A prepare abandoned midway resumes cheaply, since blobs already in the
registry are not uploaded again. Registry requests ignore ambient proxy
settings, as drydock's other registry clients do, and trust the built-in CA
roots. A registry that refuses the
copy is the `staging_refused` image refusal, naming it and quoting the
registry's own error message (cut short, and left out if it repeats the push
secret, its Basic encoding or a bearer token). drydockd logs each
staging and its duration. Staged images are not yet garbage-collected
(drydock#61); `scripts/live-staging-registry.py` checks staging against a real
private GHCR package.

A provider's own registry is a staging target too. On the `provider_push`
route, a provider with the push-access port (Daytona) mints push access to its
registry for each prepare, once the image is known to fit the route's
`max_image_bytes` (compared with its compressed size, a lower bound); drydockd
copies the image there in the route's `chunk_bytes` requests, tags it `sha256-<hex>` so the registry keeps it, waits until the
registry serves it (up to a minute), and hands the module that reference with
no pull credential. Push access that expires mid-copy is the
`push_credential_expired` refusal.

Rigging resolves XDG paths: `XDG_CONFIG_HOME/drydock/drydock.toml`, falling back
to `~/.config/drydock/drydock.toml`. `DRYDOCK_ROOT` overrides all directories
(config under `$DRYDOCK_ROOT/config`). The socket intentionally lives at
`config/run/drydock.sock`, with a private directory and a kernel peer-UID check.
`--config PATH` and `--socket PATH` override the defaults; the socket selects the
daemon, so use distinct sockets for distinct configurations. Startup is serialized
across concurrent clients. Diagnostics go to `run/drydock.log`; each daemon
start rotates the previous run to `drydock.log.1`, replacing the older backup.
[Within-run size caps #62](https://github.com/flotilla-org/drydock/issues/62) track
bounding a single long-running daemon's log.

Defaults belong beside settings: `image`, `size = { cpus, memory, disk }`, and
`egress = "open"` or `"deny-all"`. Memory/disk accept bytes or integer quantities
such as `2GiB`/`512MiB`. Suffixes are case-sensitive; `"5 GiB"` also works,
and a numeric string such as `"12"` means bytes. Missing size fields use the module's declared smallest
size; where that states no disk, none is asked for. The standalone default is Open, reported Advisory by today's modules;
low-level protocol requests retain deny-all as their default. Image tags are
resolved through the OCI registry at prepare/launch and recorded as immutable
SHA-256 references in the prepared form and local launch evidence. A key pair
is generated per vessel under `run/keys`; SSH uses that identity and the recipe's
pinned host key. Dial/Relay shells refuse with a reason until the agent supports
them. Keys and launch evidence currently remain after errors and destruction;
[safe retention/GC #61](https://github.com/flotilla-org/drydock/issues/61) tracks
cleanup without losing access after ambiguous provider outcomes. Progress is on
stderr; JSON results are on stdout.

A vessel's agent speaks plain HTTP on `/run/drydock/agent.sock`; drydock
reaches it with one HTTP/2 connection through an SSH local forward, which every
SSH server allows, Daytona's gateway included. Embedding clients reach an agent
through `drydock::agent::AgentReach`. It applies the provider's declared
`agent` capability and its reach, and reports what it chose as an
`AgentReport`: the provider, its module, the vessel and the endpoint. Every
agent since #152 serves a [frozen upgrade path](crates/drydock-agent/README.md#the-frozen-upgrade-path)
over plain HTTP/1.1, so drydock brings an agent of any later release to its
own build before relying on anything else. Images prepared before it carry
an older agent and are prepared again, once: the prepared form's key no
longer includes the tools image.

The daemon discovers loadable modules from host `hello`, then sends only the
providers assigned to each host. A host takes each provider on its own: one it
or drydockd refuses (a module refusing its settings, say) leaves the others
configured and ready, and reports `unknown` readiness reading `configuration
refused: ` and the reason; calls to it are refused with that readiness. It is
tried again only when its host is configured afresh, so fix it and restart
drydockd, after `drydock validate` passes. A failed optional host is logged and skipped;
providers with no available module remain visible with a missing-tool reason.
The Rust host is bundled. TypeScript/Python
companions (`drydock-host-typescript`, `drydock-host-python`) become candidates
when installed beside the daemon and `node`/`uv` are detected; they are not yet
shipped in this repository. `drydockd --external-host /private/host.sock` uses
explicit external hosts instead of installed companions. Embedders may supply
managed or authenticated external TCP `HostOption`s through the crate. Binary
lookup overrides are `DRYDOCK_DAEMON_BIN`, `DRYDOCK_HOST_BIN`,
`DRYDOCK_TYPESCRIPT_HOST_BIN` and `DRYDOCK_PYTHON_HOST_BIN`.

The daemon serves the public API, including prepare, provision, inspect,
destroy, reach, optional operations, stream upgrades, `/v1/providers` and the
server-only credential and event extensions, plus `/launch` and `/shell`
conveniences. It reads its configuration file at start: a `PUT` or `PATCH
/v1/config` that would change it is refused, so edit the file and restart it.
[Carried instances](#carried-instances) are the exception: `PUT` and `DELETE
/v1/providers/{name}` make and remove them while it runs, and the file never
holds them. The public `ProviderApi`
trait works against the embedded `Daemon` or a Unix-socket `Client`. `/v1/events`
merges host streams with an opaque vector cursor; partial snapshots explicitly
mark other hosts' providers unavailable so they cannot imply deletion.

### Callers

One drydockd can serve several callers, such as the homes of several fleets. A
request's caller is who its connection is from. It is never a field a client
fills in: a provision that states a `caller` is refused.

- **The local caller** (`local`) is any process of drydockd's own account on its
  own machine, connected to its socket. On Windows it is the only one. A Tender
  Binding on that machine links straight to the socket, so a process there is the
  local caller through it too.
- **A Tender instance** (`tender-<fingerprint>`) reaches the socket through a
  publication. Tender connects from a client socket it names, one per connection,
  and drydockd asks the account's Tender whose that is, once per connection. When
  Tender does not answer, or knows no caller there, the connection gets 403.
  drydockd publishes itself as needing its callers named, so a Tender that can't
  name them refuses the connection itself, and `GET /v1/hello` gives the
  publication as `failed`, with why. A Tender older than that connects unnamed,
  which drydockd takes for the local caller.

Each environment's caller is recorded where its module keeps its label, as
`drydock.caller` in the vendor's tags or in the vessel's record, so it outlives
drydockd, which keeps no store. A caller's list, events and snapshots hold its own
environments alone, and every route naming another caller's environment answers as
for an absent one: 404 with `missing: environment`. Labels are each caller's own,
so two callers' same label names two environments. An instance carried into an
environment belongs to the environment's caller, and to others it is unknown.
Declarations, quota and usage are an instance's, the same for all its callers, and
so is its held credential, which any caller may deliver.

An environment made before drydock recorded callers has no `caller` in its row:
unknown is said as absent, not guessed. The local caller sees it and may destroy
it, and its label still names it for that caller, since everything was made
through the local socket until then. No Tender caller sees it. The same holds of
what drydock did not make.

Some vendors keep nothing a caller can be recorded in: Sail and Tensorlake, and
Archil, whose tag values are too short for a fingerprint. Their modules refuse a
Tender caller's provision, and serve the local caller. Modal and Namespace
document no limit on the length of a tag; were one shorter than the 71
characters of a Tender caller, the vendor would refuse the create.

drydockd publishes itself through the account's Tender when drydock.toml names
an audience:

```toml
[publication]
# The Tender instances that may use drydockd, by fingerprint: the homes of the
# fleets it serves. Required, and never empty.
audience = ["3f1c…", "a90b…"]
# name = "drydock/api"   # the default
# scope = "drydock:lab"  # any scope but the instance's own needs a grant: see below
```

Leave `scope` out, and it is the Tender instance's own, `tender/<its fingerprint>`
(`tender identity` prints it), which needs no grant. Tender refuses any other
scope unless its `config.toml` has a `[[grant]]` of that scope to this instance's
own fingerprint (`rigging/crates/tender/README.md`).

Without the section it is not published. drydockd publishes when it starts and
again whenever Tender starts, and withdraws when it stops or reloads.
`GET /v1/hello` says how that stands, as `publication`: the scope and name, and
`state`, which is `pending`, `published`, or `failed` with Tender's `reason`.
`scripts/live-shared-machine.py` checks all of this on a real machine and its engine.

### Machine memory

An `ssh_host` machine and a Docker engine are the user's own, with memory that
drydockd shares out (`machine_memory` in their capabilities). It refuses a
provision whose memory does not fit beside everything drydock made on that
machine, for any caller, through any instance:

```json
{"kind": "quota_exhausted", "left": {"kind": "none"},
 "reason": "b3-engine's machine has 4 GiB of memory free and this environment asks for 8 GiB: 3 environments hold 48 GiB of its 52 GiB"}
```

`quota_exhausted` also says what there was no room for, dimension by dimension,
where drydockd counts it (memory and devices), beside `reason`:

```json
"refusals": [{"provider": "b3-engine", "dimension": "memory", "asked": 8589934592, "free": 4294967296,
  "reason": "memory: 4 GiB free, 8 GiB asked"}]
```

- **The machine** is what the `parent` keys lead to: an `ssh_host` instance and the
  engines whose parent it is are one machine. drydockd learns it from nothing
  else, so give an engine on an `ssh_host` machine that parent, even when it could
  be reached another way.
- **The ceiling** is read from the instance nearest the machine at each provision.
  For `ssh_host` it is the least of the user slice's `MemoryMax`, any limit above
  it and the physical memory; for an engine without a parent it is the engine's
  `MemTotal`.
- **What is held** is the granted memory of every environment drydock made there,
  running or not, until it is destroyed. A provision under way holds its own, so
  two at once never both take the last of it. What runs there outside drydock is
  not counted.
- **A machine that cannot enforce limits** grants a vessel the whole of itself. The
  vessel is placed only when drydock has nothing there, and nothing is placed
  beside it.
- **A size the machine could never hold**, more than its ceiling (times the
  most it may be overcommitted), is `refused` rather than `quota_exhausted`, as is
  a device's memory asked beyond the device's own: waiting will not help.
- **Memory that cannot be read** is never counted as none. An environment with no
  limit drydock can read, or an instance on the machine that does not answer,
  refuses the provision, saying which.
- **CPU sizes are ceilings**, and may sum past the machine's CPUs.

How far the asks may add up past the machine's memory is the instance's own
choice, `overcommit` beside its `module`, read by drydockd alone:

```toml
[providers.feta]
module = "docker_engine"
overcommit = true
settings = { endpoint = "unix:///var/run/docker.sock", slice = "crews.slice" }
```

| `overcommit` | A provision is refused |
|---|---|
| `false`, or absent | when it does not fit |
| a number of at least 1, such as `1.5` | when the asks would pass that many times the memory |
| `true` | never for memory |
| `{ default = false, most = 1.5 }` | as `default` says, or as the request's own `overcommit` does, which may go as far as `most` |

It is the instance's only: what it hands out still counts for every other instance
on the machine. The offer states it, as `overcommit`. On an instance without
`machine_memory` it changes nothing. What then keeps the crews from taking the
machine down is the operator's, usually a systemd slice with a `MemoryMax`
([Docker Engine's settings](docs/provider-credentials.md#docker-engine-docker_engine-rust-host)).

The CPU and memory rows of these instances' quota state as `in_use` what the
instance's own environments were granted, and leave it out when a size cannot be
read. `machine_memory` states the ceiling. No other module is refused this way: a
vendor's capacity is the vendor's, and an environment in a
[carried instance](#carried-instances) takes memory its parent environment holds.

### Asking for room

`POST /v1/providers/{provider}/can-take` says whether a provision would be taken now, without
making or holding anything. Its body is the `size`, `devices` and `overcommit` of a provision
request (a whole provision request is one too), and in `beside` the sizes and devices of any
others the client means to put on the instance, which must fit together. With the `label` of an
environment the client has there already, the answer is `yes` however full the instance is, as a
provision of it is:

```json
{"size": {"cpus": 2, "memory_bytes": 6442450944}, "beside": [{"size": {"cpus": 1, "memory_bytes": 1073741824}}]}
{"answer": "no",
 "reason": "box's machine has 4 GiB of memory free and this environment asks for 6 GiB: 2 environments hold 10 GiB of its 14 GiB",
 "refusals": [{"provider": "box", "dimension": "memory", "asked": 6442450944, "free": 4294967296,
  "reason": "memory: 4 GiB free, 6 GiB asked"}]}
```

`refusals` has an item for each thing refused. Its `dimension` is `memory`, `cpu`, `disk`,
`environments` or a device's name, and others may be added. `asked` and `free` are bytes or a count,
each left out where there is no such number. The answer is `no` when anything is refused, else
`unknown` when anything is not known, else `yes`.

- **`yes` and `no`** for a machine's memory and for devices come from the accounting that admits
  a provision, and a `no` has the reason the provision would be refused with. `lasting` marks a
  `no` that no environment's end would change. A `yes` holds nothing, so another provision may
  take the room first.
- **At a vendor**, which admits for itself, the answer compares the request with the limits and
  use its quota reports.
- **`unknown`** is for what drydockd can't know: a vendor that reports no limits, one that did
  not answer, a carried instance. A provision may be taken or refused.

An older drydockd has no such route and answers 404.

**Waiting for room.** `GET /v1/room` is a stream, one JSON record a line, such as
`{"provider": "b3-engine"}`, sent each time room may have opened on a machine: an
environment of any caller is gone, or a provision failed and gave back what it had
set aside. It names a provider of that machine which the caller may use, and
nothing about whose room it was. A caller answered `quota_exhausted` asks again
on a record, and after reconnecting, since records are not kept.

### Devices

An instance can lend the devices of its machine, such as a graphics card. Its offer
names them (`devices` in `GET /v1/providers`), in its module's own terms, and an
environment is given one only when its request names it:

```json
{"devices": [{"name": "nvidia.com/gpu=0", "memory_bytes": 8589934592}]}
```

drydockd counts what was asked of each device beside what every environment drydock
made on that machine asked, for any caller, as it does the machine's memory. Without
an amount the request is for the whole device: it fits only while nobody holds any of
it, and nothing fits beside it. The quota has a row for each device: `resource` is
`gpu`, `class` the device's name, and the unit bytes.

- **The total** is found, never set. The first vessel given a device whole reads it
  there, and the offer states it as `memory_bytes` for as long as drydockd runs. Until
  then a request with an amount is refused, saying so. A vessel that is limited can't
  read it, since its driver may state the limit as the total.
- **Whether an amount can be a hard limit** is found in the same way, and stated as
  `limits`. Each environment's `limited` is what its own vessel saw: its control group
  limits its use of the device, or not.

How amounts are held is the instance's to choose:

```toml
[providers.feta]
module = "docker_engine"

[providers.feta.devices]
hold = "limit"
```

| `hold` | |
|---|---|
| `limit` | Counted, and a hard limit where the device can have one. |
| `count`, or absent | Counted, and refused when it does not fit. Nothing enforces it. |
| `none` | Never refused for what others hold. Others still count it. |

`hold` is one of these for every request, or a table with the `default` and what a
request may ask for instead, such as `{ default = "limit", allow = ["count"] }`.
`overcommit`, beside it, is as for the [machine's memory](#machine-memory): absent, as
here, asks that are counted never add up past the total. A request that asks for a
choice the instance does not allow is refused, so an instance that sets nothing allows
only `count` without overcommit. The offer states the choices in force, set or default,
as `device_choices`.

### Disk space

A vessel's agent reads how full its filesystems are, and drydockd passes it on
for each vessel it holds a connection to, which is one with an
[exposure](#exposures) or captured egress. `disk` on the environment, wherever
one is read, listed or in a snapshot, is the agent's last report ([its
fields](crates/drydock-agent/README.md#disk-space)): size, used and free bytes
for the root, the workspace and the agent's own state, whether each is low, and
the path of the space reserved for the system's own writes, or why there is
none. It is absent for a vessel without such a connection, and a size nobody
could read is absent, never zero.

A filesystem that becomes low on space, or is no longer low, is a live-only event
on `/v1/events`, so nothing has to poll:

```json
{"kind": "disk_space", "filesystem": {"path": "/", "holds": ["root", "workspace", "agent_state"],
 "size_bytes": 10737418240, "used_bytes": 9878424780, "free_bytes": 858993460,
 "low": true, "low_below_bytes": 1073741824}}
```

`disk_low`, beside an instance's `module`, says when: less free than `percent` of
the filesystem or than `free`, whichever is more. Either may be left out for its
default, shown here; both zero turn the warning off.

```toml
[providers.daytona]
module = "daytona"
disk_low = { percent = 10, free = "512MiB" }
```

None of this is stored. After a restart drydockd learns it from the vessels
again, and tells again of each filesystem that is low.

A client that writes into a vessel for the system's own working, a credential
file say, should write below `disk.reserved.path` when that is stated: a build
that fills the workspace does not fill it. `docker_engine` mounts a tmpfs for it,
and a `PUT` of a file there arrives in it; elsewhere the agent mounts one if it may,
or says why not. A service whose record, or a file whose bytes, find no room
in the vessel answer 507, `storage_full`.

`scripts/live-disk-space.py` fills a real vessel and checks all of this.

### Providers from files

A provider's module is compiled into `drydock-host` unless its settings say
otherwise. The same code also builds as a file, which `drydock-host` loads
beside what it was built with:

```toml
[providers.sprites]
module = "sprites"
# A native library: it can do whatever drydock-host can.
run = { as = "native", file = "sprites.so" }
# Or a WebAssembly component:
# run = { as = "wasm", file = "sprites.wasm", reach = ["api.sprites.dev"], limit_ms = 10000 }
```

`file` names a file in the folder that `DRYDOCK_PROVIDER_FILES` gives
`drydock-host` (a managed host has drydockd's environment); it is never a
path. Whoever can write there runs code as `drydock-host`'s account, so give
that folder to no one else. Reference and Sprites are built as files so far:

```sh
buck2 build --out sprites.so   '//drydock:drydock-part-sprites[cdylib]'
buck2 build --out sprites.wasm  //drydock:drydock-part-sprites-wasm
```

- **What it agrees with.** A file states the calls and the records it was built
  for, as hashes, and is refused before its first call when `drydock-host` was
  built for others: rebuild both from one tree. A file that is refused, absent
  or of another module shows its reason where refused settings do.
- **A new version.** Replace the file by renaming a new one over it, and reload
  drydockd's configuration. New calls go to the new version, and open calls
  and streams finish in the old one.
- **A failure.** A panic ends the calls and streams of its copy with the reason,
  and the next call starts a new copy. What the vendor did for a call that
  changes something is then unknown, as after a timeout.
- **As WebAssembly**, each relay and each feed has a copy of its own, and all
  other calls share one. `reach` lists the hosts it may connect to, wherever
  they are; without it, any host whose addresses are not private. That is
  checked as each request starts, by its own lookup, so it guards against a
  module's mistakes and not against a hostile file. `limit_ms` is how long a
  copy may run each time it is entered before it is stopped; time spent
  waiting does not count.
- **Not carried yet:** the push access and journal ports. A module with
  either is refused as a file.

`drydock-host` keeps what it makes of the files in its cache directory
(`provider-files`), which only its account can read: the libraries it has
loaded, and compiled WebAssembly by wasmtime's exact version.

### Destination checks

The vessel agent can try a list of destinations from inside the vessel
(`POST /destinations/attempts`, `Client::try_destinations`): each target is a TCP
`host:port` or a DNS lookup, optionally against a named resolver, and each result
says reached, refused, timed out, name not resolved or failed, with timing and the
address used. The reply names the user the agent ran as. The agent API always takes explicit targets. For callers that name none,
drydock.toml carries the shipped defaults (two public hosts on 443; two public
resolvers on 53), replaceable list by list once per installation; drydockd does not
consume them yet (follow-up: https://github.com/flotilla-org/drydock/issues/225):

```toml
[destinations]
unlisted = [{ tcp = { host = "example.net", port = 443 } }]
raw_dns = [{ dns = { name = "example.com", resolver = "9.9.9.9:53" } }]
```

### Exposures

A client reaches into a vessel through standing exposures the daemon makes on
its own machine, without SSH, keys or tokens. Each is named, lives with the
vessel until removed, and is set, read back and removed under
`/v1/providers/{p}/environments/{id}/exposures/{inward,outward}/{name}`:

- **Inward:** `PUT …/inward/cleat` with `{"target":{"unix":"/run/cleat/cleat.sock"}}`
  (or `{"tcp":"127.0.0.1:8080"}`) answers with `local`, a Unix socket under
  `run/exposures/` on drydock's machine that reaches the target.
- **Outward:** `PUT …/outward/crew` with
  `{"guest":{"unix":"/run/flotilla/crew.sock"},"destination":{"unix":"/path/crew.sock"}}`
  makes a socket in the vessel that reaches the destination. The agent makes
  the socket's directory, refusing one that exists as another user's. A guest
  `"user":"uid:gid"` beside `unix` makes the socket connectable by that user and
  by no other but root; without one, only the agent's user can connect. A guest
  `{"name":"forgejo.lab.flotilla.work","port":443}` gets a free loopback address
  in the vessel (from 127.77.0.0/16, reported as `address`) and a marked line in
  its `/etc/hosts`; a `{"tcp":"host:port"}` destination is resolved once, when
  set, and reported as `resolved`.

A first `PUT` answers 201 and a replacing one 200, with the outcome in `ready`
and a typed `error` (`not_running`, `vessel_unreachable`, `refused`,
`unresolved`). On a running vessel the exposure is set up within the request;
on a stopped one it is recorded as `not_running` and set up on resume. Removing
an absent exposure succeeds. `/v1/events` carries an `exposure` event kind,
live only, on every set, on removal (`"removed": true`) and on every change in
`ready`. These routes are server-only and need a vessel whose key drydock holds,
whose provider declares the agent: one it launched, or one a client provisioned
through the server under its own label without an `ssh_public_key`. Drydock
makes that label's key once and reuses it, so provision stays label-idempotent;
it refuses a label that already names an environment it holds no key for.
A client label's key directory is named by the label's SHA-256, so it never
becomes a path; like a launch's, it is kept after destroy until a retention
policy (#61) prunes it, and a later provision under the label reuses its key.

Drydock keeps one connection to each such vessel's agent and carries every
exposure on it: the agent opens inward streams to the target and listens in
the vessel for outward ones. It records exposures in `exposures.json` beside
the vessel's key, re-establishes them after its own restart, a resume or a
lost connection, and removes them when the environment is destroyed. While a
vessel has exposures, drydock expects to be its agent's only link holder.

An outward destination is whatever the API client names, so a vessel's code
can reach it, `docker.sock` or an internal service included. The API is trusted
(the daemon's socket admits only its own user), and nothing narrows that further
yet. A guest name that a line drydock did not write already gives is refused,
since that line would shadow drydock's. Exposures sharing a guest name share its
address. An environment destroyed while drydock was down is forgotten when
drydock next finds it gone. Re-establishing a vessel holds its exposures, so
reading them waits for at most the connect budget (20s).

### Egress capture

A client can send everything a running vessel's agent can capture to a CONNECT
proxy of its own, with the proxy's client credential attached:

```
PUT    /v1/providers/{p}/environments/{id}/egress
       {"upstream":{"unix":"/run/purser/proxy.sock"},   (or {"tcp":"host:port"})
        "ca_pem":"<PEM>","proxy_authorization":"client-id:secret"}
GET    …/egress     the capture as it stands, NotFound when there is none
DELETE …/egress     capture off; when it is off this succeeds
```

The upstream is on drydock's machine, as an outward destination is: any
absolute socket path or address the caller names, with nothing else checked,
because the caller is trusted to name destinations there. Drydock
sets the agent's egress, which redirects the vessel's TCP and DNS (capture is
Linux-only; loopback, `127.0.0.0/8` and `::1`, is left alone, but DNS to a
loopback resolver is still captured), and splices each of the agent's upstream connections to
`upstream`. `ca_pem` (PEM certificates, at most 1 MiB) is added to the
vessel's public roots, not put in their place, since a proxy that tunnels a
destination passes on its real certificate: the agent's own fetches trust
both, and `/opt/drydock/ca.pem` in the vessel holds `ca_pem` followed by the
public roots. The credential is written to the vessel's [reserved
space](#disk-space), or to `/run/drydock/proxy-authorization` where there is none,
in a directory only the agent's user can enter, and the agent sends it as Basic
`Proxy-Authorization` on every upstream CONNECT: captured connections, the
explicit proxy at `http://127.0.0.1:15002` (whose clients' own credential it
replaces, and which then carries only CONNECT) and the agent's own fetches.
Drydock holds the credential in memory only: no reply, read, event or record
carries it. The reply has `ready` and an `error` as an exposure's does, and
`/v1/events` carries a live-only `egress` event when capture is set, turned
off (`"removed": true`), put on a new agent process, or its `ready` changes.

The capture is recorded beside the vessel's exposures and re-established as
they are. A new agent process (an upgrade, a crash and restart) has no capture
and the vessel's connections fail until drydock configures it again, which it
does as soon as the old process's connection ends and the new one says hello
with a new boot ID. After drydock itself restarts it configures the agent from
the record, and the agent uses the credential file already in the vessel. A
provider must declare the `transparent_proxy` egress route; others are refused,
naming the reason, as is a vessel whose platform is not Linux.

Drydock writes only the agent's capture and trust bundle
(`PUT /configuration/egress`). The vessel's environment belongs to whoever
launched it, who writes it alone with `PUT /configuration/environment`
(`Client::configure_environment`), so neither write undoes the other. The
environment write honours `If-Match`; the egress write does not, since
drydockd is its only writer.

Capture routes the vessel's traffic; it is not enforcement. Root in the
vessel holds `NET_ADMIN` (on `docker_engine`, every container gets it, since
a container is made before anyone asks it to capture) and can remove the
capture table. Enforcement is the provider's and the upstream's.

### Carried instances

A provider instance can also be made while drydockd runs, for an engine that
exists only once an environment does, such as `dockerd` in a sandbox. Its
endpoint is a socket inside an environment of another instance, the parent
environment. The client names the instance and gives the module and the
parent environment:

```text
PUT /v1/providers/sb7f3a-docker
{"module": "docker_engine",
 "parent": {"instance": "daytona", "environment": "sb-7f3a"}}

201 {"provider": "sb7f3a-docker", "module": "docker_engine",
     "capabilities": {...}, "readiness": {"status": "ready"}, "rate_limits": [],
     "ports": {"exec": true, "quota": true, "files": true, ...},
     "endpoint": {"unix": "/run/user/1000/drydock/parents/5d0c1e6f8a2b4c39.sock"},
     "parent": {"instance": "daytona", "environment": "sb-7f3a"}}
```

From then on it is an ordinary instance: `POST
/v1/providers/sb7f3a-docker/environments` provisions through it.

- **Recipe.** A module that can be carried states its recipe in hello
  (`loadable_modules[].recipe`): the service that starts its engine, the
  endpoint it then answers on, and the programs the parent's image needs on
  its PATH. `docker_engine`'s runs `dockerd --host
  unix:///var/run/docker.sock` and needs `dockerd`. A carry is an ensure:
  drydockd first opens the endpoint through the parent vessel's agent, and an
  engine already answering there, such as one the image's entrypoint started,
  is carried onto as it is; nothing checks that it is the module's engine. Otherwise drydockd checks the programs, starts the
  service under a name of its own (`drydock-carried-…`), and waits up to 20
  seconds for the endpoint to answer, opening and closing a connection to it
  every quarter second; a service that has exited by then refuses the carry.
  Then it configures the instance. A `parent.endpoint` in the body names a
  service inside the parent environment, one the client started itself, and no
  recipe runs.
- **What is left.** A carry that fails after the service started answers with
  the failure and `left` naming it (`{"kind": "service", "provider", "id",
  "name"}`), as a failed provision names its environment. The service keeps
  running until the client stops it.
- **The body** is `module`, `settings` and `parent`; anything else is refused.
  drydock owns what the instance makes (`owned_account`), with the default
  semantics, and it takes no credential. The name is the client's, under the
  exposure-name rule: 1 to 64 letters, digits, `_`, `.` or `-`, starting with a
  letter or digit. Nothing parses it.
- **Repeats.** The same body again answers 200 with the same instance. Requests
  under one name take turns, so concurrent `PUT`s of one body answer one 201
  and then 200s, and a `DELETE` of a name being carried waits for the carry:
  as long as its parent takes to start, and up to 20 seconds each for the
  recipe's endpoint and for the host to list the instance. A host slower than
  that leaves the instance carried and working, but its declaration reads as
  absent from its host until the host lists it. Provisions under a carried name run
  together, and wait while it is being carried or removed, so a `DELETE` finds
  every environment they made. Carried instances are listed by `GET /v1/providers` beside
  configured ones, and read with `GET /v1/providers/{name}`: `parent` as put,
  and `endpoint`, the socket drydockd made for the instance, as for a
  configured instance with a parent.
- **The parent environment** must be running. One that is starting is waited
  for, as long as a provision of its instance would wait; stopped, suspended,
  stopping or in an unknown state is refused at once, naming the state, and
  gone is refused. drydockd does not resume it. When it resumes after a
  suspend, drydockd ensures the recipe again, which leaves an engine that still
  answers alone; provisions under the carried name wait for it, up to 20
  seconds.
- **How a connection travels.** Each connection to the instance's socket is one
  hop: drydockd asks the parent vessel's agent, over a link of its own to that
  agent, to open the endpoint inside the vessel. A configured `parent`, which
  names no environment, is the same hop ending at the parent instance's
  machine instead. An instance carried into an environment of a carried
  instance (Firecracker in a container in a sandbox) is the hop repeated; the
  parent environment must already exist, so there are no cycles. The parent
  vessel must be one drydock holds the key of, as for exposures.
- **Capacity.** A carried instance declares `quota`. Its CPU, memory and disk
  rows carry the parent environment's granted size as `limit`, and as
  `in_use` what the module states; a disk the grant does not state has no `limit`; the module's own figures, such as `concurrency_in_use`, are passed
  through. drydock enforces nothing beyond what the inner engine refuses.
- **Egress.** Each layer reports its own. A container's row states the inner
  engine's enforcement and the sandbox's row the sandbox's; the effective
  policy is the narrower of the two, and drydock does not merge them.
- **Removal.** `DELETE /v1/providers/sb7f3a-docker` is refused while the
  instance holds environments, naming them. Otherwise drydockd stops the
  service it started, if it started one, forgets the instance and answers 204. An engine the
  client started itself (`parent.endpoint`) is left running. A service in a
  vessel that is not running, or gone, ends with it, so the removal goes ahead
  when it cannot be stopped; in a running vessel that failure fails the
  `DELETE`. A name drydockd
  does not hold answers 204 too. The `DELETE` holds the name while it lists the
  instance's environments, so a provision under the name waits for it and then
  finds no instance.
- **Parent destroyed.** When drydockd destroys the parent environment, the
  carried instance goes, and with it every instance carried into its
  environments, at every depth. Each of their environments gets a `gone` event
  with the cause `{"kind": "parent_gone", "provider", "environment"}`, naming
  the environment whose going took it. A parent environment that went outside
  drydockd is found at the instance's `DELETE`: its environments cannot be
  listed, the parent reads gone, and the `DELETE` removes it as a destroy
  through drydockd would have.
- **Restarts.** Carried instances are held in memory only. After drydockd
  restarts they are gone until the client carries them again (the same `PUT`),
  and the recipes' services keep running in their vessels without an owner;
  carrying again finds each running and takes it up.
  Until then routes under their names answer 404 with `missing: "provider"`:
  drydockd does not know the name, which says nothing of whether the
  environments under it are gone. An environment route whose provider is known
  answers 404 with `missing: "environment"` for an environment that is not.

Refusals are `422` (`{"kind": "refused", "reason": ...}`):

| Request | Reason |
|---|---|
| `PUT /v1/providers/sb%207f3a`, or any name outside the rule | `invalid request: provider name must be 1 to 64 letters, digits, '_', '.' or '-', starting with a letter or digit` |
| `PUT /v1/providers/b1`, a configured name | `provider b1 is configured; a configured instance changes only with the configuration file` |
| `PUT` of a different body under a carried name | `provider sb7f3a-docker is carried from a different body; remove it first` |
| `PUT` with a field other than `module`, `settings` and `parent`, or without `parent` | `invalid request: …`, naming the field |
| `PUT` whose `parent` names no `environment` | `a carried instance's parent names an environment` |
| `PUT` of a module that cannot be given its endpoint | `module e2b cannot be given its endpoint, so it cannot be carried` |
| `PUT` without `parent.endpoint`, of a module without a recipe | `module m has no recipe; name the endpoint its engine answers on` |
| `PUT` of a name another caller's instance has | `the name x is taken; carry the instance under another` |
| `PUT` naming a parent that is not an instance | `parent daytna is not a provider` |
| `PUT` naming a parent whose vessels run no agent | `provider p declares no vessel agent, which carrying needs` |
| `PUT` into a parent environment that is gone | `parent environment sb-7f3a of daytona is gone` |
| `PUT` into a parent environment that is not running or starting | `parent environment sb-7f3a of daytona is stopped; drydockd does not resume it` |
| `PUT` into an image without what the recipe needs | `the parent's image has no dockerd on its PATH` |
| `PUT` whose recipe's service has exited by the time its endpoint answers | `the recipe's dockerd exited (…); its log is …`, with `left` |
| `DELETE` of a configured name | `provider b1 is configured; a configured instance changes only with the configuration file` |
| `DELETE` while the instance holds environments | `sb7f3a-docker holds environments 4be1c0d2e9f3, 9a7713c05e21; destroy them first` |

An endpoint that does not answer within 20 seconds is `unavailable`, with
`left`. A carried instance's environments are listed for the `DELETE`; when
the list fails, its engine down for instance, the `DELETE` fails with that
error, since the instance may still hold environments. Destroying the parent
environment removes it then.

### Vessel services

A vessel agent's [services](crates/drydock-agent/README.md#services) are
reached through drydockd, as exec and files are, for a vessel whose key drydock
holds:

```text
PUT /v1/providers/daytona/environments/sb-7f3a/services/dockerd
{"program": "/usr/bin/dockerd", "args": ["--host", "unix:///var/run/docker.sock"]}

201 {"name": "dockerd", "pid": 812, "service": {...as sent...}, "state": "running",
     "log": "/opt/drydock/drydock-agent.services/dockerd.log"}
```

`GET …/services/{name}`, `GET …/services` and `DELETE
…/services/{name}?grace_ms=10000` read, list and stop them. The bodies and
answers are the agent's own `Service` and `ServiceInfo`: a repeat `PUT` of the
same body answers 200, a different body for a running service is refused, and
an unknown name is 404.

### Named storage

A provision or attach mounts storage that already exists, named in the
module's terms, and the module's `capabilities.storage` says which kinds it
takes, when, and whether read-only is honoured:

```text
POST /v1/providers/feta-docker/environments
{"label": "x", ..., "mounts": [{"storage": {"kind": "host_path", "path": "/home/robert/dev/wt/x"},
                                "target": "/home/robert/dev/wt/x"}]}

PUT /v1/providers/b1/environments/b1-4be1c0d2e9f3/mounts
{"storage": {"kind": "host_path", "path": "/srv/data"}, "target": "/srv/data", "read_only": false}
201 {...as sent...}

DELETE /v1/providers/b1/environments/b1-4be1c0d2e9f3/mounts?target=/srv/data
204
```

A repeat `PUT` of the same mount answers 200, a different mount at its target
409, and a `DELETE` where nothing is mounted 404 with `missing: mount`. A kind
the module does not declare, a kind attached when its declaration does not
allow it, and read-only of a kind that cannot honour it are refused (422) by
drydockd, in a provision as on attach, before the module is asked. Storage the
engine or vendor does not have, or will not share, is its own refusal, passed
through, unchecked, except where the engine would make what it lacks rather
than refuse: Docker Engine's module looks a named volume up first. drydock
creates, deletes and chowns no storage, keeps no record of mounts and
arbitrates no writers: an environment's `mounts` is what its engine
or vendor reports, absent where the module cannot observe them, and destroy
detaches without deleting. Whose filesystem `host_path` names is the
operator's `storage_host` for the instance, reported on its declaration. An
exec or a service may name its `user` as `uid:gid`.

## Protocol workspace

`drydock-protocol` contains the JSON types and OpenAPI route descriptions for
ADR 0070, including its API-review amendment. It has no flotilla dependency and
no HTTP server or client implementation. Language hosts should generate their
models from [`openapi.json`](openapi.json).

Run these from the tree's root, with Buck2 on `PATH` (`buck2/README.md`). The transport crate's
SSH contract tests start a loopback `sshd`.

```sh
buck2 run //drydock:drydock-client-bin-generate-openapi > /tmp/openapi.json && mv /tmp/openapi.json drydock/openapi.json
buck2/lint.py fmt //drydock:
buck2/lint.py clippy //drydock:
buck2 test //drydock:   # the TypeScript host's and the OpenAPI document's checks included
```

The drift test compares deterministic generation with the checked-in document.
Regenerate it whenever wire types or route descriptions change. CI separately
validates the document against OpenAPI 3.1.

Protocol version 18 adds callers and machine memory: `caller` on an
environment, an event and a provision (where only drydockd states it, to its
hosts), `machine_memory` in capabilities and in a quota, and the refusal of a
provision that does not fit its machine.

Protocol version 17 adds named storage: `mounts` on a provision and the
`mounts` routes, `storage` and `remaps_users` in capabilities, `mounts` on an
environment, `storage_host`, `user` on exec and services, the `conflict` error
and `missing: mount`. `material_modes` and `checkout_strategies` go from
capabilities, with their types.

Protocol version 16 adds carried instances and vessel services: the
server-only `PUT` and `DELETE /v1/providers/{provider}` and `services` routes,
`environment` on `parent`, a module's `recipe`, the `parent_gone` cause and a
`service` left by a failed carry, which older clients cannot decode.
`ResourceQuota.in_use` becomes optional, absent when not known, and `not_found`
may say what was `missing`.

Protocol version 10 adds exposures: the server-only `exposures` routes and
the `exposure` event kind, which older clients cannot decode.

Protocol version 9 makes hosts serve the server's API. A language host serves
the same `/v1` routes and types as the server; only the server adds
`PUT /v1/providers/{provider}/credential` and `GET /v1/events` (marked
`x-drydock-server-only` in the document). The optional `Drydock-Credential`
request header carries an opaque provider credential, passed as-is: the server
sends it on every call to a host, and on the public API it overrides the held
credential for that request only, never stored or logged. Configuration is one
document (`PUT /v1/config`, or an RFC 7396 merge patch with `PATCH`), with
providers keyed by instance name; hosts receive it without the server-only
`credential` key. `GET /v1/providers` and `GET /v1/providers/{provider}` declare
each provider's module, capabilities, readiness, rate limits, `time_limits`,
optional `ports` and `ways_in`; hello keeps only the versions, the loadable modules and
drydockd's own `publication`. `time_limits` says how long the server allows each
long operation, from the module's own settings (a pull's `pull_seconds`), and
that is how long the client waits for its answer; any other call has 30 seconds.
Without it a long operation has 600. Egress
evidence (`egress_measured`, `egress_policy`) and the provider `timestamp` are
optional `Environment` fields. `Reach` is the one reach type; SSH
`reverse_forwards` defaults to false, and drydock no longer depends on it. The server observes every provider by
polling its list, and, when an instance has a relay, by its vendor's webhook
deliveries, which it hands to the host's `POST /v1/providers/{provider}/event`
(host only) to read.

Protocol version 7 adds platforms. Capabilities list the platforms a provider
runs, preferred first (absent decodes as none). Prepare takes an optional
`platform`; the host fills in the first declared one and refuses an undeclared
one, naming those offered. The prepared form records its required `platform`,
and environments may report theirs. Modules include the platform in their
prepared key; Daytona pins both `FROM` lines with `--platform` because its
snapshot API takes none.

Protocol version 6 exposes masked provider diagnostics and maps permission
denials to `Refused`. It retains version 5's required `size` in every prepare request. Modules choose their
prepared key; Daytona includes size because snapshots fix sandbox resources.
Clients and hosts must upgrade together.

Protocol version 4 adds transitional observations and scoped resource measurements
with UCUM units, exact decimal money plus currency, and structured quota keys.
The main server retains the last stable billing state across known progress samples;
Unknown breaks that baseline. Resource vocabulary additions require a version bump.

Protocol version 3 adds returned `CommandFailed` errors (HTTP 424, typed exit
code and redacted merged output) and `DestroyedAtProvider` causes. Version 2
clients cannot decode these new enum variants, so the exact hello gate rejects
them until upgraded. Version 3 also includes the generic host-only destination
and optional persistence, resource-quota and aggregate-usage data.

Protocol version 2 changed snapshot reconciliation semantics. Clients must check
`hello.protocol_version` for an exact match before using any provider or event
route (ADR 0070). Version 1 clients must not consume version 2 snapshots: ignoring
`unavailable_providers` could turn unavailable inventory into false deletions or
billing transitions. Upgrade snapshot reconciliation before accepting version 2.
The HTTP route namespace remains `/v1`; the hello version is the compatibility gate.
Snapshot errors retain the same typed details as route errors, including vendor
reasons and raw `Internal` error text. They are visible to authenticated host clients;
modules must exclude credentials from error text. The main server sanitizes public diagnostics.

Wire conventions chosen for this first protocol version:

- Names follow the ADR amendment: configured `providers` load `modules`;
  environment `id` is opaque and `label` is the client's environment ID. Provision
  repeats by label return 200; new creations return 201. A failed provision
  answers with `left` beside the error: what it left at the vendor (see
  [Labels](#labels)). Inspect and destroy
  use IDs even when a environment has no label. Destroying an absent ID succeeds.
- Configuration contains non-secret settings and, on the server, where each
  credential comes from. Credential values travel separately: to the server
  through the credential refresh route, and to hosts in each request's
  `Drydock-Credential` header.
- Prepare is look-up-or-build by a module-defined key (Daytona: image
  digest, platform and size; never the tools pin); a prepared form belongs to its named provider. Hosts must
  refuse cross-provider use. Baking and upload start the agent with fixed flags,
  without per-vessel configuration.
- Missing egress means deny-all with no direct destinations. `open` is explicit;
  unsupported destinations are refused, never widened. The result records
  enforced versus advisory protection.
- `capabilities.egress.model` is what a module states about its vendor's
  egress, from the vendor's documentation, never a verification: the policy
  shapes it applies, where enforcement happens (outside or inside the guest, or
  nowhere), documented side effects such as destinations a policy also opens,
  whether the policy can change on a running sandbox, and the documentation it
  cites. drydockd owns the verdict.
- `/v1/events` is one host-wide NDJSON stream. Each line is an `ObserveRecord`.
  `since` is an opaque exclusive cursor. A host unable to replay emits a
  list snapshot with a new cursor, marking a metering gap. An optional
  `unavailable_providers` map names providers whose inventory is omitted, with
  typed errors; consumers preserve their previous rows rather than infer deletion.
  Event times are RFC 3339 with explicit provider/adaptor provenance. A row
  becoming running emits a running event carrying its granted size when the
  vendor states one and none when it does not. A running row whose size is
  stated for the first time, or differs from the one stated before, emits
  `size_changed` with that size, not another running event; a size no longer
  stated emits nothing.
- A `declared` event says that what its provider declares in `GET /v1/providers`
  changed: its readiness, say, or the devices it lends. It names no environment
  (`id` is empty) and is live only: read the provider once the stream is open, and
  again at each such event. A server that sends them says `tells_declarations` in
  `/v1/hello`; nothing has to poll it.
- Retry hints are whole seconds. Modules do not retry. Capability flags govern
  optional suspend/resume, pause, export, exec, usage and quota operations.
  Pause stops an environment with its memory held where it runs, beside a
  suspend that may write it out; both answer a token that resume takes. A resume
  token is valid only at the same provider. Usage periods are RFC 3339 start/end;
  quota credit units are provider-defined.
- Relay and exec responses upgrade to raw streams. Dial names the agent's TCP
  listener behind a provider's HTTP edge: a URL, the agent's token, any headers
  the edge wants its own credential in, and when the reach expires. drydockd
  asks the edge for a WebSocket upgrade there and masks the URL's query and the
  headers' values in what it reports. SSH carries endpoint, user and host key. Transport
  setup, authentication enforcement, semantic input validation and idempotency
  behaviour belong to hosts and their future conformance suite.

### Compatibility and validation

Per-environment routes use `/v1/providers/{provider}/environments`: POST provisions,
GET lists, and GET/DELETE on `/{id}` inspect/destroy. Reach (POST), relay (GET),
suspend/resume/pause/exec/export (POST) append their operation after `/{id}`.
Provider-level prepare, credential, usage and quota stay directly under
`/v1/providers/{provider}`. IDs such as `usage` and `quota` therefore remain opaque
without colliding with provider-level operations. There are no route aliases.
Hosts serve every route except the server-only credential, can-take and event extensions.

Absent optional fields are omitted from JSON; readers accept both a missing field
and `null` as absent. Unknown object fields are ignored for additive compatibility. Unknown
enum variants are rejected, including readiness and loss causes: hosts must
negotiate the protocol version and report mismatches as not ready. Incompatible
new variants require a protocol version bump. OpenAPI info.version equals the
handshake's `PROTOCOL_VERSION`; it is a wire version, not a Cargo package version.

Hosts perform semantic validation: CPUs must be finite and strictly positive;
memory/disk sizes and usage hours must be nonnegative, and hours and reported
credits must be finite. Credits may be negative when a vendor reports a debt.
The protocol's validated HostAddress, Cidr, Port, Timestamp and Period types enforce
destination syntax and ordered RFC 3339 periods. The generated schema carries the
same patterns, formats, bounds and period invariant for other hosts. Providers
validate their own resource bounds before vendor calls.

`Secret` redacts Debug output, including nested credential and reach recipes,
but deliberately serializes the original string for transport. Never log their
serialized JSON. `Internal.provider_error` and optional
`Unavailable.provider_error` carry provider explanations to the operator. The host
masks configured credential values by content
before returning errors or logging them at warn level. CLI errors include the
provider, operation, category, reason, upstream HTTP status and provider message.
A Daytona 401 rejects the key; a 403 is `Refused` for the named operation and
leaves the provider ready. No additional permission error variant is needed.
Masking covers literal, JSON-escaped, percent-encoded and base64 echoes, before
limiting diagnostics to 16 KiB per field. Derived patterns are cached when a
credential is first delivered, rather than rebuilt on every failed call. Base64
matching covers the complete encoded credential; it does not detect a credential
embedded within a larger encoded payload (for example `base64(user:key)`) or
arbitrarily transformed/nested encodings. Masking covers configured credentials,
not other secret-like values such as provider-minted SSH tokens echoed in vendor
error bodies. Malformed response diagnostics omit reach recipes and guest output.
Display escapes control characters.
Empty credential values are ignored. Every nonempty value is masked, including
short placeholders; a short or common value can therefore obscure unrelated
words in a diagnostic. Use distinctive placeholders for readable diagnostics.
Registering a unique value shorter than four bytes emits a debug-level note with
its byte length, never its content.
The main server masks currently configured credentials plus the 32 most recent distinct
replaced values across providers. Older historical values are evicted and their
cached patterns removed; they are no longer covered by that recent window.
An in-flight call also masks the credential it used even if that value has been
evicted. Provider removal requires a host restart. Successful response bodies,
reach recipes and guest/probe output are omitted from validation diagnostics.

Rust API compatibility: `provider_error` is now `String` (or `Option<String>`),
and its Debug output is visible. Modules return complete diagnostics to the main server;
they should not log raw errors themselves. The main server performs credential masking
before returning or logging them. Credential and recipe Debug output stays redacted.
`provider_state_unknown` means the vendor returned an unrecognized state; it is
an Unknown observation, not evidence that the environment stopped or disappeared.

Paused is an explicit billing transition; Stopped is the general stopped event
and observation, whose `PausedByProvider` cause is valid under ADR 0058. Consumers
must count both as non-running rather than infer loss. `MissingOnList` records
absence from an authoritative complete list; `DestroyedByRequest` records a
confirmed client deletion, matching ADR 0058's loss vocabulary. A stop of an
environment drydockd itself suspended is `SuspendedByRequest` when the vendor
states no cause. drydockd keeps that record in memory only: after a restart,
such a stop carries only the cause the vendor states.

Relay and exec clients send `Connection: Upgrade` and respectively
`Upgrade: drydock-relay` or `Upgrade: drydock-stream`;
a successful 101 response echoes both headers before the raw byte stream begins.

`Hello::is_compatible()` performs exact wire-version comparison; callers still
check each provider's readiness. `Secret::expose()` makes plaintext access
explicit. Secret's value equality is for protocol data tests and is not a
constant-time authentication primitive. Hosts must compare authentication tokens
in constant time and own secret-buffer lifetimes; this wire wrapper does not
promise secure erasure of SDK or serialization copies. Secret intentionally has
no Display implementation. Explicit-null serialization is part of protocol v1.

Exec intentionally uses POST with a 101 upgrade, while relay uses GET; some HTTP
proxies and generated clients handle POST upgrades poorly, so hosts and clients
must use a transport that preserves the upgrade rather than changing the method.

## Conformance

`drydock conformance --provider NAME --options probe.json` runs destructive
ADR 0070 scenarios against exactly one provider in the daemon
provider configuration. Unix sockets, managed host binaries and authenticated loopback
TCP bridges are exercised through the main server runtime. A built-in provider can
use the same server runtime. The server through the Rust reference binary
and a small independent Python public-protocol fixture run these scenarios in CI; the
fixture also deliberately violates each reported check. The checked-in
[`broken-matrix.json`](crates/drydock-host/tests/fixtures/broken-matrix.json)
must exactly match the healthy full report: removing a verdict fails CI too.
Endpoint scenarios own deterministic polling, lifecycle sequences, provider
isolation, typed errors, optional operations and stream upgrades. Unix admission
and TCP bearer scenarios use the same endpoint client; server-owned poll races
remain implementation tests.

For example, choose the image and tools digests in the request:

```json
{
  "request": {
    "label": "conformance-unique-run-id",
    "prepared": {
      "provider": "reference", "id": "prepared-1",
      "image_digest": "sha256:image", "tools_digest": "sha256:tools",
      "platform": {"os": "linux", "architecture": "amd64"}
    },
    "size": {"cpus": 1, "memory_bytes": 1024},
    "egress": {"mode": "deny_all", "direct": []},
    "ssh_public_key": null
  },
  "echo_relay": true,
  "reach_probe": null,
  "egress_probe": null
}
```

```sh
drydock --config drydock.toml \
  conformance --provider reference --options probe.json
# Vendor modules require explicit consent to charges:
drydock --config drydock.toml \
  conformance --provider daytona --options daytona-probe.json --live
```

`storage` in the options names existing storage the run may mount, one of
each kind: for each kind the provider declares, the `storage` scenario
provisions with a mount of it, attaches and detaches it where the kind attaches
while running, and mounts it again in a second environment once the first is
destroyed. A declared kind the options name nothing of is reported not checked.
On an engine that remaps users, `storage_owner` (`{"uid": 0, "gid": 0}`) is the owner
the guest must be told the `host_path` storage has.

`resources` in the options says what the `resources` scenario holds an instance to:

```json
{"slice": "crews.slice", "cpu_shares": 512, "overcommit": false,
 "out_of_memory_probe": {"command": ["sh", "-c", "tail /dev/zero; true"]}}
```

Every environment must report that slice and weight and its granted memory as its
limit; one made for it runs the probe and must be reported killed for memory; and one
of all the machine's memory, beside the run's own, must be refused, or made where
`overcommit` is true. What is left out is reported not checked.
`scripts/live-crew-host.py` runs this on a real engine, from the instance's own settings.

The `image_user` scenario checks the user the image declares, which an
environment reports as `image_user`: through the vessel's agent it starts a
process as that user, which must run as it, unprivileged, with a home it can
write. An image that declares root, or a user it does not have, fails. It is
reported not checked for an image that declares none, and not applicable to a
module that does not report the field, or whose vessels run no agent. The
agent is reached as the module says: a relay, SSH or a dial. It must itself run
as root, except on a host's own filesystem, where it runs as the host's user.

The configuration and options files are trusted operator input: probe argv can
execute local programs or guest commands. The `reference` entrypoint convention
is a guard against accidental charges, not a security boundary; a host can load
anything under that name. Treat externally supplied hosts and configs accordingly.

Use a unique label and an idle test account. The concurrent-idempotency scenario
makes two simultaneous provision calls. A broken provider can create two billable
resources; refusal and range probes can also create strays on a broken host.
The runner tracks their IDs and exact probe labels, retries final teardown once,
and records a verified final cleanup sweep before reporting spend. It avoids a
label-prefix wildcard so another run sharing a prefix is preserved. Failed
cleanup remains a failing verdict and requires operator attention.

The runner provisions, suspends and resumes when supported, and destroys its environment, including after failed
checks. It returns nonzero if any check fails and prints a JSON report with
individual verdicts, elapsed resource exposure, provider-reported usage for the
run period, before/after quota, and a credit delta when available in the same
unit. Missing cost data is `null`, never an assertion of zero spend. These account
figures can include concurrent workloads and delayed vendor accounting; they are
not a monetary estimate. The runner prepares the selected image/tools digests twice and checks
look-up-or-build identity before provisioning; the input prepared ID is replaced.
Operators can also obtain a complete prepared form with

```sh
drydock prepare NAME --image registry.example/team/agent-image:current \
  --cpus 2 --memory 4GiB --disk 10GiB
```

The size flags override per-provider defaults; their order is flexible.
Preparation can incur provider charges. Live Daytona and then Namespace validation
are operator runs once their modules and test credentials exist.

For slow providers, add an optional `timeouts` object to `probe.json`. Defaults
are `startup_seconds: 15`, `request_seconds: 30`, `headers_seconds: 20`,
`record_seconds: 20`, `transition_seconds: 30`, and `probe_seconds: 30`. Each is
independent and accepts 1–86400 seconds. For example, a cold start can use
`{"startup_seconds":120,"request_seconds":180,"record_seconds":300,"transition_seconds":600}`.
Startup includes host configuration/credential readiness; request deadlines cover
buffered HTTP calls and upgrade setup. Record and transition deadlines bound
observation waits, while headers and probes have their own deadlines. Failure
details include error categories, reasons and provider messages after host
credential masking. Guest probe output and reach recipes remain redacted.

`echo_relay` is only for fixtures whose relay is an echo server. Real agents have
a protocol: provide `reach_probe: ["/absolute/path/to/round-trip-probe", ...]`.
It receives the returned SSH, Dial or Relay recipe as JSON on stdin, establishes
and authenticates the recipe, exchanges bytes with the agent, then exits zero
only on success. It owns SSH private-key material matching `ssh_public_key`.
The runner suppresses probe output and never puts recipe secrets in argv or
reports. Missing probes fail the stream check rather than silently accepting a
recipe declaration. The same seam supports every declared recipe as providers
are added; it does not assume arbitrary agent streams echo input.

Conformance checks egress when the environment reports `Enforced`. It must also use `DenyAll` with exactly one direct destination
and supply `egress_probe: {"command": [...]}`. Copy
[`tools/egress-probe.py`](tools/egress-probe.py) into the prepared guest and run it
through exec as root, with these arguments: listed IP, listed port, unlisted
canary IP, canary port, and raw DNS server IP. Use IP literals and independently
verify that both TCP services and the DNS server are reachable outside the
sandbox before the run. This avoids confusing an unavailable canary with an
enforced policy. The probe bypasses process proxy settings with direct sockets
and sends an actual UDP DNS query. Its entire output must be the following JSON,
followed by stream EOF. Guest exec exposes a byte stream without an exit-status
channel, so the checker validates output and EOF rather than certifying the
process exit code:

```json
{"uid":0,"listed_direct":true,"unlisted_canary":false,"raw_dns":false}
```

Any other result, missing root evidence, missing probe, refusal of the required
allowlist, or downgrade to Advisory fails an Enforced environment. Providers without
exec can supply the probe through a guest bridge when that tooling is available;
currently this check requires exec and cannot silently pass without it.

TCP authentication checks reject absent tokens and tokens changed at each byte
position through the injected HTTP client and configured request timeout. A Unix
endpoint without a bearer reports that this scenario needs a bearer fixture;
it cannot silently pass. The separate `unix_peer_admission` endpoint scenario
requires a client connected as an unauthorized UID.

Select groups with `"scenarios": ["prepare", "lifecycle", "observation", "destroy"]`.
The available groups are `capabilities`, `authentication`, `prepare`, `lifecycle`,
`observation`, `semantics`, `reach`, `refusal`, `egress`, `destroy`,
`metering`, and `host_fixtures`. An omitted/empty list selects the provider suite
excluding host fixtures. Dependencies (for example provisioning for observation)
are still run; unrelated verdicts are omitted. A capabilities-only selection
allocates nothing. The full reference/independent-host CI profile selects all.

`host_fixtures` is for disposable host validation: supply `fixture_configuration`
with two fixture-capable providers. It exercises configuration atomicity,
credential refresh, all typed error classes/statuses/retry headers, provider
isolation, modelled create/delete sequences, stream upgrades, and deterministic
poll recovery, timestamps, pause/halt billing and typed loss causes. Its exec
control vocabulary is `drydock-fixture` plus `forget`,
`state`, `timestamp`, `inventory_error`, or `pause`. Reference settings must
explicitly enable `fixture`; vendor providers must not enable this profile.

Each invalid CPU, memory, disk, destination and usage-period request gets its own
verdict.
Billing checks require the exact stopped cause and vendor usage facts over a
sample window (`billing_sample_millis`, default 25); use a distinct granted size
and an idle account so aggregate usage does not mix in another running guest.
The sample lasts 1..60000 ms. `billing_settle_millis` (default 0, range 0..86400000)
waits after the sample ends before querying that exact window, without moving its endpoints.
Set it to the provider accounting delay; a longer sample alone does not settle it.

Constant-time authentication has an executable evidence requirement:
`auth_audit: ["/absolute/path/to/audit", ...]`. Missing or unsuccessful evidence
fails `authentication_constant_time`. Network timing cannot prove constant-time
machine execution. CI runs [`tools/auth-audit.py`](tools/auth-audit.py) against
the exact linked Rust admission source (fixed-size SHA-256 plus
`ConstantTimeEq`) and the Python comparator source actually loaded by its host
(`hmac.compare_digest`). Equality mutations fail the audit; endpoint probes
exercise the real admission path. Other language hosts supply an equivalent
audit of their loaded comparator.

CI also executes the real guest egress script, including denied UDP-connect
handling, and real TCP, WebSocket, SSH and relay recipe exchanges. Wrong tokens,
SSH pins and corrupt relay bytes fail the exact reach verdict. The fixture
[`tools/recipe-probe.py`](tools/recipe-probe.py) speaks the fixture echo-agent
protocol; production agents provide their own round-trip executable through
`reach_probe`. Additional transport/probe fault coverage is listed in
[`boundary-matrix.json`](crates/drydock-host/tests/fixtures/boundary-matrix.json).

Daytona API key permissions for this module (see [Daytona API keys](https://www.daytona.io/docs/api-keys)):

| Operation | Required scope |
| --- | --- |
| Prepare (create an image snapshot) | `write:snapshots` |
| Launch, suspend, resume, export from a sandbox | `write:sandboxes` |
| Destroy | `delete:sandboxes` |
| List, inspect, poll, snapshot lookup | Read access is always granted |
| Exec, file upload and bootstrap through toolbox | Valid organization key; no separate runtime scope |
| Usage | `read:billing` or `write:sandboxes` |
| Quota | `read:limits` |

Organization membership must also match the key. Permission failures
report the exact upstream operation and message; they do not invalidate the key.

## Rust/server policy ownership

The main server owns common admission, credential state, budgets, polling,
inventory/lifecycle reconciliation, billing, snapshots, replay and public diagnostic
sanitisation. Embedded `Daemon` and standalone `drydockd` use the same
[`runtime`](crates/drydock/src/runtime) implementation.

### Semantics drydockd adds

A module declares in `capabilities.semantics` what its own operations
guarantee; each flag defaults to false. Where they do not, drydockd adds what
the instance asks for, in [one place](crates/drydock/src/runtime/semantics.rs),
and the declaration clients read says what the operations guarantee with
those additions. Each instance takes `ownership` and `semantics` beside
`module`:

```toml
[providers.daytona]
module = "daytona"
ownership = "shared_account"   # or "owned_account"
semantics = { settle = true, idempotent = true, wait_seconds = 120 }
```

The values shown are the defaults.

- `settle`: provision and resume return once drydockd observes the
  environment running, and suspend and pause once it observes it stopped. Where the
  provider declares `suspend_preserves_memory`, a stop that kept the disk only does
  not settle a suspend. The wait reads
  drydockd's own observer and wakes on each event it logs. On an instance
  without a push way in it asks for one poll at once, and the observer
  watches the environment closely until the vendor says it has settled (see
  [Settling what drydockd starts](#settling-what-drydockd-starts)); with a
  relay it waits for the vendor's event. The wait makes no vendor calls of its
  own. Without a relay it needs the credential drydockd
  holds for the instance, since that is what the observer polls with: when
  drydockd holds none, or the vendor rejected it, a wait answers unavailable
  at once, naming the cause, and never polls with the request's credential.
  A wait ends early, refused, when the environment is gone or its
  state unknown, and unavailable at its deadline, naming the last poll's
  error if the observer's polls were failing. A provision whose wait fails has
  still made its environment: the failure's `left` names it (see
  [Labels](#labels)). Prepare is not
  waited on: a module may answer unavailable while a form is built, and the
  client asks again. Destroy is waited on only where the module declares
  `destroys_stopped_only` (the vendor deletes only a stopped environment, and
  the module answers unavailable, with a `retry_after`, while it asks the
  vendor to stop one): drydockd destroys again after each `retry_after` until
  the module succeeds or the wait runs out, and then answers as the last
  destroy did.
- `idempotent`: resume of an environment the observer holds running or
  starting makes no vendor call, nor does suspend of one it holds stopped or
  stopping when the module's resume token is the environment id
  (`token_is_id`); otherwise suspend asks the vendor for the token. The
  observer's view can lag the vendor by up to one observation interval, so a
  skip can answer for a state changed out of band since. Without `settle`, a
  skipped call can answer while the transition is still under way. Destroy of
  an environment absent at the vendor, or of one already being destroyed,
  succeeds; on a `shared_account` an id the observer does not hold is still
  refused (see `ownership`).
- `ownership`: on a `shared_account`, what the instance makes carries
  `drydock.provider=<instance>`, and drydockd lists only what carries it.
  Destroy, suspend, resume, reach, relay, exec, file upload and export act
  only on an environment drydockd's observer holds as the instance's: one its
  own provision returned, or one it holds with the tag. The check reads what
  the observer holds and makes no vendor call. An id the observer holds
  nothing of is refused as unknown, so just after drydockd starts, before its
  first list, a call on one of its own environments is refused and may be
  retried; so is a repeated destroy once a list no longer shows the
  environment. Inspect is not checked: it changes nothing. On an
  `owned_account` nothing is tagged, filtered or refused. Only a module that leaves ownership to drydockd (does
  not declare `owner_scoped`) takes `owned_account`.

### Labels

A provision under a label that already names a live environment of the
instance answers that environment (200) instead of making a second one. A
module that declares `exclusive_label` does this itself; for any other,
drydockd lists the instance's environments before the create, one list per
provision, and holds one provision of a label at a time, through its settle
wait, so a second provision of the label waits for the first to answer. Where
drydockd starts the agent itself (the upload bootstrap), it holds the label
through the agent's upload and start too, for every module, so the second
answers the environment with its agent running. Each hold is within one drydockd, and a label is its [caller](#callers)'s own: two drydockds sharing an instance on one account
can still race.
The declaration clients read states `exclusive_label` for every instance.
A take-up answers like a create: under `settle` a running or starting
environment is waited on as usual, and a stopped one, or one in an unknown
state, fails at once with `left` naming it, until the client destroys it. That
holds for a module that declares `exclusive_label` too: a `local` or `ssh_host`
vessel taken up stopped fails where it was once answered. A successful
provision is a usable environment. The module's own steps after create (a module that starts the
agent, for one) do not run again, except that `docker_engine` starts a container a provision made
and never started, having ended between the two; drydockd's own agent upload runs again where
it is the bootstrap, putting the agent in only when it is absent. It uploads
the agent under another name and moves it into place once it is whole, so an
upload cut off by a client that hung up is never taken for the agent: a retry
of the label uploads it again.

Once the vendor has made an environment, nothing removes it after a failed
provision, neither drydockd nor a module; a module undoes only a half-made
environment that nothing could find later (a `local` or `ssh_host` vessel
whose record was never written). The failure answer says what it left beside
the error, in `left`:

```json
{"kind": "unavailable", "reason": "environment sb-7f3a is still \"starting\" after 120s waiting to be running",
 "left": {"kind": "made", "provider": "modal", "id": "sb-7f3a"}}
```

`made` names the environment the vendor made, or the provision took up,
before a later step failed: start, the agent's upload or hello, the settle
wait, or a take-up found stopped. `none` says the vendor made nothing.
`unknown` says whether it did cannot be known: the answer to the create was
lost or unreadable (a proxy's included), the vendor failed the create other
than by refusing it, or the provision's deadline passed, during the settle
wait too. A retry of the label finds what an `unknown` provision made. A
client reads `left` on every failed provision, whatever its class: a `refused`
one can still name an environment. What a provision left stays listed under
its label: the client destroys it, retries the label into it, or keeps it to
look at. A launch's failure says the same.

### Settling what drydockd starts

An operation drydockd starts on an environment (provision, suspend, resume or
destroy) is seen to settle within moments of the vendor's switch, not at the
observer's next list, whether or not `settle` makes the call wait for it. On
an instance without a relay, once the vendor accepts the operation drydockd's
observer inspects that environment alone, 250 ms later and then twice as long
after each inspect, up to every 2 s. When the vendor says it has settled
(running after a provision or resume, stopped after a suspend, gone after a
destroy, or gone or in an unknown state after any), the observer lists at once,
and the list records the transition as any list does. The watch ends when the
observer holds the environment settled, logging the time it took as
`settle_ms` (`operation settled`), or after `wait_seconds`; the environment
is then seen at the observer's usual interval. Other environments are still
listed at that interval. Each watched environment costs one inspect per
probe, as a route call under the module's declared rate limits, so N
operations started together make up to N inspects every 2 s while they
settle. With a relay the vendor's own events settle it, and
there is no watch.

### Vendor events

A module declares its `ways_in`: how drydockd can hear of a change. Most
modules have `poll` (list at an interval); Daytona also declares `webhook`, its
`sandbox.created` and `sandbox.state.updated` deliveries, and E2B its six
`sandbox.lifecycle.*` deliveries. Sprites and Docker Engine declare `feed`: a stream of
the vendor's events that drydockd follows itself, with no relay. drydockd
opens the stream through the module, lists once it is open (as Fly says to,
so no change falls between the list and the stream), reads each line as an
event observed by `feed`, and opens it again, and lists again, when it ends
or stays silent for three of its heartbeats. It waits a second before
opening a failed feed again, twice as long after each failure up to a
minute, and beside the feed lists every `poll_seconds` to fill gaps: 300 by default, or
the module's own interval where it declares `poll` too, as Docker Engine does. For webhooks the installation
chooses: an instance reads its vendor's webhooks from a
[webhook relay](https://github.com/flotilla-org/flotilla.work) stream when
given one:

```toml
[providers.daytona.events]
relay = "https://relay.example/i/drydock"
source = "daytona"
token = { file = "~/.config/drydock/relay.token" }
poll_seconds = 300
```

`relay`, `source` and `token` go together; `poll_seconds` may be given alone,
to change the listing interval. With a relay drydockd still lists, every
`poll_seconds` (300 by default), to fill gaps. Each event says how it was
observed (`observed.way`: `webhook` with its `delivery_id`, `feed`, `poll`,
or `reconstruction`) and carries the vendor's state verbatim (`vendor`, without
tags). What a delivery does not state stays absent: Daytona's body gives no
cause for a stop or a destruction (`cause` is then absent, unless drydockd
asked for the change), and no labels or
size; E2B's names its change (`sandbox.lifecycle.paused` is the vendor state)
and gives a kill's `kill_reason` as the vendor reason, but no cause.
Transitional states arrive as `transitioning` events. drydockd stores the
relay cursor under its run directory (`events/<instance>.cursor`) and resumes
from it after a restart. With no stored cursor, or when the relay reports a
`gap` (deliveries lost to its retention), drydockd lists the provider and
marks what changed as a `reconstruction`. The first delivery for an id
drydockd does not hold is its creation; `sandbox.created` states no drydock
state, only Daytona's own (`unknown`). On a `shared_account` deliveries for an
id this instance neither listed nor made are held until its own provision
returns that id, then applied in order; the next list drops any still held. Several drydockd instances reading one account's events are not
designed for. Without `events`, observation is polling alone, as before.

With `settle` and `idempotent` false, each verb is the module's own
operation, answered as the vendor answers it. `semantics` is server-only:
hosts never receive it. Lists report what the vendor lists, so a row may be
`gone` or `destroying`; `Environment::live` says whether it is neither. The
[Rust host](crates/drydock-host/README.md) is a compiled module loader serving
the public API over [`drydock-provider`](crates/drydock-provider); the server
reaches it through the same routes a client uses against the server. Earlier
language-host policy ownership descriptions are superseded by this split.
