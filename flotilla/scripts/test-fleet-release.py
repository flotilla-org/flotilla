#!/usr/bin/env python3
"""Following a flotilla.work release channel (`source_url`), and `lab-fleet-publish`, end to end.

Run by scripts/fleet-install-tests/release.sh, with test-fleet-follow.py's generation
fixtures and process doubles. One stand-in server plays the lab's Forgejo (the `dev` channel file
and the package store) and the flotilla.work relay's release routes as its README describes them:
the operator's store and channel routes, and each install's channel, package, status and
websocket stream routes. The real promotion command publishes to it, and the real follower
installs from it. The suite waits on what the server sees, never on a clock.
"""
import base64
import hashlib
import importlib.util
import json
import os
import queue
import socket
import struct
import subprocess
import sys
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
GENERATION_ONE, GENERATION_TWO, _ = os.environ["FLEET_TEST_GENERATIONS"].split()
REPO = Path(__file__).resolve().parents[1]
PUBLISH = REPO / "ci/fleet-candidates/lab-fleet-publish"
OPERATOR = "operator-token"
LAB_CHANNEL_TOKEN = "lab-channel-token"
LAB_READER_TOKEN = "lab-reader-token"
WAIT = 120
GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

spec = importlib.util.spec_from_file_location("follow_suite", REPO / "scripts/test-fleet-follow.py")
follow_suite = importlib.util.module_from_spec(spec)
spec.loader.exec_module(follow_suite)
lab_channel = follow_suite.channel


class Install:
    def __init__(self, name, token):
        self.name = name
        self.tokens = {token}
        self.channels = set()
        self.log = []
        self.sockets = []
        self.statuses = queue.Queue()
        self.connections = queue.Queue()


class StandIn:
    """The lab's channel and package store, and the relay's release routes."""

    def __init__(self):
        self.lab_dev = None
        self.chunks = {}
        self.generations = {}
        self.channels = {}
        self.installs = {}
        self.lock = threading.Lock()
        self.moves = queue.Queue()
        self.reads = queue.Queue()
        stand_in = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def reply(self, status, body=b"", headers=()):
                if isinstance(body, (dict, list)):
                    body = json.dumps(body).encode()
                elif isinstance(body, str):
                    body = body.encode()
                self.send_response(status)
                for name, value in headers:
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            def body(self):
                return self.rfile.read(int(self.headers.get("Content-Length") or 0))

            def bearer(self):
                value = self.headers.get("Authorization", "")
                return value[len("Bearer "):] if value.startswith("Bearer ") else None

            def do_HEAD(self):
                self.route()

            def do_GET(self):
                self.route()

            def do_PUT(self):
                self.route()

            def do_POST(self):
                self.route()

            def route(self):
                url = urlsplit(self.path)
                parts = url.path.strip("/").split("/")
                with stand_in.lock:
                    if url.path.startswith("/api/"):
                        return stand_in.lab(self, url, parts)
                    if parts[:1] == ["admin"]:
                        if self.bearer() != OPERATOR:
                            return self.reply(401, "unauthorized")
                        return stand_in.admin(self, parts)
                    if parts[:1] == ["i"] and len(parts) >= 3:
                        install = stand_in.installs.get(parts[1])
                        if install is None or self.bearer() not in install.tokens:
                            return self.reply(401, "unauthorized")
                        if parts[2:] == ["stream"] and self.command == "GET":
                            pass
                        else:
                            return stand_in.consumer(self, install, parts[2:])
                    else:
                        return self.reply(404, "not found")
                stand_in.stream(self, install, parse_qs(url.query))

        self.server = QuietServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self):
        with self.lock:
            for install in self.installs.values():
                for subscriber in install.sockets:
                    try:
                        subscriber.connection.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
        self.server.shutdown()
        self.server.server_close()

    def install(self, name):
        token = f"{name}-token"
        with self.lock:
            self.installs[name] = Install(name, token)
        return token

    def lab(self, handler, url, parts):
        auth = handler.headers.get("Authorization")
        if url.path == "/api/v1/repos/lab/fleet-channels/raw/channels/dev.json":
            if auth != f"token {LAB_CHANNEL_TOKEN}":
                return handler.reply(403)
            return handler.reply(200, self.lab_dev)
        if parts[:5] == ["api", "packages", "lab", "generic", "flotilla-fleet"] and len(parts) == 7:
            if auth != f"token {LAB_READER_TOKEN}":
                return handler.reply(403)
            path = FIXTURES / parts[5] / parts[6]
            return handler.reply(200, path.read_bytes()) if path.is_file() else handler.reply(404)
        handler.reply(404)

    def admin(self, handler, parts):
        method = handler.command
        if parts[1:3] == ["store", "chunks"]:
            digest = parts[3]
            if method == "HEAD":
                return handler.reply(200 if digest in self.chunks else 404)
            body = handler.body()
            if hashlib.sha256(body).hexdigest() != digest:
                return handler.reply(400, "digest mismatch")
            created = digest not in self.chunks
            self.chunks[digest] = body
            return handler.reply(201 if created else 200)
        if parts[1:3] == ["store", "generations"]:
            name = parts[3]
            if method == "GET":
                return handler.reply(200, self.generations[name]) if name in self.generations else handler.reply(404)
            files = json.loads(handler.body())["files"]
            for entry in files.values():
                if any(chunk not in self.chunks for chunk in entry["chunks"]):
                    return handler.reply(409, "missing chunk")
            index = self.generations.setdefault(name, {"schema": 1, "generation": name, "files": {}})
            for file, entry in files.items():
                if index["files"].setdefault(file, entry) != entry:
                    return handler.reply(409, "a named file never changes")
            return handler.reply(201, index)
        if parts[1] == "channels":
            name = parts[2]
            current = self.channels.get(name)
            if method == "GET":
                return handler.reply(200, current) if current else handler.reply(404, "unknown channel")
            request = json.loads(handler.body())
            document = request["channel"]
            for entry in document["generations"].values():
                manifest = self.generations.get(entry["generation"], {}).get("files", {}).get("generation.json")
                if manifest is None or manifest["sha256"] != entry["manifest_sha256"]:
                    return handler.reply(409, "the store does not hold that manifest")
            moved = current != document
            sequence = current["sequence"] if current else 0
            if moved:
                if request["replaces"] != sequence:
                    return handler.reply(412, f"channel {name} is at sequence {sequence}, not {request['replaces']}")
                if document["sequence"] <= sequence:
                    return handler.reply(400, "the sequence must rise")
                self.channels[name] = document
            notified = []
            for install in self.installs.values():
                if name in install.channels:
                    self.append(install, "channel.moved", f"channel/{name}/{document['sequence']}", f"channel/{name}",
                                {"channel": name, "sequence": document["sequence"]})
                    notified.append(install.name)
            self.moves.put(document["sequence"])
            return handler.reply(200, {"channel": name, "sequence": document["sequence"], "moved": moved,
                                       "notified": notified, "failed": []})
        if parts[1] == "installs" and parts[3] == "channels":
            self.installs[parts[2]].channels.add(parts[4])
            return handler.reply(204)
        handler.reply(404)

    def append(self, install, event, delivery_id, subject, fields):
        if any(entry["delivery_id"] == delivery_id for entry in install.log):
            return
        entry = {"type": "delivery", "cursor": len(install.log) + 1, "source": "release", "event": event,
                 "delivery_id": delivery_id, "received_at": "2026-12-21T00:00:00.000Z", "subjects": [subject], "fields": fields}
        install.log.append(entry)
        for subscriber in list(install.sockets):
            if subject.startswith(subscriber.prefix):
                send_frame(subscriber.connection, json.dumps(entry).encode())

    def consumer(self, handler, install, tail):
        if handler.command == "GET" and len(tail) == 2 and tail[0] == "channels":
            name = tail[1].removesuffix(".json")
            document = self.channels.get(name) if name in install.channels else None
            if document is None:
                return handler.reply(404, "unknown channel")
            content = json.dumps(document).encode()
            etag = f'"{hashlib.sha256(content).hexdigest()[:16]}"'
            unchanged = handler.headers.get("If-None-Match") == etag
            self.reads.put((install.name, 304 if unchanged else 200))
            return handler.reply(304 if unchanged else 200, b"" if unchanged else content, [("ETag", etag)])
        if handler.command == "GET" and len(tail) == 3 and tail[0] == "packages":
            entry = self.generations.get(tail[1], {}).get("files", {}).get(tail[2])
            if entry is None:
                return handler.reply(404)
            return handler.reply(200, b"".join(self.chunks[chunk] for chunk in entry["chunks"]))
        if handler.command == "POST" and len(tail) == 2 and tail[0] == "status":
            status = json.loads(handler.body())
            self.append(install, "follower.status", f"status-{len(install.log)}", f"status/{tail[1]}", {"host": tail[1]})
            install.statuses.put(status)
            return handler.reply(204)
        handler.reply(404)

    def stream(self, handler, install, query):
        key = handler.headers.get("Sec-WebSocket-Key", "")
        accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
        handler.send_response(101)
        handler.send_header("Upgrade", "websocket")
        handler.send_header("Connection", "Upgrade")
        handler.send_header("Sec-WebSocket-Accept", accept)
        handler.end_headers()
        handler.wfile.flush()
        connection = handler.connection
        subscriber = Subscriber(connection, query.get("subject_prefix", [""])[0])
        cursor = int(query["cursor"][0])
        with self.lock:
            for entry in install.log[cursor:]:
                if entry["subjects"][0].startswith(subscriber.prefix):
                    send_frame(connection, json.dumps(entry).encode())
            send_frame(connection, json.dumps({"type": "ready", "cursor": len(install.log)}).encode())
            install.sockets.append(subscriber)
        install.connections.put(cursor)
        try:
            while (message := receive_frame(connection)) is not None:
                if message == b"ping":
                    with self.lock:
                        send_frame(connection, b"pong")
        finally:
            with self.lock:
                install.sockets.remove(subscriber)
        handler.close_connection = True

    def revoke(self, name):
        with self.lock:
            install = self.installs[name]
            install.tokens.clear()
            for subscriber in install.sockets:
                send_frame(subscriber.connection, struct.pack("!H", 1008) + b"credential revoked", opcode=0x8)


class QuietServer(ThreadingHTTPServer):
    # A follower the suite stops mid-stream resets its connection; that is expected.
    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], (ConnectionResetError, BrokenPipeError)):
            super().handle_error(request, client_address)


class Subscriber:
    """One open stream: its socket and the subject prefix it asked for."""

    def __init__(self, connection, prefix):
        self.connection = connection
        self.prefix = prefix


def send_frame(connection, payload, opcode=0x1):
    length = len(payload)
    header = struct.pack("!BB", 0x80 | opcode, length) if length < 126 else struct.pack("!BBH", 0x80 | opcode, 126, length)
    try:
        connection.sendall(header + payload)
    except OSError:
        pass


def receive_frame(connection):
    def exactly(count):
        data = b""
        while len(data) < count:
            chunk = connection.recv(count - len(data))
            if not chunk:
                raise EOFError
            data += chunk
        return data

    try:
        first, second = exactly(2)
        length = second & 0x7F
        if length == 126:
            (length,) = struct.unpack("!H", exactly(2))
        mask = exactly(4)
        payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(exactly(length)))
    except (EOFError, OSError):
        return None
    return None if first & 0x0F == 0x8 else payload


class Host:
    """One fleet host, in a home of its own, following through `source_url`."""

    def __init__(self, test, stand_in, install, token):
        self.test = test
        self.install = install
        self.home = Path(tempfile.mkdtemp(dir=ROOT, prefix=f"release-{install}."))
        config = self.home / ".config/flotilla"
        config.mkdir(parents=True)
        self.token_file = config / "fleet-relay-token"
        self.token_file.write_text(token + "\n")
        self.token_file.chmod(0o600)
        (config / "daemon.toml").write_text('fleet = "fixtures"\n')
        (config / "fleet-follow.json").write_text(json.dumps({"source_url": f"{stand_in.url}/i/{install}"}))
        self.fleet_root = self.home / ".local/opt/flotilla-fleet"
        self.followers = []
        test.addCleanup(self.stop)

    def environment(self):
        return {
            **os.environ,
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "PATH": f"{self.home}/.local/bin:{FAKE_BIN}:{os.environ['PATH']}",
            "SHELL": f"{FAKE_BIN}/zsh",
            "LOGIN_SHELL_PATH": f"{self.home}/.local/bin:{FAKE_BIN}:/usr/bin:/bin",
            "FIXTURE_ROOT": str(FIXTURES),
            "SYSTEMCTL_LOG": f"{self.home}.systemctl.log",
            "LOGINCTL_LOG": f"{self.home}.loginctl.log",
            "TENDER_LOG": f"{self.home}.tender.log",
            "FLEET_INSTALL_UNAME_S": "Linux",
            "FLEET_INSTALL_UNAME_M": "x86_64",
            # Nothing here may reach the lab: its Forgejo is not this host's to read.
            "FLEET_INSTALL_API_URL": "https://lab.invalid/api/v1",
            "FLEET_INSTALL_PACKAGE_URL": "https://lab.invalid/api/packages",
            "FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS": "30",
        }

    def run(self, *args, expect=0):
        result = subprocess.run([INSTALLER, *args], env=self.environment(), capture_output=True, text=True)
        self.test.assertEqual(result.returncode, expect, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def follow(self):
        log = open(f"{self.home}.follow.{len(self.followers)}.log", "w+")
        self.test.addCleanup(log.close)
        follower = subprocess.Popen([INSTALLER, "follow", "stable"], env=self.environment(), stdout=log, stderr=subprocess.STDOUT)
        follower.log = log
        self.followers.append(follower)
        return follower

    def output(self, follower):
        follower.log.seek(0)
        return follower.log.read()

    def current(self):
        return os.path.basename(os.readlink(self.fleet_root / "current"))

    def stop(self):
        for follower in self.followers:
            if follower.poll() is None:
                follower.kill()
                follower.wait()


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.stand_in = StandIn()
        self.addCleanup(self.stand_in.close)
        self.secrets = Path(tempfile.mkdtemp(dir=ROOT, prefix="publisher."))
        for name, token in (("operator", OPERATOR), ("channel", LAB_CHANNEL_TOKEN), ("reader", LAB_READER_TOKEN)):
            (self.secrets / name).write_text(token + "\n")
            (self.secrets / name).chmod(0o600)

    def publish(self, expect=0):
        result = subprocess.run(
            [sys.executable, str(PUBLISH), "--relay-url", self.stand_in.url, "--operator-token-file", str(self.secrets / "operator"),
             "--to", "stable", "--channel-token-file", str(self.secrets / "channel"),
             "--reader-token-file", str(self.secrets / "reader"), "--api-url", f"{self.stand_in.url}/api/v1",
             "--package-url", f"{self.stand_in.url}/api/packages"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, expect, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def host(self, install):
        token = self.stand_in.install(install)
        self.stand_in.installs[install].channels.add("stable")
        return Host(self, self.stand_in, install, token)

    def test_one_promotion_moves_hosts_of_two_fleets_and_each_reports_to_its_install(self):
        lab, changedirection = self.host("lab"), self.host("changedirection")
        self.stand_in.lab_dev = lab_channel(4, GENERATION_ONE)
        output = self.publish()
        self.assertIn(f"lab channel dev sequence 4 names linux-x86_64 {GENERATION_ONE}", output)
        self.assertIn("channel stable moved to sequence 1; notified: lab, changedirection", output)
        followers = []
        for host in (lab, changedirection):
            self.assertIn(f"channel stable sequence 1 names {GENERATION_ONE}", host.run("channel", "stable"))
            self.assertEqual(host.current(), GENERATION_ONE)
            followers.append(host.follow())
            self.assertEqual(self.stand_in.installs[host.install].connections.get(timeout=WAIT), 0)

        self.stand_in.lab_dev = lab_channel(5, GENERATION_TWO)
        self.assertIn("channel stable moved to sequence 2; notified: lab, changedirection", self.publish())
        for name, host in (("lab", lab), ("changedirection", changedirection)):
            status = self.stand_in.installs[name].statuses.get(timeout=WAIT)
            self.assertIn(f"HEALTHY: generation {GENERATION_TWO} from channel stable sequence 2 is installed", status["text"])
            self.assertEqual(host.current(), GENERATION_TWO)
            # The new generation's installer follows again, from the cursor the stream reached.
            self.assertGreater(self.stand_in.installs[name].connections.get(timeout=WAIT), 0)
            events = [entry["event"] for entry in self.stand_in.installs[name].log]
            self.assertEqual(events, ["channel.moved", "channel.moved", "follower.status"])
        self.assertIn(f"channel: stable sequence 2 names {GENERATION_TWO}", lab.run("status"))

        # Publishing again moves nothing and wakes the followers only to read an unchanged channel.
        self.assertIn("channel stable stays at sequence 2", self.publish())
        self.assertEqual(self.stand_in.moves.qsize(), 3)

    def test_a_revoked_token_reads_nothing_and_the_follower_says_so(self):
        host = self.host("lab")
        self.stand_in.lab_dev = lab_channel(4, GENERATION_ONE)
        self.publish()
        host.run("channel", "stable")
        self.assertEqual(self.stand_in.reads.get(timeout=WAIT), ("lab", 200))
        follower = host.follow()
        self.stand_in.installs["lab"].connections.get(timeout=WAIT)
        # Revoked once the follower has read the channel: the stream's close is what tells it.
        self.assertEqual(self.stand_in.reads.get(timeout=WAIT), ("lab", 200))
        self.stand_in.revoke("lab")
        follower.wait(timeout=WAIT)
        output = host.output(follower)
        self.assertNotEqual(follower.returncode, 0)
        self.assertIn(f"the relay refused the install token in {host.token_file} (revoked, wrong, or another install's)", output)
        self.assertNotIn("cannot read channel", output)
        self.stand_in.lab_dev = lab_channel(5, GENERATION_TWO)
        self.publish()
        refused = host.run("channel", "stable", expect=1)
        self.assertIn("the relay refused the install token", refused)
        self.assertNotIn("names no", refused)
        restarted = host.follow()
        restarted.wait(timeout=WAIT)
        self.assertIn("the relay refused the install token", host.output(restarted))
        self.assertEqual(host.current(), GENERATION_ONE)

    # The command `--offline` prints starts what it installed, and a named generation is installed,
    # from the release store alone: this host holds no lab package token, and the installer stops
    # before any request to the lab without one.
    def test_a_host_without_a_lab_token_installs_and_starts_a_named_generation(self):
        host = self.host("lab")
        lab_token = host.home / ".config/flotilla/fleet-reader-token"
        self.assertFalse(lab_token.exists())
        self.stand_in.lab_dev = lab_channel(4, GENERATION_ONE)
        self.publish()
        offline = host.run("--offline", "--no-rollback", "channel", "stable")
        command = f"--offline --start --no-rollback {GENERATION_ONE}"
        self.assertIn(f"fleet-install {command}", offline)
        services = Path(f"{host.home}.systemctl.log")
        self.assertNotRegex(services.read_text(), r"(?m)(start|restart) flotillad")

        def started(output, generation):
            self.assertIn(f"generation {generation} confirmed healthy", output)
            self.assertNotIn("package token", output)
            self.assertEqual(host.current(), generation)
            self.assertIn("--user restart flotillad.service", services.read_text().splitlines())
            services.write_text("")

        started(host.run(*command.split()), GENERATION_ONE)

        # One the store holds and this host does not is fetched from the store.
        self.stand_in.lab_dev = lab_channel(5, GENERATION_TWO)
        self.publish()
        started(host.run("--offline", "--start", "--no-rollback", GENERATION_TWO), GENERATION_TWO)
        self.assertFalse(lab_token.exists())

    # `--from` names where the generation comes from, so it wins over the followed store.
    def test_a_pushed_directory_wins_over_the_release_store(self):
        host = self.host("lab")
        self.stand_in.revoke("lab")
        host.run("--from", str(FIXTURES), GENERATION_ONE)
        self.assertEqual(host.current(), GENERATION_ONE)

    def test_a_channel_the_install_does_not_follow_is_reported_as_not_served(self):
        host = self.host("lab")
        self.stand_in.installs["lab"].channels.clear()
        self.stand_in.lab_dev = lab_channel(4, GENERATION_ONE)
        self.publish()
        output = host.run("channel", "stable", expect=1)
        self.assertIn("channel stable is not served to this install", output)

    def test_publishing_never_moves_a_channel_back_or_over_a_concurrent_move(self):
        self.host("lab")
        self.stand_in.lab_dev = lab_channel(5, GENERATION_TWO)
        self.publish()
        self.stand_in.lab_dev = lab_channel(6, GENERATION_ONE)
        self.assertIn("from a later run than", self.publish(expect=1))
        self.assertEqual(self.stand_in.channels["stable"]["sequence"], 1)

    def test_source_url_and_source_dir_are_exclusive_and_source_url_is_https(self):
        host = self.host("lab")
        config = host.home / ".config/flotilla/fleet-follow.json"
        config.write_text(json.dumps({"source_url": f"{self.stand_in.url}/i/lab", "source_dir": str(host.home)}))
        self.assertIn("sets both source_dir and source_url", host.run("status", expect=1))
        config.write_text(json.dumps({"source_url": "http://relay.example/i/lab"}))
        self.assertIn("source_url must be an https URL", host.run("status", expect=1))


if __name__ == "__main__":
    unittest.main()
