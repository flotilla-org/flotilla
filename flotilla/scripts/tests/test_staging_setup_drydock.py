#!/usr/bin/env python3
import http.server
import json
import os
from pathlib import Path
import socket
import socketserver
import subprocess
import tempfile
import threading
import tomllib
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "staging-lane" / "setup-drydock"
LANE_MARKER = "# managed by the staging lane (scripts/staging-lane/setup-host)"
ROOTLESS = {"SecurityOptions": ["name=seccomp,profile=builtin", "name=rootless", "name=cgroupns"], "CgroupDriver": "systemd",
            "MemoryLimit": True, "CpuCfsQuota": True}


class Engine(socketserver.UnixStreamServer):
    """A Docker Engine's /info on a Unix socket."""

    def __init__(self, path, info):
        self.info = info
        path.unlink(missing_ok=True)
        super().__init__(str(path), Info)


class Info(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps(self.server.info).encode() if self.path == "/info" else b"{}"
        self.send_response(200 if self.path == "/info" else 404)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class SetupDrydock(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.runtime = self.home / "run"
        self.runtime.mkdir()
        self.config = self.home / ".config"
        (self.config / "flotilla").mkdir(parents=True)
        self.daemon_toml = self.config / "flotilla/daemon.toml"
        self.daemon_toml.write_text(f'{LANE_MARKER}\nfleet = "staging"\nmachine_id = "staging-b3"\n\n[dummy_fleet]\n')
        self.lane = self.home / "lane.json"
        self.lane.write_text(json.dumps({"name": "staging-b3", "peer": "b5"}))
        bin_dir = self.home / "bin"
        bin_dir.mkdir()
        self.systemctl_log = self.home / "systemctl.log"
        (bin_dir / "systemctl").write_text(f'#!/bin/sh\nprintf "%s\\n" "$*" >>"{self.systemctl_log}"\n')
        (bin_dir / "systemctl").chmod(0o755)
        self.path = f"{bin_dir}:/usr/bin:/bin"
        self.drydock_toml = self.config / "drydock/drydock.toml"

    def setup(self, info=ROOTLESS):
        """Runs setup-drydock against an engine stating `info`, answering its one request."""
        engine = Engine(self.runtime / "docker.sock", info)
        serving = threading.Thread(target=engine.handle_request)
        serving.start()
        try:
            return subprocess.run([str(SCRIPT), "--lane", str(self.lane)], capture_output=True, text=True,
                                  env={**os.environ, "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.config),
                                       "XDG_RUNTIME_DIR": str(self.runtime), "PATH": self.path})
        finally:
            if serving.is_alive():
                # The script ended without asking; a connection releases the engine's wait.
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as poke:
                    poke.connect(str(self.runtime / "docker.sock"))
            serving.join()
            engine.server_close()

    def test_rootless_engine_is_declared_and_named_to_flotillad(self):
        result = self.setup()
        self.assertEqual(result.returncode, 0, result.stderr)
        drydock = tomllib.loads(self.drydock_toml.read_text())
        instance = drydock["providers"]["staging-b3-docker"]
        self.assertEqual(instance["module"], "docker_engine")
        self.assertEqual(instance["settings"], {"endpoint": f"unix://{self.runtime}/docker.sock"})
        self.assertRegex(instance["image"], r"@sha256:[0-9a-f]{64}$")
        daemon = tomllib.loads(self.daemon_toml.read_text())
        self.assertEqual(daemon["drydock"], {"drydockd": [{"socket": f"{self.config}/drydock/run/drydock.sock"}]})
        self.assertEqual(daemon["fleet"], "staging")
        self.assertEqual(self.systemctl_log.read_text(), "--user try-reload-or-restart drydockd.service\n")

        files = (self.drydock_toml.read_text(), self.daemon_toml.read_text())
        self.systemctl_log.unlink()
        again = self.setup()
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual((self.drydock_toml.read_text(), self.daemon_toml.read_text()), files)
        self.assertFalse(self.systemctl_log.exists(), "an unchanged configuration reloaded drydockd")

    def test_engine_that_is_not_the_lanes_is_refused(self):
        for change, stated in [({"CgroupDriver": "cgroupfs"}, "cgroup driver is 'cgroupfs'"),
                               ({"SecurityOptions": ["name=seccomp,profile=builtin"]}, "not rootless"),
                               ({"MemoryLimit": False}, "MemoryLimit False"),
                               ({"CpuCfsQuota": None}, "CpuCfsQuota None")]:
            with self.subTest(stated):
                result = self.setup({**ROOTLESS, **change})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(stated, result.stderr)
                self.assertFalse(self.drydock_toml.exists())
                self.assertNotIn("drydock", tomllib.loads(self.daemon_toml.read_text()))

    def test_no_engine_writes_nothing(self):
        result = subprocess.run([str(SCRIPT), "--lane", str(self.lane)], capture_output=True, text=True,
                                env={**os.environ, "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.config),
                                     "XDG_RUNTIME_DIR": str(self.runtime), "PATH": self.path})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no Docker Engine answers on", result.stderr)
        self.assertFalse(self.drydock_toml.exists())

    def test_configuration_the_lane_did_not_write_is_refused(self):
        self.drydock_toml.parent.mkdir(parents=True)
        self.drydock_toml.write_text('[providers.mine]\nmodule = "docker_engine"\n')
        result = self.setup()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the lane did not write it", result.stderr)
        self.assertEqual(self.drydock_toml.read_text(), '[providers.mine]\nmodule = "docker_engine"\n')

    def test_other_drydockds_in_daemon_toml_are_refused(self):
        self.daemon_toml.write_text(self.daemon_toml.read_text() + '\n[[drydock.drydockd]]\nsocket = "/run/elsewhere.sock"\n')
        result = self.setup()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("names other drydockds", result.stderr)


if __name__ == "__main__":
    unittest.main()
