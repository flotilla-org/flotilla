#!/usr/bin/env python3
"""Build the tools image from an exact revision; optionally publish by digest.

Buck2 builds the programs on this host, for this host's architecture, and the
image holds copies of them. So CI builds each platform on a runner of that
architecture (--platform), then combines the published platform images into one
index (--assemble). Requires Python 3.11+ and Docker Buildx. The output reference is build metadata for DRYDOCK_TOOLS_IMAGE,
never user launch config.
"""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import platform as host
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_REGISTRY = "ghcr.io/flotilla-org"
PLATFORMS = ["linux/amd64", "linux/arm64"]
HOST_PLATFORM = "linux/" + {"x86_64": "amd64", "aarch64": "arm64", "arm64": "arm64"}.get(host.machine(), host.machine())
# The static programs (drydock/targets.bzl).
PROGRAMS = ["drydock-agent", "drydock-init"]
# The same build of the agent as hosts send it, and its symbols, by the names they are published under.
SENT = {"drydock-agent": "drydock-agent-packed", "drydock-agent.symbols": "drydock-agent-static-symbols"}


def image_name(registry):
    # ':' in the registry component permits host:port. Buildx validates the
    # actual hostname/port syntax (this lexical check also accepts e.g. a:b).
    if not re.fullmatch(r"[a-z0-9][a-z0-9.:-]*(?:/[a-z0-9]+(?:[._-][a-z0-9]+)*)*", registry):
        raise ValueError("registry must be a lowercase registry[/namespace], without scheme or tag")
    return f"{registry}/drydock-tools"


def digest_reference(name, metadata):
    digest = metadata.get("containerimage.digest", "")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError("Buildx did not return an immutable sha256 image digest")
    return f"{name}@{digest}"


def platform_image(name, reference):
    # Only immutable images of this repository can enter the published index.
    digest = reference.removeprefix(f"{name}@")
    if digest == reference or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError(f"platform image must be {name}@sha256:<64 hex digits>: {reference}")
    return reference


def platform_file(platform):
    return "platform-" + platform.removeprefix("linux/") + ".txt"


def git_layout(root=ROOT):
    """The Git work tree root, and drydock's directory relative to it.

    The prefix is "" in drydock's own repository and "drydock/" in the merged
    tree.
    """
    top = subprocess.check_output(["git", "rev-parse", "--show-toplevel"], cwd=root, text=True).strip()
    prefix = subprocess.check_output(["git", "rev-parse", "--show-prefix"], cwd=root, text=True).strip()
    return Path(top), prefix


def export(revision, context, root=ROOT):
    """Extract the whole work tree at `revision` into `context`; return drydock's prefix.

    git archive run from a subdirectory exports only that subdirectory, so it
    runs from the top level: in the merged tree that is the tree root, which
    holds the toolchain file and the lock.
    """
    top, prefix = git_layout(root)
    archive = subprocess.Popen(["git", "archive", revision], cwd=top, stdout=subprocess.PIPE)
    try:
        subprocess.run(["tar", "-x", "-C", str(context)], stdin=archive.stdout, check=True)
    finally:
        archive.stdout.close()
        archive_status = archive.wait()
    if archive_status != 0:
        raise RuntimeError("git archive failed")
    return prefix


# This script's outputs, beside the programs scripts/build-binaries.sh builds.
OUTPUT = ROOT / "target/tools-image"


def build_target(tree, target, out):
    """Buck2's release build of one of drydock's targets, from `tree`, at `out`."""
    subprocess.run(["buck2/fetch-tools.sh"], cwd=tree, check=True)
    subprocess.run([".tools/bin/buck2", "build", "--materializations", "all", "-c", "flotilla.release=true", "-c", "flotilla.incremental=false",
                    f"//drydock:{target}", "--out", str(out)], cwd=tree, check=True)


def build_program(tree, name, out):
    """One of drydock's static programs, without symbols: every vessel holds these."""
    build_target(tree, f"{name}-static", out)
    sections = subprocess.check_output(["readelf", "--section-headers", "--wide", str(out)], text=True)
    if any(section in sections for section in (".debug_info", ".debug_line", ".symtab")):
        raise RuntimeError(f"{name} carries symbols")


def build_programs(tree, context, sent):
    """The image's programs into `context`, and the agent as it is sent into `sent`."""
    context.mkdir()
    sent.mkdir()
    try:
        for name in PROGRAMS:
            build_program(tree, name, context / name)
            (context / name).chmod(0o755)
        for name, target in SENT.items():
            build_target(tree, target, sent / name)
            (sent / name).chmod(0o755 if target.endswith("-packed") else 0o644)
        # What a packed agent's last 80 bytes say it becomes (rigging/crates/rigging-packed/src/format.rs).
        becomes = (sent / "drydock-agent").read_bytes()[-64:-32].hex()
        if becomes != hashlib.sha256((context / "drydock-agent").read_bytes()).hexdigest():
            raise RuntimeError(f"the packed agent becomes {becomes}, which is not the image's agent")
    finally:
        # The tree is temporary: its daemon would outlive it.
        if (tree / ".tools/bin/buck2").exists():
            subprocess.run([".tools/bin/buck2", "kill"], cwd=tree, check=False)


def keep_sent(sent, output, platform):
    """Leave the packed agent and its symbols beside the image's address, named as a release names them."""
    name = "drydock-agent-" + platform.replace("/", "-")
    shutil.copy(sent / "drydock-agent", output / name)
    with open(sent / "drydock-agent.symbols", "rb") as symbols, gzip.GzipFile(output / f"{name}.symbols.gz", "wb", mtime=0) as packed:
        shutil.copyfileobj(symbols, packed)


def publish_sent(sent, name, agent, platform):
    """Publish the packed agent and its symbols under the SHA-256 of the agent in the image, which is
    the fingerprint a running one gives: what the release that ships it, and who reads its crash, have."""
    fingerprint = hashlib.sha256(agent.read_bytes()).hexdigest()
    tag = f"{name}:agent-{fingerprint}"
    try:
        # A release may ship the one that is there, so it stays, though a newer packer made this one.
        subprocess.run(["docker", "buildx", "imagetools", "inspect", tag], stdout=subprocess.DEVNULL, check=True)
    except subprocess.CalledProcessError:
        subprocess.run(["docker", "buildx", "build", "--platform", platform, "--provenance=false", "--push", "--tag", tag, str(sent)], check=True)


def build_command(context, name, metadata, archive, publish, platform):
    output = (f"type=image,name={name},push=true,push-by-digest=true,name-canonical=true"
              if publish else f"type=oci,dest={archive}")
    return ["docker", "buildx", "build", "--platform", platform, "--provenance=false",
            "--metadata-file", str(metadata), "--output", output, str(context)]


def retain(name, revision, reference):
    # Retention anchor only: drydock still selects the immutable digest.
    subprocess.run(["docker", "buildx", "imagetools", "create", "--tag", f"{name}:rev-{revision}-{reference.rsplit(':', 1)[1]}", reference], check=True)


def assemble(name, revision, references):
    """Combine published platform images into one index, published by digest."""
    images = [platform_image(name, reference) for reference in references]
    if len(images) != len(PLATFORMS) or len(set(images)) != len(images):
        raise ValueError(f"assemble needs one distinct image per platform ({', '.join(PLATFORMS)})")
    # The commit tag names the index while its digest is read back; selection
    # and the retention tag use only that digest.
    staging = f"{name}:rev-{revision}"
    subprocess.run(["docker", "buildx", "imagetools", "create", "--tag", staging, *images], check=True)
    raw = subprocess.check_output(["docker", "buildx", "imagetools", "inspect", "--raw", staging])
    index = json.loads(raw)
    found = sorted(f"{m['platform']['os']}/{m['platform']['architecture']}" for m in index.get("manifests", []))
    if found != sorted(PLATFORMS):
        raise ValueError(f"assembled index has platforms {found}, expected {PLATFORMS}")
    reference = f"{name}@sha256:{hashlib.sha256(raw).hexdigest()}"
    retain(name, revision, reference)
    return reference


def name_inputs(name, key, reference):
    """Let every commit with these inputs find this image: the last step, once its checks have passed.

    The tag moves when the same inputs are built again. A release records the digest it resolved."""
    platform_image(name, reference)
    if not re.fullmatch(r"[0-9a-f]{64}", key):
        raise ValueError("an inputs key is 64 hex digits (tools_inputs.py --key)")
    subprocess.run(["docker", "buildx", "imagetools", "create", "--tag", f"{name}:inputs-{key}", reference], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True, help="exact Git revision to archive, never the working tree")
    parser.add_argument("--registry", default=DEFAULT_REGISTRY)
    parser.add_argument("--publish", action="store_true", help="only revisions reachable from origin/main may publish")
    parser.add_argument("--output", type=Path, default=OUTPUT, help="default: drydock/target/tools-image")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--platform", choices=PLATFORMS, help="the platform image to build, which must be this host's (the default)")
    mode.add_argument("--assemble", nargs="+", metavar="IMAGE", help="combine published platform images (name@sha256) into the tools index")
    mode.add_argument("--name-inputs", nargs=2, metavar=("KEY", "IMAGE"), help="tag the published index inputs-KEY, for releases to find")
    args = parser.parse_args()
    if args.name_inputs and not args.publish:
        parser.error("--name-inputs tags a published image; pass --publish")
    if args.assemble and not args.publish:
        parser.error("--assemble combines published images; pass --publish")
    name = image_name(args.registry)
    revision = subprocess.check_output(["git", "rev-parse", "--verify", f"{args.revision}^{{commit}}"], cwd=ROOT, text=True).strip()
    if args.publish:
        try:
            subprocess.run(["git", "merge-base", "--is-ancestor", revision, "origin/main"], cwd=ROOT, check=True)
        except subprocess.CalledProcessError:
            parser.error("publishing requires a merged revision and a fetched origin/main; run git fetch origin main and verify the revision is an ancestor")
    if args.name_inputs:
        name_inputs(name, *args.name_inputs)
        return
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    for stale in ["metadata.json", "tools-image.txt", "revision.txt", *map(platform_file, PLATFORMS)]:
        (output / stale).unlink(missing_ok=True)
    if args.assemble:
        reference = assemble(name, revision, args.assemble)
        (output / "tools-image.txt").write_text(reference + "\n")
        (output / "revision.txt").write_text(revision + "\n")
        print(reference)
        return
    platform = args.platform or HOST_PLATFORM
    if platform != HOST_PLATFORM:
        parser.error(f"{platform} is built on a host of that architecture; this one is {HOST_PLATFORM}")
    with tempfile.TemporaryDirectory(prefix="drydock-tools-") as tmp:
        tree, context = Path(tmp) / "tree", Path(tmp) / "image"
        tree.mkdir()
        prefix = export(revision, tree)
        sent = Path(tmp) / "sent"
        build_programs(tree, context, sent)
        shutil.copy(tree / prefix / "ci/tools-image/Dockerfile", context)
        shutil.copy(tree / prefix / "ci/tools-image/agent.Dockerfile", sent / "Dockerfile")
        keep_sent(sent, output, platform)
        for path in [context / "drydock-agent", sent / "drydock-agent", output / f"drydock-agent-{platform.replace('/', '-')}.symbols.gz"]:
            print(f"{platform} {path.parent.name}/{path.name}: {path.stat().st_size} bytes", file=sys.stderr)
        # Before the image, so that whoever finds the image finds these.
        if args.publish:
            publish_sent(sent, name, context / "drydock-agent", platform)
        metadata = output / "metadata.json"
        subprocess.run(build_command(context, name, metadata, output / "tools.oci.tar", args.publish, platform), check=True)
        reference = digest_reference(name, json.loads(metadata.read_text()))
        # One platform image is an input to --assemble, never a tools pin.
        (output / platform_file(platform)).write_text(reference + "\n")
        (output / "revision.txt").write_text(revision + "\n")
        print(reference)


if __name__ == "__main__":
    main()
