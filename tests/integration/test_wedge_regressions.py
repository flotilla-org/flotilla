"""Real-boundary regressions for the multi-host wedge family."""

import json
import os
import subprocess
from pathlib import Path

import pytest

from conftest import (
    compose,
    docker_exec,
    flotilla_json,
    start_daemon,
    stop_daemon,
    wait_for,
)

REFRESH_SCRIPT = Path(__file__).parent / "docker" / "refresh-authorized-keys.sh"

def peer_entry():
    return next(
        host
        for host in flotilla_json("node-a", "host list")["hosts"]
        if host["host"] == "node-b"
    )


def peer_status():
    return flotilla_json("node-a", "host node-b status")


def listed_objects(response: dict) -> list[dict]:
    return [
        record["object"]
        for record in response["records"]
        if record.get("object") is not None
    ]


def replicated_peer_host() -> dict:
    peer = peer_status()
    peer_node_id = peer["node"]["node_id"]
    peer_host_id = peer["environment_id"].removeprefix("host:")
    listed = flotilla_json(
        "node-a", "resource list hosts --include-replicas"
    )
    for item in listed_objects(listed):
        annotations = item["metadata"].get("annotations", {})
        if (
            item["metadata"]["name"] == peer_host_id
            and peer_node_id in annotations.values()
        ):
            return item
    raise LookupError(
        f"no replicated Host from peer {peer_node_id}: "
        f"{json.dumps(listed, indent=2)}"
    )


def replicated_host_by_identity(name: str, origin: str) -> dict:
    listed = flotilla_json(
        "node-a", "resource list hosts --include-replicas"
    )
    for item in listed_objects(listed):
        annotations = item["metadata"].get("annotations", {})
        if (
            item["metadata"]["name"] == name
            and origin in annotations.values()
        ):
            return item
    raise LookupError(
        f"replicated Host {name} from {origin} disappeared: "
        f"{json.dumps(listed, indent=2)}"
    )


def heartbeat_at() -> str:
    return replicated_peer_host()["status"]["heartbeat_at"]


def wait_linked():
    wait_for(
        lambda: peer_entry()["linked"],
        "node-a follows node-b through its front door",
        timeout=30,
        interval=0.5,
    )


@pytest.mark.parametrize("read_fails", [False, True])
def test_00_key_refresh_preserves_published_keys(tmp_path, read_fails):
    shared = tmp_path / "shared"
    ssh = tmp_path / "ssh"
    binaries = tmp_path / "bin"
    for directory in (shared, ssh, binaries):
        directory.mkdir()
    (shared / "a.pub").write_text("peer-a\n")
    (shared / "b.pub").write_text("peer-b\n")
    authorized = ssh / "authorized_keys"
    authorized.write_text("previous-keys\n")
    authorized.chmod(0o600)

    # Pause the real refresh after a partial read, widening the race without
    # relying on scheduler timing. A failed read must preserve the old keys too.
    started = tmp_path / "started"
    release = tmp_path / "release"
    cat = binaries / "cat"
    cat.write_text(
        "#!/usr/bin/env bash\n"
        'head -n 1 "$1"\n'
        'touch "$REFRESH_STARTED"\n'
        'while [ ! -e "$REFRESH_RELEASE" ]; do sleep 0.01; done\n'
        'if [ "$REFRESH_FAIL" = 1 ]; then exit 1; fi\n'
        "shift\n"
        'exec /bin/cat "$@"\n'
    )
    cat.chmod(0o755)
    process = subprocess.Popen(
        [
            "bash", str(REFRESH_SCRIPT), str(shared), str(ssh),
            f"{os.getuid()}:{os.getgid()}",
        ],
        env={
            **os.environ,
            "PATH": f"{binaries}:{os.environ['PATH']}",
            "REFRESH_STARTED": str(started),
            "REFRESH_RELEASE": str(release),
            "REFRESH_FAIL": "1" if read_fails else "0",
        },
    )
    try:
        wait_for(started.exists, "partial key read", timeout=5, interval=0.01)
        assert authorized.read_text() == "previous-keys\n"
        release.touch()
        assert process.wait(timeout=5) == 0
        expected = "previous-keys\n" if read_fails else "peer-a\npeer-b\n"
        assert authorized.read_text() == expected
        assert authorized.stat().st_mode & 0o777 == 0o600
        assert authorized.stat().st_uid == os.getuid()
        assert list(ssh.iterdir()) == [authorized]
    finally:
        release.touch()
        process.wait(timeout=5)


def test_01_one_sided_daemon_restart_recovers(topology):
    """#992: a restarted node-b is followed again through its front door, and its writes reach
    node-a."""
    initial_heartbeat = heartbeat_at()

    stop_daemon("node-b")
    start_daemon("node-b")
    wait_for(
        lambda: docker_exec(
            "node-b", "flotilla status --json"
        ).returncode == 0,
        "restarted node-b daemon",
        timeout=30,
        interval=0.5,
    )
    wait_linked()
    wait_for(
        lambda: heartbeat_at() > initial_heartbeat,
        "restarted node-b heartbeat replicates to node-a",
        timeout=30,
        interval=0.5,
    )

    resumed_heartbeat = heartbeat_at()
    wait_for(
        lambda: heartbeat_at() > resumed_heartbeat,
        "periodic node-b heartbeats continue after restart",
        timeout=40,
        interval=1.0,
    )


def test_05_stopped_host_becomes_not_ready(topology):
    """#976: TTL expires honestly; #2340: start needs node-b's front door."""
    remote_host = replicated_peer_host()
    host_id = remote_host["metadata"]["name"]
    origin = next(
        value
        for key, value in remote_host["metadata"]["annotations"].items()
        if key.endswith("/origin-root")
    )
    result = compose("stop", "node-b")
    assert result.returncode == 0, result.stderr

    wait_for(
        lambda: replicated_host_by_identity(
            host_id, origin
        )["status"]["ready"] is False,
        "node-b Host replica becomes not-ready after heartbeat TTL",
        timeout=70,
        interval=1.0,
    )

    refused = docker_exec(
        "node-a",
        "flotilla convoy start --project repo "
        "--name readiness-refusal --branch readiness-refusal "
        f"--fulfilment host-direct-{host_id} "
        "--no-attach --json",
    )
    assert refused.returncode != 0, (
        "dispatch unexpectedly succeeded against a stopped host"
    )
    error = json.loads(refused.stdout)
    assert error["kind"] == "error"
    # Placement runs the start at node-b's home, whose front door no longer answers.
    assert "front door" in error["message"], error["message"]
    assert "\n" not in error["message"]
