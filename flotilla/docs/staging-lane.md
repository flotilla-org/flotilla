# Staging lane

Two rehearsal hosts (b3 and b5, user `flotilla`) follow the `staging` channel of
`lab/fleet-channels`, built from the `staging` branch of flotilla-org/flotilla,
the way fleet hosts follow theirs: the channel and the packages from the lab
Forgejo, the wake from ntfy. After each install the lane runs an outside-in
scenario on a dummy fleet whose crews open their pull requests on one shared fake
forge; its pass or fail is the lane's health signal. The scripts are in
`scripts/staging-lane/`.

| Script | Runs on | Does |
| --- | --- | --- |
| `build-generation` | the build host | builds a Linux candidate from one commit with that commit's `build-candidate.sh`, builds its `dummy-fleet-catalog`, and stages the generation |
| `stage-generation` | (called by `build-generation`) | writes the generation's `generation.json` with `lab-fleet-promote`'s own manifest builder, without Forgejo |
| `drive` | the build host, on a timer (`setup-driver`) | batches the green pull requests into `staging`, then builds, publishes and tries it on the lane hosts while GitHub runs its Linux tests, and records the batch's pass or fail |
| `setup-driver` | the build host, once | installs the driver's scripts and its `systemctl --user` timer |
| `publish` | a machine that reaches every step's host (below) | refreshes the lane's scripts, uploads the generation to the package store, then commits `channels/staging.json` (or, with a local channel, copies the generation to each host and moves each host's channel file) |
| `upload-generation` | (run by `publish` where the package write token is) | fetches the generation from the relay host, checks it against its `generation.json`, and uploads it |
| `setup-host` | each lane host, once | describes the host to [`setup-fleet-host`](host-setup.md), which writes its configuration as for any fleet's host, and writes the lane's own `~/staging-lane/lane.json`. What it adds is the lane's: `fleet = "staging"` (so a lane host never follows a lab host its Tender trusts), a `[dummy_fleet]` with its shared forge and no real credential, and the scenario as `after_install` |
| `setup-drydock` | each lane host, by `publish` before each install | the lane's one drydock instance, `<name>-docker`, on this user's rootless Docker Engine: `setup-fleet-host --drydockd-only` checks that engine, running a container with limits, and brings `drydock.toml` up to date |
| `scenario` | each lane host | the health check, below |
| `after-install` | (the follower's `after_install`) | waits (up to 10 minutes, following the peer's follower journal) for the peer to report the same generation installed, since one channel commit wakes both hosts, then runs `scenario` for it |

## How a generation reaches the lane

A generation is built the way the lab builds a fleet candidate: in the lab runner's
pinned Debian 12 image, with the packages, toolchains and `build-candidate.sh` of
the commit's own workflow. It therefore links against the glibc its platform names,
and the same commit built on the build host and in the lab gives the same binaries:
`build-candidate.sh` rewrites the paths a build embeds (the Cargo home, the sources
and the target directory) to fixed names.

A commit that builds with Buck2 reuses what earlier builds made: its Buck actions are
looked up in an action cache kept in the work directory (`buck2-cache/`, served from
inside the build's container by the commit's `buck2/cache.sh`), so an unchanged or
slightly changed commit builds warm although each container starts a new Buck daemon.
Each build's log ends with the critical path and slowest actions of its Buck commands
(`buck2/timing.py`), and the driver keeps their event logs beside it
(`~/.local/state/staging-lane-driver/logs/build-<commit>-<time>.buck2/`). See
`buck2/README.md`, "Timing and the action cache".

```sh
# on the build host (udder), with Docker: a work directory, kept between builds
scripts/staging-lane/build-generation --commit "$(git rev-parse origin/staging)" --work ~/staging-lane-udder/w
# from a machine with ssh to the build host, the lane hosts and the uploader
scripts/staging-lane/publish --config ~/.config/flotilla/staging-lane-publish.json --generation <name>
```

`publish` reads where each step runs from its configuration (the format is in the
script's help):

1. it refreshes `~/staging-lane/bin` on each lane host from the checkout it runs in
   (`setup-fleet-host` and `fleet-install` go in its `installer/`),
   runs `setup-drydock` there, so the install that follows starts drydockd on the host's
   Docker Engine, and copies the generation's `dummy-fleet-catalog` to
   `~/staging-lane/catalog/<generation>/`;
2. it copies the generation from the build host to the relay host (`upload.relay`,
   b3), into `~/staging-lane/upload/`;
3. it waits for raclette to upload it (`upload.via` "pull"). Raclette's
   `staging-lane-upload.timer` (`scripts/staging-lane/uploader/`, installed by its
   `install` as root; the units are recorded in project-map under
   `config/raclette/staging-lane-upload/`) runs `staging-lane-upload-pull` every 30
   seconds as `lab-promote`: it lists b3's `~/staging-lane/upload` with raclette's own
   key, which b3 accepts only for a read-only rsync of that directory, and runs
   `upload-generation` for each generation not yet uploaded, which checks the archive's
   size and sha256 against its generation.json and uploads it to the lane's own package
   store, `lab-staging/flotilla-fleet`, as
   `staging-publisher` with that user's token
   (`/etc/lab-fleet-promote/staging-package-write-token`, which writes packages of
   `lab-staging` only). Each lane host's follower reads that store with its existing
   fleet-reader token (`setup-host --package-owner lab-staging`, which sets
   `FLEET_INSTALL_OWNER` for the follower). The fleet's store, `lab`, is never written;
   staging #6 to #8 sit there from before the lane had its own;
4. it commits `channels/staging.json`, one sequence above both the channel's and the
   highest any lane host has acted on, from the channel host (feta, whose
   `fleet-channel-deploy-key` pushes to `lab/fleet-channels`). It refuses any other
   channel, and refuses to push a commit that touches any other path.

The push's webhook posts to ntfy's `fleet-channels` topic. That wakes every
follower: the lane's install the new generation through `fleet-install`
(components unchanged since the current release are shared, and an unchanged Tender
is left running), then run the scenario; fleet hosts read their own channel again
and find nothing new.

### What a build removes

The work directory shares the build host's disk with other services, so `build-generation` limits
the two things in it that grow (#5745):

- **`cand/sources/tree/buck-out`**, before a build, when the disk has less free space than
  `--min-free` (40 GiB). The action cache stays, with its own limit of 40 GB, so the build that
  follows takes from it what it holds. Measured on 8 CPUs, with one commit: 51 minutes and 19 GB
  of `buck-out` from nothing; 2 minutes and 3 GB after a clean-up.
- **`packages/<generation>`**, after a build, except the newest `--keep-packages` (5) and those
  named in `packages/published`. `publish` writes that file: the generation the channel names, and
  while a move of the channel is not known to be done, the ones it may still name. Until the first
  publish has written it, every package stays.

The driver's configuration sets the two limits as `min_free_gib` and `keep_packages`. The driver's
log says what each build removed and how much that was.

One build uses a work directory at a time. A second one, such as a build by hand during a pass,
waits for the first before it removes or changes anything, and so does a build whose predecessor
was killed and left its container running.

## The driver

Nobody needs to run the lane by hand: `drive` does one pass, and a timer on the
build host (udder) runs a pass ten minutes after the last one ends. A pass:

1. tests `staging` if its tip is a commit the lane has not tested yet (a push by
   hand, or a batch whose test did not finish);
2. otherwise makes a batch: `main`, with every open, non-draft pull request against
   it (and the ready layers of each stack, [below](#stacks)) whose head's required checks (those `main`'s rulesets require: Format, Clippy
   and Test; every check run if none are required) are complete and green, merged
   in pull request order. Test counts when it passed or was
   [skipped on purpose](#the-linux-tests). A pull request that conflicts with the batch so far, or that
   carries the label `review: blocking`, is left out and named. The shared reviewer puts that label on when its
   review has blocking findings and takes it off when a later review has none; removing it by hand lets the
   pull request in. When the batch's tree differs from `staging`'s, the driver
   pushes a merge commit to `staging` whose first parent is the old `staging` and
   whose second is the batch, with the batch's tree. `staging` only moves forward,
   so each host's installer finds that the new commit descends from the one it runs,
   and a pull request that closed or changed drops out of the next batch without a
   reset. The commit's message names each pull request in it and each left out, and
   carries a `Staging-Batch:` trailer with the base and the pull requests' heads;
3. runs two things side by side. The **trial** builds the commit's generation
   (`build-generation`), publishes it (`publish`) and waits for each lane host's
   scenario result for that generation. A host whose follower refuses the install
   ends the wait early; a missing result after 45 minutes is a failure. The
   [**Linux tests**](#the-linux-tests) run on GitHub for the same commit. The batch
   passes only if both do.

Each tested commit adds a line to `~/.local/state/staging-lane-driver/batches.jsonl`
on the build host: the commit, the pull requests in it and those left out, the
generation, the channel mode (`local` or `forgejo`), each host's result, the Linux
tests' result (`tests`: the run, its attempts, what failed and what was unreliable)
and the times. With an `ntfy` section in the driver's configuration the pass or fail is
also posted to that topic (`staging-lane`, with the `staging-lane` user's token,
which writes that topic only). The driver never moves any channel but `staging`.

A commit the lane failed to publish was not tested: it holds nothing, and the next
pass tries it again, for as long as publishing keeps failing; a publish outage never
counts against a pull request. A failed build counts as the batch failing only once a
second pass on the same commit fails too (a fetch during an outage fails a build too). A check or pull request the driver cannot read is never green
and never merged.

### Stacks

The driver takes a stack of linked pull requests (`gh stack`) based on `main` as one unit,
in the place of its lowest number:

- **Which layers.** From the bottom up, as far as the layers are ready: green on the
  required checks, not a draft, not held, and with a branch that contains the head of the
  layer below. The first that is not ready is left out, and so is every layer above it,
  with a reason that names it. One batch tests the layers it takes together.
- **Skipped checks.** A `Test` [skipped on purpose](#the-linux-tests) counts as on any pull
  request: the batch runs it. A layer on which CI skipped a required check without that
  notice lands only together with a layer above it that lacks nothing.
- **Merging.** The layers land in one operation with GitHub's asynchronous merge
  (`PUT /repos/{owner}/{repo}/pulls/{number}/merge-async`), squashed, one commit each, all
  or none. The call names the top layer's tested head. That pins the lower ones too: GitHub
  refuses a layer whose head does not descend from the head below it. GitHub then rebases
  the layers left above and bases the lowest on `main`; they enter a later batch once their
  checks pass on the new heads.
- **A failing batch.** Failed tests are put down to the layers that can affect them, each by
  its own changes. A held layer keeps those above it out; those below it stay in the next
  batch. Layers stand bottom first in a batch, so the first half of those to blame never
  holds a layer without the ones below it. The half moves to the nearest place where a batch can
  stop when it would end at a layer that lands only with one above it. When those to blame
  land only together, their top one is held.
- **A refused stack.** When GitHub refuses the merge for the branches themselves (a layer
  that must be rebased, or a conflict), the driver comments on the layer GitHub named, or on
  the top one, and holds it until its head changes. The layers below land in a later batch.
  The fix is `gh stack rebase`, then `gh stack push`. The usual cause is a merge of `main`
  into a layer that resolved a conflict; a merge commit without one is accepted.

A pull request based on another branch and not linked into a stack never enters a batch,
nor does a stack based on a branch other than `main`; each pass logs them.
`gh stack link` links pull requests.

GitHub refuses the ordinary merge of any pull request in a stack, including the last one
left. To merge by hand, use `gh stack merge`.

### The Linux tests

The full Linux tests run once per batch. buck2.yml splits them into up to six jobs side by
side (`Buck2: tests <n>`; "The Linux test jobs" in `buck2/README.md`), and its `Test` job
passes when all of those have. When the tests are skipped, those jobs and `Test` are too:

| Where | `Test` |
| --- | --- |
| a pull request | skipped, unless it is labelled `ci:full` (read when the run starts: after labelling, push again or re-run all jobs). Its other jobs run as before, and its crew runs the tests of the packages it changed |
| a push to `staging` | builds and tests what the batch changes. It compares with the `main` commit in the batch's own `Staging-Batch:` trailer, not with the previous push, which may be a batch that failed. No other job runs there |
| a push to `main` | skipped when the tree is identical to a batch whose `Test` passed, or when the next push cancels its select job; otherwise runs, against the last commit of `main` whose select job finished |

`buck2/linux_test.py` makes these decisions in the workflow's select job, and runs
`Test` whenever it cannot answer. GitHub counts a skipped job as a passing required
check, so `Test` stays in `main`'s ruleset. GitHub also skips a job when one it needs
failed, with the same `skipped` conclusion, so a skip on purpose leaves a notice titled
"Test skipped on purpose" on the select job's check run. The driver takes a skipped
`Test` as green only with that notice; a `Test` that has no check run yet has not
started.

**Main runs once per batch, on its last commit.** GitHub squashes a batch's pull requests onto
`main` one push at a time (the layers of a stack together in one push), and only the last push
has the batch's tree. They land seconds apart, and each push cancels the select job of the one
before it, so the Linux tests, Clippy, the macOS and Windows jobs and the action cache run for the
last alone (Format and the generated-files check are short and always run). A run that is past
its select job goes on: batches land more often than the macOS jobs finish. The last commit
compares with the newest one whose select job finished, so it covers the cancelled ones. If the
forge refuses a batch's last merge, the merge before it is `main`'s newest commit and has a tree
nobody tested. Nothing cancels its run, and it runs everything.

The driver merges, so merge nothing by hand past it: a hand merge gives `main` a tree
no batch has, which then runs the tests and makes the batch in flight miss.

**When tests fail**, the report of each job they ran in (the artifact
`linux-test-report-<n>-<attempt>`) names each failed target, the cases its output names,
and the batch's pull requests that can affect it (`buck2/affected_tests.py` over what each
one changed). The driver reads every job's report. Then:

1. The driver reruns the failed jobs once, on the same commit. Each tests only what failed
   in it; a job that passed is not run again.
2. Tests that pass on the rerun do not stop the batch. Each is recorded on an open
   issue titled `Unreliable test: <target>`, opened if there is none, with the batch and
   the run. One that cannot be written now is written by a later pass
   (`unreliable.json`).
3. Tests that fail again hold the pull requests that can affect them. If it is one, that
   one is the suspect, and the next batch is the rest. If it is several, the next batch
   narrows to the first half of them, with those that cannot be to blame.
4. If none can, the next pass tests `main` alone, on only those targets (a commit on
   `staging` whose trailer lists them as `targets`; it is not tried on the hosts). If
   `main` fails too, no pull request is held; the decision and the `ntfy` post say what
   `main` fails, and the same batch is not tried again until it or `main` changes. If
   `main` passes, the batch is split.

A pull request can be able to affect a test that `main` fails anyway. So once no other
pull request is waiting, the driver also tests a suspect's targets on `main` alone, and
lets the suspect go if they fail there.

A target that failed to build is treated the same way, except that its rerun is of the
whole of its job, since no test ran. A run that ends without naming a target (a lost runner, a
timeout) is rerun once; the second time, the failure is the whole batch's. If the tests
have not finished after `tests.minutes` (300), the commit stays untested and the next
pass waits for the same run, without repeating a finished trial (`trial.json`).

### Promotion

With `"promote": true` a batch that passed its trial and its tests promotes itself: each
of its pull requests is squash-merged into `main`, in batch order, naming the head
the batch tested (`gh pr merge --squash --match-head-commit`), so the forge refuses a
head that moved as well. A pull request is skipped, with a comment saying why, if it
is no longer open, is a draft, has a new head, its review has blocking findings, or its checks are no longer green;
the rest still merge.

A failing batch merges nothing. Failed tests hold the pull requests that can affect
them, [as above](#the-linux-tests). A failed trial names nobody, so it holds all the
batch's pull requests:

- with more than one, the next batch is narrowed to the first half of them; if
  that passes it promotes, and the rest come back in the batch after; if it fails,
  it narrows again; if none of them can be tested any more (all closed, back in
  draft, no longer green), the same pass drops the narrowing and batches everything
  that is ready;
- a failing batch of one names that pull request the suspect: it gets a comment
  and stays out of batches until its head changes;
- a failing batch of none is `main` itself failing.

Holds live in `holds.json` beside `batches.jsonl`. Each promotion and each hold
adds an entry to `batches.jsonl` and a dated line to the `decisions` file.

The promotion was rehearsed against a fake forge first: `"forge": {"kind":
"forgejo", ...}` (see `drive --help`) reads, merges and comments on a fake forge's
pull requests, whose heads are commits of the GitHub repository, while the batches
are pushed to a branch of their own. That branch starts at `staging`'s tip, so each
host's installer finds the rehearsal's commits descend from the one it runs; one
started at `main` is refused as a rollback.

### Rehearsing the driver

`scripts/tests/staging_rehearsal.py` runs the driver in a scratch directory, with a real
`flotilla-fake-forge` and a real Buck over a small repository. It runs buck2.yml's own
select, build and test steps in place of GitHub Actions, and stand-ins for the lane
hosts. It shows what the lane does for a batch that passes, one with a real failure, one
with a test that fails once, and one on a broken `main`:

```sh
scripts/build-binaries.sh flotilla-fake-forge
FAKE_FORGE="$PWD/target/debug/flotilla-fake-forge" python3 -m scripts.tests.staging_rehearsal
buck2 test //flotilla:staging-lane-rehearsal     # the same, asserted, with the driver's other cases
```

### Changing the driver and the workflow together

The driver runs from its installed copy, not from `main`. An installed driver from
before #5207 takes any skipped `Test` as green and does not wait for the tests on
`staging`; a newer one waits for a run that a workflow from before #5207 never starts.
So stop the lane across the change:

```sh
systemctl --user disable --now staging-lane-driver.timer
# A pass still running can merge: wait for it. Afterwards the unit is "inactive", or "failed".
while [ "$(systemctl --user is-active staging-lane-driver.service)" = activating ]; do sleep 30; done
# merge the pull request (or its revert), then from a checkout of the new main:
scripts/staging-lane/setup-driver --config ~/.config/flotilla/staging-lane-driver.json \
  --tested "$(git ls-remote https://github.com/flotilla-org/flotilla.git refs/heads/staging | cut -f1)"
```

`--tested` passes over the last commit on `staging`. If the old driver could not publish it,
it is still untested, and the new one would wait on every pass for a run that never starts.
Its pull requests go into the next batch. The lane hosts need no step of their own:
`publish` brings them the scripts of the installed copy.

The driver runs on the build host rather than on a lab runner because that host
already has what each step needs: the build toolchain and a warm target directory,
the channel deploy key, and a GitHub login to push `staging`. A runner would need
each of those as a new credential, and `staging` mirrored into the lab.

```sh
# on the build host, from a checkout of main
scripts/staging-lane/setup-driver --config ~/.config/flotilla/staging-lane-driver.json \
  --tested "$(git ls-remote https://github.com/flotilla-org/flotilla.git refs/heads/staging | cut -f1)"
journalctl --user -u staging-lane-driver -f                     # each pass
tail -n 3 ~/.local/state/staging-lane-driver/batches.jsonl     # each batch's result
systemctl --user disable --now staging-lane-driver.timer        # stop it
```

The driver publishes to the Forgejo channel with `upload.via` "pull": raclette's
uploader brings the generation from b3's relay to `lab-staging`, and each host runs
`setup-host --package-owner lab-staging`. A local channel remains for when the
package store is out of reach: `publish`'s configuration says `"channel": {"mode":
"local", "source_dir": "~/staging-lane/source"}`, and each host runs `setup-host
--source-dir /home/flotilla/staging-lane/source` (then restarts its follower).

## The shared fake forge

`flotilla-fake-forge` runs on udder as a user service, from
`scripts/rehearsal/install-fake-forge.sh --user`. It serves plain HTTP on
127.0.0.1:3443 behind udder's Caddy, which holds the `*.lab.flotilla.work`
certificate and routes `fake-forge.lab.flotilla.work` there, so no lane host needs a
CA. It keeps its state in `~/.local/state/flotilla-fake-forge/state.json`, so a
restart continues numbering pull requests; moving that file aside starts the forge
empty, which needs a fresh lane store too, since pull request numbers would repeat.
Each lane host's `daemon.toml`
points the dummy forge (`https://forge.dummy.invalid`) at it through
`[dummy_fleet.shared_forge]` and a `forge_overrides` binding, with the fake's token
in `~/.config/flotilla/fake-forge-tokens/dummy`:

```sh
setup-host --name staging-b3 --peer b5 --seed --package-owner lab-staging \
  --shared-forge https://fake-forge.lab.flotilla.work/dummy \
  --shared-forge-token /home/flotilla/.config/flotilla/fake-forge-tokens/dummy
setup-host --name staging-b5 --peer b3 --package-owner lab-staging \
  --shared-forge https://fake-forge.lab.flotilla.work/dummy \
  --shared-forge-token /home/flotilla/.config/flotilla/fake-forge-tokens/dummy
```

Udder's Caddy serves `fake-forge.lab.flotilla.work` from a site file
(`/etc/caddy/lab-sites/fake-forge.caddy`, lab network only), so the route survives
a reload.

## Moving the hosts from fleet `lab` to `staging`

Once (#5278). On 2026-12-21 `fleet-install` named b3 and b5 `lab`, and the lane's catalog was
seeded under that name. The lane is a fleet of its own (#4980), and its scripts refuse a host of
any other, so `publish` would fail on both hosts until they move. `fleet-install` no longer names
a host's fleet.

The name is in two places. `daemon.toml` holds each host's. The seed host's store holds the
fleet's, in the FleetDesignation, and b5 holds a replica of it. A host refuses to store a
designation of another fleet than its own, so the files move first, on both hosts, and the
record after. Between the two restarts the hosts refuse each other ("hosts of different fleets do
not federate"); they link again once both are `staging`.

Run it from a checkout of `main` on a machine with ssh to udder, b3 and b5. Stop at a step that
does not show what it should.

**1. Pause the lane.** The timer first, then wait for a pass that is already running:

```sh
ssh udder 'systemctl --user stop staging-lane-driver.timer
  while [ "$(systemctl --user show -p ActiveState --value staging-lane-driver.service)" = activating ]; do sleep 10; done
  systemctl --user is-active staging-lane-driver.timer'       # inactive
```

Leave `setup-driver` for step 6: it starts the timer, and these scripts fail to publish to a host
that is still `lab`.

**2. Copy the scripts, and read what is waiting.**

```sh
for h in b3 b5; do
  git archive HEAD:flotilla scripts ci/fleet-candidates/generation_validation.py | ssh $h 'mkdir -p ~/move-5278 && tar -C ~/move-5278 -xf -'
  ssh $h '~/.local/bin/flotilla convoy list; ~/.local/bin/flotilla message inbox'
done
```

No convoy may be running. Read the messages, and acknowledge each on the host it names after `at`:
`flotilla message acknowledge <message>`. One left pending is addressed to
`fleet:lab/role:operator`, which nobody reads after step 5: `message inbox` stops listing it and
it can no longer be acknowledged. Its home drops it as undeliverable once the daemon has run a day
without a restart, and tells the new operator inbox that it did. Messages to a crew are addressed
by project and convoy, and are still delivered.

**3. Write each host's files as `staging`.** Setup refuses the files of a `lab` host, so they go
aside first. Nothing restarts yet, except that drydockd reads its configuration again. On b3:

```sh
cd ~ && mkdir move-5278/old
mv .config/flotilla/daemon.toml .config/flotilla/fleet-follow.json .config/drydock/drydock.toml \
  .config/systemd/user/fleet-follow.service.d/staging-lane.conf move-5278/old/
move-5278/scripts/staging-lane/setup-host --name staging-b3 --peer b5 --seed --package-owner lab-staging \
  --shared-forge https://fake-forge.lab.flotilla.work/dummy \
  --shared-forge-token ~/.config/flotilla/fake-forge-tokens/dummy
python3 - <<'PY'
import tomllib
from pathlib import Path
for new in (".config/flotilla/daemon.toml", ".config/drydock/drydock.toml"):
    old = tomllib.loads(Path("move-5278/old", Path(new).name).read_text())
    now = tomllib.loads(Path(new).read_text())
    print(new, {key: (old.get(key), now.get(key)) for key in {*old, *now} if old.get(key) != now.get(key)})
PY
~/.local/opt/flotilla-fleet/current/bin/flotillad --check-config && echo accepted
```

On b5 the same, with `--name staging-b5 --peer b3` and without `--seed`. Each shows
`daemon.toml {'fleet': ('lab', 'staging')}`, `drydock.toml {}` and `accepted`.

**4. Restart both daemons,** once both hosts show that:

```sh
for h in b3 b5; do ssh $h 'systemctl --user restart flotillad.service'; done
```

**5. Rename the stored fleet, on b3 alone.** b3 is the record's home, and b5 gets it by
replication. Applied before step 4 it is refused, naming both fleets.

```sh
cd ~ && python3 -c '
import json, subprocess
def rows(table):
    out = subprocess.run([".local/bin/flotilla", "--json", "table", table], check=True, capture_output=True, text=True).stdout
    return [row for row in json.loads(out) if row["resource.name"] == "fleet"]
held, = rows("fleet_designation")
if held["image_cache_repository"] or rows("fleet_designation_people"):
    raise SystemExit("the designation has an image cache or people: write it out by hand")
spec = {"fleet": "staging", "project": held["project"], "homes": [row["value"] for row in rows("fleet_designation_homes")]}
print(json.dumps({"apiVersion": "flotilla.work/v1", "kind": "FleetDesignation", "metadata": {"name": "fleet"}, "spec": spec}))
' >move-5278/designation.json && ~/.local/bin/flotilla manifest apply --file move-5278/designation.json
```

Then run this checkout's scenario on both. It fails while the stored name differs from
`daemon.toml`'s, on the replica as on the original:

```sh
for h in b3 b5; do ssh $h '~/move-5278/scripts/staging-lane/scenario'; done      # seed: ... fleet staging; PASSED
```

**6. Update the driver, which starts the timer again.** Only now, on udder, from the same checkout:

```sh
scripts/staging-lane/setup-driver --config ~/.config/flotilla/staging-lane-driver.json
```

Its next batch refreshes `~/staging-lane/bin` on both hosts. When it has passed, remove
`~/move-5278` from both.

**To go back** before step 6, on both hosts, then on b3 apply the designation again with `lab` for
`staging`, and start the timer on udder (`systemctl --user start staging-lane-driver.timer`):

```sh
cd ~ && rm -f .config/systemd/user/fleet-follow.service.d/setup-fleet-host.conf .config/flotilla/setup-fleet-host.json
mv move-5278/old/daemon.toml move-5278/old/fleet-follow.json .config/flotilla/
mv move-5278/old/drydock.toml .config/drydock/
mv move-5278/old/staging-lane.conf .config/systemd/user/fleet-follow.service.d/
systemctl --user daemon-reload && systemctl --user reload drydockd.service && systemctl --user restart flotillad.service
```

## The scenario

`scenario` drives only the installed `flotilla` CLI, here and on the peer over
ssh, except that it watches tables on this daemon's socket and, over `flotilla
daemon-bridge`, on the peer's. It does not poll: it waits with `flotilla wait` or a
table's watch. Each step has a deadline (the whole run defaults to 15 minutes):

1. the daemon answers and names its local Host, and drydockd answers on its socket: a
   vessel is launched through drydockd's API with a `docker_engine` instance's launch
   defaults, then destroyed (the result records its id and provider). A lane host without
   drydockd fails here;
2. the seed host (b3) applies the dummy catalog once (the `fleet` Project, the
   FleetDesignation listing both hosts' Tender instances as homes, the dummy forge
   and repository, the workflows); each host applies the
   catalog's plain FulfilmentKind as `dummy-crews-<host>`. The FleetDesignation each
   host holds must name the fleet its `daemon.toml` does, and list homes;
3. the peer's Host is replicated here, and this one there;
4. a `dummy-coder` convoy is dispatched on `fleet` onto this host's crews;
5. its crew opens a pull request on the shared forge, the pull request merges, and
   the convoy reaches phase `Landed` with disposition `merged` and a kept `pr`
   promise. The seed host, the Forge's home, observes that change request merged,
   and the pull request on the shared forge is this launch's own branch;
6. the peer holds a replica of the convoy, `Landed`.

Each run writes `~/staging-lane/results/<time>-<host>.json`.

Without a shared forge each daemon's dummy forge is its own and only the Forge's
home observes its own, so a crew elsewhere opens its change request where nobody
observes it: `setup-host --crews-on <seed host>` then runs every crew on the seed
host.

## Seeing the lane's state

```sh
ssh b3 'fleet-install status; tail -n 20 ~/.local/opt/flotilla-fleet/follow-status.log'
ssh b3 'ls -t ~/staging-lane/results | head -n 3'          # newest scenario results
ssh b3 'cat ~/.config/flotilla/fleet-components.log'       # what each install shared, restarted, skipped
ssh b3 'systemctl --user status fleet-follow.service flotillad.service tender.service'
```

## Stopping it

Pause following on a host with the hold file (`touch
~/.config/flotilla/fleet-follow.hold`), or stop it entirely:

```sh
ssh b3 'systemctl --user disable --now fleet-follow.service flotillad.service tender.service'
ssh udder 'systemctl --user disable --now flotilla-fake-forge.service'
```

Run the scenario by hand with `ssh b3 '~/staging-lane/bin/scenario'`.

## Mixed builds and rollback

The lane can hold one host on an older generation: disable its follower
(`systemctl --user disable --now fleet-follow.service`), since an installer older
than `after_install` refuses the follow configuration, then install the generation
by name with its own installer (`fleet-install --rollback --reason WHY
<generation>`, from the package store). To rejoin, install the channel with a
current installer (`~/staging-lane/bin/installer/fleet-install channel staging`),
then `systemctl --user enable --now fleet-follow.service`. A rollback runs over the
store the newer build wrote; run the scenario after it on both hosts.
