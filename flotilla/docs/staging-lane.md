# Staging lane

Two rehearsal hosts (b3 and b5, user `flotilla`) follow a `staging` channel built
from the `staging` branch of flotilla-org/flotilla, the way fleet hosts follow
theirs. After each install the lane runs an outside-in scenario on a dummy
fleet; its pass or fail is the lane's health signal. The scripts are in
`scripts/staging-lane/`.

| Script | Runs on | Does |
| --- | --- | --- |
| `build-generation` | the build host | builds a Linux candidate from one commit with that commit's `build-candidate.sh`, builds its `dummy-fleet-catalog`, and stages the generation |
| `stage-generation` | (called by `build-generation`) | writes the generation's `generation.json` with `lab-fleet-promote`'s own manifest builder, without Forgejo |
| `publish` | anywhere with ssh to the lane | copies a staged generation and the lane's scripts to each host, then moves their `staging` channel file |
| `setup-host` | each lane host, once | writes `daemon.toml` (a `[dummy_fleet]`, no credentials), `fleet-follow.json` (`source_dir`, `after_install`) and `~/staging-lane/lane.json` |
| `scenario` | each lane host | the health check, below |
| `after-install` | (the follower's `after_install`) | runs `scenario` for the generation just installed |

## How a generation reaches the lane

```sh
# on the build host (feta): a work directory under /srv/scratch, kept between builds
scripts/staging-lane/build-generation --commit "$(git rev-parse origin/staging)" \
  --work /srv/scratch/<dir>/w --path-prefix <corepack bin>:<zig 0.16 dir>
# from a checkout that can ssh to the build host's work directory and the lane
scripts/staging-lane/publish --packages <work>/packages --generation <name> --hosts "b3 b5"
```

The lane follows with no tokens: `source_dir` is `~/staging-lane/source`, which
holds `channels/staging.json` and `packages/<generation>/`. `publish` writes the
channel one sequence above the highest any host holds, atomically, then wakes each
host's `fleet-follow.service` with SIGUSR1. The follower installs the generation through
`fleet-install` (components unchanged since the current release are shared and
an unchanged Tender is left running), then runs the scenario.

## The scenario

`scenario` drives only the installed `flotilla` CLI, here and on the peer over
ssh. It does not poll: it waits with `flotilla wait`, or lists a kind and watches
from the list's cursor. Each step has a deadline (the whole run defaults to 15
minutes):

1. the daemon answers and names its local Host;
2. the peer's Host is replicated here, and this one there;
3. the seed host (b3) applies the dummy catalog once (the `fleet` Project, the
   dummy forge and repository, the workflows; not its standing governor), and
   every host applies a `dummy-crews-<host>` FulfilmentKind placing on itself;
4. a `dummy-coder` convoy is dispatched on `fleet` onto that kind;
5. its crew opens a change request on the dummy forge, the change request
   merges, and the convoy reaches phase `Landed`;
6. the peer holds a replica of the convoy, `Landed`.

Each run writes `~/staging-lane/results/<time>-<host>.json`.

## Seeing the lane's state

```sh
ssh b3 'fleet-install status; tail -n 20 ~/.local/opt/flotilla-fleet/follow-status.log'
ssh b3 'ls -t ~/staging-lane/results | head -n 3'          # newest scenario results
ssh b3 'cat ~/.config/flotilla/fleet-components.log'       # what each install shared, restarted, skipped
ssh b3 'cat ~/staging-lane/source/channels/staging.json'
ssh b3 'systemctl --user status fleet-follow.service flotillad.service tender.service'
```

## Stopping it

Pause following on a host with the hold file (`touch
~/.config/flotilla/fleet-follow.hold`), or stop it entirely:

```sh
ssh b3 'systemctl --user disable --now fleet-follow.service flotillad.service tender.service'
```

Run the scenario by hand with `ssh b3 '~/staging-lane/bin/scenario'`.

## Mixed builds and rollback

The lane can hold one host on an older generation: install it by name with that
generation's own installer (`fleet-install --from ~/staging-lane/source/packages
<generation>`) and leave its follower stopped, since an installer older than
`source_dir` refuses the follow configuration. Roll a host back with
`fleet-install --rollback --reason WHY` or a named install of the older
generation, over the store the newer build wrote; then run the scenario.
