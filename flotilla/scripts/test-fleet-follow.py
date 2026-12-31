#!/usr/bin/env python3
"""`fleet-install channel` and `fleet-install follow`, driven through the installer's command line.

Run by scripts/fleet-install-tests/follow.sh, whose fixtures.sh builds the generation fixtures and the process
doubles (systemctl, loginctl, the package-store curl) this suite installs with. One stand-in
server plays Forgejo's raw-file API for the channel repository and ntfy's JSON stream and publish
endpoints; the suite waits on what that server receives, never on a clock.
"""
import hashlib
import json
import os
import plistlib
import queue
import signal
import subprocess
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

INSTALLER = os.environ["FLEET_TEST_INSTALLER"]
ROOT = Path(os.environ["FLEET_TEST_ROOT"])
FAKE_BIN = os.environ["FLEET_TEST_FAKE_BIN"]
FIXTURES = Path(os.environ["FLEET_TEST_FIXTURE_ROOT"])
GENERATION_ONE, GENERATION_TWO, GENERATION_REFUSED = os.environ["FLEET_TEST_GENERATIONS"].split()
FLOTILLA = {generation: generation.split("-f")[1].split("-c")[0] * 4 for generation in (GENERATION_ONE, GENERATION_TWO, GENERATION_REFUSED)}
CHANNEL_TOKEN = "channel-token"
NTFY_TOKEN = "ntfy-token"
WAIT = 120
HOST = os.uname().nodename.split(".")[0]


def manifest_sha256(generation):
    return hashlib.sha256((FIXTURES / generation / "generation.json").read_bytes()).hexdigest()


def channel(sequence, generation, digest=None, platform="linux-x86_64", name="dev"):
    return {
        "schema": 1,
        "channel": name,
        "sequence": sequence,
        "flotilla": FLOTILLA[generation][:40],
        "generations": {platform: {"generation": generation, "manifest_sha256": digest or manifest_sha256(generation)}},
    }


class StandIn:
    """Forgejo's raw channel file and ntfy's topics, as the follower uses them."""

    def __init__(self):
        self.channel = None
        self.candidate = None
        self.reads = queue.Queue()
        self.candidate_reads = queue.Queue()
        self.connections = queue.Queue()
        self.posts = queue.Queue()
        self.streams = []
        stand_in = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.0"

            def log_message(self, *_):
                pass

            def do_GET(self):
                url = urlsplit(self.path)
                if url.path == "/api/v1/repos/lab/fleet-channels/raw/channels/dev.json":
                    stand_in.serve_channel(self, parse_qs(url.query), stand_in.channel, stand_in.reads)
                elif url.path == "/api/v1/repos/lab/fleet-channels/raw/channels/candidate.json":
                    stand_in.serve_channel(self, parse_qs(url.query), stand_in.candidate, stand_in.candidate_reads)
                elif url.path == "/fleet-channels/json":
                    stand_in.serve_stream(self, parse_qs(url.query).get("since", [None])[0])
                else:
                    self.send_error(404)

            def do_POST(self):
                if self.path != "/fleet-status" or self.headers.get("Authorization") != f"Bearer {NTFY_TOKEN}":
                    self.send_error(403)
                    return
                body = self.rfile.read(int(self.headers["Content-Length"])).decode()
                stand_in.posts.put((self.headers.get("Title"), body))
                self.send_response(200)
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"{}")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self):
        for stream in self.streams:
            stream.put(None)
        self.server.shutdown()
        self.server.server_close()

    def serve_channel(self, handler, query, document, reads):
        if handler.headers.get("Authorization") != f"token {CHANNEL_TOKEN}" or query.get("ref") != ["main"]:
            handler.send_error(403)
            return
        content = json.dumps(document).encode()
        etag = f'"{hashlib.sha256(content).hexdigest()}"'
        unchanged = handler.headers.get("If-None-Match") == etag
        reads.put(304 if unchanged else 200)
        handler.send_response(304 if unchanged else 200)
        handler.send_header("ETag", etag)
        handler.send_header("Content-Length", "0" if unchanged else str(len(content)))
        handler.end_headers()
        if not unchanged:
            handler.wfile.write(content)

    def serve_stream(self, handler, since):
        if handler.headers.get("Authorization") != f"Bearer {NTFY_TOKEN}":
            handler.send_error(403)
            return
        events = queue.Queue()
        self.streams.append(events)
        handler.send_response(200)
        handler.send_header("Content-Type", "application/x-ndjson")
        handler.end_headers()
        handler.wfile.write(b'{"id":"open","event":"open","topic":"fleet-channels"}\n')
        handler.wfile.flush()
        self.connections.put((since, events))
        while (message := events.get()) is not None:
            handler.wfile.write(json.dumps({"id": message, "event": "message", "topic": "fleet-channels",
                                            "message": "channel refs/heads/main 0000"}).encode() + b"\n")
            handler.wfile.flush()


class FollowTests(unittest.TestCase):
    def setUp(self):
        self.stand_in = StandIn()
        self.addCleanup(self.stand_in.close)
        self.home = Path(tempfile.mkdtemp(dir=ROOT, prefix="follow-home."))
        config = self.home / ".config/flotilla"
        config.mkdir(parents=True)
        for name, token in (("fleet-reader-token", "test-token"), ("fleet-channel-token", CHANNEL_TOKEN),
                            ("fleet-ntfy-token", NTFY_TOKEN)):
            (config / name).write_text(token + "\n")
            (config / name).chmod(0o600)
        (config / "daemon.toml").write_text('fleet = "fixtures"\n')
        (config / "fleet-follow.json").write_text(json.dumps({"ntfy_url": self.stand_in.url}))
        self.fleet_root = self.home / ".local/opt/flotilla-fleet"
        self.systemctl_log = Path(f"{self.home}.systemctl.log")
        self.followers = []
        self.addCleanup(self.stop_followers)

    def stop_followers(self):
        for follower in self.followers:
            if follower.poll() is None:
                os.killpg(follower.pid, signal.SIGKILL)
                follower.wait()

    def environment(self, darwin=False, **extra):
        platform = {
            "FLEET_INSTALL_UNAME_S": "Darwin",
            "FLEET_INSTALL_UNAME_M": "arm64",
            "XDG_STATE_HOME": str(self.home / ".local/state"),
            "LAUNCHCTL_LOG": f"{self.home}.launchctl.log",
            "LAUNCHCTL_STATE": f"{self.home}/launchctl-state",
            "CODESIGN_LOG": f"{self.home}.codesign.log",
            "FLEET_INSTALL_ROOT": str(self.fleet_root),
            "FLEET_INSTALL_TESTING": "1",
            "FLEET_INSTALL_TEST_CODESIGN": f"{FAKE_BIN}/codesign",
        } if darwin else {"FLEET_INSTALL_UNAME_S": "Linux", "FLEET_INSTALL_UNAME_M": "x86_64"}
        return {
            **os.environ,
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "PATH": f"{self.home}/.local/bin:{FAKE_BIN}:{os.environ['PATH']}",
            "SHELL": f"{FAKE_BIN}/zsh",
            "LOGIN_SHELL_PATH": f"{self.home}/.local/bin:{FAKE_BIN}:/usr/bin:/bin",
            "FIXTURE_ROOT": str(FIXTURES),
            "SYSTEMCTL_LOG": str(self.systemctl_log),
            "LOGINCTL_LOG": f"{self.home}.loginctl.log",
            "TENDER_LOG": f"{self.home}.tender.log",
            **platform,
            "FLEET_INSTALL_API_URL": f"{self.stand_in.url}/api/v1",
            "FLEET_INSTALL_PACKAGE_URL": "https://test.invalid/api/packages",
            "FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS": "30",
            "FLEET_CANARY_LOG": f"{self.home}.canary.log",
            **extra,
        }

    def install(self, *args, expect=0, darwin=False):
        result = subprocess.run([INSTALLER, *args], env=self.environment(darwin), capture_output=True, text=True)
        self.assertEqual(result.returncode, expect, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def install_from_channel(self, sequence, generation):
        self.stand_in.channel = channel(sequence, generation)
        self.install("channel", "dev")
        self.assertEqual(self.read(), 200)

    def current(self):
        return os.path.basename(os.readlink(self.fleet_root / "current"))

    def follow(self, **extra):
        log = open(f"{self.home}.follow.{len(self.followers)}.log", "w+")
        self.addCleanup(log.close)
        follower = subprocess.Popen([INSTALLER, "follow", "dev"], env=self.environment(**extra), stdout=log, stderr=subprocess.STDOUT,
                                    start_new_session=True)
        self.followers.append(follower)
        follower.log = log
        return follower

    def connected(self):
        return self.stand_in.connections.get(timeout=WAIT)

    def read(self):
        return self.stand_in.reads.get(timeout=WAIT)

    def post(self):
        return self.stand_in.posts.get(timeout=WAIT)

    def ended(self, follower, events):
        events.put(None)
        follower.wait(timeout=WAIT)
        follower.log.seek(0)
        output = follower.log.read()
        self.assertNotEqual(follower.returncode, 0, output)
        self.assertIn("the fleet-channels stream dropped", output)
        return output

    def test_channel_installs_the_generation_it_pins_and_starts_the_follower(self):
        self.stand_in.channel = channel(5, GENERATION_ONE)
        output = self.install("channel", "dev")
        self.assertIn(f"channel dev sequence 5 names {GENERATION_ONE}", output)
        self.assertEqual(self.current(), GENERATION_ONE)
        unit = (self.home / ".config/systemd/user/fleet-follow.service").read_text()
        self.assertIn('ExecStart="%h/.local/opt/flotilla-fleet/current/install.sh" follow dev\n', unit)
        calls = self.systemctl_log.read_text().splitlines()
        self.assertIn("--user enable fleet-follow.service", calls)
        self.assertEqual(calls[-1], "--user restart fleet-follow.service")

    def test_channel_naming_the_current_generation_follows_without_reinstalling(self):
        self.install(GENERATION_ONE)
        self.systemctl_log.write_text("")
        self.stand_in.channel = channel(5, GENERATION_ONE)
        output = self.install("channel", "dev")
        self.assertIn(f"generation {GENERATION_ONE} is current; following channel dev", output)
        self.assertNotIn("handing off activation", output)
        self.assertEqual(self.systemctl_log.read_text().splitlines(),
                         ["--user daemon-reload", "--user enable fleet-follow.service", "--user restart fleet-follow.service"])
        unit = (self.home / ".config/systemd/user/fleet-follow.service").read_text()
        self.assertIn('ExecStart="%h/.local/opt/flotilla-fleet/current/install.sh" follow dev\n', unit)
        self.assertIn(f"channel: dev sequence 5 names {GENERATION_ONE}", self.install("status"))

    def test_darwin_channel_install_bootstraps_the_follow_agent_and_never_unloads_it(self):
        self.stand_in.channel = channel(5, GENERATION_ONE, platform="darwin-aarch64")
        self.install("channel", "dev", darwin=True)
        self.stand_in.channel = channel(6, GENERATION_TWO, platform="darwin-aarch64")
        self.install("channel", "dev", darwin=True)
        self.assertEqual(self.current(), GENERATION_TWO)
        agent = self.home / "Library/LaunchAgents/work.flotilla.fleet-follow.plist"
        with open(agent, "rb") as plist:
            content = plistlib.load(plist)
        self.assertEqual(content["ProgramArguments"], [f"{self.fleet_root}/current/install.sh", "follow", "dev"])
        self.assertEqual(content["EnvironmentVariables"]["FLEET_INSTALL_ROOT"], str(self.fleet_root))
        self.assertTrue(content["KeepAlive"])
        calls = [line.split("|")[0] for line in Path(f"{self.home}.launchctl.log").read_text().splitlines()
                 if "work.flotilla.fleet-follow" in line]
        uid = os.getuid()
        self.assertEqual(calls, [f"enable gui/{uid}/work.flotilla.fleet-follow", f"print gui/{uid}/work.flotilla.fleet-follow",
                                 f"bootstrap gui/{uid} {agent}",
                                 f"enable gui/{uid}/work.flotilla.fleet-follow", f"print gui/{uid}/work.flotilla.fleet-follow",
                                 f"kickstart -k gui/{uid}/work.flotilla.fleet-follow"])

    def test_channel_refuses_a_manifest_other_than_the_one_it_pins(self):
        self.stand_in.channel = channel(5, GENERATION_ONE, digest="0" * 64)
        output = self.install("channel", "dev", expect=1)
        self.assertIn(f"not the {'0' * 64} channel dev pins; nothing changed", output)
        self.assertFalse((self.fleet_root / "current").exists())
        self.assertFalse((self.home / ".config/systemd/user/fleet-follow.service").exists())

    def test_channel_refuses_a_lower_sequence(self):
        self.stand_in.channel = channel(7, GENERATION_ONE)
        self.install("channel", "dev")
        self.stand_in.channel = channel(6, GENERATION_TWO)
        output = self.install("channel", "dev", expect=1)
        self.assertIn("channel dev is at sequence 6, lower than sequence 7 this host already installed from", output)
        self.assertEqual(self.current(), GENERATION_ONE)

    def test_status_names_what_the_followed_channel_names(self):
        self.stand_in.channel = channel(5, GENERATION_ONE)
        self.install("channel", "dev")
        self.stand_in.channel = channel(6, GENERATION_TWO)
        status = self.install("status")
        self.assertIn(f"current: {GENERATION_ONE} (peer protocol 20)", status)
        self.assertIn(f"channel: dev sequence 6 names {GENERATION_TWO} (peer protocol 21)", status)
        self.assertIn("warning: peer protocol changes from 20 to 21", status)

    def test_follower_installs_a_moved_channel_reports_and_continues_as_the_new_installer(self):
        self.install_from_channel(1, GENERATION_ONE)
        follower = self.follow()
        since, events = self.connected()
        self.assertIsNone(since)
        self.assertEqual(self.read(), 200)
        self.stand_in.channel = channel(2, GENERATION_TWO)
        events.put("m1")
        self.assertEqual(self.read(), 200)
        title, body = self.post()
        self.assertEqual(title, f"fleet-install {HOST}")
        self.assertEqual(body.splitlines(), [f"{HOST}: HEALTHY: generation {GENERATION_TWO} from channel dev sequence 2 is installed"])
        self.assertEqual(self.current(), GENERATION_TWO)
        # The same process, now the new generation's installer, subscribes from the message it
        # acted on and reads the channel again: unchanged.
        since, events = self.connected()
        self.assertEqual(since, "m1")
        self.assertEqual(self.read(), 304)
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())

    def status_of_update(self, **extra):
        """What the follower posts for its update to generation two, which stays installed."""
        self.install_from_channel(1, GENERATION_ONE)
        self.stand_in.channel = channel(2, GENERATION_TWO)
        follower = self.follow(**extra)
        self.connected()
        title, body = self.post()
        self.assertEqual(title, f"fleet-install {HOST}")
        self.assertEqual(self.current(), GENERATION_TWO)
        # It carries on as after any healthy install.
        _, events = self.connected()
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())
        healthy, *rest = body.splitlines()
        self.assertEqual(healthy, f"{HOST}: HEALTHY: generation {GENERATION_TWO} from channel dev sequence 2 is installed")
        return rest

    def test_status_carries_each_attention_line_of_a_healthy_install(self):
        charter = ["charter refused: ManifestRoot/manifest-1: fleet.yaml: bad",
                   "charter not fetched: ManifestRoot/manifest-2: charter source not fetched: no route to host"]
        self.assertEqual(self.status_of_update(FLEET_CHECK_EXIT="3", FLEET_CHECK_CHARTER="\n".join(charter)),
                         [f"fleet-install: ATTENTION: generation {GENERATION_TWO} stays installed, but this host needs attention: {line}"
                          for line in charter])

    def test_status_counts_attention_lines_too_long_to_post(self):
        charter = "\n".join(f"charter refused: ManifestRoot/manifest-{root}: {'x' * 2000}" for root in (1, 2))
        self.assertEqual(self.status_of_update(FLEET_CHECK_EXIT="3", FLEET_CHECK_CHARTER=charter),
                         ["fleet-install: ATTENTION: this host needs attention for 2 reasons, too long to post; "
                          "run `flotilla fleet check` on it to see them"])

    def test_failed_install_reports_unhealthy_and_is_not_retried_until_the_channel_moves(self):
        self.install_from_channel(1, GENERATION_ONE)
        follower = self.follow()
        _, events = self.connected()
        self.assertEqual(self.read(), 200)
        self.stand_in.channel = channel(2, GENERATION_REFUSED)
        events.put("m1")
        self.assertEqual(self.read(), 200)
        _, body = self.post()
        self.assertIn(f"UNHEALTHY: installing generation {GENERATION_REFUSED} from channel dev sequence 2 failed", body)
        self.assertIn(f"current is {GENERATION_ONE}", body)
        self.assertIn("incoming installer refused activation", body)
        since, events = self.connected()
        self.assertEqual(self.read(), 304)
        events.put("m2")
        self.assertEqual(self.read(), 304)
        self.ended(follower, events)
        # A restarted follower reads the same channel and still does not retry it.
        follower = self.follow()
        since, events = self.connected()
        self.assertEqual(since, "m2")
        self.assertEqual(self.read(), 304)
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())
        self.assertEqual(self.current(), GENERATION_ONE)

    def canary_runner(self):
        """Makes this host a canary runner moving `dev` in a bare repository standing in for lab/fleet-channels."""
        remote = self.home / "fleet-channels.git"
        seed = self.home / "seed"
        git = lambda *arguments: subprocess.run(["git", *arguments], check=True, capture_output=True, text=True).stdout
        git("init", "--quiet", "--bare", "--initial-branch=main", str(remote))
        git("clone", "--quiet", str(remote), str(seed))
        (seed / "channels").mkdir()
        (seed / "channels/dev.json").write_text(json.dumps(self.stand_in.channel))
        git("-C", str(seed), "add", "channels/dev.json")
        git("-C", str(seed), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "seed")
        git("-C", str(seed), "push", "--quiet", "origin", "HEAD:refs/heads/main")
        (self.home / ".config/flotilla/fleet-follow.json").write_text(json.dumps({
            "ntfy_url": self.stand_in.url,
            "canary": {"from": "candidate", "to": "dev", "push_url": str(remote),
                       "deploy_key": str(self.home / "deploy-key"), "known_hosts": str(self.home / "known_hosts")},
        }))
        return lambda: json.loads(git("--git-dir", str(remote), "show", "main:channels/dev.json"))

    def test_canary_runner_probes_the_candidate_generation_and_moves_dev_to_it(self):
        self.install_from_channel(1, GENERATION_ONE)
        committed_dev = self.canary_runner()
        self.stand_in.candidate = channel(4, GENERATION_TWO, name="candidate")
        follower = self.follow()
        _, events = self.connected()
        self.assertEqual(self.stand_in.candidate_reads.get(timeout=WAIT), 200)
        title, body = self.post()
        self.assertEqual(title, f"fleet-canary {HOST}")
        self.assertIn(f"HEALTHY: generation {GENERATION_TWO} from channel candidate sequence 4 passed its canary; "
                      "channel dev moved to sequence 2", body)
        self.assertEqual(Path(f"{self.home}.canary.log").read_text(), f"{self.fleet_root}/releases/{GENERATION_TWO}\n")
        self.assertEqual(committed_dev(), {**self.stand_in.candidate, "channel": "dev", "sequence": 2})
        # The runner installs only what dev names.
        self.assertEqual(self.read(), 200)
        self.assertEqual(self.current(), GENERATION_ONE)
        self.ended(follower, events)

    def test_failed_canary_reports_unhealthy_leaves_dev_and_is_not_rerun_until_the_candidate_moves(self):
        self.install_from_channel(1, GENERATION_ONE)
        committed_dev = self.canary_runner()
        self.stand_in.candidate = channel(4, GENERATION_TWO, name="candidate")
        follower = self.follow(FLEET_CANARY_EXIT="1")
        _, events = self.connected()
        self.assertEqual(self.stand_in.candidate_reads.get(timeout=WAIT), 200)
        _, body = self.post()
        self.assertIn(f"UNHEALTHY: the canary of generation {GENERATION_TWO} from channel candidate sequence 4 failed", body)
        self.assertIn("channel dev was not moved", body)
        self.assertEqual(committed_dev()["sequence"], 1)
        self.assertEqual(self.read(), 200)
        events.put("m1")
        self.assertEqual(self.stand_in.candidate_reads.get(timeout=WAIT), 304)
        self.assertEqual(self.read(), 304)
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())
        self.assertEqual(Path(f"{self.home}.canary.log").read_text().count("\n"), 1)
        # An operator runs it again without touching the records, as often as it takes: a rerun that
        # fails says so and leaves dev, one that passes moves it.
        for probe_exit, status, sequence in (("1", "UNHEALTHY", 1), ("0", "HEALTHY", 2)):
            rerun = subprocess.run([INSTALLER, "rerun-canary"], env=self.environment(FLEET_CANARY_EXIT=probe_exit),
                                   capture_output=True, text=True)
            self.assertEqual(rerun.returncode, int(probe_exit), rerun.stdout + rerun.stderr)
            self.assertIn(f"{status}: ", self.post()[1])
            self.assertEqual(committed_dev()["sequence"], sequence)
        self.assertEqual(committed_dev()["generations"], self.stand_in.candidate["generations"])

    def test_a_stopped_canary_is_no_result_and_runs_again(self):
        self.install_from_channel(1, GENERATION_ONE)
        committed_dev = self.canary_runner()
        self.stand_in.candidate = channel(4, GENERATION_TWO, name="candidate")
        # The canary's own status once a service manager's SIGTERM has ended it.
        follower = self.follow(FLEET_CANARY_EXIT="143")
        _, events = self.connected()
        self.assertEqual(self.stand_in.candidate_reads.get(timeout=WAIT), 200)
        self.assertEqual(self.read(), 200)
        events.put("m1")
        self.assertEqual(self.stand_in.candidate_reads.get(timeout=WAIT), 200)
        self.assertEqual(self.read(), 304)
        output = self.ended(follower, events)
        self.assertIn(f"the canary of generation {GENERATION_TWO} was stopped (exit 143); channel dev was not moved", output)
        self.assertTrue(self.stand_in.posts.empty())
        self.assertEqual(committed_dev()["sequence"], 1)
        self.assertEqual(Path(f"{self.home}.canary.log").read_text().count("\n"), 2)

    def test_only_a_canary_runner_reruns_a_canary(self):
        self.install_from_channel(1, GENERATION_ONE)
        self.assertIn("this host is no canary runner", self.install("rerun-canary", expect=1))

    def source_dir(self, after_install=None):
        """Makes this host follow from a local source directory (a staging lane's), with no Forgejo or ntfy."""
        source = self.home / "lane-source"
        (source / "channels").mkdir(parents=True)
        (source / "packages").symlink_to(FIXTURES)
        config = {"source_dir": str(source)}
        if after_install:
            config["after_install"] = str(after_install)
        (self.home / ".config/flotilla/fleet-follow.json").write_text(json.dumps(config))
        for name in ("fleet-reader-token", "fleet-channel-token", "fleet-ntfy-token"):
            (self.home / ".config/flotilla" / name).unlink()

        def move(sequence, generation):
            staged = source / "channels/.dev.json.new"
            staged.write_text(json.dumps(channel(sequence, generation)))
            staged.replace(source / "channels/dev.json")
        return move

    def test_follower_reads_a_local_source_directory_and_runs_its_after_install_command(self):
        marker = self.home / "after-install.log"
        hook = self.home / "after-install"
        hook.write_text(f'#!/bin/sh\necho "$FLEET_CHANNEL $FLEET_SEQUENCE $FLEET_GENERATION" >>"{marker}"\necho scenario passed\n')
        hook.chmod(0o755)
        move = self.source_dir(after_install=hook)
        move(1, GENERATION_ONE)
        output = self.install("channel", "dev")
        self.assertIn(f"channel dev sequence 1 names {GENERATION_ONE}", output)
        self.assertEqual(self.current(), GENERATION_ONE)
        follower = subprocess.Popen([INSTALLER, "follow", "dev"], env=self.environment(), stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, start_new_session=True)
        self.followers.append(follower)
        lines = queue.Queue()
        threading.Thread(target=lambda: [lines.put(line) for line in follower.stdout], daemon=True).start()

        def until(text):
            seen = []
            while text not in (line := lines.get(timeout=WAIT)):
                seen.append(line)
            return seen

        until("following channel dev on")
        move(2, GENERATION_TWO)
        # Moving the file alone wakes nothing: the publisher signals the follower.
        follower.send_signal(signal.SIGUSR1)
        # It installs, then runs the new generation's installer, which follows again.
        until("following channel dev on")
        status = self.fleet_root / "follow-status.log"
        self.assertEqual(self.current(), GENERATION_TWO)
        self.assertIn(f"HEALTHY: generation {GENERATION_TWO} from channel dev sequence 2 is installed", status.read_text())
        self.assertIn("passed:\nscenario passed", status.read_text())
        self.assertEqual(marker.read_text(), f"dev 2 {GENERATION_TWO}\n")
        self.assertTrue(self.stand_in.reads.empty())
        self.assertTrue(self.stand_in.posts.empty())
        follower.terminate()
        follower.wait(timeout=WAIT)
        follower.stdout.close()

    def test_hold_file_pauses_following_until_released(self):
        self.install_from_channel(1, GENERATION_ONE)
        hold = self.home / ".config/flotilla/fleet-follow.hold"
        hold.touch()
        follower = self.follow()
        _, events = self.connected()
        self.stand_in.channel = channel(2, GENERATION_TWO)
        events.put("m1")
        output = self.ended(follower, events)
        self.assertEqual(output.count("following dev is held"), 2)
        self.assertTrue(self.stand_in.reads.empty())
        self.assertEqual(self.current(), GENERATION_ONE)
        hold.unlink()
        follower = self.follow()
        self.connected()
        self.assertEqual(self.read(), 200)
        _, body = self.post()
        self.assertIn(f"HEALTHY: generation {GENERATION_TWO}", body)
        _, events = self.connected()
        self.ended(follower, events)

    def hook(self, name, script):
        """A command a generation's fixture canary or validation runs, at that point of the step."""
        hook = self.home / name
        hook.write_text(f"#!/bin/sh\n{script}\n")
        hook.chmod(0o755)
        return str(hook)

    def changed_by_activation(self):
        """What an activation writes that the hold must leave alone."""
        units = self.home / ".config/systemd/user"
        return (self.current(), self.systemctl_log.read_text(), (self.fleet_root / "channel.json").read_text(),
                {unit.name: unit.read_text() for unit in units.glob("*.service")})

    def test_hold_placed_during_the_canary_leaves_the_channel_and_a_release_carries_on(self):
        self.install_from_channel(1, GENERATION_ONE)
        committed_dev = self.canary_runner()
        # `dev` names a new generation too: the held step must not go on to install it.
        self.stand_in.channel = channel(2, GENERATION_TWO)
        self.stand_in.candidate = channel(4, GENERATION_TWO, name="candidate")
        before = self.changed_by_activation()
        hold = self.home / ".config/flotilla/fleet-follow.hold"
        follower = self.follow(FLEET_CANARY_HOOK=self.hook("place-hold", f'touch "{hold}"'))
        _, events = self.connected()
        output = self.ended(follower, events)
        self.assertIn(f"generation {GENERATION_TWO} passed its canary, but following is held ({hold}); channel dev was not moved", output)
        self.assertEqual(committed_dev()["sequence"], 1)
        self.assertEqual(self.changed_by_activation(), before)
        self.assertTrue(self.stand_in.reads.empty())
        self.assertTrue(self.stand_in.posts.empty())
        hold.unlink()
        follower = self.follow()
        self.connected()
        title, body = self.post()
        self.assertEqual(title, f"fleet-canary {HOST}")
        self.assertIn("passed its canary; channel dev moved to sequence 2", body)
        self.assertEqual(committed_dev(), {**self.stand_in.candidate, "channel": "dev", "sequence": 2})
        self.assertEqual(Path(f"{self.home}.canary.log").read_text().count("\n"), 2)
        title, body = self.post()
        self.assertEqual(title, f"fleet-install {HOST}")
        self.assertIn(f"HEALTHY: generation {GENERATION_TWO} from channel dev sequence 2", body)
        # The continued follower has nothing left to do on either channel.
        _, events = self.connected()
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())

    def test_operator_reruns_a_canary_while_following_is_held(self):
        self.install_from_channel(1, GENERATION_ONE)
        committed_dev = self.canary_runner()
        self.stand_in.candidate = channel(4, GENERATION_TWO, name="candidate")
        (self.home / ".config/flotilla/fleet-follow.hold").touch()
        self.install("rerun-canary")
        self.assertEqual(committed_dev()["sequence"], 2)

    def test_hold_placed_during_validation_activates_nothing_and_a_release_installs(self):
        self.install_from_channel(1, GENERATION_ONE)
        self.stand_in.channel = channel(2, GENERATION_TWO)
        before = self.changed_by_activation()
        hold = self.home / ".config/flotilla/fleet-follow.hold"
        follower = self.follow(FLEET_VALIDATE_HOOK=self.hook("place-hold", f'touch "{hold}"'))
        _, events = self.connected()
        output = self.ended(follower, events)
        self.assertIn(f"following is held ({hold}); generation {GENERATION_TWO} is staged but not activated", output)
        self.assertEqual(self.changed_by_activation(), before)
        self.assertTrue(self.stand_in.posts.empty())
        # The hold is the follower's: an operator's install by hand goes ahead.
        self.install(GENERATION_ONE)
        hold.unlink()
        self.assert_installs_generation_two()

    def assert_installs_generation_two(self):
        follower = self.follow()
        self.connected()
        _, body = self.post()
        self.assertIn(f"HEALTHY: generation {GENERATION_TWO} from channel dev sequence 2 is installed", body)
        self.assertEqual(self.current(), GENERATION_TWO)
        _, events = self.connected()
        self.ended(follower, events)
        self.assertTrue(self.stand_in.posts.empty())

    def follower_in_validation(self):
        """A follower whose install of generation two has reached its validation and stays there."""
        self.install_from_channel(1, GENERATION_ONE)
        self.stand_in.channel = channel(2, GENERATION_TWO)
        reached = self.home / "validating"
        os.mkfifo(reached)
        follower = self.follow(FLEET_VALIDATE_HOOK=self.hook("wait-in-validation", f'echo reached >"{reached}"\nexec sleep {WAIT}'))
        _, events = self.connected()
        self.assertEqual(reached.read_text(), "reached\n")
        return follower, events

    def test_follower_stopped_during_validation_resumes_the_install(self):
        follower, _ = self.follower_in_validation()
        before = self.changed_by_activation()
        # As systemd stops the unit: a signal to every process of it.
        os.killpg(follower.pid, signal.SIGTERM)
        follower.wait(timeout=WAIT)
        self.assertEqual(self.changed_by_activation(), before)
        self.assertTrue(self.stand_in.posts.empty())
        self.assert_installs_generation_two()

    def test_install_stopped_during_validation_is_started_again_by_the_same_follower(self):
        follower, events = self.follower_in_validation()
        before = self.changed_by_activation()
        installer = int(os.readlink(self.fleet_root / ".install.lock").split("-")[0])
        # The installer acts on the signal once its validation has ended.
        os.kill(installer, signal.SIGTERM)
        subprocess.run(["pkill", "-TERM", "-g", str(follower.pid), "-x", "sleep"], check=True)
        output = self.ended(follower, events)
        self.assertIn(f"installing generation {GENERATION_TWO} was stopped (exit 143) before it activated anything", output)
        self.assertEqual(self.changed_by_activation(), before)
        self.assertTrue(self.stand_in.posts.empty())
        self.assert_installs_generation_two()


if __name__ == "__main__":
    unittest.main()
