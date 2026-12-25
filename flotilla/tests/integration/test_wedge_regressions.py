"""Real-boundary regressions for the multi-host wedge family."""

import os
import subprocess
from pathlib import Path

import pytest

from conftest import (
    apply_manifest,
    compose,
    docker_exec,
    flotilla_json,
    home_of,
    start_daemon,
    stop_daemon,
    table,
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


def peer_generation() -> str:
    """The daemon generation node-b's own Host record at node-a names: each start writes a new one."""
    peer = peer_status()
    home, host = peer["node"]["node_id"], peer["environment_id"].removeprefix("host:")
    rows = table("node-a", "host_observation")
    return next(
        row["daemon_generation"]
        for row in rows
        if (row["resource.home"], row["resource.name"]) == (home, host)
    )


def write_at_peer(name: str):
    """Write a record at node-b, and wait for it to arrive at node-a from node-b's home."""
    home = home_of("node-b")
    apply_manifest("node-b", "Project", name, {
        "display_name": name, "default_workflow_ref": "none", "repositories": []})
    wait_for(
        lambda: any(
            (row["resource.home"], row["resource.name"]) == (home, name)
            for row in table("node-a", "project")
        ),
        f"node-b's write {name} arrives at node-a",
        timeout=30,
        interval=0.5,
    )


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
    initial_generation = peer_generation()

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
        lambda: peer_generation() != initial_generation,
        "what the restarted node-b writes of itself replicates to node-a",
        timeout=30,
        interval=0.5,
    )
    # Two writes, the second made once the first has arrived: node-a goes on following.
    write_at_peer("after-restart")
    write_at_peer("still-followed")


def test_05_stopped_host_becomes_not_ready(topology):
    """#976: TTL expires honestly."""
    result = compose("stop", "node-b")
    assert result.returncode == 0, result.stderr

    wait_for(
        lambda: not peer_entry()["linked"] and peer_entry()["staleness"] == "stale",
        "node-a holds no link to node-b, and its Host is stale after the heartbeat TTL",
        timeout=70,
        interval=1.0,
    )
