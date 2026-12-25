#!/usr/bin/env python3
import http.server
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import socketserver
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.parse import unquote

loader = importlib.machinery.SourceFileLoader('staging_scenario', str(Path(__file__).resolve().parents[1] / 'staging-lane' / 'scenario'))
spec = importlib.util.spec_from_loader(loader.name, loader)
scenario = importlib.util.module_from_spec(spec)
loader.exec_module(scenario)


class FakeDaemon:
    """A daemon with a live convoy; a call is recorded, `abandon` removes the convoy."""

    def __init__(self):
        self.calls = []
        self.live = {"launch-1"}

    def run(self, *args, limit=60):
        self.calls.append(args)
        if args[:3] == ("convoy", "launch-1", "explain"):
            return 0, "holding: crew stalled: dummy stall evidence", ""
        if args[:2] == ("convoy", "abandon"):
            self.live.discard(args[2])
            return 0, "{}", ""
        return 0, "", ""


class FakeDrydockd(socketserver.UnixStreamServer):
    """drydockd's API on a Unix socket: it declares `providers`, launches one vessel per call and
    records every request."""

    def __init__(self, path, providers):
        self.providers = providers
        self.requests = []
        self.vessels = set()
        super().__init__(str(path), Handler)


class Handler(http.server.BaseHTTPRequestHandler):
    def answer(self, status, body=None):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.server.requests.append(("GET", self.path))
        self.answer(200, self.server.providers) if self.path == "/v1/providers" else self.answer(404, {"error": "not found"})

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.requests.append(("POST", self.path))
        provider = self.path.split("/")[3]
        vessel = f"{provider}-vessel-{len(self.server.requests)}"
        self.server.vessels.add(vessel)
        self.answer(200, {"id": vessel, "provider": provider, "state": {"state": "running"}, "egress": {"policy": "open"}})

    def do_DELETE(self):
        self.server.requests.append(("DELETE", self.path))
        self.server.vessels.discard(self.path.rsplit("/", 1)[1])
        self.answer(204)

    def log_message(self, *_):
        pass


def engine(name):
    return {"provider": name, "module": "docker_engine"}


class Drydockd(unittest.TestCase):
    """The scenario's drydockd step, run through `Scenario.run` with the convoy steps stood in for."""

    def run_lane(self, providers=None, calls=0):
        """`calls` is how many requests the run makes of drydockd, each answered in turn."""
        with tempfile.TemporaryDirectory() as home:
            socket_path = Path(home, "drydock.sock")
            server = serving = None
            if providers is not None:
                server = FakeDrydockd(socket_path, providers)
                serving = threading.Thread(target=lambda: [server.handle_request() for _ in range(calls)])
                serving.start()
            try:
                with patch.object(scenario, "LANE", Path(home)), patch.object(scenario, "DRYDOCK_SOCKET", socket_path):
                    run = scenario.Scenario({"name": "b3", "peer": "b5"}, "g", 60)
                    noop = lambda: "ok"
                    with patch.object(run, "daemon", noop), patch.object(run, "replication", noop), \
                            patch.object(run, "seed", noop), patch.object(run, "dispatch", noop), \
                            patch.object(run, "lands", noop), patch.object(run, "peer_replica", noop):
                        passed = run.run()
                    result = json.loads(next(Path(home, "results").glob("*.json")).read_text())
            finally:
                if server:
                    serving.join()
                    server.server_close()
        return passed, result, server

    def step(self, result):
        return next(step for step in result["steps"] if step["step"] == "drydockd")

    def test_lane_fails_without_drydockd(self):
        passed, result, _ = self.run_lane()
        self.assertFalse(passed)
        self.assertFalse(self.step(result)["passed"])
        self.assertIn("drydockd does not answer on", self.step(result)["detail"])
        self.assertNotIn("replication", [step["step"] for step in result["steps"]])

    def test_lane_fails_when_drydockd_declares_no_docker_engine(self):
        passed, result, server = self.run_lane([{"provider": "daytona", "module": "daytona"}], calls=1)
        self.assertFalse(passed)
        self.assertIn("declares no docker_engine instance: daytona (daytona)", self.step(result)["detail"])
        self.assertEqual(server.requests, [("GET", "/v1/providers")])

    def test_vessel_is_launched_through_drydockd_and_destroyed(self):
        passed, result, server = self.run_lane([{"provider": "daytona", "module": "daytona"}, engine("staging-b3-docker")], calls=3)
        self.assertTrue(passed, result)
        vessel = result["drydock_vessel"]
        self.assertEqual(vessel["provider"], "staging-b3-docker")
        self.assertTrue(vessel["destroyed"])
        self.assertEqual(server.requests, [
            ("GET", "/v1/providers"),
            ("POST", "/v1/providers/staging-b3-docker/launch"),
            ("DELETE", f"/v1/providers/staging-b3-docker/environments/{vessel['id']}"),
        ])
        self.assertEqual(server.vessels, set())


class SeededDaemon:
    """A daemon whose tables hold the seeded catalog, with a designation naming `fleet` and `homes`."""

    def __init__(self, fleet, homes=("a" * 64,)):
        self.homes = list(homes)
        self.tables = {"fulfilment_kind": [{}], "project": [{}], "workflow_template": [{}], "fleet_designation": [{"fleet": fleet}],
                       "fleet_designation_homes": [{"value": home} for home in homes]}

    def rows(self, table, condition, deadline, what):
        return self.tables[table]

    def await_row(self, table, condition, deadline, what):
        return self.rows(table, condition, deadline, what)[0]


class Seed(unittest.TestCase):
    # A store seeded under one fleet name and a daemon.toml naming another fails the lane (#5278):
    # the daemon starts, and nothing else in the scenario notices.
    def test_the_stored_fleet_name_is_daemon_tomls(self):
        with tempfile.TemporaryDirectory() as home:
            daemon_toml = Path(home, "daemon.toml")
            daemon_toml.write_text('fleet = "staging"\n')
            for stored in ("staging", "lab", None):
                run = scenario.Scenario({"name": "b3", "peer": "b5", "seed": True, "crews": "b3"}, "g", 60)
                run.here, run.host = SeededDaemon(stored), "b3"
                with self.subTest(stored), patch.object(scenario, "DAEMON_TOML", daemon_toml):
                    if stored == "staging":
                        self.assertIn("fleet staging", run.seed())
                    else:
                        with self.assertRaisesRegex(scenario.StepFailed, f"names fleet {stored}, and .* names staging"):
                            run.seed()

    # Without homes listed no host serves another (#5372): the lane says so where it seeds.
    def test_a_stored_designation_without_homes_fails_the_lane(self):
        with tempfile.TemporaryDirectory() as home:
            daemon_toml = Path(home, "daemon.toml")
            daemon_toml.write_text('fleet = "staging"\n')
            run = scenario.Scenario({"name": "b3", "peer": "b5", "seed": True, "crews": "b3"}, "g", 60)
            run.here, run.host = SeededDaemon("staging", homes=()), "b3"
            with patch.object(scenario, "DAEMON_TOML", daemon_toml), self.assertRaisesRegex(scenario.StepFailed, "lists no homes"):
                run.seed()

    # A lane seeded from nothing: the catalog's designation lists this host and its peer.
    def test_the_seed_host_has_the_catalog_list_both_hosts_as_homes(self):
        class Unseeded(SeededDaemon):
            seeded = False

            def rows(self, table, *args):
                return super().rows(table, *args) if self.seeded else []

            def run(self, *args, **_):
                self.seeded = args[:3] == ("manifest", "apply", "--file")
                return 0, "", ""

            def tender_fingerprint(self):
                return self.homes[0]
        with tempfile.TemporaryDirectory() as home:
            daemon_toml, emitted, emitter = Path(home, "daemon.toml"), Path(home, "emitted"), Path(home, "emitter")
            daemon_toml.write_text('fleet = "staging"\n')
            document = {"kind": "Project", "metadata": {"name": "fleet"}}
            Path(home, "project.json").write_text(json.dumps(document))
            emitter.write_text(f'#!/bin/sh\necho "$@" >{emitted}\necho {home}/project.json\n')
            emitter.chmod(0o755)
            run = scenario.Scenario({"name": "b3", "peer": "b5", "seed": True, "crews": "b3"}, "g", 60)
            run.here, run.there, run.host = Unseeded("staging", homes=("a" * 64,)), Unseeded("staging", homes=("b" * 64,)), "b3"
            with patch.object(scenario, "DAEMON_TOML", daemon_toml), patch.object(run, "catalog_emitter", lambda: str(emitter)):
                run.seed()
            self.assertIn(f"--home {'a' * 64} --home {'b' * 64}", emitted.read_text())


class Tables(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    """The daemon's socket, answering one watch: `rows` as they are, then each message of `after`
    once `created` is set."""
    daemon_threads = True

    def __init__(self, path, rows, after):
        self.rows, self.after, self.created, self.asked = rows, after, threading.Event(), []
        super().__init__(str(path), Watched)


class Watched(http.server.BaseHTTPRequestHandler):
    # Chunked, as the daemon streams a watch. An HTTP/1.0 answer ends with its connection, and
    # http.client would end the bridge on reading its headers.
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.server.asked.append(unquote(self.path))
        self.send_response(200)
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        self.say({"type": "rows", "rows": self.server.rows, "partial": False}, {"type": "synced"}, {"type": "progress"})
        self.server.created.wait(10)
        self.say(*self.server.after)
        self.wfile.write(b"0\r\n\r\n")
        self.close_connection = True

    def say(self, *messages):
        for message in messages:
            line = json.dumps(message).encode() + b"\n"
            self.wfile.write(b"%x\r\n%s\r\n" % (len(line), line))

    def log_message(self, *_):
        pass


class CreatingDaemon(scenario.Daemon):
    """This host's daemon, that admits what it is asked to create, and explains its launch as `explained`."""

    def __init__(self, tables=None, explained=None):
        super().__init__()
        self.tables, self.explained, self.waited = tables, explained, []

    def run(self, *args, limit=60):
        if args[2] == "create":
            self.tables.created.set()
            return 0, json.dumps({"kind": "convoy_started", "name": f"{args[1]}@fleet"}), ""
        assert args[2] == "explain", args
        return 0, json.dumps(self.explained), ""

    def wait(self, leaf, deadline, what):
        self.waited.append(leaf)


class Dispatch(unittest.TestCase):
    """The launch the scenario follows is the one its create admitted, read from the `convoys` table."""

    def dispatch(self, rows=(), after=()):
        with tempfile.TemporaryDirectory() as home:
            path = Path(home, "flotilla.sock")
            tables = Tables(path, list(rows), list(after))
            serving = threading.Thread(target=tables.serve_forever)
            serving.start()
            try:
                run = scenario.Scenario({"name": "b3", "peer": "b5"}, "g", 60)
                run.here, run.kind = CreatingDaemon(tables), "dummy-crews-b3"
                with patch.object(scenario, "DAEMON_SOCKET", path):
                    run.dispatch()
                return run, tables
            finally:
                tables.created.set()
                tables.shutdown()
                serving.join()
                tables.server_close()

    def test_launch_is_the_row_that_arrives_after_the_create(self):
        run, tables = self.dispatch(after=[{"type": "upsert", "key": ["convoy-7#1"], "row": {"metadata.name": "convoy-7#1"}}])
        self.assertEqual(run.launch, "convoy-7#1")
        self.assertEqual(tables.asked, [f'/tables/convoys/rows?watch=true&where=spec.role == "{run.convoy}"'])

    def test_a_launch_already_holding_the_role_is_refused_before_the_create(self):
        with self.assertRaisesRegex(scenario.StepFailed, "already launched as convoy-6#1"):
            self.dispatch(rows=[{"metadata.name": "convoy-6#1"}])

    def test_a_watch_that_ends_or_resyncs_fails_the_step(self):
        with self.assertRaisesRegex(scenario.StepFailed, "ended"):
            self.dispatch()
        with self.assertRaisesRegex(scenario.StepFailed, "resynced: replaced"):
            self.dispatch(after=[{"type": "resync", "reason": "replaced"}])


class PeerTables(unittest.TestCase):
    """The peer's tables are read as this daemon's are, over the bridge ssh runs there."""

    HOST = {"resource.name": "b5"}

    def awaited(self, tables, bridge):
        with tempfile.TemporaryDirectory() as home:
            path, ssh = Path(home, "flotilla.sock"), Path(home, "ssh")
            served = Tables(path, *tables)
            served.created.set()
            serving = threading.Thread(target=served.serve_forever)
            serving.start()
            # Stands in for ssh, at the process boundary: `bridge` is what the peer runs.
            ssh.write_text(f"#!/usr/bin/env python3\nSOCKET = {str(path)!r}\n{bridge}")
            ssh.chmod(0o755)
            try:
                with patch.dict(scenario.ENV, {"PATH": f"{home}:{scenario.ENV['PATH']}"}):
                    return scenario.Daemon("b5").await_row("host", scenario.named("b5"), time.monotonic() + 20, "the Host"), served
            finally:
                served.shutdown()
                serving.join()
                served.server_close()

    BRIDGE = """
import os, socket, sys, threading
assert "daemon-bridge" in sys.argv[-1], sys.argv
there = socket.socket(socket.AF_UNIX)
there.connect(SOCKET)
def ask():
    while data := os.read(0, 4096):
        there.sendall(data)
threading.Thread(target=ask, daemon=True).start()
while data := there.recv(4096):
    os.write(1, data)
"""

    def test_a_row_held_or_arriving_is_found(self):
        for tables in (([self.HOST], []), ([], [{"type": "upsert", "row": self.HOST}])):
            with self.subTest(tables):
                row, served = self.awaited(tables, self.BRIDGE)
                self.assertEqual(row, self.HOST)
                self.assertEqual(served.asked, ['/tables/host/rows?watch=true&where=resource.name == "b5"'])

    def test_a_peer_that_cannot_be_reached_is_named_with_what_ssh_said(self):
        with self.assertRaisesRegex(scenario.StepFailed, "the Host on b5: the daemon does not answer: no route to b5"):
            self.awaited(([], []), 'import sys\nsys.exit("no route to b5")\n')


class Lands(unittest.TestCase):
    def lands(self, disposition="merged", state="kept", accepted=True):
        run = scenario.Scenario({"name": "b3", "peer": "b5", "seed": True}, "g", 60)
        run.launch = "convoy-7#1"
        run.here = CreatingDaemon(explained={
            "settlement": {"mode": "world_terminal", "satisfied": True, "disposition": disposition},
            "promises": [
                {"id": "template/decision-ledger", "kind": "decision-ledger", "state": "kept",
                 "submissions": [{"reference": "artifact-1", "verdict": {"accepted": True}}]},
                {"id": "template/pr", "kind": "pr", "state": state,
                 "submissions": [{"reference": "cr/f/s/1", "verdict": {"accepted": False}},
                                 {"reference": "cr/f/s/2", "verdict": {"accepted": accepted} if accepted is not None else None}]},
            ],
        })
        return run.lands(), run

    def test_landed_convoy_names_the_change_request_its_kept_promise_accepted(self):
        said, run = self.lands()
        self.assertIn("cr/f/s/2", said)
        self.assertNotIn("cr/f/s/1", said)
        self.assertEqual(run.here.waited[0], "convoy/convoy-7#1 .status.phase == Landed")

    def test_other_ends_fail(self):
        for ended in ({"disposition": "closed-unmerged"}, {"disposition": None}, {"state": "open"}, {"accepted": None}):
            with self.subTest(ended), self.assertRaises(scenario.StepFailed):
                self.lands(**ended)


class FailedRun(unittest.TestCase):
    def run_failing(self):
        here = FakeDaemon()
        with tempfile.TemporaryDirectory() as home, patch.object(scenario, 'LANE', Path(home)):
            lane = {"name": "b5", "peer": "b3"}
            run = scenario.Scenario(lane, "c1754af", 60)
            run.here = here

            def lands():
                run.launch = "launch-1"
                raise scenario.StepFailed("dummy crew stalled")
            with patch.object(run, 'daemon', lambda: "b5"), patch.object(run, 'drydockd', lambda: "v"), \
                    patch.object(run, 'replication', lambda: "r"), \
                    patch.object(run, 'seed', lambda: "s"), patch.object(run, 'dispatch', lambda: "d"), \
                    patch.object(run, 'lands', lands):
                passed = run.run()
            result = json.loads(next(Path(home, "results").glob("*.json")).read_text())
        return passed, result, here

    def test_failed_step_abandons_convoy_and_records_explain(self):
        passed, result, here = self.run_failing()
        self.assertFalse(passed)
        self.assertEqual(here.live, set())
        self.assertIn("dummy stall evidence", result["diagnosis"]["explain"])
        self.assertTrue(result["diagnosis"]["abandoned"])
        abandon = next(c for c in here.calls if c[:2] == ("convoy", "abandon"))
        self.assertIn("c1754af", abandon[abandon.index("--reason") + 1])

    def test_passed_run_leaves_convoy_alone(self):
        here = FakeDaemon()
        with tempfile.TemporaryDirectory() as home, patch.object(scenario, 'LANE', Path(home)):
            run = scenario.Scenario({"name": "b5", "peer": "b3"}, "g", 60)
            run.here = here
            noop = lambda: "ok"

            def dispatch():
                run.launch = "launch-1"
                return "ok"
            with patch.object(run, 'daemon', noop), patch.object(run, 'drydockd', noop), \
                    patch.object(run, 'replication', noop), patch.object(run, 'seed', noop), \
                    patch.object(run, 'dispatch', dispatch), patch.object(run, 'lands', noop), patch.object(run, 'peer_replica', noop):
                self.assertTrue(run.run())
        self.assertEqual(here.calls, [])


if __name__ == '__main__':
    unittest.main()
