# Flotilla

A system for improving multi-agent developer workflows. Consists of a daemon mesh, CLI, and TUI dashboard — managing development workspaces across git worktrees, code review (GitHub PRs), issue trackers, cloud agents (Claude Code, Codex, Cursor), terminal persistence (cleat).

This project is the `flotilla/` directory of the flotilla-org tree (see the root `AGENTS.md`). Paths in this file are relative to `flotilla/`, and its commands run from there. The tree is built and tested with Buck2 (`../buck2/README.md`); the Cargo workspace (`Cargo.toml`, `Cargo.lock`), `.cargo/config.toml` and `rust-toolchain.toml` are the tree root's and shared by every project.

## Development Phase

**Changes are additive by default. Breaking one is rare and explicit, and old shapes retire by accounting.**

- **Additive by default**: a new build reads what an older build wrote or sent, and an older build reads what a newer one writes, as far as it knows the fields.
  - Readers are tolerant. An unknown field is ignored, and a missing optional field stays absent: no default or guess stands in for it.
  - Add a field as optional. Never repurpose an existing field or change its meaning; add a new one beside it.
  - This covers socket messages, front-door calls and replication traffic, the resource API, stored resource specs **and statuses** (including embedded structures such as a convoy's frozen workflow snapshot), and the manifests and operational entries in project-map and ops repositories.
- **Interfaces between builds carry version ranges**: the client socket, hosts (the front door, its command call and replication through it), the vessel socket and the resource API (`flotilla.work/vN`) each declare an oldest and current version, bumped by hand in `crates/flotilla-protocol/src/versions.rs`. Each side states its range on connect; the newest shared version is spoken, and no overlap is refused naming both ranges and the older side. Only `flotilla-tui` and `flotilla-table` must match their parent's build exactly.
- **A break is a new interface version beside the old**: when a change cannot be additive, raise that interface's current version and serve the new shape beside the old one until the oldest version moves past it. Never change a shape in place.
- **Renaming something** that travels (a command, a field, a verb, a parameter, a column) is one change, and both names work until nothing needs the old one:
  1. In `versions.rs`, raise `current` of each interface it travels on, and name that version: `const IT_IS_Y: Since = &[("client", 26), ("hosts", 29), ("vessel", 25)];`.
  2. Rename it, and put the old name beside the definition: `#[shape(was("x", IT_IS_Y))]` on a command type's variant or field, `was("x", IT_IS_Y)` in `#[verb(..)]` or `#[param(..)]` (or `was(CONST)` of a `Was` beside `SUPERVISE` in `flotilla-protocol`'s `verbs.rs`, where `crew_verbs.rs` calls it too), `Described::Renamed { column: "y", was: Was { name: "x", since: IT_IS_Y } }` on a table, or `Described::Removed(..)` for a column that is gone.
  3. Nothing else: either name is read, each side is sent the name its version knows, and a caller by the old name is told the new one. Do not add a serde `alias`, a second verb or a row in the shims list.
  4. `flotilla fleet old-names` says who still needs each old name, and which can go. A cleanup batch deletes those and raises `oldest`.

  A name in a **stored** record is not renamed this way: see the next point.
- **Retirement by accounting**: code that reads an old shape (a serde `alias`, a decoder for a retired field, an old protocol version's handling) is a shim. Name each one in its comment and list it in [docs/compatibility-shims.md](docs/compatibility-shims.md) with what retires it. Remove shims in batched cleanups that raise an interface's oldest version, or once no stored record or out-of-repo manifest holds the old shape, never piecemeal.
- **Authoring surfaces stay strict**: `flotilla manifest apply`, `flotillad validate` (resource documents and ops entries) and `flotilla project register` (`project.yaml`) refuse unknown fields, naming each, so a typo is caught where it is written. The daemon rereading an ops entry, a project-map manifest or a registered `project.yaml` applies it without the unknown fields and logs each by name. Host-local config (`daemon.toml`, `config.toml`, `hosts.toml`) stays strict.
- **Out-of-repo manifests**: a change to a kind's authored shape names the out-of-repo sources that author it (see Resource schema changes below).
- **Enforcement**: before each roll, the candidate decodes every host's engine store (`flotillad validate --from-store`, or `--from-daemon` on a running host) and parses registered projects' operational entries; a refusal fails the gate.

### Plane-A freeze (transition in progress)

Flotilla is consolidating its provider integrations and k8s-isomorphic control plane around resources. Provider refreshes still gather adapter data, while discovered checkout facts are held in this host's in-memory `DiscoveredCheckouts` by `crates/flotilla-observation/src/observed_resources.rs`. The Aggregator combines them with the engine's records into query result sets for the TUI. The umbrella is flotilla-org/flotilla#604.

Hosts reach each other only through their front doors, over the Bindings this account's Tender holds: a command runs at its home through one streaming call on `/v1/commands`, and each home's log is followed through the same door. A host is linked while it is followed. There is no peer mesh; new multi-host capability belongs in replication and the front door.

The TUI is *factored, not frozen* — keep it maintained, but extract the surface-agnostic view-model rather than duplicating presentation logic per surface.

## Quick Reference

```bash
../buck2/fetch-tools.sh && export PATH="$PWD/../.tools/bin:$PATH"   # the pinned buck2, once per checkout
buck2 build //flotilla:                         # build everything here
scripts/build-binaries.sh                       # the programs, beside each other in target/debug
buck2 run //flotilla:flotilla-core-unittest -- some_test   # one target's tests, filtered
../buck2/lint.py fmt                            # CI format gate; --fix applies it
../buck2/lint.py clippy //flotilla:             # CI clippy gate (local gate: affected targets, see below)
buck2 test //flotilla:                          # every test, doctests included (local gate: your packages' tests)
python3 ci/boundaries/check.py                  # dependency rules, on Buck's graph
uv run --with-requirements ci/git-boundary/requirements.txt python ci/git-boundary/check.py  # ast-grep Git boundary check
scripts/install-host-sweep.sh                   # fleet hosts: the daily sweep of unused build caches
```

Use the [Git boundary check recipe](docs/development.md#git-boundary-check) for the check and its tests. It uses `uv` without requiring Python's `venv`/`ensurepip` packages.

Platform-specific code gets cfg-gated tests in its own crate; the Buck2 macOS and Windows jobs pick them up through their fixed crate scope (`PLATFORMS` in `../buck2/platform_tests.py`; see [#2909](https://github.com/flotilla-org/flotilla/issues/2909)). Add a CI job only for a new runner type or OS; otherwise use an existing job on the same runner.

Before pushing, commit, then run the local gate (`base=$(git merge-base origin/main HEAD)`):
- `../buck2/lint.py fmt`.
- Clippy over what the change can affect: `../buck2/affected_tests.py --rust "$base" HEAD > /tmp/rust.txt && ../buck2/lint.py clippy @/tmp/rust.txt`.
- The tests of the **packages you changed**: `buck2 test` of each one's targets (`<pkg>-unittest`, `<pkg>-test-<name>`, and `<pkg>` for doctests) among those `../buck2/affected_tests.py "$base" HEAD` prints. That list also holds the tests of everything above them, which CI runs: a change to a widely used package (protocol, resources, store, core) needs only its own locally.
- `../buck2/regenerate.sh` when a `Cargo.toml`, `Cargo.lock`, target or feature changed, with its output committed, and `ci/boundaries/check.py`.
- The Git check with its tests when the change touches Git-invoking code.

CI runs Clippy, tests and doctests over the targets that depend on a changed file (`../buck2/affected_tests.py`, #5004); a change to Buck's configuration or the toolchain selects every target, and pushes to main run the same selection against the last commit there whose jobs ran. The Linux tests run once per staging batch, not on a pull request unless it is labelled `ci:full` ([docs/staging-lane.md](docs/staging-lane.md#the-linux-tests)): say in the pull request which tests you ran. Fix a red CI result with a follow-up push. Coverage and benchmarks run under Cargo (`coverage.yml`).

Desk and crew builds keep rustc's incremental state for the tree's own crates; CI does not. Buck2's daemon removes outputs no build has used for three days, and each fleet host sweeps the caches of checkouts nobody builds in. See [docs/development.md](docs/development.md#build-caches).

**Stable toolchain:** the tree's root `rust-toolchain.toml` is the single compiler pin (currently Rust 1.101.0). Buck2 runs rustup's toolchain of that name, its rustfmt and Clippy included. CI installs that pin and runs `ci/toolchain/assert.sh` to reject a mismatched compiler. Coverage uses stable with line coverage only. Release candidates and the crew image read the same file.

**Formatting:** `../buck2/lint.py fmt` uses the same stable pin; no nightly toolchain is required.

Buck2's daemon listens on a socket, so in a sandbox that refuses socket binds (`CODEX_SANDBOX` is set) run `buck2` outside it, with approval. Unix-socket tests use the shared harness's SUN_LEN-safe directory directly beneath `/tmp`, independent of `TMPDIR`; do not change `TMPDIR` to work around socket-path length errors.

Shared helpers live in dev-only `flotilla-*-testkit` crates; production crates have no `test-support` or `replay` features.
Tokio `test-util` is selected only by dev-dependencies. Package-local test commands need no helper flags.
Core and daemon unit tests compile shared adapter sources only under `cfg(test)` to retain the unit-test library's trait identity;
integration tests import the testkit crates directly. `ci/boundaries/check.py` checks every flotilla
package's dependencies on the graph Buck builds: it rejects production testkit dependencies and production `test-util`, and
enforces the boundary on the Rigging crates. Optional TLS providers remain opt-in.

`flotilla-store-testkit`, `flotilla-crew`, `flotilla-engine-messages` and `flotilla-provisioning` collect their integration tests in `tests/integration/main.rs`.
The daemon `daemon_allocations` target stays separate because it installs a process-wide counting allocator.
`flotilla-daemon` uses that target for general integration tests and `tests/request_session_pair/main.rs` for routing scenarios.
Run `buck2 test //flotilla:<package>-test-integration` for the integration target, and
`buck2 test //flotilla:flotilla-daemon-test-request_session_pair` for routing scenarios. Append a former target's module name or a test name
(for example, `buck2 run //flotilla:flotilla-daemon-test-request_session_pair -- generated_partition_heal_restart_preserves_tombstones`) to select that area.
The workspace CI commands still run all of these tests. Fixtures and shared harnesses remain in `tests/fixtures/` and `tests/common/`.
Register each new integration module in its `main.rs`; each suite checks this with the shared `test_module_registration` test.
Tests in a shared binary must isolate state: avoid changing process-wide environment variables, working directories, or global tracing
subscribers. Keep tests that require process-wide state (such as a global allocator) in a separate target.

## Testing Philosophy

- When a subsystem has multiple storage or transport implementations, specify the behavior once and run the same contract tests against each implementation.
- Favor reusable test harnesses over ad hoc setup. The goal is to make new multi-step scenarios cheap to express and debug.
- Behaviour tests of the daemon start it with `flotilla_daemon_testkit::daemon::TestDaemon`, one builder call that composes it as `flotillad` does, with fakes only at the vendor seams `daemon.toml`'s `[dummy_fleet]` selects (environment vendor, forge, VCS, terminal pool, agent). Drive it only as an operator (`execute`, or `execute_in(repository, ..)` with the CLI's `context_repo`, `dispatch`, `get`/`list`/`apply`/`wait`/`wait_gone`, `convoy`/`convoys`/`wait_convoy_named`/`wait_convoy` for the convoys as the engine reads them (a wait that knows its convoy's name names it), and `wait_query` for a client's query subscription, all through the request dispatcher the CLI uses), as the environment vendor (`vendor()`: `vanish`, `stop`, `refuse_provisioning`), by `restart()` over the same store, by `crash()`, which ends the process wherever it is, and by `TestDaemon::link(a, b)`, each calling and following the other through its front door (hosts with Tenders of their own join with `trust(a, b)`, and `cut(a, b)` and `heal(a, b)` break and mend the network between them); `.resync(..)` sets the controllers' resync interval, and `.forges(ForgeTransport { http, commands })` installs the real GitHub and Forgejo providers behind a test's transports, and `.http(..)` stands in for ntfy, where `[[notify.ntfy]]` pushes are published. Read what the fakes did with `counts()`, and every record a daemon holds with `records()`. As a `TestDaemon` goes out of scope it checks that its store, opened again, holds the same records, and that its log replayed whole and its snapshots give them too. `tests/integration/random_faults.rs` draws sequences of convoys and faults over three hosts, and says how to run many by hand. Do not add to that API to make a test pass; a test that cannot be written on it says what it needs.
- A `TestDaemon` test runs on virtual time: `#[tokio::test(start_paused = true)]`, whose clock jumps to the next timer whenever nothing runs, so deadlines and backoffs cost no real time. The daemon's clock is `flotilla_resources::clock::now()` (never `Utc::now()` in daemon code), which follows that time. Work the runtime cannot see must count as running: the blocking pool does already, and so does a `rigging_process` `ProcessRunner` child; hold `rigging_process::busy::busy()` across other work on another thread or in a subprocess, and carry socket traffic between the runtime's tasks on `flotilla_transport::traffic::Tracked` streams. The waits react to what the daemon publishes and fail at a virtual-time bound, never after real seconds.
- Test multi-host command routing at the router and request-dispatch level over front doors served on in-memory Bindings; `InProcessDaemon` tests do not exercise routing. Add a scenario row when routing, admission, or command targeting changes.
- **The `insta` snapshots in `crates/flotilla-tui/src/widgets/table.rs` are a signal, not a formality.** Never accept or update those snapshots just because a test failed. A failing snapshot means the rendered output changed — investigate *why* it changed. If the change is an intended consequence of the current work, accept it with a clear justification. If the change is unintended, it's a bug — fix the code, don't update the snapshot.

## Claude Code Web (changedirection/flotilla fork)

This fork exists for Claude Code Web sessions. Two things to be aware of:

- **Upstream repo for gh commands**: Issues and PRs live on the upstream `flotilla-org/flotilla`. Always pass `-R flotilla-org/flotilla` to `gh issue` and `gh pr` commands (e.g. `gh issue list -R flotilla-org/flotilla`, `gh pr create -R flotilla-org/flotilla`). PRs should target `flotilla-org/flotilla:main` as the base.
- **No local servers**: The sandbox blocks binding ports, so MCP servers and visualization tools that start local HTTP servers won't work.

## Architecture


`flotilla-observation` is a shared layer below the capability crates. It turns provider facts into observed resources through forge-neutral query ports; core supplies provider discovery and keeps the observed-checkout reconciliation lock.

Provider observations and control-plane resources meet at the Aggregator:

```
Providers (git, wt, github, claude, codex, cursor, cmux, zellij, cleat)
  → provider refresh / adapters
    → discovered checkouts (this host's, in memory) ──────┐
                                                          ├→ Aggregator → result sets/events → TUI
Desired state → engine records → controllers/leaf engine ─┘
```

User actions flow: **TableIntent/UI action → Command → daemon executor → provider or resource operation → refresh/watch update**

### Crate Structure

| Crate | Role |
|-------|------|
| `flotilla-build-features` | No runtime interface; shared native dependency features and host proc-macro features for stable build/test reuse |
| `flotilla-terminal` | Terminal pool traits, the Cleat adapter, factories and shared session scans |
| `flotilla-discovery-api` | Environment facts, narrow provider config view, detector traits and factory contracts; wraps Rigging version/binary probes into Flotilla environment assertions |
| `flotilla-provider-runtime` | Flotilla process policy (scratch namespace), helper scripts, SSH runner, neutral observation errors and the fields of typed forge replies (`reply_field`); re-exports Rigging process, probe and HTTP interfaces |
| `flotilla-forge-github` | GitHub client, the one reading of each `gh api` reply that accounting and caller share (`reply`), invocation macros, rate-limit classification, polling, telemetry, host budget accounting and discovery-time repository resolution |
| `flotilla-environment` | Environment and image capability traits, Docker and host-direct adapters, factories and transport hop resolution; the drydock adapter, written against flotilla's own provider-API and vessel-agent client traits, with no drydock dependency |
| `flotilla-drydock` | Drydock behind those traits: its provider API, vessel agent client and link, and SSH host vessel agents. Only `flotilla-daemon` depends on it, so changing `drydock/` rebuilds nothing below the composition root (`ci/boundaries/check.py`) |
| `flotilla-vcs` | Checkout-scoped VCS traits, Git strategies, factory and Git discovery probes |
| `flotilla-ai-utility` | AI utility trait, Claude API/CLI implementations and factories |
| `flotilla-cloud-agent` | Cloud session provider trait, Claude/Codex/Cursor implementations, factories and detectors |
| `flotilla-forge-forgejo` | Shared Forgejo HTTP client, authentication values and discovery-time credential resolution |
| `flotilla-github-providers` | GitHub change-request tracker, issue provider and factories |
| `flotilla-forgejo-providers` | Forgejo change-request tracker, issue provider and factories |
| `flotilla-change-request` | Forge-neutral change-request tracker and observation-source traits, observation decoding and branch-absence observer |
| `flotilla-issue-tracker` | Forge-neutral source-addressed issue-provider trait and provider contract |
| `flotilla-agent` | Agent harness adapters and registry, crew brief rendering (`SeatBrief`), every built-in agent prompt as a template in one minijinja environment (`prompts`), hook parsing and installation, agent state store, process-exit receipts |
| `flotilla-agent-connector` | The traits a harness connector implements (session shapes and launch, hook parsing, state readings marked native or inferred, per-operation and per-version transport declarations, per-version session logs with their memory files, and the stream and memory keys), value types, state arbitration and the `TransportRouter` that picks one agent transport per delivery; no resource types or store (#2951, #3545) |
| `flotilla-dummy-fleet` | Load-testing dummies installed behind `daemon.toml` `[dummy_fleet]`: scripted crews in an in-process terminal pool and agent adapter, a dummy VCS, a dummy forge's change-request tracker, and the workflow/policy catalog (#3206); the dummy environment provider (a container and a cloud-sandbox vendor, each controllable through `DummyVendor`) lives in `flotilla-environment` |
| `flotilla-fake-forge` | Rehearsal-only fake Forgejo service (#3374): one shared in-memory forge behind the strict Forgejo API the providers use, an HTTPS admin API for scenario drivers, seed generation and the in-process `HttpClient` the provider contract tests run against |
| `flotilla-discovery` | Static factory-list assembly, default detector lists, detector runs, provider discovery, host-scoped provider cache, `ProviderRegistry`, provider status, and environment management (`EnvironmentManager` behind the `Environments` and `EnvironmentLifecycle` ports) |
| `flotilla-charter` | Charter inputs read through a `RevisionedTree` (Git via `Vcs`, or a local directory): `project.yaml` declarations, operational entries and their provenance annotations, charter locks and source status |
| `flotilla-executor` | Provider-backed command handlers, step plans and resolution, and host orchestration ports |
| `flotilla-observation` | Provider-neutral change-request, issue and forge observation, demand servicing and observed-resource projection |
| `flotilla-provisioning` | Environment, ImageBuild, Checkout, Clone and Repository reconcilers; orphaned-environment and image-inventory loops; the provisioning kinds' and TerminalSession's engine lifecycle specs (`stored`, #3629) and their write path, the engine's (`engine`: the only path for these kinds; TerminalSession's launches each a resource of its own; Vessel's lease placed on its pinned host, #3629 Q6; the definition kinds, Repository and Project served to the old store's typed paths through `EngineRecords` ports, #3824; `engine::import`, old records mapped onto the engine for the pre-roll rehearsal) |
| `flotilla-admission` | Convoy admission, standing-convoy reconciliation, vessel placement projection, placement planning, project operations and composed-image planning; host orchestration through owned ports |
| `flotilla-vessel-delivery` | Vessel delivery (#3956): the needs and mechanisms lowering vocabulary, the pure planner that picks the cheapest declared mechanism per need, and the one executor that runs a plan through `flotilla-environment`'s `VesselAgent`, keyed by content digest; no convoy or store dependency |
| `flotilla-crew` | Crew and convoy operations and their verbs, capability cards, the leaf engine, the decision log, charter notifications, review bundles, and the Vessel, TerminalSession and Convoy reconcilers; host collaborators through owned ports |
| `flotilla-core` | Refresh and `InProcessDaemon` composition root; implements admission, crew and observation ports |
| `flotilla-protocol` | Commands, self-describing query rows and shared table vocabulary (flotilla-schema), provider snapshots, events and envelopes; no storage backend |
| `flotilla-heap` | The allocator flotillad runs on: gperftools' tcmalloc, linked in place of glibc's `malloc` on Linux, and its own figures; the platform's elsewhere |
| `flotilla-paths` | Shared path policy, filesystem canonicalization and protocol path context |
| `flotilla-config` | Host-local config files (`config.toml`, `daemon.toml`, `hosts.toml`, observation roots, open views), provider preference values, default checkout path and bounded log files |
| `flotilla-daemon-api` | `DaemonHandle` and event publication interfaces, query subscription token, build identity and lifecycle lock file |
| `flotilla-client` | Socket client: `SocketDaemon`, `connect_client`, the daemon a client names (`DaemonEndpoint`: this host's socket, a home's front door through this machine's Tender, or ssh), the fleets this machine can use and the one a command acts on (`fleets`), gap recovery and the sibling-binary handoff contract. No client starts a daemon; it may ask the installed service to |
| `flotilla-cli` | Shared CLI parsing/output, image-check client and foreground terminal attachment; no dashboard renderer |
| `flotilla-vessel` (in `flotilla-cli`) | Pushed CLI for domain commands, artifacts and hooks; no daemon or TUI. Drydock owns the resident agent |
| `flotilla-table` | The `flotilla-table` sibling binary (#4249): described tables through binnacle, inline or printed; `flotilla table` hands off to it |
| `flotilla-people` | The `flotilla-people` sibling binary (#5370): who a person is, their devices and their fleets' rosters, on this machine; `flotilla people` hands off to it. Its library is also what the daemon's tests drive a person's machine with |
| `flotilla-tui` | The `flotilla-tui` sibling binary (#4263): UI rendering (widget tree), input handling, binding table, keymap and event loop; `flotilla` with no subcommand and `flotilla view` hand off to it |
| `flotilla-daemon` | Runtime supervision, socket server and the one HTTP router on every listener, replication composition, front-door calls and multi-host command routing |
| `flotilla-address` | flotilla's grammar over `rigging-address`, which holds the shared address format, encoding and open kinds: flotilla's own kinds and which may follow which, forge-kind normalisation, lenient input through a Forge lookup, `record_name`, references and the condition/template grammar; no flotilla dependencies |
| `flotilla-cbor` | The CBOR profile over `cbor2`: deterministic writers, safe readers, limits, framing and the conformance corpus; no flotilla dependencies; a path dependency on `rigging/crates/flotilla-cbor` in this tree |
| `flotilla-capability-contract` | Session capability contract: `CredentialCapability`, `SessionCapabilitySource`, endpoint and credential-card helpers; no flotilla dependencies |
| `flotilla-credentials` | Host-local credential minting/delivery, agent homes and skills, private vessel configuration composition |
| `flotilla-projections` | Surface read models, host/fleet views, query actions, durable/observed aggregation and demand-backed issue materialization; reads host inputs through ports |
| `flotilla-read-surface` | The daemon's generic resource read surface (#4412 E): each kind's engine port, answering the resource API's, the tables' and `flotilla manifest explain`'s list, get, query and watch, the Aggregator's resident views, and each kind's write path for apply, status patch and delete; only projections, executor, core, daemon and the dev-only testkits may depend on it (`ci/boundaries/check.py`), so no controller lists a kind whole |
| `flotilla-resources` | Resource kinds, lifecycle authority, typed list/watch shapes and shared pure helpers, including convoy-address selection, terminal delivery/attention evidence, unmet-expectation explanations and landing-evidence freshness; no storage dependencies |
| `flotilla-state-machines` | The engine: machine declarations whose states are values, with typed edge dispatch and stable codes, gated edges at a single writer, judgements and typed reads through a recording handle, and each machine's stored kind; uses `flotilla-schema`'s records, time, codes and edge events and `flotilla-address`'s conditions, and reaches no other workspace crate; its production dependents are the engine-store, inbox and engine-messages crates, `flotilla-core` and `flotilla-daemon` (#3317) |
| `flotilla-inbox` | Async InboxBackend contract over the Message engine, memory and stored implementations; no production callers until #3317 |
| `flotilla-engine-store` | The engine's storage port: `Log` over `flotilla-schema-sqlite` (creation through `insert`, edges through `apply_edge`, one log append per write), Message admission in the create transaction, `ReceiptLog` from `Read::about`, `views` (one in-process materialiser of the engine's log per store: each home's records and indexes as of its watermark, which every engine read and every writer's `Log` read goes through, #4662), `watch` (async following of the engine's log, woken by its commits), its kind registry (Message, AgentSession and the Person consumer, #3938) with its DDL snapshot (#3317), `register_crew`, the engine's Vessel and Ensure for the decided store (#3629), and `archive`, ended resources selected from the home's log, bundled (entries plus end-state snapshot) and removed in two writes once shipped (#3939), `tail`, waiting from async code for an engine log to move past a position (#5081), and `store`, the store's types as every crate above names them, its opener and the move of an earlier build's store: no other crate may depend on `flotilla-schema-sqlite` or `rusqlite` outside its tests (#5081, `ci/boundaries/check.py`) |
| `flotilla-engine-messages` | Message on the engine, its only path: `MessagePrimitives` (admission, the SqliteInbox, AgentSession, Person and Service consumer records, awaited replies), engine attentions, fleet roles, the old-shape views and `MessageRecords`; implements `flotilla_messaging::EngineMessages`; below the composition root, beside the capability crates (#3108) |
| `flotilla-engine-messages-testkit` | Dev-only engine Message path for tests: `EngineMessagesHome` (a home's `MessagePrimitives` over a temporary decided store, served through a read surface as its attentions and Message records; `deliver_turn` records a confirmed turn) and `designate_fleet` |
| `flotilla-engine-convoys` | Convoy on the engine: `Convoys` (the home), `ConvoyEngine` (the `EngineConvoys` path for notes and edges), `EngineConvoyRecords` (the `ConvoyRecords` port every convoy read is made from), the convoy map and the old-store import; below the composition root over provisioning's engine reads, so crew and testkits seed real launches (#3108) |
| `flotilla-engine-convoys-testkit` | Dev-only engine Convoy path for tests: `EngineConvoysHome` (a home's `Convoys` over a decided store, served through a read surface's lifecycle reads, and its `EngineConvoyPath`), `launch` (admits a convoy as admission does, returning the launch's name), `convoy`, `agent` and `single_agent` |
| `flotilla-inbox-testkit` | Dev-only shared inbox scenarios, generated claim interleavings and Message race adapter, generic over backend factories |
| `flotilla-log-testkit` | Dev-only scoped log capture whose dispatchers keep a second one registered, so a callsite another test's thread reached first still logs to the capture |
| `flotilla-append-log` | A stream of bytes in an object store that one writer appends to, as plain zstd files that say where they start and check themselves: writing live files, listing, reading ranges, and rolling live files up into larger ones. Its crate docs are the format. Knows nothing of what a stream holds |
| `flotilla-session-log-shipper` | The harness-neutral session-log shipper (#3796): one thread's transcript, read through a `ByteSource`, shipped as write-once chunks under its `StreamKey` with a hash chain, generations and a close marker; opens from the store after a restart; `read` checks a stream back whole, `read_page` a page from a cursor, `list` and `summary` what a store holds, each reading generations in chunks or in `flotilla-append-log`'s files as one stream; `restore_set` rebuilds the files a resume needs, and `Memory` ships a conversation's memory files as versions that `newest_memory` reads back (#4960). No resource types and no store |
| `flotilla-session-log-testkit` | Dev-only session-log fixtures recorded against real harnesses (`REPLAY=record`) and the checks each connector's declared session log must pass against them |
| `flotilla-quint-testkit` | Dev-only shared ITF parser, graph walker, trace/stream helpers, Message race mapping, and the vessel and Ensure conformance adaptors over any log, for engine, store and inbox adapters |
| `flotilla-muster` | A home's copy of its fleet's people (#5370): `People` over `muster.sqlite` (who a Tender instance acts for, names typed, recorded and shown, whose keys to trust), and the exchange by which homes and people's machines give each other what they lack; no daemon, resource or store crate |
| `flotilla-messaging` | Resource-backed message admission, turn framing, conditions and receiver/role routing, and the `EngineMessages` port onto the engine's Message path |
| `flotilla-store` | The keyed and listed kind ports (`KindKeyed`, `KindListed`) and the shared port bundles (role cascade, occupancy), declared queries and their indexes, request snapshots, merged definitions and the registered-kind inventory; holds no records |
| `flotilla-store-testkit` | Dev-only fixtures, paused and virtual clocks, liveness checks and shared test helpers |
| `flotilla-schema-derive` | `Stored` generates codecs, descriptors and edge handles; `Describe` generates descriptions only; `Shaped` (#4539, a trial on the command types) generates a type's nested description and the two functions that take it apart and build it by position. Shape attributes (`child`, `flatten`, `intern`, `code`) are separate from storage policies (#3320) |
| `flotilla-schema` | Backend-neutral `TableSet` descriptions and `Describe` traits for stored kinds and query rows, declared indexes, logical rows codec, the append-only `Records` type, the `EdgeEvent` edge event and inline CBOR documents, typed edge handles and the `Edge` builder, typed index queries (`IndexQuery`), log entries (`Event`, with named field-level `Effect`s) and write origins, timestamps, the kind-code registry and the schema review view (`render_view`); re-exports the derive; `shape` (#4539): a type described as data as it stands on the wire, one reader and one writer for every such type, and reads and writes of one field without the Rust type; `engine` (#5081): the backend-neutral `EntryLog` and `EngineState` interfaces, the snapshot document format, and `Durable`, which starts a state from its log's newest usable snapshot and the entries after it, commits batches to the log then the state, and takes snapshots by log written |
| `flotilla-verbs` | flotilla's native verbs (#4267) over `rigging-verbs-serve`: the `Flotilla` service (its caller is `CommandCaller`, its subjects flotilla addresses), the `Terms` a verb adds (crew grants, `crew_only`, `here`, `own_session`, `outside`), `SubjectTable`, and the `VerbRegistry` each declaring crate's `register_verbs` fills from the composition root with its verbs and its baked presentation entries. The daemon serves the `verbs` table, invocation and the route, and declares no verbs |
| `flotilla-verbs-derive` | `#[derive(Verb)]` for those verbs: `rigging-verbs-codegen`'s expansion with the keys of `Terms` |
| `rigging-old-names` (in `rigging/`) | `Was`, an old name declared beside what it names with the interface versions that brought the new one; which name a side's version knows; and the count of each old name's uses |
| `rigging-verbs-serve`, `rigging-mcp` (in `rigging/`) | What any service does alike with its verbs: declarations, handlers, presentation, the load check and one invocation's checks and runs; and those verbs and tables as MCP tools over stdio |
| `flotilla-mcp` | The `flotilla-mcp` sibling binary (`docs/mcp.md`): `rigging-mcp` over a daemon's socket, with the agent's session, a crew's claims and the context partial addresses complete under |
| `flotilla-presentation` | Verb presentation files (`verbs/<kind>.yaml` beside the declaring crate, whose entries are `rigging-verbs-serve`'s `Presentation`): their JSON Schema (`verbs/verbs.schema.json`), and reading baked verb and view files back (`baked!`); no YAML parser at runtime |
| `flotilla-presentation-bake` | Build-dependency only: a crate's build script bakes its `verbs/*.yaml` and `views/*.json` into deterministic CBOR, failing the build on a malformed file |
| `flotilla-schema-sqlite` | The engine's store over its log (#5081): `Store`, whose records and indexes are in memory and whose writes are on disk in `engine.sqlite` before they are reported (`SqliteLog`: `EntryLog` over six tables, reads a page at a time with no read held between pages; its file, its one writer committing every waiting write in one transaction and flush, its read connections and its checkpoints are `rigging-sqlite`'s), starting from each log's newest usable snapshot and the entries after it; owner-checked writes (creation, spec edits, `apply_edge`, delete and expunge), `apply` of other homes' events, full copies, declared-index and keyset-paged reads; `moving`, a host's earlier store moved to the log on its first start (shim `engine-store-move`); and the engine state's two backends, `MemoryState` and `SqliteState` (one table per kind in a file of its own, for the shared tests and the move), sharing one snapshot codec and the DDL rendering (`DdlMode`) |
| `flotilla-schema-sqlite-testkit` | Dev-only fixtures for the engine store's tests: a store as a later build (`later_build`) or the build before the log (`write_kind_tables`) leaves it, and generators covering every variant of every engine and synthetic kind, shared by the store's own tests and the daemon's views-backed table reader tests |
| `flotilla-relay-store` | This install's bucket on flotilla.work as an `ObjectStore`: `object_store`'s S3 client against the relay's `/i/<install>/objects`, with the `[relay]` consumer token read for each request |
| `flotilla-relay-store-testkit` | Dev-only relay stand-in serving an install's bucket in memory; `store()` reaches a running relay instead when `FLOTILLA_TEST_RELAY` is set |
| `flotilla-review-bundle-object-store` | Object-store/S3 byte adapter for the review-bundle port |
| `rigging-alloc` (in `rigging/`) | flotillad's global allocator, counting per thread; `flotilla_tracing::allocations` gives the counts to spans, and every named scope in `flotilla_schema::reads` is an operation of its own. `rigging_alloc::held` is what each part holds in memory (`flotilla memory`): a type that keeps data beyond one operation says so there |
| `rigging-tls` (in `rigging/`) | TLS provider selection and reqwest builders |
| `rigging-watch` (in `rigging/`) | The one way to watch files and directories (the charters, a Codex login, a followed transcript, Tender's and a viewer's sockets): what it tells of on each system, and nothing held open but what it is asked to watch. No crate uses `notify` itself |
| `rigging-pinned-file` (in `rigging/`) | A large file sent under its SHA-256 (a vessel's agent build): read once for its length and digests, then in small pieces from any place, failing if the file has changed |
| `rigging-packed` (in `rigging/`) | A vessel's agent build as it is sent: packed behind a small program that puts the agent in its own place where it is first run |
| `rigging-process` (in `rigging/`) | Command supervision, invocation macros, the one implementation behind runner wrappers (`CommandRewrite`), whole-file replacement (`write_atomic`, `write_atomic_async`), environment variables, filesystem/space probes, scan cache and binary/version detection |
| `rigging-http-serve` (in `rigging/`) | Axum serving over Unix sockets, accepted connections and loopback TCP: typed caller identity, the token file, and the Host/Origin/cookie-Origin TCP policy around consumer authentication |
| `rigging-http-client` (in `rigging/`) | Injectable HTTP execution and the reqwest implementation |
| `muster`, `muster-sqlite` (in `rigging/`) | People, their devices and fleets' rosters as signed changes, with the rules every home judges them by; and the one table `change` they are kept in |
| `tender-types` (in `rigging/`), `tender` (in `rigging/`, dev-only) | The per-account Tender daemon and its control API, in `rigging/crates/tender` (path dependencies). flotillad publishes its front door, each vessel's Cleat daemon and Fearnought server through its control API with `tender-client` and `tender-types` (#4401), all to the fleet's members alone (`fleet_members.rs`, #5546); tests run the `tender` daemon itself. The fleet roll builds `tender` from this tree into `bin/tender` and runs it as its own service beside flotillad (`docs/fleet-install.md`) |
| `rigging-replay-testkit` (in `rigging/`, dev-only) | Replay sessions, recording, masks, mock runners and HTTP stand-ins |
| `flotilla-replay-testkit` | GitHub replay channel over `rigging-replay-testkit` scheduling, masks and test helpers |
| `flotilla-commands` | Resource-oriented command preparation and execution |
| `flotilla-transport` | Framed message sessions over Unix sockets or in-memory channels for daemon client connections |
| `flotillad` | The daemon's binary, and `flotillad validate`: a candidate's check of a host's stored records and of authored documents before a roll; and `flotillad store show` and `store log`, which print a host's stored records and their history without a daemon, and `store rehearse-move`, the first start's move of an earlier store over a copy (#5081); and `flotillad --load-only`, a daemon over a copy of a state directory that serves reads and starts, reaches and writes nothing |
| `flotilla` (root) | The CLI's `src/main.rs` entry point: client code only, with no daemon, core, engine, store or SQLite crate in its normal and build dependencies |

### Key Modules

| Path | Role |
|------|------|
| `src/main.rs` | Entry point, CLI dispatch |
| `crates/flotilla-daemon-api/src/daemon.rs` | `DaemonHandle` trait |
| `crates/flotilla-core/src/in_process.rs` | `InProcessDaemon` composition root and narrow controller ports |
| `crates/flotilla-admission/src/standing.rs` | Narrow admission and controller ports for standing convoys |
| `crates/flotilla-admission/src/convoy_admission.rs` | Transaction-owning convoy admission primitive |
| `crates/flotilla-admission/src/reconcilers/standing.rs` | Standing roles: the declared set compared with a project's convoys, and their starts, holds and rolls |
| `crates/flotilla-crew/src/crew_ops.rs` | `CrewService`: crew outcomes, lifecycle teardown and serialized crew message delivery |
| `crates/flotilla-crew/src/leaf_engine.rs` | Leaf subscriptions, wait wakes, turn delivery, stalls and supervision |
| `crates/flotilla-crew/src/convoy.rs` | Convoy phase and landing reconciler; reaches crew operations only through `ConvoyTeardownRuntime` |
| `crates/flotilla-crew/src/reconcilers/vessel.rs` | Vessel reconciler and its `WorktreeMetadataResolver` port |
| `crates/flotilla-crew/src/reconcilers/terminal_session.rs` | TerminalSession reconciler, its `TerminalRuntime` port and the tool-session `TerminalActuator` |
| `crates/flotilla-executor/src/executor.rs` | Executes provider-backed command steps and returns `CommandValue` |
| `crates/flotilla-executor/src/executor/` | Executor submodules: checkout, session actions and tests |
| `crates/flotilla-core/src/model.rs` | `RepoModel` and provider label/name helpers |
| `crates/flotilla-executor/src/data.rs` | Checkout status inspection |
| `crates/flotilla-observation/src/observed_resources.rs` | Holds this host's discovered checkouts in memory (`DiscoveredCheckouts`); adopted ones are the engine's Checkout records |
| `crates/flotilla-executor/src/step.rs` | Step planning and execution system |
| `crates/flotilla-agent/src/adapter.rs` | Agent harness adapters, `AgentAdapterRegistry`, selector resolution and crew brief rendering |
| `crates/flotilla-agent/src/hooks.rs`, `crates/flotilla-agent/src/store.rs` | Agent hook handling and state management |
| `crates/flotilla-agent/src/process.rs` | Process-exit receipts and image preludes for agents in persistent terminal shells |
| `crates/flotilla-agent/src/attachable.rs` | Agent-hook identity shim pending AgentSession |
| `crates/flotilla-core/src/convert.rs` | Core-to-protocol type conversion |
| `crates/flotilla-discovery/src/lib.rs` | `DiscoveryRuntime`, detector runs, checkout and host-scoped provider discovery |
| `crates/flotilla-discovery/src/registry.rs` | `ProviderRegistry`, typed provider sets and `command_provider_registry` |
| `crates/flotilla-discovery/src/environment_manager.rs`, `crates/flotilla-discovery/src/environments.rs` | `EnvironmentManager` and the `Environments` and `EnvironmentLifecycle` ports |
| `crates/flotilla-discovery/src/factories.rs`, `crates/flotilla-discovery/src/detectors/` | Default factory and detector lists |
| `crates/flotilla-config/src/lib.rs` | Persistence to `~/.config/flotilla/` |
| `crates/flotilla-core/src/template.rs` | `.flotilla/workspace.yaml` pane templates |
| `crates/flotilla-protocol/src/lib.rs` | `Message` envelope, `DaemonEvent` |
| `crates/flotilla-protocol/src/commands.rs` | `Command`, `CommandAction`, and `CommandValue` |
| `crates/flotilla-protocol/src/result_set.rs` | Aggregator query rows, result sets, and deltas |
| `crates/flotilla-protocol/src/snapshot.rs` | `RepoInfo`, provider errors and labels |
| `crates/flotilla-daemon/src/server.rs` | Daemon server: the main socket's HTTP and framed client connections |
| `crates/flotilla-daemon/src/server/` | Server submodules: client connections, request dispatch, remote commands and the front-door call, and `http/` (the router, caller authentication, login sessions, the Unix front door and the TCP listener) |
| `crates/flotilla-projections/src/lib.rs` | Aggregator runtime context and public resolver ports; wires store watch sources |
| `crates/flotilla-projections/src/aggregator.rs` | Watches durable and observed resources and maintains query result sets |
| `crates/flotilla-projections/src/read_projections.rs` | Store-backed explanation, host/fleet, project and crew-stall views; environment and leaf-evidence ports |
| `crates/flotilla-projections/src/projections_actions.rs` | Query conversion, enrichment and resource watch handlers over host ports |
| `crates/flotilla-projections/src/host_registry.rs` | Host read models from Host records, each linked while replication follows its home |
| `crates/flotilla-core/src/in_process/projection_ports.rs` | Composition adapters for aggregator resolvers, environment reads, immutable message receiver evidence and leaf subscription evidence |
| `crates/flotilla-credentials/src/lib.rs` | Runtime-facing credential/material operations and agent-environment composition |
| `crates/flotilla-messaging/src/` | Message inbox and receiver snapshots, transport delivery, conditions and charter notification routing |
| `crates/flotilla-store/src/load_metrics.rs` | Load metrics: store queue, controller loop and replication counters and latency histograms that load drivers sample (#3206) |
| `crates/flotilla-tui/src/app/mod.rs` | `App` struct, key/mouse dispatch, mode transitions |
| `crates/flotilla-tui/src/app/executor.rs` | Thin executor: routes to core, interprets results into UI state |
| `crates/flotilla-tui/src/app/key_handlers.rs` | Key handling logic per binding mode |
| `crates/flotilla-tui/src/app/navigation.rs` | Navigation logic |
| `crates/flotilla-tui/src/app/ui_state.rs` | App-global layout, tab, status, drag, and pending-action state |
| `crates/flotilla-tui/src/table_view.rs` | Surface-agnostic table projection, state, and `TableIntent` action model |
| `crates/flotilla-tui/src/binding_table.rs` | `BindingModeId`, flat keybinding table |
| `crates/flotilla-tui/src/keymap.rs` | Keymap management, configurable key bindings |
| `crates/flotilla-tui/src/cli.rs` | CLI subcommand parsing |
| `crates/flotilla-tui/src/widgets/` | Widget tree: `screen`, `tabs`, `repo_page`, `overview_page`, `command_palette`, `work_item_table`, etc. |
| `crates/flotilla-tui/src/ui_helpers.rs` | Shared rendering utilities |
| `crates/flotilla-tui/src/event.rs` | Terminal event stream (key, mouse, tick) |
| `crates/flotilla-tui/src/event_log.rs` | In-app tracing log with level filtering |

### Provider Traits

Provider traits live in their type crates:

- **Vcs** (`crates/flotilla-vcs/src/vcs.rs`, `crates/flotilla-vcs/src/providers/git.rs`, `crates/flotilla-vcs/src/providers/git_worktree.rs`)
- **ChangeRequestTracker** (`crates/flotilla-change-request/src/lib.rs`, `crates/flotilla-github-providers/src/change_request.rs`, `crates/flotilla-forgejo-providers/src/change_request.rs`)
- **IssueProvider** (`crates/flotilla-issue-tracker/src/lib.rs`, `crates/flotilla-github-providers/src/issue_tracker.rs`, `crates/flotilla-forgejo-providers/src/issue_tracker.rs`)
- **CloudAgentService** (`crates/flotilla-cloud-agent/src/claude.rs`, `crates/flotilla-cloud-agent/src/codex.rs`, `crates/flotilla-cloud-agent/src/cursor.rs`)
- **AiUtility** (`crates/flotilla-ai-utility/src/claude_api.rs`, `crates/flotilla-ai-utility/src/claude_cli.rs`)
- **TerminalPool** (`crates/flotilla-terminal/src/cleat.rs`)

Provider labels and implementation names live in the `ProviderDescriptor` registered alongside each implementation: `section_label`, `item_noun`, `abbreviation`, and `display_name`.

### Discovery and Provider Construction

Providers are constructed via **factories** (each type crate's `factories` module, assembled by `FactoryRegistry::default_all()` in `crates/flotilla-discovery/src/factories.rs`) that receive an `EnvironmentBag` — a typed collection of `EnvironmentAssertion` values populated by **detectors** (type-specific detectors in their type crates, shared generic probes in `crates/flotilla-discovery-api/src/detectors.rs`, and the default lists in `crates/flotilla-discovery/src/detectors/`).

- **Host detectors** (`HostDetector`) probe the daemon's environment: available binaries, env vars, sockets. They receive an injected `CommandRunner` and `EnvVars` trait — **never use `std::env` directly** in providers or factories.
- **Repo detectors** (`RepoDetector`) probe checkout facts (VCS roots). Forge assertions come from `RepositorySpec::forge()`, not checkout remotes.
- The `EnvironmentBag` provides typed queries: `find_binary()`, `find_env_var()`, `find_socket()`, `find_vcs_checkout()`, `find_remote_host()`.
- Factories call `env.find_binary("tool")` to check availability, `env.find_env_var("KEY")` for env values, and receive a `ProviderConfigView` for user preferences.

**Why injected collaborators?** The daemon may run discovery for remote hosts or container environments where the host process's own env vars and binaries are wrong. The `EnvVars` trait and `CommandRunner` trait abstract this so tests can inject values and environments can provide their own. Never use `std::env` or `std::process::Command` directly in providers — always go through the injected `EnvVars` and `CommandRunner`.

Checkout VCS providers are demand-discovered through `vcs_for_checkout` and cached for the observed Checkout instance. Removing a Checkout retires its cached provider; active operations may retain a lease.

### VCS operation boundary

Use the checkout-scoped `flotilla_vcs::vcs::Vcs` trait for Git and other VCS operations outside its implementation in `crates/flotilla-vcs/src/`. Add a typed operation to the trait when a caller needs a new VCS action. Each VCS provider chooses its implementation: a CLI through the environment runner, or a library. The CLI is not the universal implementation, because an environment may run a minimal flotilla agent beside cleat.

Do not invoke `git` directly through `CommandRunner` methods or `run!`, or through `std::process::Command::new("git")`, outside the VCS implementation. The ast-grep Git boundary check runs in the format job on every PR. Build scripts and build tooling are exempt because they run before a `CommandRunner` exists; tests may use Git to construct fixtures.

### Environment runtime boundary

The environment reconciler and its unchanged `DockerEnvironmentRuntime` port live in `flotilla-provisioning`.

Use `EnvironmentProvider` for environment operations. The host's `LocalImageCache` and `ImageBuildService` belong to the host's `HostImages` component, which the composition root builds from host discovery (the Docker CLI, and Buildx for the builder) and not from an environment provider. Pre-provisioning tool detection uses `EnvironmentProvider::detect`; read-only image-reference validation uses the host cache's `inspect_reference` and `registry_available` methods. These observations never pull images or admit mutable tags for provisioning. Select providers by `EnvironmentKind` or a configured instance name, never by a literal runtime name. Direct OCI distribution reads use `RegistryClient`. Candidate validation's read-only registry fallback stays behind the provider cache and uses the host tool's configured credentials. Resource specifications and runtime-neutral traits remain usable by consumers.

The ast-grep operation boundary check in the existing format job rejects literal invocations of `docker`, `podman`, `buildah`, `skopeo`, and `ctr` outside these exact implementation files:

- `crates/flotilla-environment/src/environment/docker.rs`
- `crates/flotilla-environment/src/environment/docker_image.rs`
- `crates/flotilla-environment/src/environment/runner.rs`
- `crates/flotilla-environment/src/factories/docker.rs` (discovery version probe)

Local daemon probing uses the discovered provider instance, and the host's `HostImages` for images. Callers without a discovery registry may compose a known command endpoint with `flotilla_environment::environment::command_provider` or `command_image_cache` or `flotilla_discovery::registry::command_provider_registry`: candidate validation deliberately reads the operator host through `ProcessCommandRunner`, and SSH host detection uses its remote runner. These helpers do not select a configured cache instance; callers with a registry must use that existing instance. Missing or ambiguous providers publish fresh unknown fulfilment facts, clearing stale affirmative evidence. A look that gets no answer is unknown too, never absence: `detect` returns `VesselError::Unanswered`, what earlier facts of the same image or host knew holds, and otherwise `FulfilmentFacts::capabilities` names the harness, toolchain or GUI session as `Unanswered`. A start that needs one waits for the look and says so, and the look is made again as Docker answers (#6152). Malformed successful image inspections are also unknown, rather than reporting an image present without an identity.

Concrete environment adapters and Buildx types belong under `crates/flotilla-environment/src/`; only `crates/flotilla-daemon/src/runtime.rs`, the composition root, may name them elsewhere. This allowance does not permit raw runtime commands or literal provider selection in the composition root. New runtime adapters require an explicit file-level allowlist change. Genuine test fixtures are exempt; production inclusions of fixture files remain checked. Build tooling has no runtime exemption.

### Observed resources and aggregation

Provider refreshes publish discovered checkout facts into this host's in-memory `DiscoveredCheckouts`. The engine's records remain authoritative for desired and adopted state. The Aggregator follows both, applies durable-over-observed precedence where a checkout is present in both, and emits named-query result sets and deltas for surfaces.

## Conventions

### Resource schema changes

Every PR that changes a resource kind's serialized shape must name the out-of-repo sources that author that kind. Update those sources in a companion change, or explicitly state that none exist. Reviewers should verify the statement and the companion change before approval.

**Schema review before build.** Any change that creates or reshapes generated tables gets an owner review of the resulting schema. That covers a new stored kind, a new or changed storage attribute, and a field added to a stored type. Once the stored types and their generated DDL exist, show the owner the schema and wait for the look-over before writing code that reads, writes or queries those tables. When the change also alters a resource kind's serialized shape, the out-of-repo rule above applies as well.

- Present the schema as a readable view of each table: its column count, which columns come from expanding an enum, and its child tables.
- Call out any table wider than about 30 columns.
- Include the DDL snapshot diff, with those numbers, in the PR description.

### Activity records are telemetry

A record of what happened (an invocation, the intent behind it, an audit trail) is a tracing span or structured log event, carried by the daemon's logging and OpenTelemetry export to whatever backend the operator configures (see [OpenTelemetry traces](docs/configuration.md#opentelemetry-traces)). It is not a stored or replicated kind. Make a repeat safe by making the effect idempotent on a caller-supplied id, not by storing outcomes to replay.

See [CODING_STANDARDS.md](CODING_STANDARDS.md) for coding conventions and judgement-call standards.

- **Formatting**: `../buck2/lint.py fmt` — uses `max_width=140` and `use_small_heuristics="Max"`. See `rustfmt.toml`.
- **Inline paths**: Prefer `use` imports over long inline `crate::` paths (>3 segments). Enforced by Clippy `absolute_paths`, with external crates allowed in `clippy.toml` to preserve the former crate-relative scope. `self::` and `super::` paths are unchecked. Add new external dependencies to the allowed-crates list as needed.

## Design and Substrate Work

A lot of work in this repo is substrate design — defining resources, controllers, abstractions, protocols that many things will sit on top of. The default "ship a feature" calibration that prefers smaller scope and deferred abstraction is wrong for substrate work, where the cheap moment to make a sound architectural cut is right now.

Guidance specifically for brainstorming, design discussions, and substrate implementation:

- **Don't reflexively scope down when scope is coherent.** A coherent scope that does the right thing is preferable to a smaller scope that bakes in cuts you'll have to undo.
- **Treat "small framework / abstraction extraction that pays off" as a strong signal, not a YAGNI red flag.** If three controllers will share the same watch loop, extract it now — not when the third one is half-written.
- **When uncertain between "simpler now, refactor later" and "more considered now," lean more considered.** Especially when: multiple consumers will sit on the abstraction, refactoring requires data-shape changes on disk / wire / DB, or you've already pushed back toward the more-considered option once.
- **Disaggregation transitions are expensive; getting the cuts wrong now and changing them is comparatively cheap.** Optimise against the former, not the latter.
- **Don't underspec to "force a refactor later."** That's a polite name for accumulating debt. If the right shape is visible, write the right shape.

This complements (does not replace) the "do not add features no one asked for" instinct elsewhere — that's still right for application-layer work, where YAGNI is a healthy default. The two modes coexist; pick the one matching the work.

## UI Modes

Modal and page behavior is driven by `BindingModeId` in `crates/flotilla-tui/src/binding_table.rs`:

`Shared`, `Normal`, `Overview`, `TabPage`, `TabShell`, `Convoys`, `Project`, `DemandTable`, `ConvoyVessels`, `Help`, `ActionMenu`, `DeleteConfirm`, `DispatchConfirm`, `FindInput`, `CommandPalette`, `FilePicker`

Key bindings are configurable via TOML. Defaults include: `j/k` navigate, `Enter` confirm or drill in, `Space` multi-select in demand tables, `.` action menu, `r` refresh, `[/]` switch tabs, `{/}` reorder tabs, `:` command palette, `/` find, `q` quit, and `h` help.

## Config

Stored in `~/.config/flotilla/`:
- `observation-roots.toml` — host-local paths-only list; all repo-scoped intent lives in replicated Repository/Project specs
- `open-views.toml` — ordered TUI-owned View addresses and label overrides
- `keybindings.toml` — user key binding overrides

Workspace templates: `.flotilla/workspace.yaml` in repo root.

## Issue Types and Labels

Issues have a **type** (lifecycle stage) and **labels** (topic tags). `gh issue create` does not support `--type`, so set it after creation via the API: `gh api -X PATCH repos/flotilla-org/flotilla/issues/N -f type="TypeName"`.

| Type | Use for |
|------|---------|
| `Task` | A specific piece of work |
| `Bug` | An unexpected problem or behavior |
| `Feature` | A request, idea, or new functionality |
| `Brainstorm` | Needs design thinking before it can become a task or feature |

Use labels to tag topics. Combine as appropriate (e.g. `bug` + `ui`, or `from-review` + `refactor` + `quick-win`). Triage-state labels (`needs-triage`, `needs-info`, `ready`, `ready-for-human`, `wontfix`) are a separate, orthogonal vocabulary — see `docs/agents/triage-labels.md`.

| Label | Use for |
|-------|---------|
| `bug` | Something broken or incorrect |
| `enhancement` | New feature or improvement to existing feature |
| `refactor` | Code restructuring for maintainability |
| `ui` | UI/UX and rendering changes |
| `testing` | Test coverage and testing infrastructure |
| `multi-host` | Multi-host peering and networking |
| `protocol` | Wire protocol, message format, handshake |
| `cli` | CLI commands and output formatting |
| `infrastructure` | Build, CI, and tooling |
| `integration` | New provider or tool integration |
| `provider` | Provider infrastructure or implementation |
| `vision` | Long-term direction, ambitious features |
| `documentation` | Docs improvements |
| `from-review` | Issue filed from PR review feedback |
| `quick-win` | Small, well-scoped tasks suitable for agent batches |
| `good first issue` | Good for newcomers |
| `duplicate` | Already exists |
| `wontfix` | Will not be worked on |

## Agent skills

### Issue tracker

Issues are tracked on GitHub at `flotilla-org/flotilla` (always pass `-R flotilla-org/flotilla`); external PRs are not a triage surface. See `docs/agents/issue-tracker.md`.

### Triage labels

Canonical triage roles map to repo labels; `ready-for-agent` maps to the existing `ready` label. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `CONTEXT.md` at the project root (`flotilla/CONTEXT.md`). See `docs/agents/domain.md`.

## Testing Providers with Record/Replay

Providers (git, GitHub, Claude, etc.) integrate with external systems. The `replay` module captures and replays interactions to enable deterministic, offline testing.

### Pattern

Tests follow a 5-step workflow:

```rust
fn fixture(name: &str) -> String {
    format!("{}/src/providers/<category>/fixtures/{}",
        env!("CARGO_MANIFEST_DIR"), name)
}

#[tokio::test]
async fn test_my_provider() {
    let session = replay::test_session(&fixture("my_fixture.yaml"), masks);
    let runner = replay::test_runner(&session);
    let gh_api = replay::test_gh_api(&session, &runner);
    let http = replay::test_http_client(&session);

    // Inject replay implementations into your provider
    let provider = MyProvider::new(runner, gh_api, http);

    // Assert expected behavior
    let result = provider.some_method().await;
    assert!(result.is_ok());

    // Verify all fixtures were consumed
    session.finish();
}
```

In replay mode (the default), fixtures load from disk and responses are deterministic. In record mode (`REPLAY=record`), real interactions are captured and masking applies to the fixture before saving. In passthrough mode (`REPLAY=passthrough`), real commands execute without reading or writing fixtures — useful for validating that tests work against live execution.

### Fixture Format

YAML fixtures contain `interactions` — a sequence of captured requests and responses. Each interaction has a `channel` tag: `command`, `gh_api`, or `http`.

**Command channel** (shell execution):
```yaml
interactions:
  - channel: command
    cmd: git
    args: [branch, --list, --format=%(refname:short)]
    cwd: '{repo}'
    stdout: |
      main
      feature/foo
    stderr: null
    exit_code: 0
```

**GitHub API channel** (gh CLI or GhApiClient):
```yaml
interactions:
  - channel: gh_api
    method: GET
    endpoint: repos/owner/repo/pulls?state=open&per_page=100
    status: 200
    body: '[{"number": 42, "title": "Fix bug"}]'
    headers:
      etag: 'W/"abc123"'
      total_count: "1"
```

**HTTP channel** (reqwest client):
```yaml
interactions:
  - channel: http
    method: GET
    url: https://api.anthropic.com/v1/sessions
    request_headers:
      authorization: Bearer token-123
      anthropic-version: "2023-06-01"
    status: 200
    response_body: '{"data": [{"id": "s1", "title": "Work"}]}'
    response_headers:
      content-type: application/json
```

Note: `{repo}` in `cwd` fields is a **mask placeholder** (see Masks section). It is replaced with the real path during recording and restored during replay.

### Recording

Capture real interactions:

```bash
REPLAY=record buck2 run //flotilla:flotilla-core-unittest -- test_my_provider
```

This runs your test against real systems (git, GitHub, Claude API, HTTP endpoints). The test must succeed. On exit, the fixture file is written with all interactions masked.

**Never edit replay fixture YAML files directly.** Always re-record them against the real system with `REPLAY=record`. Fixtures capture real interaction sequences including exact command arguments, response formats, and ordering — hand-editing risks subtle mismatches that pass in replay but fail against the real system. If recording requires setup that can't be automated (e.g. a running cmux instance, an active zellij session), flag it for human intervention.

### Passthrough

Validate tests against live execution without writing fixtures:

```bash
REPLAY=passthrough buck2 run //flotilla:flotilla-core-unittest -- test_my_provider
```

This is useful on properly-equipped CI runners (e.g. macOS for cmux/claude) to verify that replay fixtures haven't drifted from real behavior.

### Masks

Masks replace sensitive or environment-dependent values (paths, tokens, IDs) with placeholders before saving fixtures. During replay, placeholders are restored.

```rust
let mut masks = Masks::new();
masks.add("/Users/alice/dev/my-repo", "{repo}");
masks.add("/Users/alice", "{home}");
masks.add("ghp_secrettoken123", "{github_token}");

let session = replay::test_session(&fixture("my.yaml"), masks);
```

**Important:** Register longer (more specific) values first. Shorter values can partially match longer ones.
