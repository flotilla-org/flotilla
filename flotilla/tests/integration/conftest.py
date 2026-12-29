"""Shared fixtures and helpers for flotilla integration tests."""

import json
import os
import shlex
import subprocess
import time
from pathlib import Path

import pytest

COMPOSE_DIR = Path(__file__).parent
COMPOSE_FILE = str(COMPOSE_DIR / "docker-compose.yml")


def compose_layout(project: Path) -> dict[str, str]:
    """The flotilla-base build context: the Cargo workspace root holding flotilla.

    Flotilla's own repository is its own workspace root and the compose files'
    default context. In the tree (#4791) flotilla's code is under flotilla/,
    beside cleat/, and the workspace root (with Cargo.lock, rust-toolchain.toml
    and target/) is the tree root: the rule of ci/fleet-candidates/source_layout.py.
    """
    project = project.resolve()
    tree = project.parent
    if ((project / ".git").exists() or project.name != "flotilla"
            or not (tree / "Cargo.toml").is_file() or not (tree / "cleat").is_dir()):
        return {}
    layout = {"FLOTILLA_INTEGRATION_CONTEXT": "../../..", "FLOTILLA_PROJECT_DIR": "flotilla"}
    # The build context has no Git history, so the tree's build names the commit it is (#4859)
    # for the fearnought layer's source; without a history to read it from, the build says so.
    head = subprocess.run(["git", "-C", str(tree), "rev-parse", "--verify", "HEAD"],
                          capture_output=True, text=True, check=False)
    if head.returncode == 0:
        layout["FLOTILLA_TREE_COMMIT"] = head.stdout.strip()
    return layout


# Every `docker compose` below inherits these; an explicit setting wins.
for _name, _value in compose_layout(COMPOSE_DIR.parents[1]).items():
    os.environ.setdefault(_name, _value)
DAEMON_LOG = "~/.local/state/flotilla/log/flotillad.jsonl"


def create_headless_checkout(
    service: str,
    repo_path: str,
    repository_key: str,
    branch: str,
    compose_file: str = COMPOSE_FILE,
) -> str:
    """Create and observe a Git worktree without requiring a presentation manager."""
    checkout_path = f"{repo_path}-{branch}"
    result = docker_exec(
        service,
        f"git -C {shlex.quote(repo_path)} worktree add "
        f"-b {shlex.quote(branch)} {shlex.quote(checkout_path)}",
        compose_file=compose_file,
    )
    assert result.returncode == 0, f"checkout setup failed on {service}: {result.stderr}"
    flotilla_json(service, f"repo {shlex.quote(repository_key)} refresh", compose_file=compose_file)
    return checkout_path


def docker_exec(
    service: str,
    cmd: str,
    timeout: int = 30,
    compose_file: str = COMPOSE_FILE,
) -> subprocess.CompletedProcess:
    """Run a command inside a container via docker compose exec."""
    return subprocess.run(
        [
            "docker",
            "compose",
            "-f",
            compose_file,
            "exec",
            "-T",
            "-u",
            "flotilla",
            service,
            "bash",
            "-c",
            cmd,
        ],
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def compose(
    *args: str,
    timeout: int = 60,
    compose_file: str = COMPOSE_FILE,
) -> subprocess.CompletedProcess:
    """Run docker compose against the integration topology."""
    return subprocess.run(
        ["docker", "compose", "-f", compose_file, *args],
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def flotilla_json(
    service: str,
    args: str,
    timeout: int = 30,
    compose_file: str = COMPOSE_FILE,
) -> dict | list:
    """Run a flotilla CLI command with --json and return parsed output."""
    result = docker_exec(
        service,
        f"flotilla --json {args}",
        timeout=timeout,
        compose_file=compose_file,
    )
    assert result.returncode == 0, (
        f"flotilla {args} failed (rc={result.returncode}):\n"
        f"stdout: {result.stdout}\nstderr: {result.stderr}"
    )
    try:
        return json.loads(result.stdout)
    except json.JSONDecodeError as e:
        raise AssertionError(
            f"flotilla {args} returned non-JSON output:\n"
            f"stdout: {result.stdout}\nstderr: {result.stderr}"
        ) from e


def wait_for(predicate, description: str, timeout: int = 60, interval: float = 2.0):
    """Poll until predicate returns True or timeout.

    AssertionError is re-raised immediately (hard failure, not transient).
    Other exceptions are retried until timeout.
    """
    deadline = time.monotonic() + timeout
    last_err = None
    while time.monotonic() < deadline:
        try:
            if predicate():
                return
        except AssertionError:
            raise
        except Exception as e:
            last_err = e
        time.sleep(interval)
    msg = f"Timed out waiting for: {description}"
    if last_err:
        msg += f" (last error: {last_err})"
    raise TimeoutError(msg)


def start_daemon(service: str, compose_file: str = COMPOSE_FILE):
    """Start flotillad directly and record its PID for deterministic restarts."""
    result = docker_exec(
        service,
        "mkdir -p ~/.config/flotilla ~/.local/state/flotilla; "
        "nohup env "
        "RUST_LOG=flotilla_daemon=debug flotillad --timeout 0 "
        ">~/.config/flotilla/daemon-stdio.log 2>&1 & "
        "echo $! > ~/.config/flotilla/flotillad.pid",
        compose_file=compose_file,
    )
    assert result.returncode == 0, (
        f"flotillad start failed on {service}:\n"
        f"stdout: {result.stdout}\nstderr: {result.stderr}"
    )


def start_tender(service: str, compose_file: str = COMPOSE_FILE):
    """Start the account's Tender, as it runs beside flotillad, once its control API answers."""
    result = docker_exec(
        service,
        "mkdir -p ~/.config/flotilla; "
        "nohup tender serve >~/.config/flotilla/tender.log 2>&1 &",
        compose_file=compose_file,
    )
    assert result.returncode == 0, f"tender start failed on {service}: {result.stderr}"
    wait_for(
        lambda: docker_exec(service, "tender --json identity", compose_file=compose_file).returncode == 0,
        f"Tender answers on {service}",
        timeout=30,
        interval=0.5,
    )


def tender_fingerprint(service: str, compose_file: str = COMPOSE_FILE) -> str:
    """The fingerprint of the node's Tender instance, as its fleet's designation lists it."""
    identity = docker_exec(service, "tender --json identity", compose_file=compose_file)
    assert identity.returncode == 0, f"tender identity failed on {service}: {identity.stderr}"
    return json.loads(identity.stdout)["fingerprint"]


def apply_manifest(service: str, kind: str, name: str, spec: dict, compose_file: str = COMPOSE_FILE):
    """Write a record at `service`, its home."""
    envelope = json.dumps({"apiVersion": "flotilla.work/v1", "kind": kind,
                           "metadata": {"name": name, "namespace": "flotilla"}, "spec": spec})
    path = f"/tmp/{kind}.json"
    result = docker_exec(
        service,
        f"printf %s {shlex.quote(envelope)} >{path} && flotilla manifest apply --file {path}",
        compose_file=compose_file,
    )
    assert result.returncode == 0, f"applying {kind} failed on {service}:\n{result.stdout}\n{result.stderr}"


def home_of(service: str, compose_file: str = COMPOSE_FILE) -> str:
    """The home `service` is, as each table's rows name it in `resource.home`."""
    return flotilla_json(service, f"host {service} status", compose_file=compose_file)["node"]["node_id"]


def table(service: str, name: str, *columns: str, compose_file: str = COMPOSE_FILE) -> list[dict]:
    """The rows of table `name` that `service` holds: every home's."""
    chosen = f" --columns {','.join(columns)}" if columns else ""
    return flotilla_json(service, f"table {name}{chosen}", compose_file=compose_file)


def designate_fleet(service: str, homes: tuple[str, ...], compose_file: str = COMPOSE_FILE):
    """Apply the fleet's designation at `service`, listing every node of `homes`. A node serves only
    the homes its designation lists (#5372); the others have theirs by following `service`."""
    apply_manifest(service, "Project", "fleet", {
        "display_name": "Fleet", "default_workflow_ref": "none", "repositories": []}, compose_file)
    apply_manifest(service, "FleetDesignation", "fleet", {
        "fleet": "integration", "project": "fleet",
        "homes": [tender_fingerprint(home, compose_file) for home in homes]}, compose_file)


def pair_tender(service: str, other: str, compose_file: str = COMPOSE_FILE):
    """Pair `service`'s Tender with `other`'s over SSH, as an operator joins two hosts: each
    trusts the other, and `service` holds the link both follow."""
    fingerprint = tender_fingerprint(other, compose_file)
    result = docker_exec(
        service,
        f"tender trust pair {shlex.quote(other)} --name {shlex.quote(other)} "
        f"--as-name {shlex.quote(service)} --expect-fingerprint {shlex.quote(fingerprint)}",
        compose_file=compose_file,
    )
    assert result.returncode == 0, (
        f"tender pairing {service} with {other} failed:\nstdout: {result.stdout}\nstderr: {result.stderr}"
    )


def stop_daemon(service: str, compose_file: str = COMPOSE_FILE):
    """Gracefully stop the recorded flotillad process, if it is still running."""
    result = docker_exec(
        service,
        "if test -f ~/.config/flotilla/flotillad.pid; then "
        "pid=$(cat ~/.config/flotilla/flotillad.pid); "
        'flotilla daemon stop || exit 1; '
        "for attempt in $(seq 1 50); do "
        'state=$(ps -o stat= -p "$pid" 2>/dev/null || true); '
        "case \"$state\" in ''|Z*) exit 0 ;; esac; sleep 0.1; "
        "done; exit 1; "
        "fi",
        compose_file=compose_file,
    )
    assert result.returncode == 0, (
        f"flotillad stop failed on {service}:\n"
        f"stdout: {result.stdout}\nstderr: {result.stderr}"
    )


def daemon_log(service: str, compose_file: str = COMPOSE_FILE) -> str:
    """Read a node's structured daemon log."""
    result = docker_exec(service, f"cat {DAEMON_LOG}", compose_file=compose_file)
    return result.stdout if result.returncode == 0 else ""


@pytest.fixture(scope="module")
def topology():
    """Spin up the 2-node topology, wait until node-a follows node-b, yield, tear down."""
    result = compose("up", "-d", "--build", "--force-recreate", timeout=900)
    assert result.returncode == 0, (
        f"compose up failed:\nstdout: {result.stdout}\nstderr: {result.stderr}"
    )
    try:
        # Wait for SSH readiness between nodes
        wait_for(
            lambda: (
                docker_exec(
                    "node-a",
                    "ssh -o StrictHostKeyChecking=no -o BatchMode=yes node-b true",
                ).returncode
                == 0
            ),
            "SSH from node-a to node-b",
        )

        # Create a git repo in each container
        for node in ("node-a", "node-b"):
            result = docker_exec(
                node,
                "git config --global user.email test@test.com && "
                "git config --global user.name test && "
                "git init /home/flotilla/repo && "
                "cd /home/flotilla/repo && "
                "git commit --allow-empty -m init",
            )
            assert result.returncode == 0, f"git init failed on {node}: {result.stderr}"

        result = docker_exec(
            "node-b",
            "git init /home/flotilla/federated-repo && "
            "git -C /home/flotilla/federated-repo commit --allow-empty -m init && "
            "git -C /home/flotilla/federated-repo remote add origin "
            "https://github.com/flotilla-org/compose-replica-source.git",
        )
        assert result.returncode == 0, f"federated repo init failed on node-b: {result.stderr}"

        # Write flotilla config: node-b is follower
        result = docker_exec(
            "node-b",
            "\n".join(
                [
                    "mkdir -p ~/.config/flotilla",
                    "cat > ~/.config/flotilla/daemon.toml << 'TOML'",
                    "fleet = \"integration\"",
                    "follower = true",
                    "TOML",
                ]
            ),
        )
        assert result.returncode == 0, f"daemon.toml write failed: {result.stderr}"

        # Each node's records reach the other through its front door, which the
        # nodes' paired Tenders bind.
        for node in ("node-a", "node-b"):
            start_tender(node)
        pair_tender("node-a", "node-b")

        # Topology tests exercise daemon routing without a presentation manager.
        for node in ("node-a", "node-b"):
            start_daemon(node)

        def daemon_ready(node):
            result = docker_exec(node, "flotilla status --json")
            if result.returncode != 0:
                raise RuntimeError(
                    f"flotilla status failed on {node} (rc={result.returncode}): "
                    f"{result.stderr.strip()}"
                )
            return True

        # Wait for daemon readiness on each node
        for node in ("node-a", "node-b"):
            wait_for(
                lambda n=node: daemon_ready(n),
                f"daemon ready on {node}",
                timeout=30,
            )

        designate_fleet("node-a", ("node-a", "node-b"))

        # Add repos via CLI
        for node in ("node-a", "node-b"):
            result = docker_exec(node, "flotilla repo add /home/flotilla/repo")
            assert result.returncode == 0, f"repo add failed on {node}: {result.stderr}"

        result = docker_exec("node-b", "flotilla repo add /home/flotilla/federated-repo")
        assert result.returncode == 0, f"federated repo add failed on node-b: {result.stderr}"

        # node-a follows node-b through the Binding its Tender holds of node-b's front door.
        def linked():
            result = flotilla_json("node-a", "host list")
            return any(h["host"] == "node-b" and h["linked"] for h in result.get("hosts", []))

        wait_for(linked, "node-a linked to node-b", timeout=90)

        yield {"node-a": "node-a", "node-b": "node-b"}

    finally:
        # Print daemon logs for debugging (daemon writes to state_dir/log/flotillad.jsonl)
        for node in ("node-a", "node-b"):
            log = daemon_log(node)
            if log:
                print(f"\n=== {node} daemon log ===\n{log}")
            stdio = docker_exec(node, "cat ~/.config/flotilla/daemon-stdio.log")
            if stdio.stdout:
                print(f"\n=== {node} daemon stdio ===\n{stdio.stdout}")

        result = compose("down", "-v", "--remove-orphans")
        if result.returncode != 0:
            print(f"\n=== teardown failed (rc={result.returncode}) ===")
            print(result.stderr)
