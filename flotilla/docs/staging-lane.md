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
| `publish` | a machine that reaches every step's host (below) | refreshes the lane's scripts, uploads the generation to the package store, then commits `channels/staging.json` |
| `upload-generation` | (run by `publish` where the package write token is) | fetches the generation from the relay host, checks it against its `generation.json`, and uploads it |
| `setup-host` | each lane host, once | writes `daemon.toml` (a `[dummy_fleet]` and its shared forge, no real credential), `fleet-follow.json` (`after_install`) and `~/staging-lane/lane.json` |
| `scenario` | each lane host | the health check, below |
| `after-install` | (the follower's `after_install`) | waits (up to 10 minutes, following the peer's follower journal) for the peer to report the same generation installed, since one channel commit wakes both hosts, then runs `scenario` for it |

## How a generation reaches the lane

A generation is built the way the lab builds a fleet candidate: in the lab runner's
pinned Debian 12 image, with the packages, toolchains and `build-candidate.sh` of
the commit's own workflow. It therefore links against the glibc its platform names,
and the same commit built on the build host and in the lab gives the same binaries:
`build-candidate.sh` rewrites the paths a build embeds (the Cargo home, the sources
and the target directory) to fixed names.

```sh
# on the build host (feta), with Docker: a work directory under /srv/scratch, kept between builds
scripts/staging-lane/build-generation --commit "$(git rev-parse origin/staging)" --work /srv/scratch/<dir>/w
# from a machine with ssh to the build host, the lane hosts and the uploader
scripts/staging-lane/publish --config ~/.config/flotilla/staging-lane-publish.json --generation <name>
```

`publish` reads where each step runs from its configuration (the format is in the
script's help):

1. it refreshes `~/staging-lane/bin` on each lane host from the checkout it runs in,
   and copies the generation's `dummy-fleet-catalog` to `~/staging-lane/catalog/<generation>/`;
2. it copies the generation from the build host to the relay host (`upload.relay`,
   b3), into `~/staging-lane/upload/`;
3. it runs `upload-generation` where the package write token is (`upload.via`). The
   lab's only such token is raclette's promotion token, so today that is raclette,
   reached with `qm guest exec` on silo: it pulls the generation from b3 with its own
   key, which b3 accepts only for a read-only rsync of `~/staging-lane/upload`, and
   uploads it to `lab/flotilla-fleet`. With a lane token of its own (for example for a
   `lab/flotilla-staging` package), `upload.via` becomes `ssh` or `local` and the
   package owner and name change in the configuration; each host's follower then
   needs `FLEET_INSTALL_OWNER` and `FLEET_INSTALL_PACKAGE` to match;
4. it commits `channels/staging.json`, one sequence above both the channel's and the
   highest any lane host has acted on, from the channel host (feta, whose
   `fleet-channel-deploy-key` pushes to `lab/fleet-channels`). It refuses any other
   channel, and refuses to push a commit that touches any other path.

The push's webhook posts to ntfy's `fleet-channels` topic. That wakes every
follower: the lane's install the new generation through `fleet-install`
(components unchanged since the current release are shared, and an unchanged Tender
is left running), then run the scenario; fleet hosts read their own channel again
and find nothing new.

## The shared fake forge

`flotilla-fake-forge` runs on udder as a user service, from
`scripts/rehearsal/install-fake-forge.sh --user`. It serves plain HTTP on
127.0.0.1:3443 behind udder's Caddy, which holds the `*.lab.flotilla.work`
certificate and routes `fake-forge.lab.flotilla.work` there, so no lane host needs a
CA. Its state is in memory: a restart starts numbering pull requests again from 1,
so restart it only with a fresh lane store (below). Each lane host's `daemon.toml`
points the dummy forge (`https://forge.dummy.invalid`) at it through
`[dummy_fleet.shared_forge]` and a `forge_overrides` binding, with the fake's token
in `~/.config/flotilla/fake-forge-tokens/dummy`:

```sh
setup-host --name staging-b3 --peer b5 --seed \
  --shared-forge https://fake-forge.lab.flotilla.work/dummy \
  --shared-forge-token /home/flotilla/.config/flotilla/fake-forge-tokens/dummy
```

## The scenario

`scenario` drives only the installed `flotilla` CLI, here and on the peer over
ssh. It does not poll: it waits with `flotilla wait`, or lists a kind and watches
it. Each step has a deadline (the whole run defaults to 15 minutes):

1. the daemon answers and names its local Host;
2. the peer's Host is replicated here, and this one there;
3. the seed host (b3) applies the dummy catalog once (the `fleet` Project, the
   dummy forge and repository, the workflows; not its standing governor); each
   host applies the catalog's plain FulfilmentKind as `dummy-crews-<host>`;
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
