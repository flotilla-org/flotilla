# Development

## Rust tests

The tree is built and tested with Buck2 (`buck2.yml`, #5004; see "CI gates" in
`buck2/README.md`), in CI and locally. From the tree's root:

```bash
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"
buck2 test //flotilla:flotilla-core-unittest     # one target; //flotilla: for every one
buck2 run //flotilla:flotilla-core-unittest -- a_test --nocapture   # one test
flotilla/scripts/build-binaries.sh                # the programs, beside each other in flotilla/target/debug
buck2/affected_tests.py "$(git merge-base origin/main HEAD)" HEAD   # what CI tests on this change
```

A library with doctests runs them as part of `buck2 test` of the library.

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

## Load benchmarks

Nine `#[ignore]`d tests measure the engine at its 10,000-convoy ceiling. The Nightly workflow
(`.github/workflows/coverage.yml`, job `Load benchmarks`) runs each at a reduced load as a
pass/fail check, so they cannot rot unnoticed; PR CI does not run them. `crew_bench` also runs over a
few convoys as an ordinary test, `crew_load_runs_small`. Run one at full load, in release, with
`--ignored --nocapture`:

```bash
buck2 run -c flotilla.release=true //flotilla:flotilla-engine-store-test-convoy_bench -- --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-provisioning-test-provisioning_bench -- provisioning:: --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-schema-sqlite-test-integration -- bench_message_events --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-schema-sqlite-test-integration -- workload_ceiling_resource_frames --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-engine-messages-test-integration -- awaiting_bench:: --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-provisioning-test-provisioning_bench -- crew_bench:: --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-engine-convoys-test-convoy_write_bench -- --ignored --nocapture
buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- --ignored --nocapture --test-threads=1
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

The dummy fleet replaces four parts of flotillad that cost it memory: session logs, GitHub, the
connections to vessels' agents, and terminals. `load_edges` runs each of them for real in turn, and
prints what it adds to what is held and named, held and unnamed, freed and kept, and allocated a
second, and what is still held once the crews have ended. It takes about a minute, with no network,
Docker or credentials (it needs `sh` and `curl`):

```bash
buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- load_edges --ignored --nocapture
```

`FLOTILLA_LOAD_EDGES` (any of `session_logs,github,vessels,terminals`) measures only those named, and
turns them on for `load_baseline` too (its convoys stay on the dummy forge). What is real in each and what is stood in for is in
`tests/dummy_fleet_load/edges.rs`; `FLOTILLA_LOAD_LOG_PERCENT` and `FLOTILLA_LOAD_LOG_BYTES` scale the
transcripts and how fast they grow, `FLOTILLA_LOAD_WATCHED` says how many crews a client watches, and
`FLOTILLA_LOAD_PULLS` and `FLOTILLA_LOAD_ISSUES` what the project on GitHub has.

### GitHub use with the relay and without it

`load_relay` runs the same crews and the same 20 minutes of changes at the stand-in GitHub four times,
side by side: with no relay, with one, with events lost, and with the relay away for five minutes.
It prints one table: the calls to GitHub, how long until flotillad's record showed each change, how
long after a crew submitted a pull request its promise was kept (one new to flotillad, and one it
follows whose checks just passed; both are merged just before, as only that keeps the promise), the
events, and what `load_edges` says of memory. It takes 25 minutes, and needs `sh` and `curl`:

```bash
buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- load_relay --ignored --nocapture
```

The changes are the list in `tests/dummy_fleet_load/edges/script.rs`. Without settings the relay is a
small stand-in on loopback. A real one is named by all five of these:

| Setting | What it is |
|---|---|
| `FLOTILLA_LOAD_RELAY_URL` | the relay's address, such as `https://api-staging.flotilla.work` |
| `FLOTILLA_LOAD_RELAY_INSTALL` | the install |
| `FLOTILLA_LOAD_RELAY_SOURCE` | its source, configured for GitHub with the field `head_ref` (see [Event relay](configuration.md#event-relay)) |
| `FLOTILLA_LOAD_RELAY_TOKEN_FILE` | the file of the install's consumer token |
| `FLOTILLA_LOAD_RELAY_SECRET_FILE` | the file of the source's webhook secret |

| Setting | What it changes |
|---|---|
| `FLOTILLA_LOAD_RELAY_LOSE` | the changes whose events are lost, separated by commas (`merge #7`, and those of the two pull requests submitted) |
| `FLOTILLA_LOAD_RELAY_AWAY_MINUTES` | for how long the relay is away, up to 13 (5) |
| `FLOTILLA_LOAD_RUNNING` | the convoys of two crews in each run, 11 or more (24) |

Each run's flotillad reads the relay through a line on loopback, where the faults are made, and which
passes on only the events that run sent.

To run it on another host, copy the built binary there (`buck2 build -c flotilla.release=true
//flotilla:flotilla-daemon-test-dummy_fleet_load --show-full-output` prints where it is) and run it
with the same arguments. It uses no flotillad, store or `gh` login of that host. Everything it writes
is in one directory under `$TMPDIR` or `/tmp`, which its first line names and which it removes. Use an install of its own on a real relay, and delete that afterwards: the relay keeps the
events, some 1,300 for the three runs that use it.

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
`drydock-host` with Buck2 (debug, into `target/trial-fleet`) and lays them out as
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
`flotilla.environment`: at once, as an Environment ends, 10 minutes after that
(for a container made late), and as a found container's 10 minutes end. This
includes legacy containers without an owner label. A container absent from the local authoritative Environment store
for 10 minutes of successful observations is reclaimed by immutable container
ID. Failed inventory or store reads reset the grace period. Existing records,
including quarantined records, prevent reclamation.

A vessel its provider stopped is replaced, and its container is reclaimed at the
next pass once the replacement runs, if its crew worked in its host's checkouts
and any session-log store the host ships to has their conversation. One with
conversation lines no store is known to have is left for the 10 minutes, since
they cannot be saved while it is stopped: start the container by hand in that
time to recover them. It is then left alone, and
looked at every 10 minutes: the first look that finds it stopped reclaims it, as
does any once its record is archived, a week after it ended. On a host that ships session
logs nowhere, a crew's conversation goes with its container, as at any teardown.

A vessel that held a checkout of its crew's own is looked into first, once its crew
went on in another or its convoy ended. The daemon starts it, looks at each
checkout for work that exists nowhere else, and stops it again:

- **None**: it is reclaimed as above, and nobody is told.
- **Some, or it could not be looked at**: it is kept. The crew that went on is told
  once where it is and what it holds, or a person where no crew can be told. It is
  looked at again once someone starts it, or flotillad restarts. A drydock
  vessel whose provider does not declare that it can be suspended and resumed, or
  that keeps its crew's processes while it is suspended, is not started, and is kept
  as one nobody could look at. Drydock's Docker kind (`docker_engine`) declares that
  it can, and keeps none: started again, a container runs drydock's agent alone.

The message names the command that drops the vessel with all it holds: `docker rm -f
<container>`, or `drydock destroy <instance> <id>`. To save the work instead, start
the vessel and push it: a later look finds nothing left and the vessel is
reclaimed. A vessel whose crew went on, found running before anyone was told that it
holds work, is stopped first, then looked at in the same way: to take anything else
from it, such as conversation lines, use `docker cp` on the stopped container. Where
another home's live vessel may have the same name, neither is touched. Any vessel still kept is reclaimed
once its record is archived, a week after it ended.

Whether a vessel stopped, is gone, or cannot be asked are told apart:

- **Stopped**: its files are still there. While its crew runs, the vessel is replaced
  as above, and the checkouts made in it end with it. Where its convoy ended first,
  a person is told what could not be removed, and that the work in it is not known
  where nobody has looked. Start the container, and the checkout is released as at any
  teardown: its unpushed work is saved where a clone on the host can hold it, or
  the vessel stays and the person is still asked.
- **Gone**: its provider no longer holds it. Its checkouts end with it. A person is
  told once of each that an ended convoy held, with what was last found there.
- **Not known**, as where the vessel does not answer: it keeps its checkouts, and
  its convoy's teardown waits for it.

The short-lived containers the daemon starts to ask an image for its tools'
versions (`flotilla-observation-<uuid>`) are labelled with the host's ID
(`flotilla.observation.owner`) and the daemon's run (`flotilla.observation.run`).
When it starts, the daemon removes those of its own earlier runs that a stop
left behind, and no other host's. Those an older build left carry no label and
are never removed: remove them with `docker rm`.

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

A failed inventory is retried with backoff until it succeeds. Failures appear every retry in the canonical structured log with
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

## Build caches

`buck-out/` holds a checkout's build. rustc's incremental state for the tree's own crates is part of
it on desks and in crews, because both iterate on one checkout; CI and candidate builds turn it off
(`flotilla.incremental` in `.buckconfig`). In a crew that reads the shared cache only the crates it
names keep that state ("In a crew vessel" in `buck2/README.md`). Three things remove what is no longer needed:

- Buck2's daemon removes outputs no build has used for three days, or for one day when a tenth of
  the disk or less is free (`clean_stale_*` in the tree's `.buckconfig`). `buck2 clean --stale` does
  it at once, and `buck2 clean` removes everything.
- A daily job on each fleet host, `scripts/host-sweep.sh`, removes `buck-out/` (and an old `target/`)
  of desk checkouts nobody has built in for 14 days. It removes session archives only on a host told to.
- Teardown removes a convoy's checkouts whole, so the sweep skips them.

Install the job on each fleet host, or update it, from a flotilla checkout:

```bash
scripts/install-host-sweep.sh
```

It copies the script to `~/.local/libexec/flotilla/`, installs a systemd user timer on Linux or a
launchd agent on macOS, removes the `cargo-sweep` job it replaces, and starts one run. It sweeps every
checkout directly under `~/dev/` and those below `~/dev/flotilla-repos`, outside a `convoy-*`
directory, and only directories Buck2 or Cargo tagged as caches.
`FLOTILLA_BUILD_CACHE_RETENTION_DAYS` in the job's environment overrides the 14 days.

Earlier builds archived agent homes, with the crews' conversations, under
`~/.local/share/flotilla/session-archive/<convoy>/<env>`. These may be the only copy, so the
sweep keeps them unless `FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS` is set in the job's environment; it
then removes those older than that many days. The log line that starts each sweep says which it does.

```bash
tail -n 50 ~/.local/state/flotilla/host-sweep.log
systemctl --user status flotilla-host-sweep.timer          # Linux
launchctl print "gui/$UID/org.flotilla.host-sweep"         # macOS
```

Development builds carry line tables only, for the tree's crates and not for third-party ones.

### Executable build identity

The root build script generates `FLOTILLA_BUILD_ID` for `flotilla` and `flotillad`; both inject it into libraries before parsing CLI arguments or starting tasks. Fleet and candidate builds can still set `FLOTILLA_BUILD_ID` explicitly. Otherwise it includes the Git revision and a fingerprint of workspace sources, including dirty changes. Library-only embeddings report `unknown` unless they call `flotilla_daemon_api::build_info::initialize_build_id`. Repeating the same identity is safe; empty or conflicting identities are rejected. This diagnostic identity does not gate compatibility, except that `flotilla-tui` and `flotilla-table` must match their parent's build exactly. Clients, hosts and vessels agree a version per interface from the ranges in `crates/flotilla-protocol/src/versions.rs`.

## CI for stacked pull requests

In a GitHub PR stack, Format, Clippy and the platform jobs (`buck2.yml`) run on every layer; `Test` is left to the staging lane, as for any pull request.

The `ci:full` label forces the full set on any layer. CI reads the label live, but adding it starts no run: push again or re-run the workflow.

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

An idle crew that waits for something outside it is not stalled, and is not nudged
(#5617). It waits while a change request it submitted, or whose settled checks a turn
rule tells it of, is open with checks running at its head, as last observed; and while a
person owes a reply to a message it sent expecting one. `flotilla crew list` and
`flotilla fleet list` show what it waits for. When that is over it has the idle grace
again for the turn that follows, and is then nudged and stalled as any other, with
what is left of its nudges. An
observer that stops is raised as its own stall meanwhile. A crew whose harness needs input, or was stopped by its usage limit, is
raised whatever its checks do.

An idle crew also waits for the runs it left in the background (#6114): shells, watchers and
helper agents, as Claude Code's `Stop` lists them in `background_tasks`. `flotilla crew list`
says how many, of what kind, and since when the turn ended. While its process lives Claude
Code starts a turn as soon as one ends, a killed one included, so the list stands until the
next turn, and is dropped once the agent has gone. It does not show that a run gets
anywhere: once a list has stood for the fifteen minutes that bound a silent turn (below),
and the crew waits for nothing else, it is nudged to look at its runs, and then supervised
as an idle crew is, in words that say what it waits for and that the rest is not known. The
list is in memory: after a daemon restart the crew is idle until its next turn ends. So is a
crew whose harness lists nothing, as Codex does not.

Claude Code tells of a permission prompt with `PermissionRequest`, which names the helper
agent that asks and its call (#6005). The daemon holds each open prompt in memory with
its terminal: while one is open the crew needs input, whatever its main agent or its
other helpers report, `flotilla crew list` and the stall say who asks for what, and no
message is typed there. Only what shows that prompt answered ends it: its call's
`PostToolUse`, its agent's `PostToolBatch` (a refused call fires nothing else), the main
agent's `Stop` or `Interrupt` for its own, and a `Stop` whose `background_tasks` no longer
lists the helper. The `permission_prompt` notification names no agent; alone, as for a
sandboxed network request, it raises the crew until the next hook.

No message answers a prompt (#6051). A resume leaves the crew's stall and its inbox entry as they
are, and an answer to the entry has the prompt told again; an acknowledgement sets it aside. The
prompts in memory do not outlast the daemon: after a restart the entry says what is asked, and the
crew's session, which still needs input for its `PermissionRequest`, holds its messages back.

A terminal that refuses ten turns in a row raises its crew too, whatever holds the
screen: message delivery tells a person, and the stall judge lists the seat with the same
reason. It is not nudged. A turn taken ends both.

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
older than 24 hours as stale. Project status retains the entry
path, parser error and first-refused timestamp. Successful refresh clears the
condition and its attention demand.

A standing role is the one open convoy of its role in its project. The host that
holds a project's git sends every standing role it declares, as one set, to the
project's home: when it starts, when the branch it reads moves, when the project or
its repositories change, and when the home links again. No timer sends it. The home
takes a set only from the host the project is bound to, compares it with the
convoys it has, and:

- opens a convoy for a role that has none, and starts its crew once everything the
  role asks for is there. Until then the convoy is `not started`: `flotilla convoy
  explain <role>@<project>` gives the reason and when it is tried next;
- shows a changed entry on the role's convoy (`standing.changes` in the `convoys`
  table) and applies nothing: its crew keeps the settings it started with;
- closes the convoy of a role the set no longer names, as `no longer declared`.

A set is refused whole if any of its sources cannot be read, so an unreadable entry
closes nothing.

At a suitable boundary, `flotilla convoy roll <role>@<project>` relaunches the crew
in the same convoy with what git declares now, as **Relaunch** on the message in
your inbox does. `flotilla convoy roll --drifted` rolls every standing convoy whose
settings changed. A roll that would change nothing does nothing while the crew runs.

After three launches fail in a row the role is held and asks for a person. A roll
starts it again in the same convoy with a fresh count, and so does a change to its
entry. A standing convoy that a person ends stays ended, though git still declares
it, until a person rolls it or its entry changes; either opens a new convoy.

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

### Crew CPU sharing

Docker crew vessels use equal CPU shares (1024) rather than a hard CPU quota.
A crew can use the whole host while other crews are idle; busy crews share CPU
evenly. Memory and swap limits remain enforced.
`expected_concurrent_rust_crews` describes how many Rust crews the host is sized
for; it does not divide CPU or build parallelism. Image-build limits are unchanged.
