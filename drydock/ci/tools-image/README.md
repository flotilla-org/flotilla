# Vessel tools image

The tools image is drydock's agent and the Firecracker guest's static init, built for linux/amd64 and linux/arm64 as one
OCI index. Its final stage is scratch: only `/opt/drydock/drydock-agent` and `/opt/drydock/drydock-init`, with no
base OS, entrypoint, command, container init, cleat or Flotilla CLI. Buck2 builds both for
`*-unknown-linux-musl`, statically linked, so neither needs the image's C library (Alpine
runs them). The Dockerfile only copies them.

## Build and release

Locally, on Linux, with Python 3.11+ and Docker Buildx, for the host's architecture:

```sh
python3 ci/tools_image.py --revision HEAD
# target/tools-image/tools.oci.tar is a local OCI archive.
```

Production images are produced by CI from a merged revision. The script archives
that exact revision and builds there, not in the working tree. Publish
refuses revisions not reachable from the fetched origin/main.

### An image is named by its inputs

`python3 ci/tools_inputs.py --head HEAD --key` prints a key for what the image is
built from at a commit: the contents of the agent's and the init's workspace
crates, the lockfile, the toolchain pin and the image build files. Markdown never
counts. Once an image has passed every check, the publish job tags it
`inputs-<key>`.

CI builds only when no image has the commit's key, so a merge that leaves the
inputs alone reuses the image that exists, a revert finds its old one, and a
failed publish is tried again by the next push. Runs on main go one at a time;
of several pushes waiting, GitHub runs only the last. Run the workflow by hand
(`workflow_dispatch`) to build again anyway, for example for a newer
runner image. The tag then moves to the new image; nothing already released changes,
because a release records the digest.

### A fleet release takes its agent from this image

A fleet candidate built from a commit on main finds the image by its key, pulls it
without a login, ships the agent it holds and records its address in the release.
A new vessel then starts with the agent its host expects. No pull request is
needed. See "The agent and the tools image" in
[the fleet candidates README](../../../flotilla/ci/fleet-candidates/README.md).

CI builds each platform on a runner of that architecture (`ubuntu-24.04` and
`ubuntu-24.04-arm`), so nothing is compiled or tested under emulation. Each
publishes its platform image by digest and runs the stock-Ubuntu check on its own
CPU; a final job combines the two into the index:

```sh
# on each native runner
python3 ci/tools_image.py --revision "$GITHUB_SHA" --publish --platform linux/arm64 \
  --registry "${DRYDOCK_TOOLS_REGISTRY:-ghcr.io/flotilla-org}"
python3 ci/test_tools_runtime.py --arch arm64 "$(cat target/tools-image/platform-arm64.txt)"
# then once, with both platform images
python3 ci/tools_image.py --revision "$GITHUB_SHA" --publish \
  --assemble "$AMD64_IMAGE" "$ARM64_IMAGE"
DRYDOCK_TOOLS_IMAGE="$(cat target/tools-image/tools-image.txt)" \
  scripts/build-binaries.sh --release drydock drydockd drydock-host
```

A platform image (`platform-<arch>.txt`) is only an input to `--assemble`, never
a tools pin. Assembly checks the index lists exactly both platforms and reads its
digest from the registry's bytes.

`--registry` is configuration, with default `ghcr.io/flotilla-org`. Publishing
uses Buildx's push-by-digest output for each platform image; assembly tags the
index `rev-<commit>` while reading its digest back, then creates a
`rev-<commit>-<index-sha256>` retention tag for that same index. Including the index hash also retains earlier images if a
revision is rebuilt against an updated builder image. **Never delete an image from this package.** A fleet release, one a host may roll
back to, or an address once checked in can name any of them, and an image is about
12 MB for both platforms. The platform images have no tag of their own, so a clean-up
of "untagged" versions breaks the indexes that list them. No mutable tag is used for tools selection.
If tagging fails after the digest push, rerunning the same command is safe:
metadata is emitted only after the retention tag succeeds. With unchanged builder
inputs it reuses the same content-addressed index and tag. If the builder changed,
a new index gets its own retention tag; prior release pins remain retained. An
untagged index from a failed attempt has no emitted release metadata and can be
cleaned up. Retrying does not guarantee byte-identical builds from a mutable
builder image tag.

`tools-image.txt` contains the canonical registry/name@sha256 index reference;
`revision.txt` records the source. Archive these beside the resulting drydock
binaries.

The image holds the agent as it runs, without symbols. The same build also makes the agent as hosts
send it, packed ([`rigging-packed`](../../../rigging/crates/rigging-packed/README.md)), and its symbols.
Both are published as one more image, `agent-<sha256 of the agent>`, which is never run: a fleet
candidate takes them from there, and so can anyone with a crash to read
([how](../../crates/drydock-agent/README.md#reading-a-crash)). `ci/test_packed_agent.py` runs the packed
agent in minimal containers on both architectures, on pull requests too.

The publish job also puts each platform's packed agent into the release artifact as
`drydock-agent-linux-amd64` and `drydock-agent-linux-arm64`, beside `drydockd`, with their symbols. A host upgrades an older vessel
agent to the build for the platform recorded when the vessel was prepared, so it
needs one per guest platform; each unpacks to the agent in this release's tools index, byte for byte. The operator must configure registry visibility to public. CI must
verify an anonymous pull with an empty Docker credential configuration before
acceptance; the image's existence does not imply public visibility.

## Checked-in pin and first publication

[`crates/drydock/tools-image.txt`](../../crates/drydock/tools-image.txt) holds the
published registry/name@sha256 reference. Every drydock build reads this file
relative to the crate manifest, including `cargo install` and a Git dependency
built in another workspace. A build-time `DRYDOCK_TOOLS_IMAGE` overrides the pin;
runtime environment cannot replace the compiled selection. An installed fleet
release's flotillad asks for the image its release names instead. It uses the pin
when the release names none, and, with a warning in its log, when it can't read
what the release names. `drydockd`'s own launch API (`drydock launch`) always uses
the pin. The crate includes the file so consumers need no CI release metadata.

Before the first publish the file contains the explicit sentinel `unpublished`.
Builds still work, but prepare/launch explain that the tools image has not been
published yet: run the operator publish workflow and check in the address it names, or
compile with an override naming an already published image. Empty/malformed pins
and explicitly empty/malformed overrides fail compilation. They never silently
fall back to a different image.

The pin need not match the host build exactly. It selects the bootstrap agent;
a host connects with `drydock_agent::Client::connect_current`, supplying the vessel's prepared platform, its
current agent build for that platform and a factory for fresh connections to
the agent socket. A
fingerprint mismatch at hello triggers push plus re-exec, followed by reconnect
and verification of the new hello. The host pushes configuration only afterwards.
Raw `Client::connect` is for tooling that explicitly manages this upgrade flow;
its generation-specific methods remain gated until fingerprints match.

The pin is for builds outside a release, such as a developer's own, and for a
candidate that builds its own agent. Change it only when an agent that old can no
longer be upgraded by the current host. The publish job's summary names the new
address and the command that checks it in: run it and open a pull request changing
only `drydock/crates/drydock/tools-image.txt`. A pin-only merge is excluded from
the publication trigger, since it changes nothing the image holds.

**The first GHCR push creates a private package. The anonymous pull check fails
until the operator makes the package public, once.** Then rerun the publication
job to finish acceptance. Never merge a pin that points to a
private/unverified image. Other registries likewise need public pull visibility.

## Module prepare and start contract

`PrepareRequest.tools_digest` is the immutable bootstrap tools reference selected
by this build's checked-in pin (or build-time override), including registry
location and index digest. The agent it carries is only a cache: it may be
older than the host, which upgrades it to its own build after hello as
described above, rather than refusing the vessel for a fingerprint mismatch. Resolve the index
for the guest architecture. The prepared form is the selected base plus the
tools layer, added where the image route the module declares says: built at
the provider, or appended to the base manifest by the host. Record the prepared form at the provider. Leave the base's entrypoint,
command and init unchanged. On `BootstrapRoute::Upload` nothing is baked: the
prepared form is the base alone, and a module with the files port (`GuestFiles`)
has drydockd put its own agent build at `/opt/drydock/drydock-agent` and
start it with `--supervise --socket /run/drydock/agent.sock` through exec,
after provision and after resume. A re-adopted or resumed vessel that already
holds an agent keeps it. A module on Upload without the files port
places and starts its own (`local` does).

Each module decides its key from the image digest, the platform and any
provider prepare-time constraints; Daytona adds size (#44). The tools digest is
not part of it: a prepared form made with an older tools image is reused, and
its agent upgraded at the first hello. Forms prepared before the frozen upgrade
path (#152) carry an agent that predates it, so modules mark the new key (Daytona
prefixes it with `frozen-agent`) and those images are prepared again, once. This
supersedes the older ADR 0070 Bootstrap wording that the pair alone keys every
prepared form.
Callers always prepare then provision; refuse a provision that does not match.

Start `/opt/drydock/drydock-agent` with **no arguments** through the provider's
own alongside-process mechanism. It serves plain HTTP on `/run/drydock/agent.sock`,
never runs as PID 1, and is ready only after hello.
Restart it after a crash and after each start/resume. Do not install anything in
the base's init. Keep `/opt/drydock` writable by the agent's identity: upgrade
creates `.upgrade`, `.prev`, and `.probation` beside the binary. Keep the previous
binary for rollback. The agent's fingerprint is the hash of the actual executable,
read through hello, distinct from the multi-arch tools index digest.

## Evidence

Container-free checks:

```sh
python3 -m unittest discover -s ci -p 'test_tools_*.py'
buck2 test //drydock:   # from the tree's root
```

Run the CLI tests again with a test-only published reference in the pin or a
`-c drydock.tools_image=<reference>` to cover prepare/launch. Before first publication
the default run covers the explicit unpublished refusal. Selection properties
cover pin fallback and override precedence; real-process tests prove hello from
an older pin upgrades automatically. Fixture references are test data, never a
release default.

`conformance::vessel_tools` runs a supplied module guest probe via exec. Its
argv receives a phase (`initial`, `crash`, or `resumed`) and a fresh challenge;
it must perform a new hello exchange and emit `ToolsEvidence` JSON
including layer file inventory, base/prepared entrypoint and command, actual
agent argv/PID/process incarnation, the fingerprint read from hello, and that
invocation's `challenge`. A cached response fails the challenge comparison. The
module's probe is responsible for truthfully measuring the guest, just as it is
for the filesystem/process evidence; echoing a nonce does not authenticate a
dishonest probe. Crash must kill the agent and await provider restart before returning. The suite calls
suspend/resume between the latter samples. Memory-preserving resume can keep the
process but must return a new hello. Callers own provision/destruction. Unsupported
or malformed probes fail; there is no silent success for a missing probe.

The reference-host test runs these checks with `drydock-fixture tools`, an
explicit **model**, because reference has no real guest. Real binary upgrade,
rollback and restart tests use an `opt/drydock` install layout. Neither substitutes
for the operator's stock-Ubuntu OCI test: `ci/test_tools_runtime.py` checks both
architectures, the tools filesystem, preservation of base image config, a
non-PID-1 no-argument agent, and its actual hello fingerprint. A separately built
probe is copied into the test container only, outside the prepared form.
