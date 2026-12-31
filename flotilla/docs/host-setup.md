# Setting up a fleet's host

`scripts/setup-fleet-host` writes the configuration of one Linux host of any fleet:
flotillad's, its follower's and drydockd's. It is the only writer of them; the staging
lane's `setup-host` calls it ([Staging lane](staging-lane.md)). It installs nothing, needs
no sudo, and can be run again at any time.

```sh
scripts/setup-fleet-host host.toml                  # describe the host in TOML
fleet-install channel <channel>                     # then the first install
```

The host serves only callers on its own machine until its fleet's charter lists it as a home:
see [Starting a fleet, and adding a home](configuration.md#starting-a-fleet-and-adding-a-home).

That charter is bound by the description's `[manifests]`, on the fleet's home alone. A private
GitHub repository needs no Git login there: see
[A private charter on a new fleet](configuration.md#a-private-charter-on-a-new-fleet).

The description's format, with every key, is in `scripts/setup-fleet-host --help`. A
required key that is missing is refused by name. Tokens and keys are given as paths of
files with mode 0600; the script never reads them.

`takes_crews = false` in the description closes the host to crews of its own, as a fleet's home
may be ([A host that takes no crews](configuration.md#a-host-that-takes-no-crews)).

A file it did not write, or wrote for another fleet, is refused by name and left alone,
unless it already says what is wanted. In a file it wrote, tables it does not manage
(`[[blob_stores]]`, `[drydock.provider.*]`; drydock's `[registries]`) stay, as does a
`[manifests]` that the description leaves out; comments do not. To see what it would write, or for a second fleet, set `XDG_CONFIG_HOME` to
another folder: the user's drydockd is reloaded only when its own configuration is the one
written. The script never drops a drydock instance: remove it from `drydock.toml` first,
once nothing runs on it.

After the first install, or a change to `[drydockd.publication]`, check the host:

```sh
scripts/setup-fleet-host host.toml --check          # writes nothing
```

It fails when a file is not as described, and when the running drydockd is not published
through Tender: a refused publication leaves this machine's crews working and every other
home without its drydockd. Leave `scope` out of `[drydockd.publication]` unless Tender's
`config.toml` has a `[[grant]]` for it. The scope is then this host's Tender instance's own,
which `--check` prints for the fleet's drydock kinds to name. A flotillad older than #5445
refuses a `daemon.toml` whose publication has no scope.

Metrics: flotillad sends none. `[metrics]` makes it serve `/metrics` on loopback, for a
scraper on the same host. `[tracing]` is where it sends traces.

## The memory drydock grants

drydockd refuses a provision that does not fit its machine's memory
([Machine memory](../../drydock/README.md#machine-memory)). The script prints, for each
instance, the figure and where it comes from:

| The engine | Held to |
| --- | --- |
| under a box (`box = "b3"`) | the box user's limit: the least of the machine's memory and the `MemoryMax` of the user's systemd slices there |
| on this host, without a box | the machine's whole memory, as the engine states it, whatever this user's slice allows |
| with `overcommit = true` | nothing |

So a drydockd that serves several boxes names each as a box, with its engine under it.
Name each machine once: the script refuses one named twice, since drydockd would hand out
its memory twice.

`slice` changes none of these figures. It bounds what the containers use together, and
needs `slice_memory_max`, because systemd runs a slice without a unit file with no limit.
For a rootless engine the script writes the unit for the engine's user, on the engine's
machine. For a rootful one it refuses unless root's unit exists with that limit.

## The check on each engine

An engine can state that it enforces limits and still start no container. So before
`drydock.toml` names it, the script runs a container of the instance's image with a memory
and a CPU limit, reads both inside it and removes it. A failure shows the engine's own
error. An image the engine lacks is pulled for it, without a credential, and stays there.
