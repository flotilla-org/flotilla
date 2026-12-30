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

## The engine that builds images

flotillad builds and pulls crews' images on the Docker engine this account's own `docker`
commands reach, rootless or not: the one `DOCKER_HOST` or `DOCKER_CONTEXT` names in
flotillad's environment, else the account's current context, which `docker context use`
sets. There is no setting of flotilla's for it. `docker context inspect`, run as
flotillad's user, says which it is. It is read when flotillad finds Docker, so restart
flotillad after changing it.

A build runs with a private Docker configuration that holds only its registry login, and is
given the engine's endpoint. The TLS certificates of a context are not in it, so where the
context holds some, images are not built here, though crews run there as before.

flotillad keeps one Buildx builder of its own. One made on another engine is removed and made
again, without its build cache. Its container on the former engine stays if that engine does
not answer. A build that no engine answers says which endpoint it tried and what chose it.

## Removing an agent from a host

A host is held to the agent adapters it has had. When one is missing, `flotilla host list` shows
the host degraded and names it, and no crew is placed to run directly on the host. Crews in
images bring their own agents, and are placed as before.

```sh
flotilla host <name> refresh            # after installing the agent again
flotilla host <name> accept-adapters    # after removing it on purpose
```

flotillad notices a removal when it starts: restart it after removing the agent, and then accept.
`accept-adapters` holds the host to the adapters it has now, and prints those it dropped. An
adapter whose program has not answered counts as missing.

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
