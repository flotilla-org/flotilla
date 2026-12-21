#!/usr/bin/env python3
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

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
            with patch.object(run, 'daemon', lambda: "b5"), patch.object(run, 'replication', lambda: "r"), \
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
            with patch.object(run, 'daemon', noop), patch.object(run, 'replication', noop), patch.object(run, 'seed', noop), \
                    patch.object(run, 'dispatch', dispatch), patch.object(run, 'lands', noop), patch.object(run, 'peer_replica', noop):
                self.assertTrue(run.run())
        self.assertEqual(here.calls, [])


if __name__ == '__main__':
    unittest.main()
