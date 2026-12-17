"""lab-fleet-promote-follow, driven through its command line against a stand-in Forgejo and ntfy."""
import json
import queue
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).parent
WAIT = 60


def run(run_id, status="success", workflow="fleet-candidates.yml", event="workflow_dispatch", commit=None):
    return {"id": run_id, "status": status, "workflow_id": workflow, "trigger_event": event,
            "commit_sha": f"{run_id:040x}" if commit is None else commit}


class StandIn:
    def __init__(self):
        self.runs = []
        self.listings = queue.Queue()
        self.connections = queue.Queue()
        self.starts = queue.Queue()
        self.commits = queue.Queue()
        self.refuse_starts = False
        self.streams = []
        stand_in = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.0"

            def log_message(self, *_):
                pass

            def do_GET(self):
                url = urlsplit(self.path)
                if url.path == "/api/v1/repos/lab/flotilla/actions/runs":
                    if self.headers.get("Authorization") != "token actions-read":
                        self.send_error(403)
                        return
                    body = json.dumps({"workflow_runs": stand_in.runs, "total_count": len(stand_in.runs)}).encode()
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    stand_in.listings.put(parse_qs(url.query))
                elif url.path == "/fleet-candidates/json":
                    if self.headers.get("Authorization") != "Bearer ntfy-read":
                        self.send_error(403)
                        return
                    events = queue.Queue()
                    stand_in.streams.append(events)
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(b'{"id":"o","event":"open","topic":"fleet-candidates"}\n')
                    self.wfile.flush()
                    stand_in.connections.put((parse_qs(url.query).get("since", [None])[0], events))
                    while (message := events.get()) is not None:
                        self.wfile.write(json.dumps({"id": message, "event": "message", "message": "run success"}).encode() + b"\n")
                        self.wfile.flush()
                else:
                    self.send_error(404)

            def do_POST(self):
                # The chain's start command reports here: /start/<run>[/<commit>].
                parts = self.path.split("/")
                stand_in.starts.put(int(parts[2]))
                if len(parts) > 3:
                    stand_in.commits.put(parts[3])
                self.send_response(500 if stand_in.refuse_starts else 200)
                self.send_header("Content-Length", "0")
                self.end_headers()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self):
        for stream in self.streams:
            stream.put(None)
        self.server.shutdown()
        self.server.server_close()


class PromoteFollowTests(unittest.TestCase):
    def setUp(self):
        self.stand_in = StandIn()
        self.addCleanup(self.stand_in.close)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.records = self.root / "records"
        self.records.mkdir()
        (self.root / "read-token").write_text("actions-read\n")
        (self.root / "ntfy-token").write_text("ntfy-read\n")
        self.config = self.root / "ntfy.json"
        self.config.write_text(json.dumps({"ntfy_url": self.stand_in.url, "ntfy_token_file": str(self.root / "ntfy-token")}))
        self.hold = self.root / "hold"

    def follow(self, start="{run}"):
        follower = subprocess.Popen(
            [sys.executable, ROOT / "lab-fleet-promote-follow", "--server-url", self.stand_in.url,
             "--read-token-file", self.root / "read-token", "--records-dir", self.records, "--state-dir", self.root / "state",
             "--ntfy-config", self.config, "--hold-file", self.hold,
             "--", "curl", "-sf", "-X", "POST", f"{self.stand_in.url}/start/{start}"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(lambda: follower.poll() is not None or (follower.kill(), follower.wait()))
        return follower

    def connected(self):
        return self.stand_in.connections.get(timeout=WAIT)

    def listed(self):
        return self.stand_in.listings.get(timeout=WAIT)

    def ended(self, follower, events):
        events.put(None)
        output, _ = follower.communicate(timeout=WAIT)
        self.assertEqual(follower.returncode, 1, output)
        self.assertIn("fleet-candidates stream closed", output)
        return output

    def test_connecting_starts_only_the_newest_successful_candidate_run_above_every_promoted_one(self):
        (self.records / "988").write_text("generation\n")
        self.stand_in.runs = [run(993, status="failure"), run(992), run(991, workflow="ci.yml"), run(990),
                              run(989, event="push"), run(987)]
        follower = self.follow()
        _, events = self.connected()
        query = self.listed()
        self.assertEqual((query["status"], query["event"]), (["success"], ["workflow_dispatch"]))
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 992)
        output = self.ended(follower, events)
        self.assertIn("run 990 is superseded by run 992", output)
        self.assertNotIn("run 987", output)
        self.assertTrue(self.stand_in.starts.empty())

    # #4862: the chain names the run's orchestration commit, which lab-release-bootstrap runs
    # the release tools from; a run naming none is not started.
    def test_the_chain_command_names_the_runs_orchestration_commit(self):
        self.stand_in.runs = [run(995)]
        follower = self.follow("{run}/{commit}")
        _, events = self.connected()
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 995)
        self.assertEqual(self.stand_in.commits.get(timeout=WAIT), f"{995:040x}")
        self.ended(follower, events)

    def test_a_run_naming_no_commit_is_not_started_when_the_chain_needs_one(self):
        self.stand_in.runs = [run(996, commit="main")]
        follower = self.follow("{run}/{commit}")
        _, events = self.connected()
        self.listed()
        output = self.ended(follower, events)
        self.assertIn("run 996 names no orchestration commit ('main'); it is not started", output)
        self.assertTrue(self.stand_in.starts.empty())

    def test_a_message_wakes_the_follower_and_each_run_starts_at_most_once(self):
        self.stand_in.runs = [run(1000)]
        follower = self.follow()
        _, events = self.connected()
        self.listed()
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 1000)
        self.stand_in.runs = [run(1001), run(1000)]
        events.put("m1")
        self.listed()
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 1001)
        events.put("m2")
        self.listed()
        self.ended(follower, events)
        self.assertTrue(self.stand_in.starts.empty())
        # A restarted follower subscribes from the last message and lists again: nothing new.
        follower = self.follow()
        since, events = self.connected()
        self.assertEqual(since, "m2")
        self.listed()
        self.ended(follower, events)
        self.assertTrue(self.stand_in.starts.empty())

    def test_a_chain_that_fails_to_start_is_not_started_again(self):
        self.stand_in.refuse_starts = True
        self.stand_in.runs = [run(1000)]
        follower = self.follow()
        _, events = self.connected()
        self.listed()
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 1000)
        events.put("m1")
        self.listed()
        output = self.ended(follower, events)
        self.assertIn("is not started again", output)
        self.assertTrue(self.stand_in.starts.empty())

    def test_the_hold_file_pauses_promotion_until_released(self):
        self.hold.touch()
        self.stand_in.runs = [run(1000)]
        follower = self.follow()
        _, events = self.connected()
        events.put("m1")
        output = self.ended(follower, events)
        self.assertEqual(output.count("lab-fleet-promote-follow: held"), 2)
        self.assertTrue(self.stand_in.listings.empty())
        self.hold.unlink()
        follower = self.follow()
        _, events = self.connected()
        self.assertEqual(self.stand_in.starts.get(timeout=WAIT), 1000)
        self.ended(follower, events)


if __name__ == "__main__":
    unittest.main()
