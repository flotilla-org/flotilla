#!/usr/bin/env python3
"""Acceptance: a packed agent in real containers, on this host's architecture. Requires Docker.

    python3 ci/test_packed_agent.py target/tools-image/drydock-agent-linux-amd64

Put into an image that holds nothing but `mv`, `cat` and `sleep`, as drydockd puts an agent into a
vessel it launches by upload, it must come up as the agent it says it holds. Where it can't put that
agent beside itself it must say why, and leave its own file as it was.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import uuid

TOOLS = ["cat", "cp", "mv", "sleep"]
DOCKERFILE = f"""FROM busybox:1.37-musl AS tools
RUN mkdir -p /files/bin /files/opt/drydock && for tool in {' '.join(TOOLS)}; do cp /bin/busybox /files/bin/$tool; done
FROM scratch
COPY --from=tools /files /
COPY --chmod=755 --chown=1000 packed /owned/drydock-agent
COPY --chmod=755 packed /rooted/drydock-agent
"""
HELLO = b"GET /hello HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n"


class Container:
    """One container of the image, asleep, whose commands run as a provider's exec runs them."""

    def __init__(self, image, options):
        self.id = subprocess.check_output(["docker", "run", "-d", *options, image, "/bin/sleep", "3600"], text=True).strip()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        subprocess.run(["docker", "rm", "--force", "--volumes", self.id], stdout=subprocess.DEVNULL, check=False)

    def exec(self, *command, stdin=b""):
        return subprocess.run(["docker", "exec", "-i", self.id, *command], input=stdin, capture_output=True, check=False, timeout=60)

    def done(self, *command):
        ran = self.exec(*command)
        assert ran.returncode == 0, ran
        return ran.stdout

    def hello(self, agent, socket):
        """The agent's answer, asked for through its own bridge until it gives one."""
        deadline = time.monotonic() + 30
        while True:
            asked = self.exec(agent, "--bridge", "--socket", socket, stdin=HELLO)
            if asked.stdout.startswith(b"HTTP/1.1 200"):
                return json.loads(asked.stdout.split(b"\r\n\r\n", 1)[1])
            assert time.monotonic() < deadline, f"the agent never answered: {asked}"


def check_runs(container, agent, becomes):
    """Started as drydockd starts it, it answers as the agent it holds, and its file is that agent."""
    socket = str(Path(agent).with_name("agent.sock"))
    container.done(agent, "--supervise", "--socket", socket)
    assert container.hello(agent, socket)["fingerprint"] == becomes
    assert hashlib.sha256(container.done("/bin/cat", agent)).hexdigest() == becomes


def check_refuses(container, agent, packed, why):
    """It says why, with a shell's status for a program that can't be run, and its file is as it was."""
    ran = container.exec(agent, "--supervise", "--socket", "/opt/drydock/agent.sock")
    said = (ran.stdout + ran.stderr).decode()
    assert ran.returncode == 126 and why.lower() in said.lower(), ran
    assert container.done("/bin/cat", agent) == packed
    return said.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("packed", type=Path, help="the packed agent, for this host's architecture")
    path = parser.parse_args().packed
    packed = path.read_bytes()
    # The trailer's digest: rigging/crates/rigging-packed/src/format.rs.
    becomes = packed[-64:-32].hex()
    image = f"packed-agent-acceptance:{uuid.uuid4().hex}"
    try:
        with tempfile.TemporaryDirectory(prefix="packed-agent-") as context:
            Path(context, "Dockerfile").write_text(DOCKERFILE)
            shutil.copy(path, Path(context, "packed"))
            subprocess.run(["docker", "buildx", "build", "--load", "-t", image, context], check=True)

        with Container(image, []) as container:
            # drydockd's steps (drydock/crates/drydock/src/launch.rs): a whole file, then its name.
            agent, upload = "/opt/drydock/drydock-agent", "/opt/drydock/drydock-agent.upload-1"
            subprocess.run(["docker", "cp", str(path), f"{container.id}:{upload}"], check=True)
            container.done("/bin/mv", "-f", upload, agent)
            check_runs(container, agent, becomes)
            print("runs: a minimal image, launched by upload")

        owned = "/owned/drydock-agent"
        for case, options in [
            ("a user that is not root, and a small /tmp nothing can be run from", ["--user", "1000", "--tmpfs", "/tmp:size=64k,noexec"]),
            ("a read-only root, with a volume for the agent", ["--read-only", "--volume", "/owned"]),
        ]:
            with Container(image, options) as container:
                check_runs(container, owned, becomes)
                print(f"runs: {case}")

        copied = "/small/drydock-agent"
        for case, options, agent, why in [
            ("a read-only root", ["--read-only"], owned, "Read-only file system"),
            ("a user that is not root, in root's directory", ["--user", "1000"], "/rooted/drydock-agent", "Permission denied"),
            ("no room for the agent", ["--tmpfs", f"/small:exec,size={len(packed) + (1 << 20)}"], copied, "No space left on device"),
            ("a mount nothing can be run from", ["--tmpfs", "/small:noexec"], copied, "permission denied"),
        ]:
            with Container(image, options) as container:
                if agent == copied:
                    container.done("/bin/cp", "-p", owned, copied)
                print(f"refuses: {case}: {check_refuses(container, agent, packed, why)}")
    finally:
        subprocess.run(["docker", "image", "rm", "--force", image], stdout=subprocess.DEVNULL, check=False)


if __name__ == "__main__":
    main()
