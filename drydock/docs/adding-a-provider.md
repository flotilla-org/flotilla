# Adding a provider

How to add a provider module to drydock, as the code stands today. It was
written while adding the Docker Cloud Sandboxes module
([`docker_sandboxes.rs`](../crates/drydock-host/src/docker_sandboxes.rs)), which
is the worked example throughout; "Docker" below means that module. The
Runtime, E2B, Tensorlake, Daytona and Sail modules in the same directory, and the
[Sprites](../crates/drydock-sprites) one in a crate of its own, are the
other Rust examples of hosted vendors; Namespace and Modal are the TypeScript
ones. The Docker Engine module
([`docker_engine.rs`](../crates/drydock-host/src/docker_engine.rs)) is the
example of a provider that is not a hosted vendor: an engine reached at an
endpoint, with no account and no credential. Where such a provider differs,
the sections below say so.

A module is a translator. It turns drydock's verbs into the vendor's API calls
and reports what the vendor said. Everything else (waiting, idempotence,
ownership, polling, retries, credential state, the agent's upload and start)
belongs to drydockd, and the module must not do it.

## 1. Choose the host language

There are two hosts:

- **Rust**, in [`crates/drydock-host`](../crates/drydock-host). Modules are
  compiled in and share the [`kit`](../crates/drydock-host/src/kit/mod.rs): an
  HTTP client for the vendor's API with typed answers and a status table
  ([`kit::api`](../crates/drydock-host/src/kit/api.rs)), over HTTPS or an
  endpoint drydock dials itself, a Unix socket or TLS with a client
  certificate ([`kit::endpoint`](../crates/drydock-host/src/kit/endpoint.rs)),
  lifecycle state
  tables, prepare's checks, guest commands (`kit::guest::Guest`, its
  `run_argv` overridden where the exec takes an argv, as Docker's does), and a
  WebSocket dialer
  ([`drydock_transport::websocket`](../crates/drydock-transport/src/websocket.rs)).
- **TypeScript**, in [`hosts/typescript`](../hosts/typescript). Each module is
  a thin bridge over the vendor's TypeScript SDK. Read its
  [`AGENTS.md`](../hosts/typescript/AGENTS.md) first.

How to decide:

1. **Bootstrap comes first.** The TypeScript host has no exec or files ports
   yet (drydock#85). Without them drydockd cannot upload and start the agent
   (`BootstrapRoute::Upload`), so a TypeScript module must place and start the
   agent itself, as Namespace and Modal do. If the vendor's sandboxes start
   the agent only through an exec call, as Docker's do, use Rust.
2. **Then the API.** A REST API with a published OpenAPI document suits the
   Rust kit. An API that is only practical through the vendor's SDK (gRPC,
   Connect, a custom WebSocket protocol) suits TypeScript.
3. **Check what the SDK does by default.** Modules never retry or wait. An SDK
   that retries, waits or refreshes tokens on its own must have each of those
   turned off. Docker's TypeScript SDK retries safe requests twice by
   default, and renews its own access token.

Docker has a TypeScript SDK, but its REST API is fully specified, and Docker
starts the agent through exec. So the Docker module is written in Rust.

## 2. The module's surface

A Rust module is two types:

- a `Module` (the factory), whose `configure` reads the instance's settings
  and returns a `Provider`;
- the `Provider`, which implements the verbs in
  [`drydock-provider`](../crates/drydock-provider/src/lib.rs): `capabilities`,
  `ways_in`, `prepare`, `provision`, `list`, `inspect`, `destroy`, `reach` and
  `relay`. Optional ports (`Exec`, `GuestFiles`, `SuspendResume`, `QuotaOperation`,
  `UsageOperation`, `ExportOperation`, `PushAccessOperation`, `VendorEvents`,
  `Streams`, `Journal`) are separate traits, returned from `operations()` when the vendor
  has them. `Streams`, with `capabilities.carries`, makes the provider a parent:
  it opens streams to endpoints on its machine for the instances whose
  `parent` it is. A parent that names an environment needs no port: drydockd
  carries those streams through the environment's vessel agent. `Journal`
  reads the journal of the provider's machine, for what drydockd adds to an
  inspect whose `resources` name a `killed_unit`. A module
  whose instances can be given their endpoint by drydockd, so that they can
  have a parent, says so with `Module::takes_endpoint` and reads
  `ProviderConfiguration::endpoint`. One that can be carried into an
  environment from the module alone states `Module::recipe`: the service that
  starts its engine, the endpoint it answers on and the programs it needs.

Register the module in two places: `pub mod` in
[`lib.rs`](../crates/drydock-host/src/lib.rs), and `registry.insert` in
[`main.rs`](../crates/drydock-host/src/main.rs). The registry key is the
`module` name in drydock's configuration.

A module may also be built as a file that `drydock-host` loads, a native library
or a WebAssembly component
([Providers from files](../README.md#providers-from-files)). Its own code is the
same in all three. To make that possible, give it a crate of its own beside
[`drydock-sprites`](../crates/drydock-sprites) that depends on
`drydock-provider` and `drydock-kit` and on nothing that needs a socket, a
process or a thread: all HTTP and WebSockets go through the `Network` that
`configure` is given, and tasks start with `drydock_provider::spawn`. Then add
its shell, one line like
[`drydock-part-sprites`](../crates/drydock-part-sprites/src/lib.rs), and
its component to [`targets.bzl`](../targets.bzl). As WebAssembly each relay
and feed runs in a copy of its own, so a module that keeps more than the vendor
does in memory hands it over (`Provider::handover`). A change to a verb's
arguments goes in
[`provider.wit`](../crates/drydock-part/wit/provider.wit); records need no
change there.

### What the module translates

- **One vendor call per verb**, where the vendor allows it. Docker's verbs
  map like this:

  | Verb | Docker calls |
  |---|---|
  | prepare | none: a sandbox runs the image by digest |
  | provision | `POST /v1/sandboxes` |
  | list | `GET /v1/sandboxes`, every page |
  | inspect | `GET /v1/sandboxes/{id}`, `GET /v1/sandboxes/{id}/network-policies` |
  | destroy, suspend, resume | `GET /v1/sandboxes/{id}` for the etag, then `DELETE`, `POST …/stop` or `POST …/start` |
  | exec, files, relay | `POST /v1/sandboxes/{id}/endpoint-credentials`, then the sandbox's own endpoint |

  A second call is right when the vendor requires it, for example Docker's
  etag precondition on every change. A second call that only makes the answer
  look like another vendor's is not.
- **A file, without holding it.** `GuestFiles::put` is given a `Content`: a known
  length, and bytes that are read as they are sent, as often as they are asked
  for. An API that takes the file as a request's body is given it as it is
  (`kit::api::Body::file`); `then` and `slice` add what goes around it or cut it
  into requests, and `kit::tar` makes an archive of it. Only an API with
  messages of its own needs the bytes: read them in pieces (`Content::stream`,
  `Content::reader`). Check a size limit against `Content::length` before the
  first call, and never collect the file. In a provider file `drydock-host` keeps the
  file: a body that names it is read and sent there, and only pieces the module
  asks for cross.
- **The vendor's state, through a table.** Each vendor state name maps to an
  `Observation` in a `StateTable`, read with `kit::observe`. A name the table
  lacks reads as `Unknown`.
- **The vendor's own words, in `VendorState`.** Every row carries the
  vendor's state name, its explanation when it gives one (Docker's `failure`
  message), and its tags. Absent means not stated: `tags: None` when the row
  has no labels, `granted_size: None` when the vendor does not state all
  three of CPU, memory and disk, `timestamp: None` when it gives no time for
  the state. A stop cause goes on only when the vendor says who stopped the
  sandbox. Docker does not, so `stopped` has no cause.
- **The image's declared user, in `image_user`**: as the image writes it, empty
  when the image declares none, and absent when the module cannot tell, never a
  guess. A client that runs its processes as that user has none to use where the
  field is absent. Where the vendor or engine does not state it,
  `kit::image_user` reads the image's config from its registry (`ImageUsers`) at
  prepare, whose `Prepared.image_user` carries it to provision, and makes a tag
  value of it to keep with the environment, which `list` and
  `inspect` read back. The TypeScript host's `image-user.ts` does the same.
- **The agent as root, whatever user the image declares.** Check what the
  vendor runs a command as when none is named: often the image's own user. Name
  root in each command, or make the prepared image's user root.
- **Refusals in the vendor's terms**, before any call, for what the vendor
  cannot express. For example: *"Docker Sandboxes installs a sandbox's own
  network policy beside the account's default layer, which allows every
  network, so it cannot deny egress"*. A policy field the vendor accepts is not
  proof that it applies: check what the vendor reports as installed before
  declaring a shape. A vendor that sizes in fixed shapes gets
  them as a table in the module, and a size outside them is refused naming
  them; `smallest_size` is the smallest shape. Never widen a request to
  something the vendor can express, and never round a size to a shape.
- **The vendor's errors**, through `Api::classify`. Start from
  `Failure::standard` (401 rejects the credential, 403 is a refusal, 404 not
  found, 429 rate limited, 5xx unavailable) and override only what the vendor
  says differently. Docker overrides two things: a `QuotaFailure` detail is
  exhausted quota, and 412 (the etag moved on) is unavailable.
- **Quirks of the wire format.** Docker answers in protobuf's JSON form, which
  leaves out empty lists and zero numbers. `Api::paged` reads a page without
  its rows key as no rows. A field that can be zero takes `#[serde(default)]`
  (an exec answer without `exitCode` exited 0), and a 64-bit integer, a
  string in protobuf, is a `kit::api::IntText`.

### What the module leaves to drydockd

- **Waiting.** Return when the vendor answers. drydockd's `settle` option
  waits for the state.
- **Idempotence.** A stop of a stopped sandbox gets the vendor's answer.
  drydockd's `idempotent` option makes repeats succeed.
- **Ownership.** On a `shared_account` (`config.ownership`), tag what you make
  with `OWNER_TAG` and report tags in `VendorState`; drydockd filters lists
  and refuses changes to other instances' environments. On an
  `owned_account`, tag nothing. Filter lists by tag only if the vendor's own
  list call filters (Runtime's and Docker Engine's do; Docker's does not). An
  engine shared with other users (an operator's own machine) is a
  `shared_account` in this sense, though it has no account.
- **Polling and events.** Declare a way in; drydockd lists and diffs.
- **Retries.** Never retry. Classify the failure and return it.
- **The agent.** On `BootstrapRoute::Upload` drydockd puts its own agent
  build in the guest through the files port and starts it through exec. The
  module starts no agent.
- **Image staging.** A private image reaches a public-pull vendor through a
  staging registry drydockd copies it to (`pull_from`), not through the module.

## 3. Capabilities, `Semantics` and ways in

`capabilities()` is the module's declaration: `kit::remote_sandbox`'s
defaults, and only what the vendor does differently. Docker cannot deny
egress, so its routes lack `None`.

- **Lifecycle.** `suspend_resume` when the vendor can stop and start a
  sandbox; `suspend_preserves_memory` when its stop keeps memory. Docker's
  stop hibernates, and resumed with memory in a trial. Where a stop does not
  always keep the same (E2B's own timeout pause can keep the disk only),
  `stop_keeps` lists each alternative, and each stopped row's `kept` says
  which it kept. Docker Engine's stop ends every process and keeps the files;
  after a start drydockd starts the agent, which it uploads again only where it is
  missing, and nothing else that ran starts again.
- **Bootstrap and reach.** `bootstrap: Upload` needs the exec and files
  ports. `agent_tcp_port` asks drydockd to start the agent listening on
  loopback for a dial reach (E2B, Runtime). Without one, reach is a relay:
  `reach` returns `Reach::relay(name, id)` and `relay` returns a byte stream
  to the agent's socket. Docker's relay runs `drydock-agent --bridge` as a
  process and carries its stdin and stdout over Docker's interact WebSocket,
  through `kit::relay` given Docker's `Framing`. Docker Engine's exec takes
  the HTTP connection over instead (`Endpoint::upgrade`), stdin unframed and
  output in 8-byte-header frames, and `kit::relay::multiplexed` carries it.
  An API with no port or socket forwarding reaches the agent this way.
- **Platforms and image routes.** `platforms` lists what the vendor runs,
  first preferred. A vendor that states its own platform is read rather
  than given a fixed list: Docker Engine asks the engine's version call in
  `refresh_readiness` (drydock-host calls it before every declaration) and
  declares no platform until the engine has answered. drydockd reads the
  capabilities again after each such call, so one that finds the provider ready
  must also replace every fact the engine states. An environment's
  platform is the one the vendor states for it: Docker Engine reads its
  container's image, never the engine's own. `image_routes` says how an
  image gets in. Docker takes a public image by digest: `RegistryPull`
  with `Anonymous` auth, credential registration `NotRequired`, and
  `tools_layer: Upload`. In `prepare`, call
  `kit::image::check_prepare`, which refuses routes the module lacks,
  undigested references and other platforms. In `provision`, call
  `check_prepared`.
- **Egress.** `egress.model` is the vendor's documented claim: the shapes it
  can apply, where it enforces them, documented side effects,
  `mutable_while_running`, and the documentation it rests on (`sources`). A
  row is `Enforcement::Advisory` unless `inspect` reads the vendor's own
  per-sandbox statement that the policy is in force. Docker's `inspect` reports
  `Enforced` only when the sandbox's installed policy is deny-all, holds the
  sandbox's own (`attached`) document, and allows nothing from another layer: a
  deny-all mode has been seen beside a default layer allowing `**`. Docker states that policy only for a
  running sandbox (it answers 409 otherwise), so inspect reads it only then; in
  any other state egress is not stated: `Advisory`, with no `egress_policy`.
  A call that fails for a state the sandbox can be in breaks suspend, destroy
  and cleanup, which inspect between steps. An account's default policy alone is not
  enough: a trial saw it not apply. `egress_policy` is the vendor's identity
  for the installed policy (Docker's `revision`), or a digest of the rules the
  vendor states.
- **`destroys_stopped_only`**: declare it when the vendor deletes only a
  stopped environment. Destroy of a live one then asks the vendor to stop it
  and answers unavailable with a `retry_after`, and drydockd's `settle`
  destroys again until it succeeds; the module adds no wait of its own (see
  the Archil module).
- **`Semantics`** says what the vendor's operations already guarantee. Each
  flag defaults to false, and drydockd adds what the instance's
  `semantics` option asks for (see [Semantics drydockd adds](../README.md#semantics-drydockd-adds)).
  Docker declares only `token_is_id`, because it starts a sandbox by id
  alone.
- **`exclusive_label`** only when a second provision of a label returns the
  first environment. The Docker Engine module names a container by its label's digest,
  which the engine holds once, so it is true. Docker Sandboxes' labels are tags, so it is false, and
  drydockd takes up a label's environment from the list. `list` must report each
  environment's label for that.
- **The caller** (`ProvisionRequest::caller`) is recorded beside the label, under
  `drydock.caller`, and read back into each row with `Caller::tagged`. Compare an
  existing environment with `ProvisionRequest::names`, and derive a name or an id
  from `ProvisionRequest::holder`, never from the label alone: labels are each
  caller's own. A vendor with nowhere to keep it calls `kit::unrecorded`, which
  refuses a Tender caller.
- **`machine_memory`** only for a module whose environments share a machine of
  the user's own. Its quota then states the machine's memory, and every row its
  granted size, for drydockd to refuse what does not fit.
- **`ways_in`.** `WayIn::Poll { interval_ms }` from a `poll_seconds` setting.
  A vendor with webhooks also declares `WayIn::Webhook` and implements
  `VendorEvents`; see the Tensorlake and E2B modules. A vendor with an
  event stream it says to follow (open it, then list, and list again after
  each reopening) declares `WayIn::Feed { heartbeat_ms }` and implements
  `VendorFeed` and `VendorEvents`: `open` returns the stream, opened once,
  and each line drydockd reads from it reaches `event`. drydockd opens it,
  lists, reopens it when it ends or stays silent for three heartbeats, and
  reconnects with backoff; the module holds no loop. A module whose stream can lose events without
  ending declares `WayIn::Poll` beside it: its list then repairs the feed at that
  interval, not every 300 s. See the Sprites and Docker Engine modules.
- **Usage, quota, export** are false unless the vendor has an API for them.
  Usage is passed through as the vendor reports it, or not declared. It is
  never derived. Quota likewise carries only what the vendor states. For a machine of
  the user's own, `Quota::granted` makes its CPU and memory rows from the
  granted sizes of the module's rows.

## 4. Credentials and settings

**The credential** arrives with each call in `Credentials`. The host keeps
none between calls. A provider whose access is the endpoint itself has none:
Docker Engine's is the socket's permissions or a client certificate. It
sends no key (`Auth::None`), and overrides `readiness`, whose default reports
a missing credential; settings name the certificate files, and drydock-host
reads them when the instance is configured. drydockd reads it from the instance's `credential` (a
token file, an environment variable, or a JSON file). A JSON object without
`json_field` arrives as one compacted line. Use `kit::api::Api` with
`Auth::Bearer` or `Auth::Header(name)` to send it. Never put a secret in
settings.

Docker takes `{"username": …, "personal_access_token": …}`: the module asks
Docker Hub for an access token, as Docker's SDK does, and
`kit::exchange::Exchanged` holds it until a minute before it expires. This is
the only state the module keeps. Docker's API rejects a personal access token
sent as the bearer, so the module rejects any other credential form before a
call. Offer only the forms a live run has shown the vendor takes.

Commands and files go to each sandbox's own endpoint (`core.endpoint.uri`) with
a short-lived credential the management API issues for that sandbox. The
module builds an `Api` for that endpoint per call.

**Settings** are a struct with `#[serde(default, deny_unknown_fields)]` and
a `Default` impl. A key has a default unless no value is right for every
operator, as a self-dialled endpoint is not: that key is an `Option`, and
`configure` refuses its absence with a reason that shows what to write.
`configure` refuses zeroes where a zero makes no sense. Endpoints are settings, so a test or a self-hosted
vendor can change them; `Api::new` accepts HTTPS URLs only. Docker's
settings are `api_url`, `token_exchange_url`, `poll_seconds`, `exec_seconds`
and `upload_seconds`. An endpoint drydock dials itself is a
`kit::endpoint::Endpoint` (`unix://` and a path, or `tcp://host:port` with
TLS files; plain TCP is refused), with `Api::over` on it; its module ignores
the HTTP client `configure` is handed.

**Document both** in [`provider-credentials.md`](provider-credentials.md):
what the credential is, how to mint it with the least access, the calls the
module makes, and the vendor's quirks an operator will meet.

## 5. Tests

A vendor module ships without tests of its vendor calls. A hand-written
stand-in of the vendor (a scripted `HttpClient`, an in-process WebSocket
server) and the module encode the same assumptions twice and check them
against each other, so they prove nothing about the vendor. Don't write one.

The module's check is the operator's live `drydock conformance` run (§6).
Tests of how drydock talks to a vendor will replay interactions recorded
against the real vendor, once that facility is designed; until then, none.

Run what CI runs:

```sh
buck2/lint.py fmt //drydock:
buck2/lint.py clippy //drydock:
buck2 test //drydock:
```

No test calls the vendor. Live runs are the operator's.

## 6. Conformance

`drydock conformance` runs the ADR 0070 scenarios against one configured
provider through drydockd (see [Conformance](../README.md#conformance)).

**Against a stand-in.** The stand-in is the `reference` module, which needs no
`--live`. Run it first to learn the runner and its options file:

```toml
[providers.reference]
module = "reference"
```

```sh
drydock --config drydock.toml conformance --provider reference --options probe.json
```

A vendor module does not run against a stand-in of its vendor. The live run
is its check.

**Live.** This runs on the operator's account and costs money; for an
engine, on the operator's engine. It needs `--live`. Configure the instance with its credential and a size the vendor
takes, for example:

```toml
[providers.docker]
module = "docker_sandboxes"
credential = { file = "~/.config/flotilla/credentials/docker-sandboxes.json" }
image = "ubuntu@sha256:…"
size = { cpus = 1, memory = "2GiB" }   # Docker's Micro shape; no disk: Docker takes none
egress = "open"
semantics = { settle = true, idempotent = true }
```

```sh
drydock --config drydock.toml conformance --provider docker --options docker-probe.json --live
```

- For a module that also runs from a file, run it once for each form, changing
  only the instance's `run`, and hold a relay for some hours with
  [`scripts/live-relay.py`](../scripts/live-relay.py).
- `settle` must be on for an upload-bootstrap provider whose provision
  answers before the sandbox runs. Otherwise drydockd uploads no agent, and
  the reach check is reported not applicable.
- `reach_probe` is an executable that takes the reach recipe on stdin and
  round-trips bytes with the agent. `tools/recipe-probe.py` speaks only the CI
  echo fixture's protocol, so it cannot be used here.
- A deny-all request ends enforced or refused: a module that accepts one
  and reports the environment `Advisory` fails `enforced_egress`. A module
  that cannot enforce deny-all refuses it, as Docker does.
- The egress check runs only for an environment reported `Enforced`. It needs
  a deny-all request with exactly one destination, and `tools/egress-probe.py`
  in the guest, run through exec as root. Docker takes open egress only, so
  its runs report the check not applicable; whether a deny-all request was
  really applied needs a hand check of the vendor's installed policy.
- Use a unique `label` and an idle account. Check the report's `cleanup`
  verdict. A failed cleanup means a sandbox may still be running and billing,
  or, on an engine, a container still holding its memory.

## 7. What the PR reports

- **The host language and why.**
- **The verb-to-call table**, and the vendor's documentation it rests on.
- **What the module declares**, and what it refuses, in the vendor's words.
- **The module's line count**, beside the other modules'.
- **Findings from following this guide**: boilerplate, shared gaps and
  unclear steps, listed and left for their own changes.
- **What only a live run can settle**: anything the documentation leaves
  open, for the operator's conformance run.
- **The credential entry** in `provider-credentials.md`.
