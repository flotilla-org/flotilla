# Provider credentials

What each provider module needs from its credential. Mint keys with exactly these permissions. A key missing one fails in ways that are hard to read: Daytona's list returns nothing instead of an error.

## The user an image declares

Every environment that runs an image reports the image's `User` as `image_user`. `docker_engine` reads it from the container. No other vendor states it, so their modules read the image's config from its registry (its manifest, then its config blob, by digest) at prepare, with the request's pull credential. The prepared form carries it as `image_user`, so a provision reads no registry and a host restarted in between still knows it. A read that fails is a warning in a Rust host's log, `image_user` is absent, and the prepare goes on. An environment keeps the user it was made with:

| Module | Where the user is kept |
|---|---|
| `archil`, `daytona`, `docker_sandboxes`, `modal`, `namespace`, `runtime`, `sprites` | the `drydock.image-user` label or tag |
| `e2b` | the `drydock.image-user` metadata entry |
| `sail` | `DRYDOCK_IMAGE_USER` in the Sailbox's environment, which every process in it sees: a Sailbox has no labels |
| `tensorlake` | the registered image's name, after `-u` in base32: a sandbox has no labels, and its row states its image. Images registered under the older names are built again once |
| `firecracker`, `hyperv` | the VM's record |

In a tag, `_` alone is an image that declares no user. The TypeScript host's modules (`modal`, `namespace`) store any other user as it is; the Rust host's write letters, digits, `.` and `-` as they are and any other byte as `_` and two hex digits. A user too long for the vendor's tag is reported by the provision and not kept. Environments made before this was recorded report none.

The vessel's agent runs as root whichever user the image declares. Archil runs a command as the image's user unless it names one, so drydock names root in each. Namespace takes the user from the image, so the image drydock registers has root as its `User`. Daytona's toolbox runs as the image's user and takes no other: on the `registry_pull` route drydock's build ends in `USER root`, but on the `provider_push` route the image is registered as it is, so there an image that declares another user runs the agent as that user.

## Daytona (`daytona`, Rust host)

Credential: an API key, as a plain token file. Configuration also needs `organization_id` and `ssh_host_key`.

Create it on the Daytona website (Dashboard → API Keys → Restricted); the CLI can't create keys. Read on sandboxes, snapshots, registries and regions is always granted.

| Permission | Used for |
|---|---|
| Sandboxes: Write, Delete | create, start, stop, exec, delete |
| Snapshots: Write, Delete | create and activate (prepare) |
| Limits: Read | `GET /organizations/{id}/usage` (quota) |
| Billing: Read | the analytics usage aggregate (usage) |

Leave the rest off.

Known problem (2026-10-30): `GET /sandbox` returned an empty list for our key while sandboxes were live, so drydock couldn't see the sandboxes it made, including leaked ones. Read on sandboxes is always granted, so the key's permissions aren't the cause; it is not yet understood. Fetching one sandbox by ID or name works.

## Docker Sandboxes (`docker_sandboxes`, Rust host)

Credential: a Docker personal access token and its owner, as JSON, `{"username": …, "personal_access_token": …}`. It is exchanged at Docker Hub (`token_exchange_url`, default `https://hub.docker.com/v2/auth/token`) for a short-lived access token, as Docker's SDK does; the module keeps that token in memory until a minute before it expires, and exchanges again after. An access token that states no expiry is not kept, so each verb then costs an extra Docker Hub call. Docker's API rejects a bare personal access token as the Bearer, so the module rejects a plain token file before any call.

Create the token on Docker Hub (Account settings → Personal access tokens), for an account with Cloud Sandboxes access. The API is experimental: Docker says features and behaviour may change. The module translates: provision, list, inspect, destroy, suspend and resume are Docker's own operations, and rows carry Docker's `status`, its `failure` message and the sandbox's labels in `vendor`. On a `shared_account` (the default) it labels what it makes with `drydock.provider`, and drydockd lists, destroys, suspends and resumes only sandboxes that carry it; Docker's list filters by no label, so the module lists the whole account. On an `owned_account` nothing is labelled or filtered, so use an account that holds only drydock's sandboxes. The client's label is the `flotilla.label` label, and who it was made for the `drydock.caller` one; provisioning a label again takes up the live sandbox it names (see [Labels](../README.md#labels)).

| Call | Used for |
|---|---|
| `POST /v1/sandboxes` | provision |
| `GET /v1/sandboxes` (every page) | list |
| `GET /v1/sandboxes/{id}`, and `GET /v1/sandboxes/{id}/network-policies` while it is running | inspect |
| `GET /v1/sandboxes/{id}`, then `DELETE /v1/sandboxes/{id}` | destroy |
| `GET /v1/sandboxes/{id}`, then `POST /v1/sandboxes/{id}/stop` or `/start` | suspend, resume (the resume token is the id) |
| `POST /v1/sandboxes/{id}/endpoint-credentials` | a five-minute credential for the sandbox's endpoint, for each exec, upload and relay |
| endpoint `POST /v1/processes/exec` | exec |
| endpoint `PUT /v1/files/directories`, `PUT /v1/files/content` | the agent's upload |
| endpoint `POST /v1/processes`, then the `interact` WebSocket | relay (reach) |

Docker's spec names the permission each call needs: `sandboxesRead`, `sandboxesCreate`, `sandboxesDelete`, `sandboxesLifecycle`, `sandboxesCredential` and `networkPoliciesRead`, and `sandboxesExec` and `sandboxesFilesWrite` on the endpoint credential. It does not say how a personal access token's scopes map to them; the live run uses a token that can do all of these.

- Every change of a sandbox (delete, stop, start) needs the etag of its last read, so each is a read and the change. A sandbox that changed in between is Docker's 412, reported as unavailable.
- Images: Docker runs a public image by digest (`imageRef`). Its API takes no credential for a private registry, so prepare refuses one, and a private image needs a staging registry (`pull_from`) that Docker can pull from anonymously. Prepare makes nothing at Docker.
- Sizes are Docker's fixed shapes: Micro (1 CPU / 2048 MiB), Small (2 / 4096), Medium (4 / 8192), Large (8 / 16384) and XL (16 / 32768). Any other size is refused before the call. Docker takes no disk size, so ask for no disk; rows report no granted size, since Docker states no disk.
- drydockd uploads the agent (upload bootstrap) through the sandbox's file API and starts it through exec. Docker's PID 1 is its own init, not the image's entrypoint, and a process started through exec keeps running between execs and across stop and start.
- Reach is a relay: a process running `drydock-agent --bridge`, its stdin and stdout carried over the interact WebSocket with the endpoint credential. The endpoint credential lasts at most five minutes; whether Docker closes an interact stream when it expires is for the live run to show.
- Egress: open only. Docker's create takes a sandbox's own policy (`networkPolicies`), but installs it beside the account's default layer, which allows every network: a live deny-all create left the sandbox open (effective `allowNetworks` `**` from layer `default`, no `attached` document installed). The spec states no way for a sandbox's own policy to narrow egress below that default, so the module refuses deny-all in those terms and sends no policy. Restricting egress is the account's governance (org or owner layers), outside this API. Inspect still reports what Docker states: `enforced` only when, for that sandbox, a deny-all policy holds its own (`attached`) document and every effective allowed network comes from that document. The policy identity is Docker's `revision`. Docker states a sandbox's policy only while it runs (otherwise 409 `failedPrecondition`), so inspect of a stopped or starting sandbox states no egress.
- Platform: `linux/amd64` only. Docker's spec lists no platforms, so the module declares the one it asks for at create, and prepare refuses any other (for example `linux/arm64`).
- Docker's stop keeps memory and disk, and start resumes in about two seconds. Docker does not say who stopped a sandbox, so a stopped row has no cause. Docker caps a sandbox at 24 hours.
- The module declares no usage (Docker has no usage API) and no quota. Docker's quota refusals carry a `QuotaFailure` detail and are reported as exhausted quota.
- drydockd observes sandboxes by listing them every `poll_seconds` (default 30). An exec may run `exec_seconds` (default 60), and the agent's upload `upload_seconds` (default 300).
- The personal access token goes to `token_exchange_url` only, and the access token it is exchanged for as a Bearer header to `api_url` (default `https://connect.docker.com/sandboxes`). Endpoint calls carry only the sandbox's short-lived credential. Change those settings only to hosts you trust with the token.

## Docker Engine (`docker_engine`, Rust host)

Credential: none. The engine has no authentication of its own: whoever can open its socket, or holds a client certificate its TLS endpoint trusts, controls it, and with it the engine's machine (a container can be made with any host path mounted, as root). Leave the instance's `credential` unset. The module reads its access from settings, and a request never carries it.

`endpoint` is required unless the instance has a `parent`: an instance with neither is refused when it is configured. It is a Unix socket on drydock's machine:

```toml
[providers.engine]
module = "docker_engine"
image = "ubuntu@sha256:…"
size = { cpus = 2, memory = "4GiB" }   # no disk: the engine sets no per-container disk
egress = "open"
semantics = { settle = true, idempotent = true }

[providers.engine.settings]
endpoint = "unix:///var/run/docker.sock"
```

or TCP with TLS and a client certificate, the three files as `dockerd --tlsverify` and `docker --tlsverify` use them:

```toml
[providers.engine.settings]
endpoint = "tcp://engine.example.net:2376"
tls = { ca = "/etc/drydock/engine/ca.pem", cert = "/etc/drydock/engine/cert.pem", key = "/etc/drydock/engine/key.pem" }
```

or, for an engine on another machine, a Unix socket on a parent instance's machine, which the parent carries each connection to. The engine's socket is not exposed beyond its machine, and the instance takes no `endpoint` in its settings:

```toml
[providers.b1-engine]
module = "docker_engine"
image = "ubuntu@sha256:…"
size = { cpus = 2, memory = "4GiB" }
egress = "open"
semantics = { settle = true, idempotent = true }
parent = { instance = "b1", endpoint = { unix = "/run/user/1002/docker.sock" } }
```

- `parent` names another instance by its name, here [b1's `ssh_host` instance](#ssh-host-ssh_host-rust-host), and an endpoint on its machine, here the rootless engine's socket of the user b1's instance signs in as. `ssh_host` and `local` instances can be parents. drydockd makes a socket for the instance, `parents/<digest>.sock` under its runtime directory, named by a digest of the instance's name so that it stays put when the configuration is reordered. It gives that to the module as its endpoint, and for each connection the module opens there asks the parent for a stream to the engine's socket. drydockd asks for no other stream, and the parent's stream call is not on drydockd's API. The module speaks to it as to any local socket. The child's declaration (`GET /v1/providers/b1-engine`) shows that socket as `endpoint`; `docker -H unix://<it>` reaches the same engine. Whoever can open that socket controls the engine, and with it b1, so it is made as the exposures' sockets are: in a directory of mode 0700, the socket 0600, both owned by the user drydockd runs as. drydockd removes it when it stops and makes it again when it starts; a configured instance cannot change without a restart.
- Refused when drydockd reads its configuration, so that it does not start: a parent that is not configured, parents that form a cycle, an endpoint path that is not absolute, an `endpoint` key written beside `parent`, a `parent` on an instance of a module that cannot be given its endpoint (`docker_engine` is the only one that can), and a parent whose module carries no streams to that form of endpoint (the parent's `capabilities.carries`). So is a `parent` that names an `environment`: only a [carried instance](../README.md#carried-instances), put while drydockd runs, has one. A `parent` beside an `endpoint` setting is refused when the module configures the instance.
- An engine that runs inside an environment, `dockerd` in a sandbox for instance, is not configured: a client carries an instance to it while drydockd runs, with `PUT /v1/providers/{name}` and a `parent` that names the environment. The module's recipe starts the engine there: `dockerd --host unix:///var/run/docker.sock` as a service of the sandbox's agent, run as the agent's user, which needs `dockerd` on the image's PATH and, to make containers, a user that can run it (root, or rootless Docker's setup). A `parent.endpoint` carries an engine the client started itself instead. See [Carried instances](../README.md#carried-instances).
- While the parent is not ready, the child's readiness is `parent_not_ready`, naming the parent and saying why, and its calls are refused as unavailable with that reason. A stream the parent cannot open, the engine's socket missing on b1 for instance, ends the module's connection, which the module reports as the engine not answering; the child's readiness stays its own, and drydockd logs the parent's reason against both instances. While drydockd is starting, the parent's host opens each stream once it has configured the parent, so the child's first look at its engine, made while it is configured, reaches it: that look is where `docker_engine` learns the engine's platform.
- `endpoint` is `unix://` and an absolute path, or `tcp://` and a host and port. TCP without `tls` is refused, and so is `tls` with a socket. The engine's TLS certificate is checked against `ca` alone, for the endpoint's host: a name against the certificate's DNS names, an IP address against its IP addresses. Its common name is not read, so a server certificate made without `subjectAltName` fails each call with a TLS error that the certificate is not valid for that name.
- Settings for a host that carries many crews, each optional (`overcommit` is the instance's own key, [beside `module`](../README.md#machine-memory)):

  | Setting | Type | Absent |
  |---|---|---|
  | `slice` | string, a systemd slice's unit name such as `"crews.slice"` | the engine's own default parent (`system.slice`, or the user's slice on a rootless engine) |
  | `cpu_shares` | integer, 2 to 262144: each container's CPU weight against the others beside it, as Docker's CPU shares | the engine's default, which weighs as 1024 |
  | `poll_seconds` | integer, seconds between lists that repair the events | 30 |

  Every container the instance makes gets both; one made before a change keeps what it was made with. The slice's limit is the slice unit's own: set `MemoryMax=` there. The module neither makes nor checks the unit, and systemd starts a slice that has no unit file without any limit. A slice needs the engine's systemd cgroup driver (`CgroupDriver` in `/info`), and with another a provision is refused. On a rootless engine the slice is the user's (`~/.config/systemd/user`), under that user's own limits.
- Inspect reports each container's `resources`: its memory use, page cache included (`memory_stats.usage`), its memory and swap limits, CPU shares and slice, whether a process of it was killed for memory since it last started (`OOMKilled`, under its own limit or the slice's), and once it has exited its exit code. A running container can have had such a kill: the engine counts every process in it. What the engine does not state is absent, never zero or false. List rows and events carry none of it.
- Devices ([README](../README.md#devices)): the instance offers the CDI devices the engine lists (`DiscoveredDevices` in `/info`, Engine 28.2 and later). It leaves out `all`, and an NVIDIA card's UUID where the card has another name. A container is given a device through a `cdi` device request. How an amount is held is the instance's own `devices` key, beside `module`: absent, amounts are counted and not overcommitted; `devices = { hold = "limit" }` makes them limits, also not overcommitted. An amount held as a `limit` is set as `NVIDIA_GPU_MEMORY_LIMIT`, in whole MiB rounded down, which the CDI hook of the NVIDIA Container Toolkit applies to the container's own control group. What was asked for is kept in the container's `drydock.devices` label.
- The engine does not know of a kill by systemd-oomd: it states exit code 137 and `OOMKilled` false. Inspect then names the container's scope, `killed_unit` (`docker-<id>.scope`, with the systemd cgroup driver), and drydockd looks for that scope in the journal of the engine's machine, from a minute before the end the engine states. Where systemd-oomd killed it, `resources` has the journal's own line as `oomd_kill`. The journal is read with `journalctl` by the instance nearest the machine: the `ssh_host` or `local` instance that is the engine's parent, or this instance where its own `endpoint` is a Unix socket. An engine reached over TCP, or inside an environment, has no journal drydock can read. The user that reads it, the `ssh_host` instance's `user` or the one drydock-host runs as, needs to see the system's messages, by membership of the `systemd-journal` group for instance (`usermod -aG systemd-journal <user>`, then a new session). Where it cannot, the kill stays unexplained: journalctl leaves out what it may not show, without an error.
- State changes come from the engine's event stream, `GET /events`, which drydockd follows for as long as it runs; the list every `poll_seconds` finds what the stream missed. The engine sends no heartbeat, so a silent stream is not known to be dead until it ends.
- drydock-host reads the three files when the instance is configured, and keeps the certificate and key in memory for as long as the configuration stands. Give them to the user drydock-host runs as, readable by it alone. A changed file takes effect when the instance is configured again. A file that cannot be read or parsed fails the configuration; a certificate the engine no longer accepts, an expired one for instance, fails each call with the TLS error, and readiness reports it.
- Making the client certificate: Docker's [Protect the Docker daemon socket](https://docs.docker.com/engine/security/protect-access/) shows the CA, the server certificate and the client certificate (`extendedKeyUsage = clientAuth`). Any client the CA signs has full control of the engine, so use a CA of the engine's own, signing nothing else.
- The socket: the user drydock-host runs as needs read and write on it, usually by membership of the `docker` group, which is root on that machine.

- Egress capture ([README](../README.md#egress-capture)): the module declares the `transparent_proxy` route, and creates every container with `CapAdd: ["NET_ADMIN"]` for the agent's capture table. Only root's processes hold it: the engine starts a process of any other user, as a crew's are, with no capabilities. Guest root can alter the table, so capture is not enforcement. The agent runs the image's own `nft` (`/usr/sbin/nft`, from the `nftables` package), so a container that captures needs an image that has it; without it `PUT …/egress` answers `ready: false`, naming the missing `nft`. A container made before this module declared capture has no `NET_ADMIN`, and capture there fails the same way, naming the error nft gave.

The module speaks Engine API v1.44 (Engine 25 and later): every request path starts `/v1.44/`, so a newer engine answers as v1.44 does. `GET /info` alone names no version, because an engine leaves its devices out of an answer to v1.44. An older engine refuses each call with its own message, and the module reports that.

| Call | Used for |
|---|---|
| `GET /version`, then `GET /info` | readiness, the platform the module declares (the engine's `Os` and `Arch`), and `remaps_users` (`name=userns` or `name=rootless` in its `SecurityOptions`) |
| `POST /images/create` (`fromImage` by digest, `platform`, the registry credential in `X-Registry-Auth`), read to the end of its progress stream; then `GET /images/{reference}/json` | prepare |
| `GET /info`; `GET /volumes/{name}` of each named volume mounted; `POST /containers/create`; `POST /containers/{id}/start`; `GET /containers/{id}/json` | provision |
| `POST /containers/{id}/stop`; `POST /containers/{id}/start` | suspend, which keeps the container's files and ends its processes; resume |
| `GET /containers/json?all=1`, filtered by the `drydock.provider` label on a `shared_account`; `GET /containers/{id}/json` once for each of drydock's containers, for its size | list |
| `GET /containers/{id}/json`; `GET /containers/{id}/stats` (`stream=false&one-shot=true`) of a running container; on a rootless engine, the start of `GET /containers/{id}/archive` of each `host_path` mount | inspect, with the user the image declares (`Config.User`: drydock creates the container without naming another) as `image_user` |
| `GET /events`, filtered to containers and their state changes, and by the `drydock.provider` label on a `shared_account` | the feed |
| `DELETE /containers/{id}?force=1&v=1` | destroy |
| `POST /containers/{id}/exec`, `POST /exec/{id}/start` (the connection is taken over), `GET /exec/{id}/json` | exec, and relay (reach) |
| `PUT /containers/{id}/archive` | the agent's upload, after `mkdir -p` of its directory through exec |
| `GET /info`, and list's calls | quota: the machine's CPUs and memory, and the engine's count of running containers |

- Control is the Engine API alone: the module runs no command on the engine's machine and assumes no shared user id.
- Storage: a provision's `mounts` go in the create's `HostConfig.Mounts`, a `host_path` as a bind of that path on the engine's machine and a `volume` as the engine's volume of that name, read-only when asked. The engine mounts only when it creates a container, so `storage` declares both kinds attached at provision alone, and attach and detach on a running container are refused. The engine's own refusal passes through: a bind of a path missing on its machine fails the create, naming the path. The engine would make a named volume that does not exist, so the module asks for each one (`GET /volumes/<name>`) before the create and refuses one the engine does not have, naming it, with nothing left. The lookup is best-effort: a volume removed between it and the create is made again by the engine. Inspect reports the container's `Mounts` among those it was created with, so the volumes an image's `VOLUME` made, which are the container's own disk, are left out; list rows report no mounts. On a rootless engine inspect also reports each `host_path` mount's `owner` as the guest sees it, from the first entry of the path's archive: `0:0` where the engine's user owns the path, and the overflow id (65534) for an owner the guest has no id for. It is absent when the archive cannot be read, and on any other engine: one with `userns-remap` states its machine's ids, not the guest's. Destroy removes the container and those anonymous volumes; bound paths and named volumes stay. Nothing is chowned: a client that wants files written as another user names it as the exec's or service's `user`.
- Images: the engine pulls by digest, for the platform the engine states, with the prepare request's registry credential sent in that pull alone. Nothing is stored on the engine's machine, and pulled images stay there (drydock does not remove them).
- Sizes: CPUs as `NanoCpus`, memory as `Memory` (and `MemorySwap` the same, when the engine states it can limit swap). A provision is refused, with the engine's own words, when `/info` does not state that it enforces memory limits and CPU quotas (rootless Docker without cgroups is one such engine), and a container whose create answers with warnings is refused with them, the container left as the engine made it (named in the failure's `left`; a retry of the label finds it without those limits and does not start it either): the engine discards a limit it cannot apply and warns. The engine sets no per-container disk, so ask for no disk. Rows report as granted size the `NanoCpus` and `Memory` the engine states for the container, and none when it states either as unlimited.
- Each container runs `sleep infinity` under the engine's init (`Init`), with the image's entrypoint replaced, so the image needs `sleep` and `sh`. Every exec, the agent's included, runs as root (`User` 0), whatever the image's `USER`, unless an exec request names its `user`. drydockd uploads the agent after start and runs it through exec. When the engine refuses the start, or the inspect after it fails, the provision answers with that failure, and its `left` names the container, which stays on the engine until the client destroys it, or provisions the label again: a container made and never started, as when a provision's deadline passes between the two, is started then. An image without `sleep` still starts: the provision succeeds, the container exits with 127, the launch fails at the agent upload (409, the container is not running), and the stopped container stays listed until destroy removes it.
- Reach is a relay: a process running `drydock-agent --bridge` through exec, its stdin and stdout carried over the connection the engine takes over. The engine has no port or socket forwarding.
- Egress: open, or deny-all with no destinations, which is `NetworkMode: none`: the container has no network at all, and exec and the file calls still work. Inspect and list report egress enforced when the container's `NetworkMode` is `none`. Deny-all with destinations is refused: the engine has no allow-list.
- On a `shared_account` (the default) the module labels what it makes with `drydock.provider` and lists with the engine's label filter; drydockd acts by id only on containers that carry it. On an `owned_account` nothing is labelled or filtered, so use an engine that runs only drydock's containers. The client's label is the `flotilla.label` label; provisioning a label again takes up the live container it names (see [Labels](../README.md#labels)). The container's name is a digest of the instance and the label (and a Tender [caller](../README.md#callers)), so two creates of one label that race past drydockd's hold, from two drydockds for one, meet the engine's name conflict, and the second answers the first's container. So the module declares `exclusive_label`.
- Rows carry the engine's state name in `vendor`; inspect adds its `ExitCode`, `OOMKilled` and `Error` as the reason. A stopped row has no cause: the engine does not say who stopped a container.
- An exec runs up to `exec_seconds` (default 60); the engine has no exec timeout, so a command still running then keeps running after drydock stops reading it, until it ends or the container is destroyed: the API has no call that ends an exec'd process. A pull may take `pull_seconds` (default 600), and an upload `upload_seconds` (default 300). drydockd lists containers every `poll_seconds` (default 30).
- The module declares no usage. Quota is the engine's `NCPU` and `MemTotal` as limits, the granted sizes of drydock's containers, stopped ones included, as in use, and the engine's count of running containers, all of them. With a parent that states its machine's memory, that is the memory limit instead. The engine admits nothing: drydockd refuses a provision whose memory does not fit the machine (see [Machine memory](../README.md#machine-memory)).

## Firecracker (`firecracker`, Rust host, Linux x86_64)

Credential: none. The module runs microVMs on the machine drydock-host runs on, through `/dev/kvm`, as the user drydock-host runs as; no step needs root. Leave the instance's `credential` unset.

```toml
[providers.feta-fc]
module = "firecracker"
image = "ubuntu@sha256:…"
size = { cpus = 2, memory = "4GiB", disk = "20GiB" }   # disk: the data drive
egress = "deny-all"

[providers.feta-fc.settings]
cache = "/srv/scratch/drydock/feta-fc"
firecracker = "/srv/scratch/drydock/bin/firecracker"
kernel = { path = "/srv/scratch/drydock/kernels/vmlinux-6.18", sha256 = "…" }
```

- `cache`, `firecracker` and `kernel` are required, as absolute paths: the module assumes no path, user or uid. `cache` holds everything the instance makes: `bases/` (one read-only ext4 per image digest), `vms/<id>/` (a VM's record, drives, sockets, Firecracker's configuration and any snapshot), `work/` (prepare's scratch) and `quarantine/`. Unix sockets must fit in 108 bytes, so a `cache` path too long for a VM's socket is refused. Two instances need two caches.
- The kernel is drydock's own, built from Firecracker's guest config for 6.18 and [`crates/drydock-init/kernel/drydock.config`](../crates/drydock-init/kernel/drydock.config), as its [README](../crates/drydock-init/kernel/README.md) says. Its `.config` sits beside it (`<path>.config`). Configure is refused when the kernel's SHA-256 is not the one `sha256` names, or its `.config` does not build in (`=y`) every option the fragment lists, naming the missing ones. The digest and `.config` are checked again before each boot and each restore, so a kernel changed since configure is refused rather than booted under the identity rows report. Each VM records the kernel it booted, as its release and digest, and rows report it in `vendor.tags.kernel`.
- Other settings: `mke2fs` (default `mke2fs` on PATH; 1.47.1 or later, which reads a tarball), `writable_bytes` (default 4 GiB, each VM's writable drive), `memory_overhead_bytes` (default 128 MiB, the VMM's own memory beyond the guest's), `vsock_port` (default 1024, the agent's), `nofile` (default 2^20, the agent's open-file limit), `snapshot_seconds` (default 300), `unpacked_bytes` (default 64 GiB: the most one prepare's layers, the tools image's included, may unpack to; a layer past it is refused) and `poll_seconds` (default 5).
- Readiness: the host must be x86_64, `/dev/kvm` must open read-write, `firecracker` must be executable, `mke2fs` must be 1.47.1 or later and make a small filesystem from a tar (readiness tries it in `work/`: e2fsprogs built without libarchive passes the version and fails here; on Debian and Ubuntu, building e2fsprogs needs `libarchive-dev`), and a systemd user manager must answer on the session bus with the `memory` and `cpu` controllers delegated to its cgroup. A host without one of these is `missing_tool`, naming it. Delegation is systemd's `user@.service` `Delegate=`; distributions delegate `memory` and `pids` by default and `cpu` only when configured (`systemctl edit user@.service`, `[Service] Delegate=cpu cpuset io memory pids`). `loginctl enable-linger <user>` keeps the user manager, and the VMs, running without a session.
- The user drydock-host runs as needs `/dev/kvm`, usually by membership of the `kvm` group, and the user manager must have started with that membership: units take the manager's groups, not a later login's. After adding the user to `kvm`, restart the manager (`systemctl restart user@<uid>`, or log out every session with lingering off) before configuring.
- Tested with Firecracker v1.18.0 (x86_64), its API as of that release: `PUT /snapshot/load` with `mem_backend` and `clock_realtime`, `GET /vm/config`, and the `entropy` device.

| Step | How |
|---|---|
| prepare | the image and the tools image pulled by digest with drydock's OCI client (each layer read in ranges and checked against its digest), their layers applied in order into one tar (whiteouts, opaque directories, owners, modes and extended attributes kept; the tools image's `/opt/drydock` holds the init and the agent), then `mke2fs -t ext4 -d <tar>` into `bases/<prepared id>.ext4`. Once per image digest; the tools digest is not part of the key. |
| provision | `vms/<id>/`: two sparse ext4 drives (`mke2fs` without contents), Firecracker's configuration file and the record; then D-Bus `StartTransientUnit` of `drydock-fc-<cache digest>-<id>.service`, its `ExecStart` `firecracker --api-sock … --config-file …`, with `MemoryMax` (the size's memory and the overhead), `MemorySwapMax=0`, `CPUQuotaPerSecUSec` (the size's CPUs) and `RemainAfterExit` |
| list, inspect | `vms/*/record.json`, D-Bus `ListUnitsByPatterns`, and for a running unit Firecracker's `GET /` (state) and `GET /vm/config` (devices); for an ended unit its `Result`, `ExecMainCode` and `ExecMainStatus` |
| destroy | D-Bus `StopUnit` then `ResetFailedUnit`, then `vms/<id>/` removed, data drive and snapshot included |
| pause | `PATCH /vm {"state": "Paused"}`: the vCPUs stop, the VMM and the guest's memory stay |
| suspend | `PATCH /vm` Paused, `PUT /snapshot/create` (full: `snapshot/vmstate` and `snapshot/memory` in the VM's directory), then the unit stopped |
| resume | of a paused VM, `PATCH /vm {"state": "Resumed"}`; of a suspended one, a new unit running `firecracker --api-sock …` alone, then `PUT /snapshot/load` with `resume_vm` and `clock_realtime`, and the snapshot files removed |
| reach, relay | a relay: `CONNECT <vsock_port>` on the VM's vsock socket, answered `OK …`, then the agent's HTTP on that stream |

- The guest: Firecracker boots the kernel with the base as a read-only root (`/dev/vda`), the writable drive (`/dev/vdb`), the data drive (`/dev/vdc`), a vsock device and an entropy device, and no network device. `init=/opt/drydock/drydock-init` makes drydock's init PID 1; its settings are `drydock.*` parameters on the kernel command line, held to Firecracker's 2048 bytes with what Firecracker appends. The init mounts overlayfs (the base below, the writable drive above) and switches root into it, mounts the data drive and binds its `home` and `workspace` at `/home` and `/workspace` (the first boot seeds them from the image), makes `/dev/fd` and `/dev/std{in,out,err}` (devtmpfs makes only device nodes, and the agent's `nft` reads `/dev/stdin`), brings up `lo` and a dummy device `drydock0` holding the default IPv4 and IPv6 routes (`dummy.numdummies=0`, so the driver makes no `dummy0` of its own), and starts the agent on the vsock port with the configured PATH and open-file limit and a bounding set without `CAP_SYS_MODULE` and `CAP_SYS_BOOT`. It reaps orphans, restarts the agent when it exits, and on SIGTERM, SIGINT or SIGPWR ends every process, syncs and reboots, which with `reboot=k` ends Firecracker.
- Egress: deny-all with no destinations only; deny-all with destinations and open are refused, since there is no network device. The `transparent_proxy` route is declared: the dummy device's default routes carry a connection's first packet to the output hook, where the agent's capture takes it, and the guest's only other device is vsock, on which drydockd connects in. Capture needs `nft` in the base, the image's own or the tools image's `/opt/drydock/bin/nft` (see the [agent's requirements](../crates/drydock-agent/README.md)); without it `PUT …/egress` answers `ready: false`, naming it, and the guest still has no way out. Inspect reports egress `enforced` (policy `no-network-device`) when Firecracker's `GET /vm/config` lists no network interface, from the VMM itself.
- Sizes: 1 to 32 whole vCPUs, at least 128 MiB of memory and 64 MiB of disk, each in whole MiB. A disk is required: it is the data drive's size. The writable drive's size is the instance's `writable_bytes`, and the base's is the image's.
- Ended units: a manager `Result` of `oom-kill`, or Firecracker's exit code 12, is gone with cause `host_out_of_memory`; exit 0 (the guest's reboot) is `guest_powered_off`; any other exit or signal is `vmm_exited` with its code (a signal as 128 and the signal). Inspect adds the manager's words as the reason. Firecracker's console and its log go to the unit's journal (`journalctl --user -u drydock-fc-…`).
- Restarts: units belong to the user manager and outlive drydockd. On configure the module reads `vms/`, keeps each directory whose record reads, and moves any other to `quarantine/` with a time stamp; a unit of this cache with no directory is logged and left running for the operator. drydock never empties `quarantine/`: a provision that stopped before writing its record leaves its sparse drives there, and the operator removes what they have looked at. Changes to one VM (provision, pause, suspend, resume, destroy) are serialised per VM, and prepare per base, so one VM's slow stop holds up no other. A VM whose state cannot be read is listed as unknown, with the reason, rather than failing the list. Rows join the records with the unit list, so a VM whose unit is gone reads as gone until destroyed.
- After a resume from a snapshot, the guest's wall clock is moved to the host's (the guest boots with `clocksource=kvm-clock`, the clocksource `clock_realtime` corrects; on `tsc` the guest would stay behind by the time it was suspended), and drydockd's next connection to the agent reads the boot id fresh: nothing of the agent is cached across a suspend.
- The tools image: the base takes `/opt/drydock/drydock-init` and `/opt/drydock/drydock-agent` from the tools image, so it must be one built from a drydock revision with the init (`ci/tools-image`). Prepare refuses an older one, naming it.
- Platform: `linux/amd64` only, on an x86_64 host.
- Not supported: the jailer, tap networking, aarch64, exec and file calls (they go through the agent), mounts of host storage, usage and quota.

## Hyper-V (`hyperv`, Rust host, Windows x86_64)

Credential: none. The module runs Linux VMs on the Windows machine drydock-host runs on, as HCS compute systems (the Host Compute Service, `computecore.dll`), as the account drydock-host runs as; no step needs elevation. Leave the instance's `credential` unset. The account must be in the `Hyper-V Administrators` group (or be an administrator), and the Hyper-V platform must be on (`Microsoft-Hyper-V` with its services; Windows 10 1809 or Windows Server 2019 and later).

```toml
[providers.beaufort-hv]
module = "hyperv"
image = "ubuntu@sha256:…"
size = { cpus = 2, memory = "4GiB", disk = "20GiB" }   # disk: the data drive
egress = "deny-all"

[providers.beaufort-hv.settings]
cache = 'D:\drydock\beaufort-hv'
kernel = { path = 'D:\drydock\kernels\bzImage', sha256 = "…" }
builder = { path = 'D:\drydock\kernels\drydock-builder.cpio', sha256 = "…" }
```

- drydockd and drydock-host run on Windows: drydockd serves its API on an owner-only named pipe (`\\.\pipe\drydock-<digest of the run directory>`), starts each host with `--pipe`, and the CLI and `drydock-client` reach both through rigging's local endpoint. drydockd puts itself in a job object that ends its processes when it ends, so its hosts end with it however it ends and the next drydockd finds their pipes free; the VMs run in HCS's own worker processes, outlive the host, and are adopted again by the next one. What needs a Unix socket or OpenSSH (SSH reach, carried children, inward exposures, Unix destinations) is refused on Windows with that reason; the `local` and `ssh_host` modules are Unix only, and the Hyper-V module is Windows only.
- `cache`, `kernel` and `builder` are required, as absolute paths; `kernel` and `builder` with their SHA-256 digests. `cache` holds everything the instance makes: `bases/` (one read-only VHDX per image digest), `templates/` (one empty ext4 VHDX per drive size and template format, `ext4-<format>-<bytes>.vhdx`), `vms/<id>/` (a VM's record, its three differencing drives, its compute system document, any saved state and how it last exited), `work/` (scratch, one directory per drydock-host process: prepare and the builder VM make bases and templates there, and provision makes each VM directory there and moves it into `vms/` whole; on configure, every other process's directory is removed) and `quarantine/`. Two instances need two caches: each cache's compute systems carry its own owner, `drydock-hv-<cache digest>`.
- The kernel is drydock's own bzImage, built from the same tree as Firecracker's, as the kernel [README](../crates/drydock-init/kernel/README.md) says, with its `.config` beside it (`<path>.config`); configure, each boot and each restore refuse a kernel whose digest or `.config` is not the one checked, as Firecracker's do.
- `builder` is the initramfs every VM boots from, a vessel or the builder VM: `drydock-builder` as its `/init`, and Debian's mke2fs (1.47.1 or later) with libarchive and the libraries they link. Build it on any Linux machine with Docker, from the repository root, and copy `out/drydock-builder.cpio` to the Windows host with its `sha256sum`: `docker build -f crates/drydock-init/builder/Dockerfile --output type=local,dest=out .` Configure refuses a builder whose digest is not the one the settings name, since it makes every base and boots every vessel. The kernel must build in `CONFIG_BLK_DEV_INITRD` (the fragment requires it). There is no Windows mke2fs that keeps a tar's extended attributes, which images with file capabilities need, so the module makes every ext4 filesystem in Linux: see the builder VM below.
- Other settings: `writable_bytes` (default 4 GiB), `vsock_port` (default 1024), `nofile` (default 2^20), `unpacked_bytes` (default 64 GiB), `poll_seconds` (default 5, how often drydockd lists VMs), and the per-operation timeouts `start_seconds` (120: create and start, a restore included), `build_seconds` (1800: one builder VM, from its creation to its exit), `save_seconds` (300), `operation_seconds` (60: any other HCS operation, a pause, a resume, a terminate, reading properties or listing), `connect_seconds` (10: reaching the agent's Hyper-V socket in all) and `connect_attempt_millis` (500: one connect attempt). A connect made before the guest's hv_sock driver is up never completes, so each attempt is given up after `connect_attempt_millis` and made again, until `connect_seconds` have passed; any other failure answers at once, and drydockd's own readiness wait tries again.
- Readiness: `computecore.dll` must load, HCS must list this cache's compute systems for this account (access denied names the account and `Hyper-V Administrators`; a stopped `vmcompute` service says to start it), and the kernel and the builder must be files. A host without one of these is `missing_tool`, naming it.
- State comes from HCS, never from polling: each operation's result is waited for with `HcsWaitForOperationResult` on a blocking thread, within its timeout, and each compute system's exit arrives through its system callback, recorded in `vms/<id>/exit.json`. The only clocks are the timeouts above. Compute systems made through HCS are not Hyper-V Manager's VMs: `hcsdiag list` shows them, `Get-VM` does not.

| Step | How |
|---|---|
| prepare | as Firecracker's up to the tar: the image and the tools image pulled by digest and their layers applied into one tar; then the builder VM makes the ext4 from it on an empty dynamic VHDX, which becomes `bases/<prepared id>.vhdx`. Once per image digest and platform: a prepare that finds the base boots nothing. |
| provision | the empty ext4 template of each drive size, made once by the builder VM; `vms/<id>/`: `root.vhdx` (a differencing child of the base, read-only in the guest), `writable.vhdx` and `data.vhdx` (children of the templates), each made with `CreateVirtualDisk`; `HcsGrantVmAccess` on the kernel, the initramfs, parents, drives and directory for the compute system's id; the compute system document (schema 2.1: `LinuxKernelDirect` with the kernel, the initramfs and the kernel command line, `StopOnReset`, the size's processors and static memory, three SCSI disks, a COM port on a named pipe, `HvSocketConfig` admitting SYSTEM and this account to the agent's port, no network adapter); then `HcsCreateComputeSystem` and `HcsStartComputeSystem` |
| list, inspect | `vms/*/record.json`, joined with what HCS last reported of each compute system this process holds |
| destroy | `HcsTerminateComputeSystem`, `HcsRevokeVmAccess` on the shared files, then `vms/<id>/` removed, data drive and saved state included |
| pause | `HcsPauseComputeSystem`: the vCPUs stop, the guest's memory stays |
| suspend | pause, `HcsSaveComputeSystem` to `vms/<id>/saved.vmrs`, then terminate. The saved state is the suspended vessel's storage and stays until resume or destroy. |
| resume | of a paused VM, `HcsResumeComputeSystem`; of a suspended one, the compute system created again from its document with `RestoreState` naming the saved state, and started |
| reach, relay | a relay: an `AF_HYPERV` socket to the VM's runtime id and the agent's vsock port's service GUID (`<port as 8 hex digits>-facb-11e6-bd58-64006a7986d3`), which the compute system's own `ServiceTable` admits; no registry entry, administrator or network adapter |

- The guest: the kernel boots from the `builder` initramfs (`rdinit=/init`). Linux names SCSI disks in the order their probes finish, which varies from boot to boot, so the initramfs finds each drive by its LUN in `/sys/bus/scsi/devices` (woken by devtmpfs, not a clock): the base at LUN 0, the writable drive at LUN 1 and the data drive at LUN 2. It links them at `/dev/disk/by-lun/<lun>`, mounts the base read-only, moves `/dev` onto it, frees its own files, makes the base the root and executes drydock's init, which mounts the writable and data drives by those links. The line carries `initcall_blacklist=virtio_vsock_init`: the kernel is the one Firecracker boots, with both vsock transports built in, and Linux takes only the first to register, which would be virtio's and leave hv_sock unable to start (`hvs_init` returns EBUSY, and the agent is never reachable). The init is drydock's, as on Firecracker. The init's reboot resets the VM, and `StopOnReset` ends the compute system; Hyper-V reports a guest's panic itself, as a crash. Its serial console is the compute system's COM1 named pipe, named in `vendor.tags.console`.
- The builder VM makes each base and each empty template, since Windows has no usable mke2fs. It is a compute system of this cache's owner named `drydock-hv-<cache digest>-build-<random>`: 2 vCPUs, 1 GiB, booting the same kernel and `builder` initramfs as a vessel (`rdinit=/init`, the Hyper-V line's shared parameters, `initcall_blacklist=virtio_vsock_init` among them, and `drydock.build=tar:<inodes>` or `drydock.build=empty`). Its first SCSI disk is the target, a new empty dynamic VHDX of the filesystem's size made with `CreateVirtualDisk`; its second, read-only, is the flattened tar made a fixed VHD in place, by appending the format's footer. Its document admits no Hyper-V socket service at all. In the guest, `drydock-builder` mounts `/dev`, `/proc` and `/sys`, waits for the drives at LUNs 0 and 1 to appear (each found by its LUN in `/sys/bus/scsi/devices`, woken by devtmpfs, not a clock), and runs the same mke2fs arguments Firecracker runs on its host (`-q -F -t ext4 -b 4096 -E root_owner=0:0 -N <inodes> -d -`), with the tar drive as mke2fs's standard input, since mke2fs reads a tar only from a regular file or standard input. So file types, ownership and extended attributes (file capabilities included) are kept as on Linux. It prints `drydock-builder: started`, then `drydock-builder: made` or `drydock-builder: failed: <step>: <reason>` (`boot` or `mke2fs`), syncs and resets the VM, and `StopOnReset` ends it. drydock-host reads its COM1 pipe and waits for its SystemExited event, within `build_seconds`; the made disk is moved into `bases/` or `templates/`. The builder is never an environment: it has no `vms/` directory and is not listed. It is made with `ShouldTerminateOnLastHandleClosed` true and ended when its run finishes or fails, so HCS ends it with drydock-host however that ends, and configure clears `work/` of what an earlier process left. Its grants are revoked after the run.
- A builder that makes nothing is a typed failure (internal) naming its step, with the end of its console as the provider error: boot (creating or starting it, its kernel or initramfs, or the guest's mounts and drives: nothing printed `started`, or the guest's start failed), mke2fs (mke2fs failed, with its own words on the console, or the guest stopped or ran past `build_seconds` while making), or the copy back (the made disk cannot be stored).
- Egress: deny-all with no destinations only, as on Firecracker; the compute system has no network adapter, and inspect reports egress `enforced` (policy `no-network-adapter`) for a running VM, from the document drydock made it with. `transparent_proxy` capture works as on Firecracker: what the agent captures leaves through its connection with drydockd, the Hyper-V socket.
- Every pause and every suspend resets the guest's Hyper-V sockets: drydockd treats it as a disconnect and connects again after resume.
- Sizes: 1 to 64 whole vCPUs; static memory of at least 256 MiB in steps of 2 MiB (not overcommitted); at least 64 MiB of disk, in whole MiB, the data drive's size.
- Exits, as HCS's SystemExited event reports them (confirmed on a Hyper-V host on 2026-12-13): `GracefulExit`, the guest's shutdown or reset (a `SystemExit` attribution `Shutdown` by `GuestOS`, then the worker's `StoppedOnReset`), is gone with cause `guest_powered_off`; `ForcedExit`, a client's terminate such as `hcsdiag kill` (`Terminate` by `Client`), is `destroyed_at_provider`; an exit for want of memory is `host_out_of_memory`; any other is `vmm_exited` with HCS's status as its code, as a guest crash is (`UnexpectedExit` by `GuestOS`, a `GuestCrash` with its crash parameters, status `0xC0370106`, code -1070137082). Inspect adds the exit type, who began it and how, and HCS's words as the reason.
- Building and installing on Windows: `scripts/build-binaries.sh --release drydock drydockd drydock-host` (from Git's bash) builds `drydock.exe`, `drydockd.exe` and `drydock-host.exe` in `target/release`; install them beside one another, where drydockd finds `drydock-host.exe`. drydock-agent is a Linux program and does not build on Windows. Launch needs the Linux agent beside them as `drydock-agent-linux-amd64` (or named by `DRYDOCK_AGENT_BIN_LINUX_AMD64`): take it from the tools-image release artifact, which carries it beside drydockd, or copy `/opt/drydock/drydock-agent` out of the `linux/amd64` image of the tools index drydock is built with (`crates/drydock/tools-image.txt`), for example with `docker create --platform linux/amd64 <image> /opt/drydock/drydock-agent` and `docker cp`. That agent is the one each base carries, so launch finds it current; another static `x86_64-unknown-linux-musl` build of `drydock-agent` also works, but drydockd then replaces each vessel's agent with it at launch, which costs a reconnect.
- Restarts: vessels' compute systems are made with `ShouldTerminateOnLastHandleClosed` false and outlive drydock-host. On configure the module reads `vms/`, quarantines directories it cannot place, and opens each compute system HCS lists for this cache's owner, watching it again; one with no directory is logged and left for the operator (`hcsdiag kill <id>`).
- Platform: `linux/amd64` guests only, on an x86_64 Windows host. Not supported: Windows guests, nested virtualisation, live migration, network adapters, exec and file calls (they go through the agent), mounts of host storage, usage and quota.

## SSH host (`ssh_host`, Rust host)

Credential: none. The private key drydock signs in with is a file named in the settings. One instance is one machine:

```toml
[providers.b1]
module = "ssh_host"
image = "ubuntu@sha256:…"   # recorded, not pulled: vessels run on the machine itself
size = { cpus = 2, memory = "4GiB" }   # no disk: no per-vessel disk
egress = "open"

[providers.b1.settings]
address = "b1.lab.example.net"
port = 22
user = "drydock"
host_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA…"
identity_file = "/home/me/.config/drydock/b1_ed25519"
# directory = "/run/user/1001/drydock"
```

- `address`, `port`, `user`, `host_key` and `identity_file` are required; nothing is guessed. `host_key` is the machine's raw host public key, as `ssh-keyscan` prints it without the host name, and the connection is refused unless the machine presents exactly that key. drydock reads no ssh_config, known_hosts or ssh-agent of the user it runs as, and needs OpenSSH 8.7 or later as `ssh` on its PATH. A machine behind a jump host cannot be reached yet.
- `directory` is where vessel directories live, an absolute path without whitespace, colons, quotes, backslashes, backticks, `$` or `%` (a shell or systemd would read them). It defaults to `drydock` under the user's `XDG_RUNTIME_DIR` on the machine (`/run/user/<uid>/drydock`), which systemd empties when the machine restarts.
- `identity_file` is an absolute path, on drydock's machine, to the OpenSSH private key, unencrypted (drydock never prompts for a passphrase), readable by drydock-host and by no one else: `ssh` refuses a key file its owner has left readable by group or others, so give it mode `0600`. `ssh` reads it in place each time it connects; drydock never copies it. Readiness reports a missing or unreadable file as a missing credential.

What the machine needs:

- An OpenSSH server that accepts the key for `user`, and a POSIX login shell for it: every command runs as `sh -c` through it.
- Linux, with a systemd user manager for `user` that keeps running without a login: `loginctl enable-linger <user>`. Without lingering the manager, the runtime directory and every vessel end when drydock's connection does, so readiness reports it missing.
- A writable vessels' directory. Nothing goes in `/opt` or `/run` outside it, and nothing needs root.
- For limits, cgroup v2 with the `memory` and `cpu` controllers delegated to the user's manager (`Delegate=` on `user@.service`, as systemd's [delegation](https://systemd.io/CGROUP_DELEGATION/) describes). The module reads the manager's `cgroup.controllers` to see whether they are.
- drydock-host needs a `drydock-agent` build for the machine's platform: `drydock-agent-linux-<arch>` beside it, `DRYDOCK_AGENT_BIN_LINUX_<ARCH>`, or, when the machine's platform is drydock's own, `drydock-agent` beside it or `DRYDOCK_AGENT_BIN`.

Every call is a command or a stream over one SSH session:

| On the machine | Used for |
|---|---|
| `uname`, `nproc`, `/proc/meminfo`, `systemctl --user show`, the manager's `cgroup.controllers`, `memory.max` of the manager's cgroup and each above it, `loginctl show-user` | readiness, the platform, and provision and quota's statement of the machine |
| `journalctl`, for systemd-oomd's messages and one unit's | inspect of a container a child [Docker engine](#docker-engine-docker_engine-rust-host) lost to a SIGKILL it does not explain |
| `mkdir` and `cat` with the agent build on stdin, its length checked with `wc -c`, then the record the same way | provision: the vessel's directory |
| `systemd-run --user --unit=drydock-<id>.service`, with the vessel's limits as properties | provision and resume: the agent, as a transient service |
| `systemctl --user show` of each vessel's unit, and the vessels' records | list, inspect, quota |
| `systemctl --user stop drydock-<id>.service` | suspend, destroy |
| `chmod -R u+w`, `rm -rf` | destroy: the vessel's directory |
| a stream to `<directory>/<id>/run/drydock/agent.sock` | relay (reach) |
| a stream to a Unix socket path a child instance names | a child's endpoint, such as a [Docker engine's](#docker-engine-docker_engine-rust-host) |

- Vessels are host-direct, and the module declares them so (`host_filesystem`, `host_processes`): a vessel is the directory `<directory>/<id>/` and the processes its agent starts, as the machine's user, with the machine's processes and filesystem visible. Egress is open and advisory: deny-all is refused. Nothing is pulled; the image is only recorded.
- The agent runs unprivileged from the vessel's own copy, `<id>/opt/drydock/drydock-agent`, with its socket at `<id>/run/drydock/agent.sock`, as the service `drydock-<id>.service` of the user's manager. Stopping the unit ends the agent and everything it started. A vessel whose unit is not active is stopped: suspended when it was asked to be, otherwise halted. Resume starts the unit again; the directory stays. Rows carry the unit's `ActiveState` in `vendor`.
- Sizes, where the manager has the controllers: each vessel's unit has `MemoryMax` (with `MemorySwapMax=0`) and `CPUQuota` from the size asked for, and that size is the vessel's granted size. Provisions on one instance are serialised.
- The whole-machine case, where it does not: the machine takes one vessel at a time, granted the whole machine, and its unit carries no limits. The granted size is the machine's CPUs (`nproc`) and memory (`MemTotal`), shared with whatever else runs on the machine outside drydock, and the row's `vendor.reason` says so. A provision while one of this instance's vessels exists, running or suspended, is refused as exhausted quota; destroying that vessel frees the machine.
- Storage: none is declared. A vessel already sees the machine's whole filesystem (`host_filesystem`), so a mount would be only a record. The instance's `storage_host` still names the machine.
- Disk: no per-vessel disk is set, so ask for no disk; a granted size's disk is the size of the filesystem holding the vessels' directory.
- Quota is what the machine states: its CPUs (`nproc`) and, as the memory limit, the least of `MemTotal` and the `memory.max` of the user manager's cgroup and those above it, the user slice's `MemoryMax` among them; the granted sizes of its vessels, suspended ones included, as in use; the count of running vessels; and a concurrency limit of 1 in the whole-machine case. The module refuses nothing on free room: drydockd does, for every instance on the machine (see [Machine memory](../README.md#machine-memory)).
- Each command may take 60 seconds, and the agent's upload 300. drydockd lists the vessels every 5 seconds.
- An instance carries streams (`capabilities.carries` is `["unix"]`), so it can be the `parent` of another instance whose endpoint is on the machine: each stream is a stream to a Unix socket, by absolute path, over the session, as the agents' are, opened as `user` with that user's access. A path that is not absolute is refused; a socket that is missing or that `user` cannot open fails the stream with the session's words. Only Unix sockets are carried. drydockd asks for a stream only to the endpoint a child's `parent` names.

## Namespace (`namespace`, TypeScript host)

Credential: a revocable token as JSON, `{"bearer_token": …}`. The same token is the `nscr.io` push password (user `token`).

Create it with `nsc token create` and explicit grants. Revocable tokens refuse wildcards on `instance`, so list its actions.

```
devbox *            devbox/image *
instance create, dial_host, ssh, exec, get, list, refresh, wait
ingress access
containerregistry *  containerregistry/repository *  containerregistry/image *
```

- Without `ingress access`, every SDK gateway call returns 403.
- Quota (`UsageService/GetConcurrency`) needs a grant beyond these, not yet identified. Without it quota is refused and the provider stays ready.
- Image optimize is refused for every grant a revocable token can carry; the module doesn't call it.
- The module translates: provision is one create (then the agent service), and inspect, suspend, resume and destroy are one SDK call each; rows carry Namespace's state word and the devbox's labels in `vendor`. On a `shared_account` (the default) it tags what it makes with the `drydock.provider` label and lists only devboxes carrying it, and drydockd acts by id only on what does. On an `owned_account` nothing is tagged or filtered, so use a workspace that holds only drydock's devboxes. Devboxes made before this tag existed carry none, so a shared-account instance no longer lists or acts on them.

## Modal (`modal`, TypeScript host)

Credential: a Modal token pair as JSON, `{"token_id": …, "token_secret": …}`. The module passes it to the SDK client directly, never through `~/.modal.toml` or `MODAL_TOKEN_*` in the host's environment. Configuration names the app the module owns (`app`, default `drydock`) and optionally an `environment`.

Use a service user scoped to one environment that holds only drydock's app (Workspace → Service Users). Service users need a paid plan; until then a personal token works, with every right its owner has in every environment, so give drydock an environment of its own (for example `drydock`) holding only its app, where a fault in list or terminate cannot reach other apps. Modal tokens have no per-operation scopes: the unit of least privilege is the environment and its role.

| Role in drydock's environment | Used for |
|---|---|
| Contributor | look up or create the app, build images with ephemeral registry secrets, create, exec, connect-token and terminate sandboxes, list by app and tags |

- Registry pulls use an ephemeral secret per prepare from the route's credential; nothing persists in the workspace. Modal pulls only from registries on the public internet.
- The module never deletes built images; Modal keeps them in its cache.
- A token that can't see the app lists nothing rather than failing.
- DNS resolution is never filtered, whatever the egress policy, so it remains a covert channel.
- The module declares no quota: Modal has none to report.
- On a `shared_account` (the default) the module tags each sandbox `drydock.provider` with the instance, and drydockd lists and acts by id only on sandboxes that carry it. On an `owned_account` nothing is tagged or filtered, so the environment must hold only drydock's app. The label is the `flotilla.label` tag; provisioning a label again takes up the live sandbox it names (see [Labels](../README.md#labels)).
- The agent is reached through Modal's connect-token edge, where TLS ends: Modal sees the connect token and the agent's TCP token (`Authorization`) in transit, and every byte to and from the agent. The agent listens on all addresses in the sandbox, since the edge cannot reach loopback, so its token is the only gate on that port. drydockd masks both credentials in its errors and log.

## Runtime (`runtime`, Rust host)

Credential: an API key (`rtcloud_…`), as a plain token file.

Create it on the Runtime website (Account → Keys) or with `POST /v1/keys`. Runtime keys are full or read-only, and see only what they made (`reach: agent`, the default) or the whole account. The module translates: provision, list, destroy and suspend are Runtime's own operations, and rows carry Runtime's state name, its `stopReason` and the sandbox's labels in `vendor`. On a `shared_account` (the default) it labels what it makes with `drydock.provider`, lists with Runtime's `label=` filter, and drydockd acts by id only on sandboxes that carry the label. On an `owned_account` nothing is tagged or filtered. The client's label is the `flotilla.label` label; the sandbox's Runtime name comes from the instance and the label, and provisioning a label again takes up the live sandbox it names (see [Labels](../README.md#labels)), before Runtime would refuse the name.

| Setting | Why |
|---|---|
| Access: full | images (prepare), sandboxes, exec, files (the agent upload), network rules, and previews (a preview's token is signed only for a key that can run commands) |
| Reach: agent | drydock sees only the sandboxes and images this key made, which is what `list` should return |
| Daily limit: set one | caps what a runaway launch loop can spend; `GET /v1/limits` reports it as quota |

| Call | Used for |
|---|---|
| `GET /v1/images?name=`, `POST /v1/images`, `GET /v1/images/{id}` | prepare |
| `POST /v1/sandboxes` | provision |
| `GET /v1/sandboxes` (every page, stopped ones included) | list |
| `GET /v1/sandboxes/{id}`, `GET /v1/sandboxes/{id}/network` | inspect |
| `DELETE /v1/sandboxes/{id}/previews/7811`, `DELETE /v1/sandboxes/{id}` | destroy (Runtime keeps a preview after its sandbox goes) |
| `POST /v1/sandboxes/{id}:pause` | suspend (the resume token is the sandbox id) |
| `GET /v1/sandboxes/{id}`, then `:wake` (paused) or `:restart` (stopped) | resume |
| `POST /v1/sandboxes/{id}:exec`, `/files/archive/uploads` | exec, the agent's upload |
| `GET` or `POST /v1/sandboxes/{id}/previews` | reach |
| `GET /v1/limits` | quota |

- `reach: agent` scopes listing to the key. A sandbox made by another key, or before a key rotation, is invisible: list shows nothing and inspect returns 404, as if it were gone. Destroy drydock's sandboxes before revoking a key, or use `reach: account`.
- A read-only key fails at prepare with a permission error, but list and quota still work, so the provider looks ready.
- Create, pause, wake and restart send `Prefer: wait=25`, so Runtime answers once the sandbox settled or after 25 seconds; the module waits no longer. drydockd's `settle` option waits the rest.
- drydock reaches the agent through a private preview of its port (7811): each reach signs a preview token good for `preview_ttl_seconds` (default 86400), and drydockd sends it in `x-runtime-preview-token` beside the agent's own token. Reach reads no state: Runtime's exec wakes a paused sandbox that has `autoWake`.
- Inspect reports egress `enforced` when Runtime's network read says its host holds the current version of the rules (`enforced`, with `enforcedVersion` equal to `version`); the policy identity is a digest of the rules Runtime states. A list row carries no network, so it is advisory with no policy identity.
- The module declares no usage. Runtime's usage export and its sandbox event log are the sources to collect as Runtime gives them (drydock#257).
- Without credit, sandboxes reach ports 80 and 443 only and Runtime refuses host:port rules (`connect`). Runtime refuses persistent sandboxes without credit too: set `persistent` (default true) to false on such an account; ordinary sandboxes keep no disk once stopped.
- Prepare waits for an image build by reading it every `build_poll_seconds` (default 3), up to `build_polls` times (default 150), then answers unavailable. Runtime ends a command after `exec_seconds` (default 25). drydockd lists sandboxes every `poll_seconds` (default 30).
- The key goes as a Bearer header to `api_url` (default `https://api.withruntime.com/v1`) only. Change that setting only to a host you trust with the key.

## Tensorlake (`tensorlake`, Rust host)

Credential: a project API key (`tl_apiKey_…`), as a plain token file. Reading Tensorlake's webhooks also needs `project_id`, the project's public id, which every delivery names.

Create the key in the Tensorlake dashboard (project → API Keys). The key sees and controls every sandbox, snapshot and image in its project. The module translates: provision, list, inspect, suspend and resume are one Tensorlake call each, and destroy is the delete and the sweep of the sandbox's snapshots. Rows carry Tensorlake's `status` in `vendor`, and its `outcome`/`outcome_reason` or `termination_reason` as the reason. An environment's id is Tensorlake's sandbox id.

Sandboxes carry no labels or metadata, so the sandbox's name holds them: `dd-<digest of the instance>-r-<label>` (or `-b-` with the label in base32, or `-h-` with a digest when it does not fit). The module reports `drydock.provider` and `flotilla.label`, decoded from a name with this instance's prefix, as `vendor.tags`. On a `shared_account` (the default) drydockd lists and acts by id only on sandboxes carrying that tag. On an `owned_account` nothing is filtered, so use a project that holds only drydock's sandboxes. Names are unique in a project. A provision first lists the project for the name it gives the label, the same translation as at create, and takes up the live sandbox of that name, so a label too long to read back from a name is taken up too; two provisions of one label racing on different drydockds get Tensorlake's 409 for the second.

| Call | Used for |
|---|---|
| `GET /sandboxes` (every page), then `POST /sandboxes` (`wait: false`) when no live sandbox has the label's name | provision |
| `GET /sandboxes` (every page) | list |
| `GET /sandboxes/{id}`, then `GET /archived-sandboxes/{id}` when it is not found | inspect |
| `DELETE /sandboxes/{id}`; snapshots: list, delete | destroy and its snapshot sweep |
| `POST /sandboxes/{id}/suspend`, `POST /sandboxes/{id}/resume` | suspend, resume (the resume token is the sandbox id) |
| Images: CAS build (`/images/v4/builds`) and lookup by name | prepare |
| Sandbox proxy: files, processes, TCP tunnel | agent upload, exec, reach |

- Sandboxes are created with `auto_resume` off: a relay or a command to a suspended sandbox fails with Tensorlake's answer instead of waking it. Sandboxes made before drydock#287 have it on, and a relay or command still wakes them.
- Tensorlake states no platform for a sandbox, and its rows give no time for their state, so rows carry neither. drydockd chooses the agent build from the module's only declared platform (`linux/amd64`).
- The module declares no usage, and no longer accepts `organization_id`, which only usage read: remove it from the settings. Tensorlake's per-sandbox usage export is its source when usage is collected as each vendor gives it (drydock#257).
- Prepare waits for an image build by reading its status every `build_poll_seconds` (default 3), up to `build_polls` times (default 150), then answers unavailable; Tensorlake offers no other way to learn a build finished. The agent upload may take `upload_seconds` (default 300).
- drydockd observes the project's sandboxes by listing them every `poll_interval_ms` (default 30000).
- Webhooks: with `project_id` set, the module declares Tensorlake's webhook way in (`tensorlake.sandbox.created`, `.running`, `.suspended`, `.resumed`, `.terminated`, `.failed`, at least once, in no promised order). Registering it is an installation step: in Tensorlake Cloud, select the project, then **Webhooks** → **Create webhook**, with the relay's receiver URL for source `tensorlake` as the endpoint and those six events selected. Open the new destination and copy its signing secret (`whsec_…`): the relay holds it, as the source's Standard Webhooks (Svix) secret, and drydock never sees it. drydockd reads the deliveries from the relay when `[providers.<name>.events]` names it. A delivery for another project says nothing drydock follows.
- Deleting images needs the project admin role, which an API key never has (403 "requires the 'admin' role"). Drydock cannot retire prepared images. A project admin removes stale `dd-` images with `tl sbx image rm` from a logged-in session.
- There is no quota API. Plan limits arrive as 400 errors at create ("Per-sandbox vCPU limit exceeded", "project has reached its quota"); drydock reports a per-sandbox limit as refused and the project's quota as exhausted. Set `max_cpus` and `max_memory` to the plan's per-sandbox limits (default 4 vCPU and 16 GiB, Usage Credits) so oversized requests are refused before they reach Tensorlake.
- Tensorlake's builders pull base images themselves, so a base must be in a registry they can reach; drydock refuses a private-address base up front. The pull credential goes to the build for the base's registry only.
- SSH needs a key registered to a user and is unavailable to API keys; drydock doesn't use it.
- The key goes as a Bearer header to `api_url` and to every `<sandbox>.<sandbox_domain>` host (default `api.tensorlake.ai` and `sandbox.tensorlake.ai`). Change those settings only to hosts you trust with the key. The presigned build-context upload never gets it.

## E2B (`e2b`, Rust host)

Credential: a team API key (`e2b_…`), as a plain token file, sent as `X-API-Key`. Configuration also needs `team_id`.

Create it in the E2B dashboard (Team → API Keys). Keys have no scopes: a key can build and delete every template and kill every sandbox in the team. The module translates: provision, inspect, destroy, suspend and resume are one E2B call each, list is one paged call and a detail read of each pause it has not read (below), and rows carry E2B's state name and the sandbox's metadata in `vendor`. On a `shared_account` (the default) it tags what it makes with `drydock.provider` metadata, and drydockd lists and acts by id only on sandboxes that carry the tag. On an `owned_account` nothing is tagged or filtered, so use a team that holds only drydock's sandboxes. The label is `flotilla.label` metadata; provisioning a label again takes up the live sandbox it names (see [Labels](../README.md#labels)).

| Call | Used for |
|---|---|
| `/templates/aliases/{name}`, `/v3/templates`, `/templates/{id}/files/{hash}`, `/v2/templates/{id}/builds/{build}`, `/templates/{id}/builds/{build}/status` | prepare |
| `POST /v2/sandboxes` | provision |
| `GET /v2/sandboxes` (every page) | list |
| `GET /sandboxes/{id}` | inspect, reach (whether the sandbox runs and needs the traffic token) |
| `DELETE /sandboxes/{id}` | destroy |
| `POST /sandboxes/{id}/pause`, `POST /v2/sandboxes/{id}/connect` | suspend, resume (the resume token is the sandbox id) |
| envd's `process.Process/Start` and `/files` at `49983-<sandbox>.e2b.app` | exec, the agent's upload |
| the proxy at `7811-<sandbox>.e2b.app`, dialled by drydockd | reach |
| `/teams/{teamID}/metrics` | quota (in use) |

- drydockd uploads the agent to each sandbox (upload bootstrap) through envd's `/files`; templates are the base image alone.
- The module declares `agent_tcp_port` 7811, so drydockd starts the agent listening on loopback there. envd forwards loopback ports to the proxy ([`envd/internal/port`](https://github.com/e2b-dev/infra/blob/main/packages/envd/internal/port/forward.go)), so the agent's token is what gates that port at E2B's edge. The module reads the token back with `drydock-agent --print-token`.
- Reach is a dial reach: drydockd opens the WebSocket upgrade to the agent's port itself, with the agent's token as its Bearer and the sandbox's traffic token in E2B's `e2b-traffic-access-token` header. Set `sandbox_url` (default `https://{port}-{id}.e2b.app`) for a self-hosted E2B.
- Each sandbox returns `envdAccessToken` and `trafficAccessToken` at create and connect. The host holds them in memory; they are never written to a record or a log, and the traffic token leaves the host only in a reach. After a host restart it reads the envd token back from `GET /sandboxes/{id}` and the traffic token from a running sandbox's connect, which extends its timeout to `lifetime_seconds`.
- The key can't read the team's limits, credit or spend; set `concurrency_limit` in settings.
- The module declares no usage. E2B reports execution records in its lifecycle events and concurrency samples in its team metrics, and drydock's usage shape cannot carry either as given (drydock#257).
- Prepare waits for a template build by reading its status every `build_poll_seconds` (default 3), up to `build_polls` times (default 150), then answers unavailable; E2B offers no other way to learn a build finished. envd ends a command after `exec_timeout_ms` (default 25000).
- drydockd observes the team's sandboxes by listing them every `poll_interval_ms` (default 30000), and, when the installation gives the instance a relay (`[providers.<name>.events]`, source `e2b`), from E2B's lifecycle webhooks (drydock#286).
- The webhook is an installation step; drydockd registers none. Register it in the E2B dashboard (Team → Webhooks) or through E2B's API (`POST /events/webhooks` with the team key), pointing at the relay's receiver for source `e2b`, with the six `sandbox.lifecycle.*` events the module declares: `created`, `updated`, `paused`, `resumed`, `checkpointed`, `killed`. The registration takes a signature secret of your choosing; the relay holds the same secret for source `e2b` and checks each delivery's `e2b-signature` header (`e2b_sha256`: base64 SHA-256 of the secret followed by the body). drydockd holds only its relay consumer token, never E2B's secret.
- A delivery is read as E2B states it: its `type` is the vendor state, verbatim (`sandbox.lifecycle.paused`); created and resumed are running, paused is stopped and killed is gone, each with no cause; a paused delivery's `pause_mode` is the vendor reason, and `filesystem` says the pause kept the disk only (`full` says nothing of what was kept, since the delivery does not carry `envdUnresponsiveAtPause`: the detail read says it); updated and checkpointed state no drydock state. `kill_reason` is the vendor reason, and `sandbox_metadata` the tags; a body without metadata states no tags, and the held row keeps its own. Deliveries for another `sandbox_team_id` are ignored. `event_data.execution` is usage and is not read (drydock#257).
- Private registries are given per prepare, not stored at E2B. E2B pulls over the public internet, so drydock refuses a base whose registry is or resolves to a private address, or is a bare host name without a dot, `localhost`, or a name under `.local`, `.localhost`, `.internal`, `.lan`, `.home.arpa`, `.test` or `.invalid`; a staging registry (`pull_from`) is the way to such images. The check is best effort: E2B resolves the name again at build, and a name drydock's host cannot resolve is left to E2B.
- Hobby caps a sandbox at one hour of running: a longer timeout is refused at create and silently clamped on extend. Sandboxes are created with `autoPause`, so the cap pauses rather than kills; E2B does not say whether a pause was its own or a client's, so drydock reports a paused sandbox as stopped with no cause (drydock#283), and resumes it on demand. A paused sandbox keeps its snapshot, which E2B may bill as storage, until drydock destroys it: E2B's paused retention is off unless set, and the module sets none.
- Pauses come in two kinds, and the module declares both (`stop_keeps`: memory, disk). Suspend asks for the memory pause strictly (`{"memory": true, "requireHealthyGuest": true}`): E2B keeps memory, or answers 503 with the sandbox still running, when its guest agent does not answer or the sandbox or its node is busy; drydock answers that unavailable in E2B's words, and a retry may pause it. So `suspend_preserves_memory` holds for drydock's suspend. E2B's own timeout pause is asked to keep memory (`autoPauseMemory`), but E2B pauses it filesystem-only when the node keeps refusing for about two minutes, and pauses it with memory it then refuses to resume when the guest agent does not answer. A paused sandbox's row says which it kept, from the detail read's `pauseMode` (`full` with `envdUnresponsiveAtPause` kept the disk only, as resume can use it) or a paused delivery's `pause_mode` `filesystem`. E2B's list carries no pause mode, so a list reads each pause's detail once, eight at a time, again only when the row's `endAt` changed (on every list when the row gives none); until a pause has finished, or when that read fails, the row says nothing of what it kept. Set `lifetime_seconds` (default 3600) to 86400 on Pro, and `disk_mb` (default 10240) to the plan's sandbox disk.
- Egress is the vendor's claim, not a measurement: the module declares E2B's documented model (a firewall outside the guest; listing a domain also opens 8.8.8.8 for DNS, and domains filter only HTTP on 80 and TLS on 443) and runs no guest probe, so every row is advisory and unmeasured until drydockd's conformance verdict says otherwise (drydock#214).
- Templates stay at teardown, one per base image and size, so each new image or size adds one until a retention decision retires them (drydock#61). A new tools pin adds none.
- E2B's terms ask for written consent before a third-party app interacts with the Services. This module is our own use of our own account; confirm with E2B before offering it to anyone else.

## Sail (`sail`, Rust host)

Credential: a Sail API key (`sk_…`), as a plain token file (for example `sail.token`), sent as a Bearer header.

Create it on Sail's [API keys page](https://app.sailresearch.com/api-keys). A key belongs to one organization and sees and controls every Sailbox in it; Sail's keys have no scopes. Prefer a key owned by the organization (an admin chooses **Organization** as the owner): it does not depend on one member, and `GET /v1/whoami` reports it with no user. A member's key acts as that member. Either can operate the Sailboxes the module makes, which are visible to the whole organization (`visibility` is left at `org`). A key can be given an expiry when it is made; after it, every call is Sail's 401 `api_key_expired`, reported as a rejected credential. When the organization is out of credits every call is Sail's 402, reported as exhausted quota, and Sail pauses running Sailboxes itself.

The module translates: provision, list, inspect, destroy, suspend and resume are Sail's own operations, and rows carry Sail's `status`, its `error_message` (or its `reason`) and the stop or end cause it states in `initiated_by` (`user` is a call of the organization's, `system` is Sail on its own). An environment's id is Sail's `sailbox_id`.

Sailboxes carry no labels or metadata. Each belongs to an app, and may hold one `external_id`, a key of the caller's that at most one live Sailbox in the app holds. The module makes every Sailbox in one app, named by the `app` setting (default `drydock-<instance name>`, found or made at each provision), with the label as its `external_id` and its name. The label is read back from `external_id`, so a label must be at most 256 printable characters; a longer one is refused. A second create of a label a live Sailbox in the app holds returns that Sailbox, as it is, and the module reports Sail's own row for it (`GET /v1/sailboxes/{id}`), which states its size, platform and egress policy: the module declares `exclusive_label`, and a provision of a held label takes the Sailbox up (see [Labels](../README.md#labels)). A terminated or failed Sailbox frees its label. On a `shared_account` (the default) the app is the instance's mark: the module reports `drydock.provider` and `flotilla.label` as `vendor.tags` on rows in its app, and drydockd lists and acts by id only on those. Give each drydock instance sharing an organization its own app. On an `owned_account` nothing is tagged or filtered, so use an organization that holds only drydock's Sailboxes.

| Call | Used for |
|---|---|
| gRPC `imagebuilder.v1.ImageBuilderService/BuildImage`, then `GetImageBuildStatus` until ready (`WithdrawImageBuild` if the wait runs out), on `sailbox-imagebuilder-dispatcher.sailresearch.com:443` | prepare |
| `POST https://api.sailresearch.com/v1/apps/find` (`mint_if_missing`), then `POST /v1/sailboxes`; `GET /v1/sailboxes/{id}` when the label's Sailbox already exists | provision |
| `GET /v1/sailboxes?exclude_status=terminated` (every page of 100) | list |
| `GET /v1/sailboxes/{id}` | inspect |
| `POST /v1/sailboxes/{id}/terminate?wait=false` | destroy |
| `POST /v1/sailboxes/{id}/pause?wait=false`, `POST /v1/sailboxes/{id}/resume?wait=false` | suspend, resume (the resume token is the id) |
| `POST /v1/sailboxes/{id}/exec` | exec, and reading the agent's TCP token |
| `PUT /v1/sailboxes/{id}/files` | the agent's upload |
| `GET /v1/sailboxes/{id}/tunnel?port=7811` (WebSocket) | relay (reach) |

- Images: a create boots only an image Sail has built, and Sail's HTTP API has no build call: Sail's SDKs and CLI build an image on its gRPC image builder, before they create from it. The module does the same at prepare: it sends Sail's builder the image block a create sends, `{"oci": {"ref": "<registry>/<repository>@sha256:…"}, "architecture": "IMAGE_ARCHITECTURE_AMD64"}` (or `_ARM64`), under the same key, and waits until the build is ready. The messages are taken from the proto Sail publishes with its Rust SDK (sail-rs, Apache-2.0). A reference is spelt as Sail's SDKs spell it: a Docker Hub name is expanded to `docker.io/library/<name>` or `docker.io/<org>/<name>`, and Sail's HTTP API refuses any short one. Builds are cached by content per organization, so a prepare of an image Sail has built answers at once; the first takes Sail's queue plus the build itself (a Debian slim image built in 6 s in the operator's run). Sail lists no charge for a build. A build stays on the account for good (Sail has no call that deletes one, nor an app), listed under `GET /v1/sailbox-image-builds`. Prepare waits at most `build_seconds` (default 540, under drydockd's 600 s for a prepare), withdraws its submission if the wait runs out (which cancels a build no other caller waits for), submits a build Sail marks retryable again, and refuses one that failed with Sail's message. A private image's login goes with each build, and drydock sends none, so prepare refuses a pull credential. The image must be Debian or Ubuntu based; Sail runs neither its `ENTRYPOINT` nor its `CMD`.
- Sizes are limits, not reservations: Sail bills the CPU, memory and disk a Sailbox uses. Sail rounds each limit up to a power of two, so the module takes only powers of two, 1 to 64 vCPUs, 16 to 256 GiB of memory and 8 to 1024 GiB of disk, and refuses anything else before the call. A size without disk leaves Sail's default (256 GiB). Rows report the vCPUs, memory and disk Sail states as the granted size.
- Platforms: `linux/amd64` (first) and `linux/arm64`, the two architectures Sail builds and runs. Rows carry the architecture Sail states.
- drydockd uploads the agent (upload bootstrap) through Sail's file API and starts it through exec, listening on loopback port 7811 (`agent_tcp_port`). Commands and uploads run as root (`user` `0:0`, which Sail reads as uid and gid); a user's exec runs as the `uid:gid` it names.
- Reach is a relay: Sail's tunnel carries one TCP connection to the agent's port, with the key as its Bearer, and the agent's token gates that connection. The module reads the token back with `drydock-agent --print-token`. Sail wakes a sleeping Sailbox for a tunnel or a command, and answers a paused one 409.
- Suspend is Sail's pause: memory and disk are kept, nothing is billed for CPU, memory or disk, and only resume wakes it. Sail says any Sailbox "can come back cold" (one with an upgrade waiting does), with its disk and without its processes. A resume Sail cannot carry out (`resume_state` `terminal_unavailable`) is refused with Sail's `error_message`.
- Automatic sleep: off by default (`auto_sleep = false`), so a Sailbox runs until drydock pauses or destroys it. With `auto_sleep = true` Sail sleeps an idle Sailbox itself, after its own default window; it is then reported stopped by Sail (`system`), and wakes on its next command or tunnel. An open tunnel counts as activity. The module sets no lifetime and no idle termination.
- Egress: open, deny-all (`{"allowlist": []}`), or deny-all with destinations (`{"allowlist": [...]}`, host names and IPv4 addresses or ranges). Sail's entries name no port and it takes no IPv6, so a destination with a port or an IPv6 one is refused. Sail resolves allowed names itself and closes a connection the policy does not allow, outside the guest. Sail's own API host, `sailbox-api.sailresearch.com`, stays reachable under every allowlist, the empty one included; the module declares that as a side effect. A row is `enforced` when the policy Sail states the Sailbox runs under (`egress_policy.document`) is an allowlist or `no_network`, and the policy identity is a digest of that document.
- The module declares no usage and no quota, though Sail has spend (`GET /v1/sailboxes/spend`) and per-Sailbox metrics endpoints.
- drydockd observes Sailboxes by listing them every `poll_seconds` (default 30). A create may take `create_seconds` (default 600): Sail answers once the Sailbox is up, which "can take a few minutes". A command, the agent's start and a user's exec alike, may run `exec_seconds` (default 60), and its output comes back whole when it ends, since Sail answers an exec once it exits, and the agent's upload `upload_seconds` (default 300).
- The key goes as a Bearer header to `api_url` (default `https://sailbox-api.sailresearch.com/v1`) and `apps_url` (default `https://api.sailresearch.com/v1`), and as gRPC `authorization` metadata to `builder_url` (default `https://sailbox-imagebuilder-dispatcher.sailresearch.com`). Change those settings only to hosts you trust with the key.

## Archil (`archil`, Rust host)

Credential: an Archil API key (`key-…`), as a plain token file, sent as a Bearer header.

Create it in the Archil console (API keys). A key belongs to one account and one region: it works only against the control plane of the region it was made in, so set `api_url` to that region's (default `https://control.green.us-east-1.aws.prod.archil.com`; Archil lists the others under [regions](https://docs.archil.com/reference/regions.md)). Archil's keys have no scopes: a key sees and controls every sandbox and disk on the account. On the Free plan a create with a network policy is refused (`403 sandbox_network_plan_required`); deny-all egress needs a paid plan.

The module translates: provision, list, inspect, suspend and resume are each one Archil call, and destroy is Archil's stop and then its delete (see below). Rows carry Archil's `status` and its `exit_reason`, word for word, in `vendor`, and the sandbox's labels as `vendor.tags`. An environment's id is Archil's `sandbox_id`.

A sandbox carries up to 32 labels, set at create. The client's label is the `flotilla.label` label, and on a `shared_account` (the default) the module adds `drydock.provider` with the instance's name; Archil's list filters on it, and drydockd lists and acts by id only on sandboxes that carry it. On an `owned_account` nothing is tagged or filtered, so use an account that holds only drydock's sandboxes. A label value is 1 to 63 letters, digits, `.`, `_` or `-`, so the module encodes the client's label into those characters (letters, digits, `.` and `-` as they are, any other byte as `_` and two hex digits) and decodes it on list and inspect, where it reads back as given; a label whose encoded form is over 63 characters is refused before the call, never cut, and on a shared account so is an instance name outside Archil's form. A `flotilla.label` value the module would not have written reads as no label. Labels are not exclusive: a second provision of a label makes a second sandbox, and drydockd takes up a label's sandbox from the list (see [Labels](../README.md#labels)).

| Call | Used for |
|---|---|
| `POST /api/sandboxes`, then `GET /api/sandboxes/{id}/network` | provision |
| `GET /api/sandboxes?label=drydock.provider=<instance>` (no `label` on an owned account; no `limit`, so one unpaged answer) | list |
| `GET /api/sandboxes/{id}`, `GET /api/sandboxes/{id}/network` | inspect |
| `GET /api/sandboxes/{id}`, then `POST /api/sandboxes/{id}/stop` or `DELETE /api/sandboxes/{id}` | destroy |
| `POST /api/sandboxes/{id}/pause`, `POST /api/sandboxes/{id}/resume` | suspend, resume (the resume token is the id) |
| `POST /api/sandboxes/{id}/connections`, then the process WebSocket at the answer's `endpoint` | exec, the agent's upload and start, relay (reach) |

- Images: Archil pulls a public image by its reference, digest included (`base_image`), for `linux/amd64`, the one platform it runs. Prepare makes nothing at Archil: the prepared form is the digest. A private image's login goes through Archil's images API, which drydock does not call, so prepare refuses a pull credential.
- Sizes: 1 to 32 whole vCPUs and 256 to 65536 MiB of memory in whole MiB, refused otherwise before the call. Archil takes no disk size (a sandbox's root filesystem is an Archil disk billed as it is written), so a size with disk is refused. Rows report the vCPUs and memory Archil states, and no disk.
- Destroy: Archil deletes only a stopped, exited or failed sandbox, and answers 409 otherwise. Destroy of a live sandbox asks Archil to stop it and answers unavailable with `retry_after` 2; of one stopping or pausing it answers so without a call. The module declares `destroys_stopped_only`, so with `settle` drydockd destroys again until Archil has deleted it or the wait runs out. A sandbox with forks cannot be deleted until they are; drydock makes none.
- Suspend is Archil's pause: memory and processes are snapshotted to the sandbox's disk and resume restores them (`suspend_preserves_memory`). Archil also pauses a sandbox itself at the end of its session (24 h in the operator's trial) and, by default, when it is idle. The module creates every sandbox with `idle_ttl_seconds: 0`, so Archil never pauses one for idleness and drydock decides; the session limit stays. A pause Archil made is reported stopped with no cause: Archil names who paused a sandbox only in `exit_reason`, free text, which the row carries as Archil wrote it. `exited` is reported as the guest halting.
- drydockd uploads the agent (upload bootstrap) and starts it through commands. A command is one Archil process: a shell string run as root, with Archil's own `timeout_seconds` set to `exec_seconds` (default 60). The module names root in each, since Archil otherwise runs a command as the image's own user; an exec naming another user is refused, and the agent drops privileges itself. The upload is the command Archil's SDKs use for a file (written beside the target, its mode set, moved into place), the bytes on its stdin, within `upload_seconds` (default 300). Each upload writes its own temporary file (`mktemp`, which the image must have beside `sh`), so two provisions of one label putting the agent at once each move a whole file into place.
- Reach is a relay: a process running `drydock-agent --bridge`, its stdin and stdout carried over Archil's process WebSocket.
- Archil's process protocol is not published. The module speaks it as Archil's SDKs do (`archil` 0.27.0 on PyPI, with the message types from `archil-api-types`): subprotocol `archil.connect.v2` with the connection's token as a second subprotocol (`archil.token.<token>`), protobuf frames, and a credit window each way. Archil's published reference says a connection answers `url`; the SDKs read `endpoint` and `token`, and so does the module.
- Egress: open (no policy), deny-all (`{"egress": {"default": "deny", "allow": []}}`), or deny-all with destinations: IPv4 addresses or ranges, and domains. Archil enforces it outside the guest. Its rules name no port and it routes no IPv6, so a destination with a port or an IPv6 one is refused. An allowed address is reachable on every port. A domain rule opens DNS to the sandbox's resolvers and limits ports 80 and 443 to HTTP matched by Host or TLS SNI; the module declares both as side effects. On the Free plan a sandbox with no policy gets Archil's managed allowlist, not open egress. A row is `enforced` when the policy `GET …/network` states denies by default and is not Archil's managed one; the policy identity is a digest of that statement. Inspect and provision read it (provision right after the create); list rows carry no policy, so they say `advisory`.
- The module declares no usage and no quota. Archil's `GET /api/sandboxes/{id}/usage` gives each sandbox's cumulative vCPU-hours and memory GiB-hours since create, not usage by period (drydock#257).
- drydockd observes sandboxes by listing them every `poll_seconds` (default 30). Archil has no webhooks.
- The key goes as a Bearer header to `api_url` only. The process WebSocket gets the connection's own short-lived token, never the key. Change `api_url` only to a host you trust with the key.

## Fly Sprites 2 (`sprites`, Rust host)

Credential: a Sprites token for the Sprites 2 beta organization, as a plain token file (for example `sprites.token`), sent as a Bearer header. Sprites 2 organizations have their own slug and tokens: a Fly organization token from `flyctl` is not accepted (the operator's trial of 2026-12-11), nor is a token of a Sprites 1 organization.

Make the token in the Sprites 2 organization's dashboard, or mint one with `POST /v1/tokens`. It must be a full-access token: the changefeed, which drydockd follows, needs one. A token sees and controls every Sprite in its organization, so give drydock an organization of its own, or tell instances apart by `ownership` (below).

The module translates: provision, list, inspect, destroy, suspend and resume are Sprites' own operations, and rows carry Sprites' `status` and its own words on the Sprite (`last_error_message`, `stop_reason`, `last_stop`, and a `last_start` that booted rather than carried on). Every request carries `Sprites-Api-Beta: 2026-12-01` (the `beta` setting).

Sprites are keyed by name: a get by a Sprite's `id` is 404. So an environment's id is the name the module gives its Sprite: the label's letters and digits, lowercased, then the first 12 hex digits of a SHA-256 of the instance name and the label (for example `crew-vessel-1-3f9a0c2b7d1e`). Sprites refuses a create of a name it already holds (409, and it has no idempotency key), but two creates of one name sent together both answer 201 (measured live on 2026-12-12), so a create's answer does not say which call made the Sprite. The module therefore declares no `exclusive_label`, and drydockd holds one provision of a label at a time and lists before each, so a second provision of a label finds the first Sprite. A found Sprite that has never started (Sprites leaves `last_start` on every start) is a provision cut short after its create, by a crash for one, and this provision does its remaining steps: the rules, when asked for and not yet on, then the start. So a Sprite whose launch was cut short before its rules is never started without them. A found Sprite that holds network rules where none were asked for, or that has started without the rules asked for, is a conflict, and nothing starts it. One found stopped is refused by drydockd, with `left` naming it, as for every module (README, Labels). Sprites takes a label only if it starts with a letter or digit, then has letters, digits, `_`, `.`, `:` and `-`, at most 128 bytes (observed live on 2026-12-12; Sprites' reference does not say). So the module adds `flotilla.label:<label>`, and on a `shared_account` (the default) `drydock.provider:<instance>`, each value encoded: letters, digits, `.` and `-` as they are, and every other byte of its UTF-8 as `_` and two hex digits (`Crew/Vessel 1` is `flotilla.label:Crew_2fVessel_201`). It reads them back, decoded, as the label and `vendor.tags`. A label tag that is not exactly what the module would write is not its own, and the Sprite is not the instance's. A label whose tag would pass 128 bytes is refused before any call (113 bytes encoded: 113 letters and digits, or 37 bytes of anything else), not cut or split, so a label always reads back as it was. An instance name whose owner tag would pass 128 bytes is refused when configured. Sprites' list ignores a label filter, so the module lists the whole organization and drydockd filters by tag. On an `owned_account` only the label is added and nothing is tagged.

| Call | Used for |
|---|---|
| none: Sprites pulls the image by digest at create | prepare |
| `POST /v1/sprites` (`"start": false`), then `POST /v1/sprites/{name}/policy/network` when egress is limited, then `POST /v1/sprites/{name}/start`, then `GET /v1/sprites/{name}` and `GET /v1/sprites/{name}/policy/network` | provision |
| `GET /v1/sprites?max_results=500` (every page, by `continuation_token`), then `GET /v1/sprites/{name}/policy/network` for each of the instance's own Sprites, eight at a time (so a list costs a request per page and one per Sprite; a failed read fails the list, and drydockd keeps what it holds) | list |
| `GET /v1/sprites/{name}`, `GET /v1/sprites/{name}/policy/network` | inspect |
| `DELETE /v1/sprites/{name}` | destroy |
| `POST /v1/sprites/{name}/suspend`, `POST /v1/sprites/{name}/start` | suspend, resume (the resume token is the name; Sprites has no resume call) |
| `POST /v1/sprites/{name}/exec` (JSON, an NDJSON answer) | exec, and the agent's start |
| `PUT /v1/sprites/{name}/fs/write` | the agent's upload |
| `GET /v1/sprites/{name}/exec?cmd=/opt/drydock/drydock-agent&cmd=--bridge&user=root` (WebSocket) | relay (reach) |
| `GET /v1/changefeed` (`label=drydock.provider:<instance>`, encoded, on a shared account) | events |

- Images: a public image pinned by digest, `linux/amd64` only (Sprites pulls nothing else). Sprites' private registry login is untested, so prepare refuses a pull credential. Any image but Sprites' own needs the organization's custom images feature (Sprites answers 403 `custom_images_disabled` without it). With `init = "systemd"` an image's systemd runs as PID 1; the default leaves Sprites' own (`auto`).
- Sizes are maxima: whole vCPUs from 1 to 16 (`max_cpus`), memory up to 32 GiB (`max_ram_gb`, fractional), and disk up to 1024 GiB (`max_disk_gb`) or Sprites' default (100 GiB) when the size names none. Rows report the three Sprites states as the granted size. Sprites says a Sprite with more than 16 GiB of memory cannot suspend.
- drydockd uploads the agent (upload bootstrap) through Sprites' file API (16 MiB at most; the owner is always root) and starts it through exec, as root. A user's exec is refused unless it runs as root: Sprites' `user` field takes a user, in a form its reference does not give.
- Reach is a relay: Sprites 2 has no TCP proxy, so the module runs `drydock-agent --bridge` on Sprites' exec WebSocket and carries its stdin and stdout, each in Sprites' binary frames (a stream byte, then the bytes). Exec starts a stopped Sprite.
- Suspend is Sprites' suspend: processes and memory are kept, and the trial saw the same PID, memory and boot id after resume (about 1.6 s to suspend, 1.4 s to resume). A suspend that cannot keep the memory warm-stops the Sprite and says why; the module refuses that in Sprites' words (it is stopped, without its processes). Sprites' documents say a Sprite with network rules cannot suspend, but the trial saw one suspend with its memory four times, with no egress gap at resume. Resume is a start, which carries a suspended Sprite on; a start that boots it instead (`memory_lost`, `platform_changed`, …) succeeds, and rows say so from `last_start`.
- Idle: every Sprite is made with `auto_idle: "suspend"`, so an idle Sprite suspends with its processes rather than warm-stopping without them. Running processes do not keep a Sprite awake; an exec session, the relay included, does. `idle_seconds` sets the idle timeout (10 to 86400; Sprites' default is 30 s). Sprites sets no lifetime.
- Causes: a stop is the provider's only where Sprites says so: `stop_reason` `spend_limit`, or the `paused` status (a Fly operator's pause). The trial saw every stop and restart cause null; null is no cause.
- What a stop kept (`kept`, and `stop_keeps` both ways) is what Sprites' documentation says of the status: `warm_stopped` (`warm`) and `stopped` (`cold`) keep the disk only, its processes stopped; `suspended` and `paused` keep memory. A suspend drydock asks for passes through `warm_stopped` on its way to `suspended` (seen live on 2026-12-12, and for 125 ms on 2027-01-01), so its first stopped event says disk and the second memory, and a settled suspend waits for the second; an idle suspend goes straight to `suspended`.
- Event times: a changefeed line's event takes the record's `updated_at_ms` only when the line's `changed` names it. The live run of 2026-12-12 saw `stopping` and `warm_stopped` lines whose `updated_at_ms` was still the time of the record before; an event from a line that does not say its time changed states none, and drydockd stamps it with its own (`timestamp_source: adaptor`). Rows keep `updated_at_ms`, which Sprites says orders records.
- Egress: open, deny-all (`{"domain": "*", "action": "deny"}`), or deny-all with destinations: a host is a domain rule (`{"domain": host, "action": "allow"}`), which Sprites applies to DNS, HTTP and HTTPS only, and a host with a port an address rule (`{"address": host, "protocol": "tcp", "port": port}`). Sprites' address rules name a port, so an address range is refused, and so is port 53 (Sprites answers DNS itself) and IPv6. Sprites enforces the rules outside the guest; root in the guest cannot get past them. Under rules Sprites terminates HTTPS with a CA of the Sprite's own (`SSL_CERT_FILE` names its bundle); the module declares that as a side effect. Launch creates the Sprite stopped, puts the rules on, then starts it, so the rules are in force from its first boot: adding a running Sprite's first rules would cold-restart it (losing its memory), and removing its last would open its egress, and the module does neither. A row is `enforced` when Sprites states rules for the Sprite (list and inspect read them; a listed Sprite does not state them), and the policy identity is a digest of those rules. While Sprites deletes a Sprite it still lists it as `deleting`, but answers 503 and then 404 for its rules (recorded live on 2027-01-01). So a list does not read a deleting Sprite's rules: the row is being destroyed, and drydockd keeps the egress it holds. When a listed Sprite's rules cannot be read, the list reads the Sprite again: it is left out if it is gone, being destroyed if it is deleting, and otherwise the list fails.
- Egress capture (`transparent_proxy`) is not declared: the agent captures with nftables `redirect`, which the Sprites kernel lacks (`dnat to 127.0.0.1:PORT` works). There is no IPv6.
- The module declares no usage and no quota. Sprites reports usage per Sprite (`GET /v1/usage/{sprite}`: CPU seconds, reserved memory byte-seconds, storage byte-seconds and network bytes, with no currency, kept after delete and published five minutes late), which drydock's usage shape cannot carry as reported (drydock#257).
- drydockd follows Sprites' changefeed (`WayIn::Feed`), as Sprites says to: it opens the feed, then lists, and lists again each time it opens the feed again. A feed ends within the hour, or when it has been silent for three of Sprites' 15-second heartbeats, and drydockd opens it again; between feeds it lists every 300 seconds unless `events.poll_seconds` says otherwise. A create may take `create_seconds` (default 600; a new image's pull "can take minutes"), a start or a suspend `lifecycle_seconds` (default 300), a command `exec_seconds` (default 60, Sprites' limit being 600), and the agent's upload `upload_seconds` (default 300).
- Sprites 2 runs in Virginia (`iad`) only, and is not yet under Fly's SOC 2 report or EU DPA.
- The token goes as a Bearer header to `api_url` (default `https://api.sprites.dev/v1`). Change it only to a host you trust with the token.
