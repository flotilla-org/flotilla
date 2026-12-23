#!/usr/bin/env python3
"""Live check of a Docker engine that carries a crew host (flotilla-org/flotilla#5158).

    scripts/live-crew-host.py CONFIG ENGINE [--path DIR --owner UID:GID] [--bin DIR]

CONFIG is a drydock.toml naming ENGINE, a `docker_engine` instance used by
nothing else, with an `image` that has sh and tail. ENGINE's own settings say
what is checked: its `slice` and `cpu_shares` on every container, and that a
provision beyond the machine's memory is refused, or with `overcommit` made. A
container is killed for memory, inside the slice when there is one. With a
`poll_seconds` of 86400 the state changes checked can only be the engine's own
events. DIR is a directory on the engine's machine, mounted in a container, and
UID:GID its owner as the guest should see it, which is checked on an engine
that remaps users. `--bin` holds drydock, drydockd, drydock-host and
drydock-agent (default: target/debug).

It starts a drydockd in a scratch directory and runs drydock's conformance
suite through it. The suite destroys what it made. Exit status 0 means every
check passed.
"""
import argparse
import json
import os
import pathlib
import shutil
import subprocess
import tempfile
import time
import tomllib

SCENARIOS = ["capabilities", "lifecycle", "observation", "destroy", "storage", "resources"]


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("config", type=pathlib.Path)
    options.add_argument("engine")
    options.add_argument("--path")
    options.add_argument("--owner", type=lambda pair: dict(zip(("uid", "gid"), map(int, pair.split(":")))))
    options.add_argument("--bin", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2] / "target/debug")
    options = options.parse_args()
    instance = tomllib.loads(options.config.read_text())["providers"][options.engine]
    settings = instance.get("settings", {})
    scratch = pathlib.Path(tempfile.mkdtemp(prefix="dd-", dir="/tmp"))
    socket = scratch / "run/drydock.sock"
    socket.parent.mkdir(mode=0o700)
    client = [options.bin / "drydock", "--config", str(options.config), "--socket", str(socket)]
    passed = False
    with open(scratch / "drydockd.log", "w") as log:
        command = [options.bin / "drydockd", "--config", str(options.config), "--socket", str(socket)]
        daemon = subprocess.Popen(command, stdout=log, stderr=log)
    try:
        prepare = [*client, "prepare", options.engine, "--image", instance["image"], "--cpus", "1", "--memory", "1GiB"]
        deadline = time.monotonic() + 60
        while (prepared := subprocess.run(prepare, capture_output=True, text=True)).returncode:
            if daemon.poll() is not None or time.monotonic() > deadline:
                raise SystemExit(f"prepare: {prepared.stderr.strip()}\nlogs: {scratch}")
            time.sleep(0.5)
        resources = {
            "slice": settings.get("slice"),
            "cpu_shares": settings.get("cpu_shares"),
            "overcommit": instance.get("overcommit", False),
            # tail holds the whole of an endless line, until it is killed for it.
            "out_of_memory_probe": {"command": ["sh", "-c", "tail /dev/zero; true"]},
        }
        run = {
            "scenarios": SCENARIOS,
            "request": {
                "label": f"crew-host-{os.getpid()}",
                "prepared": json.loads(prepared.stdout),
                "size": {"cpus": 1, "memory_bytes": 1 << 30},
            },
            "storage": [{"kind": "host_path", "path": options.path}] if options.path else [],
            "storage_owner": options.owner,
            "resources": resources,
            "timeouts": {"request_seconds": 120},
        }
        (scratch / "options.json").write_text(json.dumps(run))
        suite = [*client, "conformance", "--provider", options.engine, "--options", str(scratch / "options.json"), "--live"]
        done = subprocess.run(suite, capture_output=True, text=True)
        try:
            report = json.loads(done.stdout)
        except ValueError:
            raise SystemExit(f"{done.stderr.strip()}\nlogs: {scratch}")
        for check in report["checks"]:
            print(("ok    " if check["passed"] else "WRONG ") + check["name"] + ("" if check["passed"] else f": {check['detail']}"))
        for left in report["not_applicable"]:
            print(f"-     {left['name']}: {left['reason']}")
        passed = done.returncode == 0
    finally:
        daemon.terminate()
        daemon.wait(60)
        if passed:
            shutil.rmtree(scratch)
    if not passed:
        print(f"logs: {scratch}")
    return not passed


if __name__ == "__main__":
    raise SystemExit(main())
