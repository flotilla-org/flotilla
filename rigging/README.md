# rigging

Shared leaf crates for the flotilla-org projects: flotilla, cleat, porthole,
jackstay, wheelhouse, binnacle and the rest. The rules and their reasons are in
[flotilla ADR 0068](https://github.com/flotilla-org/flotilla/blob/main/docs/adr/0068-shared-crates-live-in-rigging-and-http-uses-axum.md).

## Rules

- **Rigging depends on no project crate.** Projects depend on rigging, never the
  other way round, and never on each other's internals. `ci/no_project_deps.py`
  enforces this in CI.
- **A crate moves here when a second project needs it.** Until then it stays in
  the project that owns it.
- **Each consumer declares rigging once,** in the root `Cargo.toml`
  `[workspace.dependencies]`, as a path dependency (`rigging-process = {path =
  "rigging/crates/rigging-process"}`). Its crates use `workspace = true`. There is
  no pin: one tree and one `Cargo.lock` mean every project builds the same rigging
  commit, and a rigging change and its consumers' changes land in one PR. Never
  declare a `git` or `rev` dependency on a sibling project. The same applies to
  depending on drydock, binnacle and the other project libraries. Rigging keeps no
  list of its consumers.
- **HTTP serving uses axum** (hyper 1, tower 0.5) in every tokio project, and
  HTTP clients use reqwest.
- **Crates take the `rigging-` prefix,** except named components with their own
  glossary entry, such as `tender`.
- Publishing to a Cargo registry with semver versions comes later.

## Crates

| Crate | What it is |
|---|---|
| `rigging-stream` | Shared Tokio `RawStream` and `ByteStream` types, and Local Endpoints for this account alone: Unix sockets, or named pipes on Windows |
| `stream` | Change-stream primitives: subscription ids and list operations that turn one ordered list of keys into another; serde only, builds for wasm32 |
| `rigging-ssh` | SSH session port with ambient/pinned OpenSSH Unix forwards and exec, and one remote command as a byte stream on any platform; on Windows, exec and `ssh -W` streams without a master |
| `tender` | Publication (scope + name), discovery, Binding and raw-stream contracts, with in-memory and SSH adapters and authenticated relays, and the per-account `tender` daemon with its control API |
| `fleet-doors` | The fleets a machine can use, grouped from the front doors its Tender holds Bindings for; shared by flotilla's clients and Wheelhouse |
| `tender-client` | A program's client of its account's Tender, or of one machine's where it has none beside it (`Machine`): list and watch publications, open connections to one with typed reasons and how each is protected, publish, and ask who is behind a connection. `hub` reaches machines through a hub, with ready-made WebSockets for Tokio and for a browser. Its interface builds for browsers and phones |
| `tender-hub` | The hub's rules, which join two machines that can only dial out where the one dialed accepts the other's key, and the limits on a slow reader. What goes through a hub isn't encrypted end to end yet, so it is for test fleets alone. No sockets, files, clock or Cloudflare; builds for iOS and wasm32 |
| `tender-hub-server`, `tender-hub-worker` | The hub as an ordinary server, and as a Cloudflare Worker |
| `tender-hub-store` | What both keep of a fleet: its homes, and while a home is connected the keys it accepts |
| `tender-hub-testkit` | What every hub does, as one suite over real WebSockets and with real Tenders, run against both |
| `tender-protocol` | What one Tender instance says to another, as data and state: both keys proven, requests, answers and refusals, and how they are framed. No sockets, files, clock or random source; builds for iOS and wasm32 |
| `tender-types` | Tender's client types: publication identity, Binding state, control API bodies and the identity-to-Local-Endpoint rule; serde and sha2 only |
| `purser` | The vessel egress proxy: `CONNECT` with per-client destination policy, TLS ended under minted leaves for named destinations, credentials injected from outside the harness; and its driver. Unix only |
| `purser-types` | Purser's control API bodies and a client for its socket |
| `rigging-http-serve` | Local axum serving on Unix sockets, loopback TCP and Windows named pipes with typed callers and authentication |
| `rigging-http-wire` | HTTP wire rules for axum routes: `Accept` negotiation, JSON and CBOR bodies, limits, 406/413/415 |
| `flotilla-cbor` | The stack's CBOR profile: deterministic writers, safe readers, limits and framing |
| `muster` | One shared record of people, their devices, and a fleet's agents and services, made of signed changes that merge without a server, to answer whom a key belongs to. Storage is its user's; [design](crates/muster/DESIGN.md); builds for wasm32 |
| `muster-sqlite` | Muster's changes kept in one SQLite table, `change`, through `rigging-sqlite` |
| `rigging-text` | Paragraph layout over parley and fontique (bundled and system fonts, bidi, tabs, inline boxes, ellipsis), and caret, hit-test and selection queries over its flat arrays; native only |
| `rigging-text-field` | An editable text field over `rigging-text`: text, selection, half-typed (marked) text and undo, and the questions an operating system's text input asks of it, in UTF-16 or bytes; native only |
| `rigging-question` | Something a person answers, a setting or an option of a start: name, help, kind, value, choices, where the value comes from and what undo returns to; no dependencies, builds for wasm32 |
| `rigging-theme` | Themes: how an interface looks, read from KDL files and worked out into finished colors and measures; draws nothing, builds for wasm32 |
| `rigging-tls` | Rustls provider selection and reqwest builders with a default User-Agent |
| `rigging-part` | Parts of a program loaded from files while it runs. It checks what a file was built for, and carries calls, byte streams and cancels to copies of it; here as native libraries, over a table of C functions. Here with one user, Drydock's providers, on purpose: Wheelhouse's views and Jackstay's frames are expected next |
| `rigging-part-wasm` | The same as WebAssembly components, run by wasmtime, which only its users build. It stops a copy that runs too long without returning. Here with one user on purpose, as `rigging-part` is |
| `rigging-part-echo` | Dev-only: a part to load, and the tests of both that load it |
| `rigging-paths` | Application-named XDG config, data, state and cache directories, and the per-user runtime directory (a pipe-name prefix on Windows) |
| `rigging-alloc` | A global allocator over the system one that counts what each thread allocates and frees, in a slot no other thread writes: no lock and no allocation of its own, about 2 to 3 ns for an allocation and its free. The process's totals keep what ended threads counted. `held` is what each part of a program says it holds now, and what no part claims |
| `rigging-alloc-derive` | `#[derive(HeapBytes)]`: what a value holds on the heap, field by field, for `rigging-alloc`'s `held` |
| `rigging-pinned-file` | A file too large to hold in memory, sent to others under its SHA-256: read once for its length and digests, then in small pieces from any place, and never a byte it did not have that first time |
| `rigging-packed` | A Linux program made small to send: one executable that, the first time it is run, puts the program in its own place and runs it. The machine needs no tool to unpack it |
| `rigging-process` | Command execution, the one implementation behind runner wrappers, whole-file replacement, helper programs run for an owner and ended with it, line-by-line reads of never-ending commands, environment variables, bounded filesystem probes, work on a thread of its own, scan cache, binary/version probes, another running process's executable, arguments and environment and, on Windows, this process's account SID |
| `rigging-service` | A program kept running for one account by the system's own service manager: installs, removes and reports a systemd user unit, a launchd LaunchAgent or a Windows logon task, and leaves alone any it did not write |
| `rigging-http-client` | Streaming HTTP execution; `restricted` for explicit proxy/CA without redirects, retries or ambient proxy; `local` for a Local Endpoint's socket or named pipe; default `tls` feature (Rustls via `rigging-tls`) gates `new` and `restricted` |
| `rigging-address` | Addresses, how any service names a thing: the `kind:value` format and its canonical percent-encoding, open kinds any publisher declares, the reserved `about:` qualifier and a hook for a publisher's own grammar; serde only, builds for wasm32 |
| `rigging-condition` | One condition language, a strict CEL subset: parser, canonical printer, checker, three-valued evaluator, SQLite translation and conformance corpus; builds for wasm32 |
| `rigging-old-names` | The period in which a renamed thing answers to both names: the old name declared beside the definition with the versions that brought the new one, which name a side is sent, and the count of its uses; builds for wasm32 |
| `rigging-verbs` | The shared client model of a service's verbs: invoke wire types, the catalogue from the `verbs` and `verbs_params` tables, `when` applicability through `rigging-condition`, confirm text and invocation ids; builds for wasm32 |
| `rigging-verbs-serve` | The verbs a service serves: declarations, the handler trait, presentation, the registry, the check at load and the checks and runs of one invocation, over a `Service` that fixes the caller's type, the address type and any terms of its own; no I/O |
| `rigging-verbs-derive` | `#[derive(Verb)]`: a verb's declaration from its parameter struct, for `rigging-verbs-serve` |
| `rigging-verbs-codegen` | What that derive generates, as a library, for a service whose own derive adds keys to `#[verb(...)]` |
| `rigging-mcp` | An MCP server over stdio for any service of verbs and tables: each verb a tool, a call its invocation, and `table_read`; how the service is reached and what it knows of its caller are the service's |
| `rigging-sqlite` | A SQLite store written once, on a local file (private, write-ahead log, copied before an upgrade) or in a Cloudflare Durable Object: opening and versions, typed values, transactions, durability, one writer thread sharing a commit between waiting writes with readers beside it, and a look at or a copy of any store's file. Its interface builds for wasm32 |
| `rigging-sqlite-testkit` | Dev-only: what every `rigging-sqlite` driver does, as one suite, and the Worker that runs it in a Durable Object |
| `rigging-relay-protocol` | Webhook relay wire types: stream frames, the consumer ack, admin bodies and per-source configuration; serde only, builds for wasm32 |
| `rigging-watch` | Tells of changes to the files and directories it is asked to watch, and holds open nothing else: inotify, `ReadDirectoryChangesW` and, on macOS, kqueue for one file or the names in a directory and FSEvents for everything below one |
| `rigging-replay-testkit` | Dev-only record/replay sessions, masks, YAML fixtures, mock runners and axum HTTP stand-ins |

## Tender.app

[`apps/macos/Tender`](apps/macos/Tender) bundles the `tender` daemon for Macs as a
headless app, one per account, that runs it as an `SMAppService` LaunchAgent.
Wheelhouse.app and Porthole.app install it when it is missing or too old
(flotilla-org/flotilla#4989). It is Swift and a build script, not a Cargo
package, so neither Buck2 nor the Linux gates build it. On a Mac, run
`swift test --package-path apps/macos/Tender` and `apps/macos/Tender/build.sh --adhoc`.

## Application paths and companions

`rigging_paths::PathPolicy::from_env("drydock", &env)` resolves `DRYDOCK_ROOT`
first (`<root>/config`, `data`, `state`, `cache`), then each `XDG_*_HOME`
with `/drydock` appended, then the corresponding XDG default below `HOME`.
This policy also applies on macOS. Hyphens become underscores in the root
override name (`my-app` uses `MY_APP_ROOT`); directory names retain the hyphens.
Names such as `my-app` and `my_app` share that override.
Path environment reads use `rigging_process::EnvVars::get_os` to preserve
non-UTF-8 paths; OS-backed implementations must override that accessor.
use `ProcessEnvVars` for the local process. Missing HOME is an error only when
needed for a default, unlike Flotilla's fallback to `dirs::home_dir`.
Empty root overrides and empty HOME values needed for defaults are errors.
Empty or relative XDG bases are ignored in favor of the defaults. Resolution neither creates directories nor parses config.

`rigging_process::resolve_sibling_binary("drydockd", "DRYDOCKD_BIN", &env,
std::env::current_exe, |path| path.is_file())` returns a nonempty override verbatim (an empty override is unset),
otherwise probes beside the executable, then above `deps/` for Cargo test
binaries. Supply the platform's filename suffix explicitly. It does not search
PATH or check executable permissions; spawning remains the application's job.
The file probe must use `is_file()`, so directories cannot shadow companions.
The executable and filesystem probes are injected for isolated tests.
On Linux, `current_exe` resolves symlinks; on macOS it may report the symlink
path. Lookup uses only the directory returned by that probe, not both locations.

## Runtime and replay seams

`ProcessCommandRunner` executes local processes without project policy. A consumer
that needs a pre-spawn check constructs `ProcessRunner::new(guard)` with a
`CommandGuard`. The guard runs before every subprocess spawn, including streams,
existence probes and deadlines. Flotilla keeps its Git
configuration guard and helper/atomic-write shell scripts in its own runtime
crate. The guard can supply the consumer's runtime-directory namespace; the
unconfigured runner uses `rigging`.

Command and HTTP replay use the same `ChannelLabel` types (reexported by the HTTP
crate). `ChannelRequest::Extra { namespace, key }` and
`ChannelLabel::Extra(namespace, label)` reserve independent FIFO queues for
consumer-defined channels. HTTP clients use reqwest requests and return standard
`http::Response<bytes::Bytes>` values.

Use `rigging-replay-testkit` only in `[dev-dependencies]`; its HTTP stand-in starts
a loopback listener and is test infrastructure. `Session` defaults to command and
HTTP channels. A consumer can use `Session<MyChannel>` by implementing
`ExtraChannel`: serde owns the channel's existing YAML fields, `channel_label`
defines its queue, and `transform` masks/unmasks payload values. Implement the
extension as a serde internally tagged enum with a `channel` discriminator;
`Interaction::Extra(value)` is untagged so it adds no YAML wrapper. Labels stay
stable during masking. This lets Flotilla keep its `gh_api` schema and adapters
outside rigging while replaying the existing fixtures unchanged.

Sessions preserve flat and multi-round fixture formats, default command exit
status, per-channel FIFO order, barriers and completion checks. Extra-channel
adapters use the public `Session::next` and `Session::record` operations; command
and HTTP wrappers accept the same extended session. Call `finish()` to save a
recording or reject unconsumed replay interactions. `MockRunner` and
`http_contract::StandIn` are reusable process/network boundary collaborators.

The Flotilla migration and boundary/build-graph reanchoring are tracked in
[flotilla#3518](https://github.com/flotilla-org/flotilla/issues/3518).

### Runtime limits and packaging

The four runtime/testkit crates inherit the workspace's Rust 2024 edition and
repository metadata and are `publish = false`: consumers use path dependencies
until registry publication and versioning are introduced. Older crates may retain
their original edition independently.

On Unix, process deadlines terminate a process group, allow
`COMMAND_TERMINATION_GRACE` for SIGTERM cleanup, then escalate to SIGKILL and reap
the leader. On non-Unix platforms, timeout cancellation kills only the child
leader immediately; descendants are not supervised as a group. The non-Unix
`sysinfo` free-space implementation is selected by the target platform. Unix
subprocess scenarios do not validate Windows behavior.

HTTP `execute` buffers an unlimited body and returns non-2xx responses normally.
`execute_to_file` streams successful bodies, leaves existing destinations alone
on non-2xx responses, and can leave a truncated/partial destination on I/O or
stream errors. Use a temporary destination and publish it after success when an
atomic file is required. Constructors document their TLS/client initialization
panics. Transport errors retain the extracted `String` signatures for consumer
and replay compatibility.

The replay testkit uses `serde_norway` for YAML (rather than the source project's
`serde_yml` 0.0.12, affected by
[RUSTSEC-2025-0068](https://rustsec.org/advisories/RUSTSEC-2025-0068)). Existing
fixture fields and flat/multi-round formats remain readable. The binary-resolution
probe has a neutral shell marker by default; `resolve_binary_path_with_marker`
lets consumers preserve their recorded argv marker without editing fixtures.

## Gates

Run these from `rigging/`, as CI does. The flotilla-org tree has one Cargo workspace at its
root, so `--workspace` would cover every project in it; scope each command to rigging's
packages:

```bash
python3 ci/no_project_deps.py
../buck2/fetch-tools.sh && export PATH="$PWD/../.tools/bin:$PATH"
../buck2/lint.py fmt
../buck2/lint.py clippy //rigging:   # rigging-http-client without TLS included
buck2 test //rigging:
```

`rigging-ssh`'s contract tests start a loopback `sshd`, so they need OpenSSH's server installed.

On a Mac, also run `swift test --package-path apps/macos/Tender` (see [Tender.app](#tenderapp)).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option, as flotilla and cleat are.
