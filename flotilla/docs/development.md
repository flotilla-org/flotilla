# Development

## Rust tests

CI builds and tests with Buck2 (`buck2.yml`, #5004; see "CI gates" in
`../buck2/README.md`). Run the same locally from the tree's root:

```bash
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"
buck2 test //flotilla:flotilla-core-unittest     # one target; //flotilla: for every one
buck2/affected_tests.py "$(git merge-base origin/main HEAD)" HEAD   # what CI tests on this change
```

A library with doctests runs them as part of `buck2 test` of the library. Cargo
works too (`cargo test -p <package> --locked`), but can resolve features
differently from Buck's build, so a local Cargo pass is not a CI guarantee.

CI runs the full Linux tests (`buck2.yml`'s `Test` job) once per staging batch, not
on each pull request. A pull request runs Format, Clippy, the generated-files check
and the macOS and Windows jobs. The [staging lane](staging-lane.md#the-linux-tests)
merges green pull requests into a batch, tests the batch, and merges them if it passes.
So before you push, run the tests of the packages you changed, and say in the pull
request what you ran. A test that fails in a batch holds the pull request that can
affect it, and a comment on it names the test.

To run `Test` on the pull request itself, add the `ci:full` label, then push again or
re-run all jobs: the label starts no run. `main` runs `Test` only for a tree that no
passing batch had, and runs its other jobs once per batch, on the last commit.

`Test` covers the targets whose Buck hash the change alters, and those above them
(`buck2/affected_tests.py`, which says what selects every target). A batch is
compared with the main commit it was made from, and a push to main with the last
commit there whose jobs ran.

`ci/affected/selection.py` still decides which projects' own workflows run
(`select-project.sh`), and coverage reads flotilla's packages from it.

## Load benchmarks

Nine `#[ignore]`d tests measure the engine at its 10,000-convoy ceiling. The Nightly workflow
(`.github/workflows/coverage.yml`, job `Load benchmarks`) runs each at a reduced load as a
pass/fail check, so they cannot rot unnoticed; PR CI does not run them. Run one at full load, in
release, with `--ignored --nocapture`:

```bash
cargo test -p flotilla-engine-store --release --locked --test convoy_bench -- --ignored --nocapture
cargo test -p flotilla-provisioning --release --locked --test provisioning_bench provisioning:: -- --ignored --nocapture
cargo test -p flotilla-schema-sqlite --release --locked --test integration bench_message_events -- --ignored --nocapture
cargo test -p flotilla-schema-sqlite --release --locked --test integration workload_ceiling_resource_frames -- --ignored --nocapture
cargo test -p flotilla-engine-messages --release --locked --test integration awaiting_bench:: -- --ignored --nocapture
cargo test -p flotilla-provisioning --release --locked --test provisioning_bench crew_bench:: -- --ignored --nocapture
cargo test -p flotilla-engine-convoys --release --locked --test convoy_write_bench -- --ignored --nocapture
cargo test -p flotilla-daemon --release --locked --test dummy_fleet_load -- --ignored --nocapture --test-threads=1
```

| Test | Load variable (full load) | Nightly |
|---|---|---|
| `convoy_bench` | `CONVOY_BENCH_CONVOYS` (10,000) | 500 |
| `provisioning_bench` | `PROVISIONING_BENCH_CONVOYS` (10,000) | 500 |
| `bench_message_events` | `MESSAGE_BENCH_MESSAGES` (10,000) | 1,000 |
| `awaiting_bench` | `FLOTILLA_AWAITING_BENCH_N` (10,000) | 500 |
| `crew_bench` | `CREW_BENCH_CONVOYS` (10,000) | 500 |
| `convoy_write_bench` | `FLOTILLA_CONVOY_BENCH_N` (10,000) | 500 |
| `workload_ceiling_resource_frames` | none; fixed 10,000 resources | full |
| `dummy_fleet_load` | `FLOTILLA_LOAD_*`, see the file's header (100 running, 30 min window) | 10 running, 30 s window |

The store benchmarks drive the engine's own write path (`Home`, `Write::apply_edge`, replication
through `record_change` and `apply`) on a temp-file store, and keep the real clock to the
measurement itself. `dummy_fleet_load` starts a whole in-process fleet and runs in real time.

## Git boundary check

Install `uv` and Python 3.9+ on your desk or CI runner; the crew image already
provides both. From the repository root, use this recipe:

```bash
uv run --with-requirements ci/git-boundary/requirements.txt python ci/git-boundary/check.py
uv run --with-requirements ci/git-boundary/requirements.txt python -m unittest discover -s ci/git-boundary -p test_check.py
```

`uv` installs the pinned ast-grep dependency in its managed environment, so these
commands do not need system pip or Python's `venv`/`ensurepip` packages. The first
run needs access to the Python package index; later runs can reuse uv's cache.

The Format CI job currently installs the parser with pip. The matching `uv`
workflow change is included in [PR #3087](https://github.com/flotilla-org/flotilla/pull/3087)
for operator application; once applied, CI uses this same recipe.

## Daemon logs

The daemon's canonical structured log is
`$XDG_STATE_HOME/flotilla/log/flotillad.jsonl`, or
`~/.local/state/flotilla/log/flotillad.jsonl` when `XDG_STATE_HOME` is unset.
Older size-rotated generations use numeric suffixes such as
`flotillad.jsonl.1` through `flotillad.jsonl.4` with the default configuration.

Stop a running daemon with `flotilla daemon stop`. The command is idempotent
when no daemon socket exists and asks a live daemon to finish active requests,
retire peer connections, close its socket, and exit cleanly. Deploy and install
scripts may replace the CLI first, then use this command before replacing the
daemon: shutdown is the one typed RPC admitted between different builds when
both speak the same `PROTOCOL_VERSION`, and it waits for acknowledgement before
reporting success. All other RPCs still require matching build identities. A
cross-protocol stop is refused with a protocol-version mismatch, so deploys
that cross a protocol bump must retain the old CLI until its daemon has stopped.
Do not use `pkill` for daemon restarts.

For example, show warnings from the peer subsystem with:

```bash
jq -c 'select(.level == "WARN" and (.target | startswith("flotilla_daemon::peer")))' \
  ~/.local/state/flotilla/log/flotillad.jsonl
```

Detached daemons write their normal tracing output only to this JSON-lines
log. A legacy `~/.local/state/flotilla/daemon.log`, when present, contains only
whatever stdout or stderr the host's launch command redirected there, such as
startup failures or panics; it is not the structured daemon log and may be
stale.

No client starts a daemon by itself. While developing, run one with `flotilla daemon`, in its own
terminal or in the background, and stop it with `flotilla daemon stop`; on a fleet host turn the
installed service off first with `flotilla daemon dev-mode enable`.

## Stored records without a daemon

`flotilla store` prints what this host's engine store holds, whether or not flotillad runs. It opens
the store for reading alone, so it changes no record.

```bash
flotilla store show                       # every record, one line of JSON each
flotilla store show convoy/fleet-coder#1  # one record, at each home it is held from
flotilla store show convoy/fleet-coder#1@feta-1a2b  # at one home
flotilla store log convoy/fleet-coder#1   # its history, oldest first
```

A record is named `<kind>/<name>`: the kind as `show` prints it, in any case, and the record's name
in the store. The home is the `home` it prints, not a host's name. `show` prints the record's
`value` with every field under the name its kind declares, the `position` of its newest entry in its
home's log, and `why`: who wrote that entry, when and from what. `log` prints each entry's `what`
(`create`, `edit`, `edge`, `delete`), an edge's `from` and `to`, its `why`, and its `changes` field
by field. A record this build cannot decode prints too, with the values it does not know as they are
stored; records of a kind this build does not have are left out.

`flotillad store rehearse-move <from> <to>` runs a first start's move of an earlier build's store over
a copy: see [the roll onto the engine's log](fleet-install.md#the-roll-onto-the-engines-log-5081).

`flotilla store file <path>` looks at any store's SQLite file, whether or not a program has it open and
whatever kind of store it is: this host's engine log, or Porthole's `agent-policy.sqlite`. It prints one
line of JSON with the store's `version`, the `bytes` of the file and `log_bytes` of the write-ahead log
beside it, the rows in each of its `tables`, and the `problems` SQLite's checks find, and exits 1 when
there are any. `--copy-to <file>` also copies the store there, as it was at one moment; never copy an
open store's file by hand, because its newest writes can be in the log beside it.

Pass `--state-dir` for a store elsewhere, such as a copy. To read a store with another build, run
that build's `flotillad --state-dir <dir> store show`.

## Trial fleet

`scripts/trial-fleet run` runs one convoy through a throwaway flotilla built
from the checkout (#4165), so a change to how flotilla deals with vessels is
tried end to end before it ships:

```sh
scripts/trial-fleet run [--provider-config FILE [--provider NAME] [--image REF]] [--forge FILE]
                        [--crew scripted|<agent>] [--until provisioned|attached|landed] [--guest-tools DIR]
```

It builds `flotillad`, `flotilla`, the vessel CLI, `drydock-agent` and
`drydock-host` (debug, in this checkout's target directory) and lays them out as
an installed generation under a fresh `/tmp/trial-fleet.*` root. Cleat comes from
the installed tools layer that provides `cleat` on `PATH` (or `--tools DIR`).
It then starts one `flotillad` with its own config dir, state dir and socket.
Issues and pull requests come from the fake forge (#3374), standing in for the
trial repository's forge; git goes to a local bare repository. The script starts
a convoy on a fixed trial issue and waits for the end point:

- `provisioned`: the environment and vessel are Ready (the agent answered hello);
- `attached`: the crew session runs, and `flotilla attach --watch` reaches the
  crew's screen over this account's Tender;
- `landed` (default): the crew pushed, opened a pull request on the fake forge
  and submitted it, and the convoy reached Landing.

The trial runs drydockd beside flotillad, as a fleet host does, and names it in
the trial daemon's `daemon.toml` under `[drydock]`.
`--provider-config` is a `drydock.toml` as an operator writes it for drydockd, with any
number of `[providers.NAME]` tables; a `[flotilla]` table (the shape flotilla's own
`drydock.toml` had) is moved to `daemon.toml` as `fleet-install` moves it. `--provider`
names the trial's instance when there is more than one, and `--image` the image pinned
by digest (else the provider table's `image`). Placement is set up as an operator does
it: a drydock FulfilmentKind naming the drydockd (the config's `[flotilla]
publication`, else `drydock:trial` / `drydock/api`), the instance and the image. Without a config,
drydock's `local` module runs the vessel as a child process on this machine.

Issues, pull requests and git come from the fake forge on this machine, which a
cloud vessel cannot reach. `--forge FILE` runs the trial against a real Forgejo
repository instead (the TOML shape is in the script's `forge_config`): the trial
replaces that repository's `main`, opens an issue there, and declares the Forge,
the daemon's and crew's CredentialSpecs and a CredentialGrant as the fleet does.
The build also stages drydock's TypeScript host (its Namespace module), started
when `node` is on `PATH`.

Guest tools are linux-amd64. On another host (macOS), `--guest-tools` names an
installed generation's `share/flotilla/guest-tools` to push instead of building
them; the vessel CLI and agent then come from that generation, not this checkout. The default
crew is scripted: the credential-free `fleet-canary` adapter runs the trial
repository's `.flotilla/fleet-canary-agent.sh`, which needs no model account.

Every phase is printed with the first failure and its message, and exit status
0 means the end point was reached. Teardown always runs, also on Ctrl-C: it
abandons the convoy, waits for the provider's environments to be destroyed, stops
every process carrying the trial's marker variable and removes the root and
drydock's run directory. It then checks that none are left. Logs (commands, the
daemon's own log, the fake forge's, and the attach transcript) stay under
`target/trial-fleet/logs/`. `--keep` leaves everything running for inspection.

Required for changes to provisioning, admission and placement, environment
providers, the vessel agent, crew start and attach, and drydock integration:
operator acceptance runs it at `--until attached` or further, and provider-module
work runs it against the real provider. The script's own tests are
`python3 -m unittest scripts.tests.test_trial_fleet`.

## Environment recovery

Run one authoritative Flotilla daemon per Docker endpoint. Environment container
labels identify the Environment, not the daemon or config directory. Separate
development or test daemons must use a separate Docker endpoint; different
Flotilla config directories alone do not isolate container ownership.

After startup restoration, the daemon inventories all containers labelled
`flotilla.environment` every 60 seconds. This includes legacy containers without
an owner label. A container absent from the local authoritative Environment store
for 10 minutes of successful observations is reclaimed by immutable container
ID. Failed inventory or store reads reset the grace period. Existing records,
including quarantined records, prevent reclamation.

Each environment provider is swept on its own: one that cannot list its
environments stops no other's sweep. A drydockd also lists sandboxes the
account's other clients made (a person's own `drydock` launches), under labels
of their choosing. drydockd records them all as its local caller's, flotillad's
included, so on a drydock provider only an environment this home recorded is
reclaimed: one whose record has ended, or was since archived (seven days after
it ended), which the home's log remembers for good. Any other label is left
alone. A home whose store was lost, or restored from another home's snapshot,
no longer knows what it archived before, and leaves those environments: remove
them with `drydock`.

Inventory failures appear every retry in the canonical structured log with
`orphan environment sweep failed; will retry`, the host identity, and the error.
A malformed inventory line stops the entire pass and resets the grace period;
inspect those warnings when reclamation does not progress.

## Rehydrating work after host loss

A replacement convoy can continue a pushed branch and its open PR without
superseding the review. First preserve any surviving uncommitted or unpushed
work and push it to the existing remote branch. Retire the old convoy and its
physical checkout; a failed or deleted convoy releases its logical binding,
while a live convoy keeps it.

```bash
flotilla convoy start --project flotilla --continue-pr 2866 --workflow single-agent \
  --instruction "Continue the existing PR after host loss; update it in place."
# WIP without a PR, in a single-repository Project:
flotilla convoy start --project flotilla --continue-branch fix/wip --workflow single-agent
```

The replacement starts at the current remote head with the original upstream.
Its durable produced subject names the original open PR and settlement tracks
that PR. Closed/merged PRs are refused; reopen a closed request explicitly
before continuing. `--branch` alone continues to request a fresh branch.

This is the branch/PR rehydration primitive for #2872. Persisted agent homes,
WIP checkpoint refs and a distinct environment-lost state remain that issue's
work; this command does not restore a lost conversation or unpushed files.

## Cargo target cache policy

A checkout's `target/` is managed cache state. The fleet uses two complementary controls: a daily, per-host mtime-based sweep for old Cargo artifact families and a per-checkout size-cap backstop for unusually large targets.

### Daily mtime sweep and size caps

Install and immediately verify the schedule on each fleet host from a Flotilla checkout:

```bash
scripts/install-cargo-sweep-schedule.sh
```

The installer pins `cargo-sweep` 0.8.0 when the command is absent, copies the runner, `prune-target.sh`, and their shared cargo-sweep compatibility helper to `~/.local/libexec/flotilla/`, installs a systemd user timer on Linux or the checked-in launchd agent on macOS, enables the daily schedule, and starts one observed run. The installed policy runs `cargo-sweep --time 3` once a day. After that mtime-based three-day retention step, it applies `prune-target.sh` to the same root: oldest incremental generations are capped at 10 GiB and the complete target at 20 GiB. Re-run the installer to update existing schedules.

Each run sweeps:

- every immediate directory under `~/dev/` that has its own `target/`; and
- non-convoy checkouts with a `target/` beneath `~/dev/flotilla-repos`.

Both scheduled and manual pruning skip roots with a `convoy-*` ancestor after resolving symlinks. Checkout provisioning maintains this reserved directory convention (`<repository root>/<convoy name>/<branch>[/<repository>]`), so it serves as the ownership marker without depending on daemon availability. Live, terminal, and orphaned convoy checkouts are left to lifecycle teardown and GC. This also covers nested multi-repository checkouts and convoy roots outside the default repository directory.

The schedule explicitly operates on each discovered checkout's `target/`, overriding any custom `build.target-dir` setting; custom target locations are outside its discovery scope.

The runner records reclaimed bytes separately for the mtime and size-cap steps for every root, plus their combined total for the whole run, in:

```text
~/.local/state/flotilla/cargo-sweep-mtime.log
```

Reclaimed-byte figures use before/after disk usage and are approximate if builds run concurrently.

Targets that remain over either cap log a warning (for example, artifacts that cargo-sweep cannot remove). Before touching a non-convoy target, each policy validates its manifest with `cargo metadata --no-deps --locked`. This preflight cannot create or update a lockfile. Root-resolution failures also refuse cleanup. Metadata failures log Cargo's reason on one line and skip that root without failing the job; other roots continue. Cleanup command failures are logged and make the scheduled run fail, while other roots are still processed. The same `FLOTILLA_TARGET_INCREMENTAL_MAX_SIZE` and `FLOTILLA_TARGET_MAX_SIZE` overrides apply to both scheduled and manual pruning when supplied in their environment.

Inspect the scheduler and the most recent result with:

```bash
# Linux
systemctl --user status flotilla-cargo-sweep-mtime.timer
systemctl --user status flotilla-cargo-sweep-mtime.service
tail -n 50 ~/.local/state/flotilla/cargo-sweep-mtime.log

# macOS
launchctl print "gui/$UID/org.flotilla.cargo-sweep-mtime"
tail -n 50 ~/.local/state/flotilla/cargo-sweep-mtime.log
```

Run the policy regression tests with `scripts/test-prune-target.sh` and `scripts/test-cargo-sweep-mtime.sh`; they require Cargo and provision cargo-sweep 0.8.0 in their temporary test directory when the command is absent. Offline hosts must have that binary installed before running these tests.

An identity-based artifact policy remains a candidate for future evaluation; it is not part of the installed policy.

### Incremental compilation split

Desk builds and crew vessel builds keep Cargo's incremental compilation enabled, because both iterate on one checkout: a crew rebuilds after every edit, rebase and review fix, and a full non-incremental rebuild of the touched crates dominated rebase turnaround. Crew vessel provisioning exports `CARGO_INCREMENTAL=1` explicitly, because Cargo disables incremental compilation by default whenever `CI` is set and agent harness shells may set it. Crew target directories live on the hosts' scratch volumes and are reclaimed only when teardown removes their convoy checkout: both the daily sweep and `scripts/prune-target.sh` skip `convoy-*` roots (see above), so a long-lived convoy's incremental state grows until teardown. GitHub Actions and the Forgejo candidate builds set `CARGO_INCREMENTAL=0`, because each job builds once and incremental state would only inflate the target cache.

To confirm the setting in a dispatched crew vessel, build once and check both the environment and target:

```bash
test "$CARGO_INCREMENTAL" = 1
cargo check --locked
test -n "$(find target -path '*/incremental/*' -print -quit)"
```

### Development debuginfo

The workspace `[profile.dev]` defaults to `debug = "line-tables-only"` on desks, crews and CI. Test builds inherit this default.

Contained vessels get `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and a Cargo shim at the front of `PATH`, from the `rust-build-limits` folder published beside the generation tools. The shim supplies `--config 'profile.dev.package."*".debug=0'`, so workspace crates retain file and line information in backtraces while third-party dependencies emit no debuginfo. CI supplies the same Cargo dependency override and workspace environment setting. Test builds inherit the dev profile. The override targets dev; test and custom profiles inheriting dev inherit these defaults. Release, bench, and independently configured custom profiles retain their existing Cargo settings.

For a build requiring workspace variables and types in a debugger, use `CARGO_PROFILE_DEV_DEBUG=full cargo test --workspace --locked`. This explicit override wins over the workspace profile and the tool environment's default. In crews and CI, dependency debuginfo remains disabled. Desk builds use the same line-table default and can use the same explicit full-debuginfo override. The shim forwards `+toolchain` selectors and other arguments to the next Cargo executable on `PATH`, preserving repository Cargo config and Rust flags.

### Executable build identity

The root build script generates `FLOTILLA_BUILD_ID` for `flotilla` and `flotillad`; both inject it into libraries before parsing CLI arguments or starting tasks. Fleet and candidate builds can still set `FLOTILLA_BUILD_ID` explicitly. Otherwise it includes the Git revision and a fingerprint of workspace sources, including dirty changes. Library-only embeddings report `unknown` unless they call `flotilla_daemon_api::build_info::initialize_build_id`. Repeating the same identity is safe; empty or conflicting identities are rejected. This diagnostic identity does not gate compatibility, except that `flotilla-tui` and `flotilla-table` must match their parent's build exactly. Clients, hosts and vessels agree a version per interface from the ranges in `crates/flotilla-protocol/src/versions.rs`.

### Size-cap backstop

The daily host job applies age-based removal followed by the size caps. `scripts/prune-target.sh` also caps a single checkout on demand: it removes the oldest incremental generations until their total is at most 10 GiB, then asks `cargo-sweep` to reduce the complete target to at most 20 GiB.

Preview the size decisions, then apply them when no build or test is running:

```bash
scripts/prune-target.sh --dry-run
scripts/prune-target.sh
```

Preview mode runs the complete size-cap policy against a temporary hard-linked copy beside the target directory. This lets the complete-target decision observe the simulated incremental removals without changing the real target; the temporary copy is removed before the command exits.

Both ceilings can be overridden for an exceptional checkout:

```bash
FLOTILLA_TARGET_INCREMENTAL_MAX_SIZE=15GiB \
  FLOTILLA_TARGET_MAX_SIZE=30GiB \
  scripts/prune-target.sh
```

Use `scripts/prune-target.sh --root /path/to/checkout` to cap another checkout; the installed runner uses this explicit root so it does not depend on a source checkout beside the installed scripts. With Cargo's default configuration the script acts only on that checkout's `target/`. When `CARGO_TARGET_DIR` is set, the command intentionally honors it. Relative values are anchored to this checkout's root, so use an absolute value if Cargo is normally invoked elsewhere.

### CI cache decision

GitHub Actions keeps target caches because compiled dependencies are expensive and reusable across runs with the same lockfile. Compiler incremental state is disabled with `CARGO_INCREMENTAL=0`; every target-caching job removes restored incremental directories before the cache post-action saves a new entry, so incremental generations are neither restored nor re-uploaded.

## CI for stacked pull requests

In a GitHub PR stack, Format, Clippy and the platform jobs (`buck2.yml`) run on every layer; `Test` is left to the staging lane, as for any pull request. CI's `Stack scope` job (`ci.yml`) limits the cleat launch environment contracts to two layers:
- the lowest unmerged layer, which merges next;
- the top layer, which carries the whole changeset.

PRs outside a stack, pushes to `main` and merge-group runs are unchanged. The `ci:full` label forces the full set on any layer. CI reads the label live, but adding it starts no run: push again or re-run the workflow.

The staging lane merges stacks, as far up as their layers are ready ([staging-lane.md](staging-lane.md), "Stacks"). By hand, use `gh stack merge`: GitHub refuses an ordinary merge of any layer.

To bring `main` into a stack, run `gh stack rebase`, then `gh stack push`. Don't merge `main` into a layer: GitHub refuses the stack when that merge resolved a conflict.

## Crew idle supervision

Actor obligations require three minutes of continuously confirmed idle before
mechanical supervision sends a nudge. A workflow can configure this per crew row:

```yaml
stall_nudges:
  work/coder:
    max_per_episode: 2
    idle_grace_seconds: 180
```

The historical `max_per_episode` field now bounds the unmet actor obligation,
identified by its maker and leaves. Able Working attention clears the visible stall
but preserves durable accounting in convoy status. A changed observed checkout
HEAD or pushed revision, a settlement claim (including a refused claim), or a
crew stall declaration resets the corresponding budget. Unknown or unchanged
revision evidence does not. Nudges back off by the grace interval, then twice
that interval, and so on. Exhausting the budget enters the supervision ladder
only after the next backoff has elapsed.

Claude Code's `Stop` remains a candidate `Idle` observation: it ends a response,
not necessarily the assigned work. It is weaker evidence of inability than a
sustained quiet period; a fresh Stop restarts grace rather than bypassing it.
Claude Code fires `StopFailure` in place of `Stop` when the API refuses a turn, such
as at the account's usage limit (#4906). It reports Idle with cause `StopFailure`
and the harness's notice (its last assistant message, else the error), and the
AgentSession reading carries that notice and, when the notice states a reset in
UTC, the reset time. Unlike Stop, a stop notice is evidence of inability at once,
with no idle grace: the harness waits at its prompt for a person. The notice stands over
later observations, a screen read of the harness's menu included, until the next
turn's Working. A notice with a
reset is recorded on the requester's open AccountBinding as a usage limit, and
admission and rebind draws skip a credential whose latest limit has not reset,
naming the reset and the harness that reported it.
`PreToolUse` and `PostToolUse` report Working, and fresh screen confirmations
establish quiet duration. Retaining Stop avoids depending exclusively on screen
classification and preserves the existing attention consumers. A delivered
nudge's reply and operator/owner message echoes preserve the existing idle
clock and budget. Actual tool activity cancels idleness; if idle resumes after
real work, it must satisfy grace again. Remaining continuously idle permits
further nudges at the backed-off times, up to the obligation budget. Pending briefs remain
protected by the existing delivery ordering.

Working evidence also has a fifteen-minute inactivity bound. The leaf engine
persists when it first observes the turn, and compares the clock with the newest
tool activity, harness hook, meaningful screen output, or delivered-message response window. Screen
redraws of the Working spinner line do not refresh that bound: a Codex spinner can continue animating
while its turn is hung. An exceeded bound goes directly to the supervision
ladder, carrying the turn start, tool/hook/output timestamps, and latest screen
observation. Output digest changes are persisted at most once every thirty
seconds; screen capture and hashing also run during active output. Automatic
interruption is deferred to the supervisor and recorded in the evidence. Fresh tool, hook, or output activity restores the actor's ability.

A queued operator brief is released by a fresh idle observation newer than the
brief, including a Codex composer after interruption without a notify hook.
The existing convoy/session watch reconciler handles this on the authority host
under the same message lock as resume, withdrawal, and completion. Delivery
preserves sender attribution, stages credentials, and retains the pending brief
on staging failure. Codex screen classification distinguishes an idle composer
from a stable Working display or permission prompt; unknown screens remain
unobservable. Selection rows in Codex menus are not composers. Submitted prompt
history above the bottom composer does not make that composer unobservable,
including when a principal attach changes terminal geometry. Adapter-classified
prompt evidence governs both observation and terminal FIFO readiness, even when
pixel activity is active or unavailable. Review-round wakes, supervisor resumes,
and operator messages share that FIFO and its delivery receipts. Losing observation
does not declare a new turn: the durable turn start survives stale or Unobservable
evidence, and fresh activity restores ability. Fresh hook evidence still takes
precedence for up to two minutes.

Operator commands such as `flotilla crew resume` and `flotilla crew handoff`
create a new Message for each explicit invocation. If a command loses its response,
inspect `flotilla crew list` and the receiver's Message records before running it
again: another CLI invocation can enqueue the same instruction a second time.
Transport retries within the original command reuse its immutable Message ID;
operation tokens across separate CLI invocations are tracked in #2710.

Schema authors: WorkflowTemplate manifests in the external project-map/ops
repositories may specify `stall_nudges`; their existing field names and defaults
remain compatible, so no companion manifest edit is required. Convoy status and
Checkout integration status and TerminalSession status are daemon/controller-authored; no external manifest
source authors the new status fields. New stored fields decode with defaults
under ADR 0047; the stored-record corpus must not be regenerated for this change.

Claude tool subscriptions take effect when crew settings are regenerated; already
running crews retain their previous hooks and use attention-only evidence until
restarted. The hook client parses one payload and sends one daemon RPC, waiting
for acknowledgement. It performs no provider refresh, but it is synchronous and
currently has no dedicated RPC timeout. Measure the PreToolUse critical-path
latency and daemon-unavailable behavior during host-direct acceptance testing.

## Declaration convergence and standing-convoy rolls

`flotilla project list` reports a refused ops declaration and flags refusals
older than 24 hours as stale. Project and ConvoyEnsure status retain the entry
path, parser error and first-refused timestamp. Successful refresh clears the
condition and its attention demand.

A running ConvoyEnsure keeps the configuration captured at admission. Changes
to repositories, workflow, placement, agent overrides or presentation raise
configuration-drift attention while its crew continues working. At a suitable
boundary, use `flotilla ensure roll <ensure-name>` to admit the current
configuration, or **Relaunch** on the message in your inbox. `flotilla ensure roll --drifted` rolls all ensures currently
reported as drifted in the namespace; `--namespace` selects another namespace.
Admission is validated before the previous generation is abandoned. Its record
remains as history, and ordinary lifecycle reconciliation reclaims its backing.
A repeated roll without drift does nothing while the crew runs. After three
consecutive failed launches a role stops and asks for a person: once the cause
is fixed, `flotilla ensure roll <ensure-name>` starts its crew again in the same
convoy, drifted or not, with a fresh count of attempts. Generations admitted before config
tracking report an unknown admission baseline and require an explicit roll to
establish it. The first roll of this daemon generation deliberately raises
attention for every pre-existing standing convoy: schedule a safe boundary and
run `flotilla ensure roll --drifted` to establish their baselines. Retirement and
admission are separate durable writes; a failure or restart after retirement can
leave a gap. The ordinary ensure reconciliation loop recovers admission, using
its backing verification and retry backoff. Driver moves recover on the new
driver rather than immediately on the retiring host.

Before a fleet roll, run the candidate's `flotillad validate --from-daemon` on
each host. It decodes the live store and parses the registered projects' committed
ops entries with the candidate parser. The resource API exports raw declaration
inputs, so forwarded `--host` validation also uses the candidate parser. An older
daemon without that inventory endpoint requires validation on its own host,
where the candidate reads committed ops sources through its VCS interface.
Missing or ambiguous ops checkouts fail validation.

Candidate validation also prints a `workflow retirement preview: ` JSON report
from the merged durable definitions, using the same builtin catalogue as startup.
It lists builtin-labelled templates outside the candidate set, apply-ready copies
of their definitions, and affected Projects' explicit `default_workflow_ref`
values. References distinguish the two supported retired-name aliases (both map
to `single-agent`), surviving Project/ancestor-scoped definitions, and global
references that will no longer resolve. This report is advisory; schema and ops
validation still determine the gate's exit status. Preview inventory or decoding
errors fail the gate with diagnostics, while remaining ops and charter checks
still run; incomplete retirement reports are suppressed. Observed resources and raw
replica provenance do not drive retirement. Existing Convoy frozen snapshots are
unaffected.

The operator script requires Bash and Python 3 on each host. For live operator
acceptance, run with the candidate binary before installing it:

```bash
scripts/preview-workflow-retirement.sh /path/to/candidate /path/to/new-backup-directory
```

Review `retirement.json`, verify expected aliases and unsupported references,
and retain the output outside daemon state. Confirm the live definitions remain
unchanged after validation. The script exports `restore-*.json` manifests with
specs, names, namespaces, labels and annotations, without server-owned identities
or statuses. Startup retirement creates causal tombstones: rolling back the
binary alone does not restore these definitions. After rollback, explicitly
restore a reviewed definition with `flotilla manifest apply --file /path/to/restore-0.json`.
Applying it while the candidate is still installed will let startup retire it
again. Update unsupported Project defaults or provide a Project-scoped replacement
before the roll. Live acceptance requires an operator on a fleet host.

## Git in contained host worktrees

`local_clone_on_host_and_mount` gives each Docker vessel a self-contained host
clone with its own writable `.git`, bound read-write at the policy's `mount_path`.
Provisioning fetches the managed Clone from origin before `git clone --local`;
objects are hardlinked without alternates or Git-metadata mounts. The host's
managed clones and vessel directories share its host-direct environment's
`repo_default_dir`. If their filesystems differ, provisioning explicitly copies
objects and records a degraded checkout condition in Vessel status and
`flotilla convoy explain`.

Tracking is written to the vessel clone's own config, so `git push`, `git pull`,
`git push -u`, and tools such as `gh stack` can manage the repository normally.
The strategy does not install `gh-stack`. Put subagent worktrees beneath the
vessel directory, for example `git worktree add -b agent-one agents/one HEAD`.
On [Git 2.48 or newer](https://git-scm.com/docs/git-worktree/2.48.0) provisioning sets `worktree.useRelativePaths=true`, allowing
nested registrations to resolve at both host and container paths. On older Git,
worktrees work inside the container but their absolute registrations cannot be
used from the host after moving between path domains. Worktrees and the clone
survive environment recreation and are removed together on clean teardown.
Vessels of one convoy own independent snapshots of its branch. A later vessel
starts at the current origin tip once a Ready sibling has established that convoy's
branch. Coordinate writes or pull the earlier vessel's changes before publishing;
normal Git non-fast-forward refusal protects divergent histories. Other convoys
still cannot reserve the branch without explicit continuation.

Dirty main or subagent worktrees, stashes and unpublished local-ref or detached
worktree commits preserve the clone;
worktrees outside the vessel directory refuse reclamation.

Existing
`worktree_on_host_and_mount` policies remain readable and keep the behavior below
until the host operator switches them; host-direct placements do not change.

Contained host-worktree vessels receive process-scoped tracking settings for their
provisioned branches: `branch.<branch>.remote=origin`,
`branch.<branch>.merge=refs/heads/<branch>`, and `push.default=current`.
Use plain `git push` to publish the branch, including its first push; later
`git push` and `git pull` follow the same branch on origin. Plain `git push`
reuses the provisioned tracking; `git push -u` requests a write to shared config.
These settings are
scoped to the vessel environment and coexist with the injected global credential
config. The shared clone config and hooks retain their read-only mounts. The
host does not inspect a repository's config keys: it trusts a Git directory by
provenance (#4567). The host runs no Git in a private local clone, whose whole Git
directory a vessel can write: its inspection is unknown and teardown preserves it
until inspection runs in the vessel (#4606). Branches created manually after provisioning can be published with
an explicit branch.

The shared Git metadata remains writable for objects and refs, while `config`,
`hooks`, and the entire `worktrees` parent are mounted read-only. Writable
submounts expose only the vessel's own administration directories, resolved by
Git through the typed VCS boundary. Siblings registered after container startup
inherit the same read-only parent. Metadata mounts use the same absolute host
paths inside the container, preserving `.git` pointers and host backlinks.

Docker cannot update these bind mounts in place. When checkout membership or
resolved administration paths change, vessel reconciliation holds provisioning
and requests environment recreation before launching crews. A Ready vessel
keeps its phase and existing terminal sessions while showing the recreation
message. Stop existing crews and let reconciliation recreate the vessel
environment with the new mount set (`flotilla table environment` shows its
launches); it does not automatically interrupt running work. Environments created
before these protection mounts also require recreation.

Managed creation uses `git worktree add --lock --reason` so a later protection
failure cannot leave a newly created registration exposed to prune. Transient
registration-protection failures retry the same Pending Checkout; its bootstrap
ref preserves branch provenance. Failed protection does not delete the target.
Normal teardown preserves dirty reused checkouts and pre-existing branches.

Queued-turn diagnostics use the `crew turn delivery decision`,
`pending crew turn delivery decision`, and `terminal crew turn delivery decision`
events. They record convoy and sender, current attention state, source and
timestamp, the 120-second hook precedence window, and the queue, release,
confirmation, or skip reason without logging message contents. Repeated pending
and skip decisions use debug level; queue, release and confirmation use info.
Debug-level `terminal attention decision` events show accepted observations and
precedence/debounce skips. `Codex turn hook configuration` records the effective
config path, contained detection, and whether notify needs repair. An already
trusted contained workspace still gets
`notify = ["flotilla", "hook", "codex", "notify"]`.
Host-direct launches use an invocation override instead.

Before #2598, Active convoys armed only conflict probes, explaining why the
hookless incident never queued its review wake. Active Working or Interrupted
crews now also arm workflow-declared checks and actionable-review rules; queued
turns still wait for terminal readiness. Debug subscription decisions identify
`skip_ineligible_active_crew_or_subject` when the target or subject is ineligible.
Escalation warnings now distinguish `supervisor_lookup_failed`,
`operator_rung_selected`, and `supervision_policy_exhausted`, and include the policy
cursor and lookup evidence. A live governor can coexist with an exhausted policy;
its existence alone does not mean that an escalation lookup failed.

### Reproducible build experiments

`scripts/build-bench` (Python 3, Linux `taskset`, `cc`, `du`, and Cargo) runs
paired, interleaved baseline/challenger rounds from the **committed HEAD**.
Commit source changes before measuring. Variants live in `scripts/build-bench.json`;
each has optional Cargo `config`, `env`, `rustflags`, and crew gate ordering.
Optional `commands` maps action names (`test`, `no-run`, `clippy`, `check`) to
Cargo argument arrays. For example, `"commands": {"test": ["nextest", "run",
"--workspace", "--locked"]}` supplies a test runner without changing the harness;
include a `no-run` override too when comparing nextest binary selection. Linker
variants can set `rustflags` or Cargo target linker config. These are extension
points for #2750; those tools are not required by the default variant map.

Ambient or config `RUSTFLAGS` and `CARGO_ENCODED_RUSTFLAGS` are preserved, with
encoded flags taking Cargo’s usual precedence; declared `rustflags` are appended.
Effective flags are recorded in each run. If no flags are supplied, the harness
leaves both flag environment variables unset so Cargo config flags still apply.

The baseline explicitly uses line tables, dependency `debug=0`, four Cargo jobs,
and incremental off. All variants use the same pinned nightly, including those
without unstable flags, to avoid mixing compiler versions into comparisons.

```bash
scripts/build-bench --output /tmp/build-bench-4cpu --profiles limited contended \
  --cpus 4 --contenders 2 --jobs 4 --reuse-prime --rounds 2
scripts/build-bench --output /tmp/build-bench-quiet --profiles quiet --jobs "$(nproc)" --reuse-prime --rounds 5
python3 -m pip install -r scripts/tests/build-bench-requirements.txt
python3 -m unittest scripts.tests.test_build_bench
```

Use `--jobs N` to enforce a uniform job count over config and variant environment
values. Both the environment variable and final Cargo `build.jobs` config are
set deliberately: the latter also overrides a variant’s `build.jobs` entry.
The four-job default is the crew vessel baseline; full host parallelism
is an operator run. `--reuse-prime` keeps each worker’s private target across the
selected scenarios in a pair and deletes it at the end. Edits accumulate in the
disposable source, and the first crew round then starts primed by prior scenarios;
`source_state` records this distinction. Omit it for independent fresh scenario
primes, including a crew cycle starting from a cold target. A failed prime stops
that worker’s suite because later edit timings would be invalid. Each non-cold
scenario still runs its declared warm-up against the reused target; this is
usually a no-change rebuild, is recorded separately, and is excluded from edit,
primed and test-runtime timings. Crew-cycle includes both rounds in its total.

Use `--variants incremental threads-4` and `--scenarios cold core-edit` for a
smaller experiment. The quiet profile uses the vessel's available affinity;
it cannot remove an inherited CPU quota. Limited runs pin to the first N allowed
CPUs; contended runs launch K independent builds on that same CPU set. Record
both the requested affinity and inherited quota when interpreting results.

Every worker gets a disposable source archive and isolated target, removed after
its scenario or scenario suite even on build failure. Dependency downloads share Cargo's registry;
run `cargo fetch --locked` first to avoid timing downloads. `results.json` records
flags, selected environment, host/toolchain/linker, affinity/quota, phase times,
load samples and final target bytes. CPU quota and memory limits are read from
cgroup v2 files and are null where those files are unavailable; `medians.md` compares each challenger with
its paired baseline. Logs survive beside those files. Choose a new output directory
for each invocation. Git prompts are disabled; SSH defaults to batch mode, strict
host-key checking, and a five-second connection timeout so test fixtures cannot
hang on an interactive prompt. An explicit caller `GIT_SSH_COMMAND` is preserved. Failed runs are shown and excluded from timing medians, and
the command exits unsuccessfully if any build fails.

Cold measures `cargo test --workspace --no-run --locked`. Leaf/core edit probes
prime the target, then append one comment line to the disposable TUI/core source.
Primed measures the no-change rebuild after that same prime. Crew-cycle measures
both a full test/gate round and a second round after a core fix; individual phase
and second-round times remain in JSON. Optimization variants can therefore be
compared for test execution as well as build time. `--scenarios test-runtime`
primes with `--no-run` and times just the subsequent test invocation. The `check-gate` variant is a
cost probe, not a recommendation to drop lint coverage. A primed private target is
only a phase-2 probe, not a shared-cache implementation. Load averages are sampled
once per second; they describe the whole host, rather than only the vessel.

The daily per-host sweep also removes session archives older than 30 days. Set
`FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS` in the sweep environment to override
that age. Environment teardown archives agent homes under
`~/.local/share/flotilla/session-archive/<convoy>/<env>`; unowned environments use
`unowned` as the convoy directory. Existing archives receive a timestamp suffix.


### Crew CPU sharing

Docker crew vessels use equal CPU shares (1024) rather than a hard CPU quota.
A crew can use the whole host while other crews are idle; busy crews share CPU
evenly. Memory and swap limits remain enforced. Cargo jobs and linker threads
use the host core count for both Docker and host-direct crews (at least one).
`expected_concurrent_rust_crews` describes how many Rust crews the host is sized
for; it does not divide CPU or build parallelism. Image-build limits are unchanged.
