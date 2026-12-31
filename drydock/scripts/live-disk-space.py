#!/usr/bin/env python3
"""Live check of a vessel whose disk fills (flotilla-org/drydock#210).

    scripts/live-disk-space.py CONFIG PROVIDER [--bin DIR] [--most-gib N] [--expect-no-reserved]

CONFIG is a drydock.toml without a [publication], naming PROVIDER, an instance
with an `image` whose vessels run the agent. DIR holds drydockd, drydock-host
and drydock-agent (default: target/debug), with the agent build for the
vessel's platform beside them. Launching on a vendor's instance is charged.

It starts a drydockd in a scratch directory, launches one vessel and fills the
filesystem of its workspace: first to below the low-space threshold, where the
warning must come with room still left, then to the last byte. The reserved
path must then take a credential-like file while the workspace takes none. It
empties the disk again, waits for the event that says so, and destroys the
vessel, also when it is interrupted. Exit status 0 means every step was as it
should be.

It fills a real filesystem, so it stops before writing anything if that is
larger than N GiB (default 20), or the size of one this machine has at /, /tmp
or your home: it is then likely shared, not the vessel's own. A `docker_engine`
container's usually is the engine machine's disk. A `local` vessel's is that of
the instance's `root`, so put it on a small tmpfs where programs may run, and
`reserved_root` on another that only you can write:

    [providers.local]
    module = "local"
    image = "none@sha256:0000000000000000000000000000000000000000000000000000000000000000"
    settings = { root = "/mnt/small/vessels", reserved_root = "/mnt/reserved/vessels" }
"""
import argparse
import http.client
import json
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
import uuid

GIB = 1 << 30
UNANSWERED = (OSError, AssertionError, http.client.HTTPException)


class Unix(http.client.HTTPConnection):
    def __init__(self, path, timeout):
        super().__init__("drydock", timeout=timeout)
        self.at = str(path)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.at)


def ask(path, method, route, body=None):
    connection = Unix(path, 600)
    connection.request(method, route, None if body is None else json.dumps(body), {"content-type": "application/json"})
    answer = connection.getresponse()
    text = answer.read()
    connection.close()
    try:
        return answer.status, json.loads(text) if text else None
    except ValueError:
        return answer.status, text.decode(errors="replace")


def until(what, check, seconds=60):
    deadline = time.monotonic() + seconds
    while True:
        try:
            found = check()
            if found:
                return found
        except UNANSWERED:
            pass
        assert time.monotonic() < deadline, f"not within {seconds}s: {what}"
        time.sleep(0.2)


def step(what, ok, said):
    print(("ok    " if ok else "WRONG ") + what)
    print("      " + json.dumps(said)[:400])
    step.wrong += not ok


step.wrong = 0


class Vessel:
    def __init__(self, api, provider, id):
        self.api, self.id = api, id
        self.route = f"/v1/providers/{provider}/environments/{id}"
        self.crossings = []
        # In the order started: one may remove what a later one wrote.
        self.services = []
        self.refused = None
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        """Keep each disk_space event of this vessel, as it comes."""
        while True:
            try:
                connection = Unix(self.api, None)
                connection.request("GET", "/v1/events")
                for line in connection.getresponse():
                    event = json.loads(line).get("event") or {}
                    kind = event.get("event") or {}
                    if event.get("id") == self.id and kind.get("kind") == "disk_space":
                        self.crossings.append(kind["filesystem"])
            except (*UNANSWERED, ValueError):
                pass
            time.sleep(1)

    def disk(self):
        status, row = ask(self.api, "GET", self.route)
        assert status == 200, (status, row)
        return row.get("disk")

    def workspace(self):
        report = self.disk() or {}
        return next((f for f in report.get("filesystems", []) if "workspace" in f.get("holds", [])), None)

    def start(self, script, *args):
        """Have the agent run a shell script as a service. None if it refuses,
        as it does on a full disk where its own records have no space."""
        name = f"check-{uuid.uuid4().hex[:12]}"
        body = {"program": "/bin/sh", "args": ["-c", script, "sh", *args], "output": "discard"}
        self.services.append(name)
        status, said = ask(self.api, "PUT", f"{self.route}/services/{name}", body)
        self.refused = None if status == 201 else status
        if self.refused:
            print(f"      not started: {status} {said}")
        return name if status == 201 else None

    def stop(self, name):
        status, said = ask(self.api, "DELETE", f"{self.route}/services/{name}?grace_ms=30000")
        assert status in (200, 404), (status, said)
        self.services.remove(name)

    def run(self, script, *args):
        """The script's exit status, or None if it could not be started."""
        name = self.start(script, *args)
        if name is None:
            return None
        code = self.ended(name)
        self.stop(name)
        return code

    def ended(self, name, seconds=60):
        """The exit status of a service, once it has ended."""

        def ended():
            status, said = ask(self.api, "GET", f"{self.route}/services/{name}")
            assert status == 200, (status, said)
            return said if said["state"] != "running" else None

        return until("the script ends", ended, seconds)["status"]["code"]

    def crossing(self, low, seconds=60):
        def told():
            return next((f for f in self.crossings if "workspace" in f.get("holds", []) and f.get("low") is low), None)

        return until(f"a disk_space event with low {low}", told, seconds)


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("config", type=pathlib.Path)
    options.add_argument("provider")
    options.add_argument("--bin", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2] / "target/debug")
    options.add_argument("--most-gib", type=float, default=20)
    options.add_argument("--expect-no-reserved", action="store_true", help="the provider's vessels have none, and must say why")
    options = options.parse_args()
    scratch = pathlib.Path(tempfile.mkdtemp(prefix="dd-", dir="/tmp"))
    api = scratch / "run/drydock.sock"
    api.parent.mkdir(mode=0o700)
    log = open(scratch / "drydockd.log", "a")
    command = [options.bin / "drydockd", "--config", options.config.resolve(), "--socket", api]
    # In a session of its own a terminal's Ctrl-C does not end it, for it is
    # needed to destroy the vessel.
    daemon = subprocess.Popen(command, start_new_session=True, env={**os.environ, "HOME": str(scratch)}, stdout=log, stderr=log)
    vessel, launching = None, False
    # An interrupted run ends as a failed one does: by cleaning up.
    ends = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    interrupted = []

    def interrupt(*_):
        # While a vessel is made its id is not known, so it could not be
        # destroyed: the launch is waited for.
        interrupted.append(True)
        if launching and not vessel:
            print("interrupted: it ends once the launch has answered")
        else:
            raise SystemExit("interrupted")

    for end in ends:
        signal.signal(end, interrupt)
    try:
        until("drydockd answers", lambda: ask(api, "GET", "/v1/hello")[0] == 200)
        until(f"{options.provider} is ready", lambda: ready(api, options.provider))
        launching = True
        status, row = ask(api, "POST", f"/v1/providers/{options.provider}/launch", {})
        # A launch that failed may have made a vessel all the same.
        row = row if isinstance(row, dict) else {"answer": row}
        left = row.get("left") or {}
        made = row.get("id") or (left.get("id") if left.get("kind") == "made" else None)
        if made:
            vessel = Vessel(api, options.provider, made)
        if interrupted:
            raise SystemExit("interrupted")
        assert status == 200, (status, row)
        print(f"launched {vessel.id}\n")
        # drydockd keeps a connection, and so hears of the disk, while a
        # vessel has an exposure. Nothing listens at this one's target.
        status, said = ask(api, "PUT", f"{vessel.route}/exposures/inward/check", {"target": {"unix": "/nonexistent"}})
        assert status in (200, 201), (status, said)

        before = until("the vessel's disks are stated", vessel.workspace)
        report = vessel.disk()
        sizes = [before.get(name) for name in ("size_bytes", "used_bytes", "free_bytes")]
        known = all(size is not None for size in sizes)
        step("the workspace's size, used and free bytes are stated", known, report)
        assert known, "a filesystem of unknown size is not filled"
        check_ours(before, options.most_gib)
        free, below = before["free_bytes"], before["low_below_bytes"]
        assert not before["low"], f"{before['path']} is low before anything is written: {before}"

        reserved = report.get("reserved") or {}
        if options.expect_no_reserved:
            step("no reserved space, and why", "path" not in reserved and bool(reserved.get("reason")), reserved)
        else:
            step("the vessel has reserved space", "path" in reserved, reserved)

        # The first filler waits until it is stopped and then removes every
        # file: nothing has to be written on the full disk to empty it. The
        # second ends when nothing more fits, also of what is kept for root.
        fill = f"{before['path'].rstrip('/')}/drydock-fill-{vessel.id}"
        hold = 'trap \'rm -f "$1" "$1-rest" "$1-credential"; exit 0\' TERM; mkdir -p "$(dirname "$1")"; '
        first = vessel.start(hold + 'head -c "$2" /dev/zero > "$1"; while :; do sleep 1; done', fill, str(free - below // 2))
        low = vessel.crossing(True, 1800)
        step("the warning comes while there is room left", low["free_bytes"] > 0, low)
        rest = vessel.start('cat /dev/zero > "$1"; while echo >> "$1"; do :; done', f"{fill}-rest")
        vessel.ended(rest, 1800)

        def filled():
            row = vessel.workspace() or {}
            return row if row.get("free_bytes", GIB) < 64 << 10 else None

        full = until("the disk is full", filled)
        step("the disk is full", full["low"], full)

        credential = 'umask 077; head -c 131072 /dev/zero > "$1" && test "$(wc -c < "$1")" -eq 131072'
        code = vessel.run(credential, f"{fill}-credential")
        took = code == 0 or (code is None and vessel.refused != 507)
        step("the workspace takes no credential", not took, {"exit": code, "refused": vessel.refused})
        if "path" in reserved:
            code = vessel.run(credential + ' && rm "$1"', f"{reserved['path']}/live-check-credential")
            step("the reserved path does", code == 0, {"exit": code, "path": reserved["path"]})

        vessel.stop(rest)
        vessel.stop(first)
        step("an event says when there is room again", True, vessel.crossing(False))
        lows = [f["low"] for f in vessel.crossings if "workspace" in f.get("holds", [])]
        step("each crossing was told once", lows == [True, False], lows)
    finally:
        # A second signal must not end the cleaning up.
        for end in ends:
            signal.signal(end, signal.SIG_IGN)
        cleaned = not launching
        if vessel:
            # A `local` vessel's workspace is not removed with it.
            for name in reversed(list(vessel.services)):
                try:
                    vessel.stop(name)
                except Exception as error:  # the vessel is destroyed all the same
                    print(f"{name} was not stopped before the vessel was: {error}")
            for attempt in range(5):
                try:
                    status, said = ask(api, "DELETE", vessel.route)
                    print(f"\ndestroyed {vessel.id}: {status} {said or ''}")
                    cleaned = status in (200, 204, 404)
                except Exception as error:
                    print(f"destroy: {error}")
                if cleaned:
                    break
                time.sleep(5)
        elif launching:
            try:
                status, rows = ask(api, "GET", f"/v1/providers/{options.provider}/environments")
                print("the launch named no vessel; the provider lists:", status, [r["id"] for r in rows] if status == 200 else rows)
            except Exception as error:
                print(f"list: {error}")
        if not cleaned:
            print(f"CHECK BY HAND that {options.provider} holds no vessel of this run")
        daemon.terminate()
        daemon.wait(60)
        if step.wrong == 0 and cleaned:
            shutil.rmtree(scratch)
        else:
            print(f"logs and the vessel's key: {scratch}")
    print("\nwrong: " + str(step.wrong))
    return step.wrong > 0


def check_ours(filesystem, most_gib):
    """Stop if `filesystem` may be one that others use."""
    size, at = filesystem["size_bytes"], filesystem["path"]
    if size > most_gib * GIB:
        raise SystemExit(f"{at} is on a filesystem of {size / GIB:.0f} GiB, more than --most-gib, so it is not filled")
    for path in ("/", "/tmp", pathlib.Path.home()):
        here = os.statvfs(path)
        if here.f_blocks * here.f_frsize == size:
            raise SystemExit(f"{at} is on a filesystem of the size of this machine's at {path}, so it is not filled")


def ready(api, provider):
    status, declared = ask(api, "GET", f"/v1/providers/{provider}")
    assert status == 200, (status, declared)
    return declared["readiness"]["status"] == "ready"


if __name__ == "__main__":
    raise SystemExit(main())
