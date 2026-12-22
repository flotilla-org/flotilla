#!/usr/bin/env python3
"""Live check of one machine shared by two callers (flotilla-org/flotilla#4982).

    scripts/live-shared-machine.py CONFIG MACHINE ENGINE [--bin DIR]

CONFIG is a drydock.toml without a [publication], naming MACHINE, an
`ssh_host` instance, and ENGINE, a `docker_engine` instance whose parent it
is, each with an `image`. Give both instance names and MACHINE's `directory`
to this check alone: it destroys every environment it finds under them. DIR
holds drydock, drydockd, drydock-host, drydock-agent and tender (default:
target/debug), with the machine's agent build beside them.

It starts, in a scratch directory, two Tender instances that trust each other
and a drydockd published by the first to the second. The first caller is
drydockd's own account, on its socket; the second is the other instance,
through its Binding. Sizes are shares of the machine's memory limit as the
machine states it. Each step prints what happened; exit status 0 means every
one was as it should be. The environments are destroyed and the processes
stopped at the end, whatever happened.
"""
import argparse
import http.client
import json
import os
import pathlib
import shutil
import socket
import subprocess
import tempfile
import time

GIB = 1 << 30


class Unix(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("drydock", timeout=300)
        self.at = str(path)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.at)


class Caller:
    """The API as one caller has it, on the socket it connects to."""

    def __init__(self, name, path):
        self.name, self.path = name, path

    def ask(self, method, route, body=None):
        connection = Unix(self.path)
        headers = {"content-type": "application/json"}
        connection.request(method, route, body and json.dumps(body), headers)
        answer = connection.getresponse()
        text = answer.read()
        connection.close()
        try:
            return answer.status, json.loads(text) if text else None
        except ValueError:
            return answer.status, text.decode(errors="replace")

    def environments(self, provider):
        status, rows = self.ask("GET", f"/v1/providers/{provider}/environments")
        assert status == 200, (status, rows)
        return {row["id"]: row for row in rows if row["state"]["state"] != "gone"}

    def launch(self, provider, gib):
        body = {"cpus": 1, "memory": f"{gib}GiB"}
        return self.ask("POST", f"/v1/providers/{provider}/launch", body)

    def destroy(self, provider, id):
        return self.ask("DELETE", f"/v1/providers/{provider}/environments/{id}")

    def quota(self, provider):
        status, quota = self.ask("GET", f"/v1/providers/{provider}/quota")
        assert status == 200, (status, quota)
        return quota


def until(what, check, seconds=60):
    deadline = time.monotonic() + seconds
    while True:
        try:
            if check():
                return
        except (OSError, AssertionError, http.client.HTTPException):
            pass
        assert time.monotonic() < deadline, f"not within {seconds}s: {what}"
        time.sleep(0.2)


def step(what, ok, said):
    print(("ok    " if ok else "WRONG ") + what)
    print("      " + json.dumps(said)[:400])
    step.wrong += not ok


step.wrong = 0


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("config", type=pathlib.Path)
    options.add_argument("machine")
    options.add_argument("engine")
    options.add_argument("--bin", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2] / "target/debug")
    options = options.parse_args()
    machine, engine = options.machine, options.engine
    scratch = pathlib.Path(tempfile.mkdtemp(prefix="dd-", dir="/tmp"))
    running = {}

    def start(name, home, *command):
        log = open(scratch / f"{name}.log", "a")
        env = {**os.environ, "TENDER_ROOT": str(home)}
        running[name] = subprocess.Popen([options.bin / command[0], *command[1:]], env=env, stdout=log, stderr=log)

    def tender(home, *command):
        env = {**os.environ, "TENDER_ROOT": str(home)}
        return subprocess.run([options.bin / "tender", *command], env=env, check=True, capture_output=True, text=True).stdout

    callers = []
    try:
        homes = [scratch / "one", scratch / "two"]
        identities = []
        for home in homes:
            home.mkdir(mode=0o700)
            start(home.name, home, "tender", "serve")
            until("Tender serves", lambda: (home / "runtime/control").exists())
            identities.append(json.loads(tender(home, "--json", "identity")))
        for home, peer in zip(homes, reversed(identities)):
            tender(home, "trust", "add", "--name", "peer", "--socket", peer["peer_socket"], peer["key"])
        config = scratch / "drydock.toml"
        audience = f'[publication]\naudience = ["{identities[1]["fingerprint"]}"]\n\n'
        config.write_text(audience + options.config.read_text())
        local = scratch / "run/drydock.sock"
        local.parent.mkdir(mode=0o700)

        def serve():
            start("drydockd", homes[0], "drydockd", "--config", str(config), "--socket", str(local))
            for caller in callers:
                until(f"drydockd answers {caller.name}", lambda: caller.ask("GET", "/v1/hello")[0] == 200)
            for provider in {machine, engine}:
                until(f"{provider} is ready", lambda: callers[0].quota(provider))

        scope = f'tender/{identities[0]["fingerprint"]}'
        binding = tender(homes[1], "path", scope, "drydock/api").strip()
        callers += [Caller("the local caller", local), Caller("the Tender caller", binding)]
        one, two = callers
        serve()

        limit = one.quota(engine)["machine_memory"]["limit_bytes"] // GIB
        half, quarter = limit // 2, limit // 4
        print(f"{engine}'s machine: {limit} GiB for environments\n")

        _, a = one.launch(engine, half)
        _, b = two.launch(engine, quarter)
        step(f"each caller launches in {engine}: {half} and {quarter} GiB", "id" in a and "id" in b, [a, b])
        lists = [set(caller.environments(engine)) for caller in callers]
        step("each lists its own alone", lists == [{a["id"]}, {b["id"]}], [sorted(ids) for ids in lists])
        status, said = two.destroy(engine, a["id"])
        step("a destroy of the other's is answered 404, missing environment", status == 404 and said.get("missing") == "environment", said)
        row = next(row for row in one.quota(engine)["resources"] if row["key"]["resource"] == "memory")
        step(f"in_use is what {engine} granted", row.get("in_use") == (half + quarter) * GIB, row)
        status, said = one.launch(engine, half)
        step(f"{half} GiB more is refused, with the memory free and asked", status == 402, said)
        whole = one.launch(machine, half) if machine != engine else (status, said)
        step(f"so is a vessel of {half} GiB on {machine}", whole[0] == 402, whole[1])

        running["drydockd"].terminate()
        running.pop("drydockd").wait(60)
        serve()
        lists = [set(caller.environments(engine)) for caller in callers]
        step("after a restart of drydockd each lists its own alone", lists == [{a["id"]}, {b["id"]}], [sorted(ids) for ids in lists])

        one.destroy(engine, a["id"])
        status, c = one.launch(engine, half)
        step(f"once the first is destroyed, {half} GiB fit", status == 200, c)
        one.destroy(engine, c["id"])
        two.destroy(engine, b["id"])
        status, vessel = two.launch(machine, limit)
        step(f"a vessel of the whole {limit} GiB is placed on the empty {machine}", status == 200, vessel)
        status, said = one.launch(engine, 1)
        step(f"beside it {engine} has no room for 1 GiB", status == 402, said)
    finally:
        for caller in callers:
            for provider in {machine, engine}:
                try:
                    for id in caller.environments(provider):
                        print(f"destroyed {id} of {provider}:", caller.destroy(provider, id)[0])
                except (OSError, AssertionError, http.client.HTTPException) as error:
                    print(f"NOT CLEANED: {provider}, for {caller.name}: {error}")
        for process in reversed(list(running.values())):
            process.terminate()
            process.wait(60)
        if step.wrong == 0:
            shutil.rmtree(scratch)
        else:
            print(f"logs: {scratch}")
    print("\nwrong: " + str(step.wrong))
    return step.wrong > 0


if __name__ == "__main__":
    raise SystemExit(main())
