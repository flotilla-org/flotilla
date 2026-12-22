#!/usr/bin/env python3
"""The corpus capture masks every string a decoder does not need and keeps one record per shape.

Every record here is made up. Each test names a kind of fleet detail the public corpus must not
carry, or a property a decoder relies on that the masking must keep.
"""

import http.server
import importlib.machinery
import importlib.util
import json
import os
import re
import socketserver
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "capture-stored-corpus"


def load():
    loader = importlib.machinery.SourceFileLoader("capture_stored_corpus", str(SCRIPT))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


capture = load()

# A made-up record carrying every kind of detail the corpus must not publish.
SECRETS = [
    "secret-host",
    "secret-host.lab.example.org",
    "operator@example.org",
    "secret-org",
    "secret-repo",
    "/home/operator/work",
    "ghp_abcdefghijklmnopqrstuvwxyz0123",
    "Deploy the secret-repo fix before Friday",
    "registry.private.example.org",
    "11111111-2222-3333-4444-555555555555",
    "0123456789abcdef0123456789abcdef01234567",
    "secret-role",
]
RECORD = {
    "apiVersion": "flotilla.work/v1",
    "kind": "Repository",
    "spec": {
        "display_name": "secret-host",
        "owner_email": "operator@example.org",
        "remotes": ["https://github.com/secret-org/secret-repo.git", "ssh://git@secret-host.lab.example.org/secret-org/secret-repo"],
        "forge": {"repository": "secret-org/secret-repo", "service_url": "https://secret-host.lab.example.org"},
        "work_dir": "/home/operator/work",
        "credential_token": "ghp_abcdefghijklmnopqrstuvwxyz0123",
        "instruction": "Deploy the secret-repo fix before Friday",
        "image": "registry.private.example.org/secret-org/crew:secret-tag@sha256:" + "a" * 64,
        "host_ref": "11111111-2222-3333-4444-555555555555",
        "commit": "0123456789abcdef0123456789abcdef01234567",
        "subject": "forge:github.com/repo:secret-org%2Fsecret-repo/cr:42",
        "endpoint": "secret-host:8080",
        "crew_by_role": {"secret-role": {"phase": "Running"}, "secret-host": {"phase": "Done"}},
        "observed_at": "2026-12-22T11:38:47.123456Z",
        "count": 3,
        "pinned": True,
    },
    "status": {"phase": "Active", "relation": "fork", "realisation": "docker_per_vessel"},
}


def strings(value):
    if isinstance(value, dict):
        for key, inner in value.items():
            yield key
            yield from strings(inner)
    elif isinstance(value, list):
        for inner in value:
            yield from strings(inner)
    elif isinstance(value, str):
        yield value


class MaskingTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.Masker(b"salt-for-tests!!")
        self.masked = self.masker.document(RECORD)

    def test_no_secret_survives_anywhere(self):
        text = json.dumps(self.masked)
        for secret in SECRETS:
            self.assertNotIn(secret, text)
        # Nor any fragment of one: each name is masked whole wherever it appears.
        for fragment in ["secret", "operator", "private", "Friday", "abcdefghij"]:
            self.assertNotIn(fragment, text)

    def test_kept_keys_and_field_names_are_kept(self):
        self.assertEqual(self.masked["apiVersion"], "flotilla.work/v1")
        self.assertEqual(self.masked["kind"], "Repository")
        self.assertEqual(self.masked["status"], {"phase": "Active", "relation": "fork", "realisation": "docker_per_vessel"})
        self.assertEqual(set(self.masked["spec"]), set(RECORD["spec"]))
        self.assertEqual(self.masked["spec"]["count"], 3)
        self.assertIs(self.masked["spec"]["pinned"], True)

    def test_a_one_word_key_is_kept_only_when_listed_as_a_field_name(self):
        masked = self.masker.document({"spec": {"secret": 1, "name": 2}})
        self.assertEqual(masked["spec"]["name"], 2)
        self.assertNotIn("secret", masked["spec"])

    def test_data_map_keys_are_masked_but_their_values_keep_their_shape(self):
        crew = self.masked["spec"]["crew_by_role"]
        self.assertEqual(len(crew), 2)
        self.assertTrue(all(re.fullmatch(r"m[0-9a-f]{8}", key) for key in crew))
        self.assertEqual(sorted(value["phase"] for value in crew.values()), ["Done", "Running"])

    def test_masked_strings_keep_the_syntax_a_decoder_parses(self):
        spec = self.masked["spec"]
        self.assertEqual(spec["observed_at"], "2026-01-01T00:00:00Z")
        self.assertRegex(spec["host_ref"], r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        self.assertRegex(spec["commit"], r"^[0-9a-f]{40}$")
        self.assertRegex(spec["remotes"][0], r"^https://github\.com/m[0-9a-f]{8}/m[0-9a-f]{8}\.git$")
        self.assertRegex(spec["remotes"][1], r"^ssh://host-[0-9a-f]{8}\.example\.invalid/m[0-9a-f]{8}/m[0-9a-f]{8}$")
        self.assertRegex(spec["image"], r"^registry-[0-9a-f]{8}\.example\.invalid/m[0-9a-f]{8}/m[0-9a-f]{8}:m[0-9a-f]{8}@sha256:[0-9a-f]{64}$")
        self.assertRegex(spec["subject"], r"^forge:m[0-9a-f]{8}/repo:m[0-9a-f]{8}/cr:m[0-9a-f]{8}$")

    def test_equal_strings_mask_equally_so_references_still_agree(self):
        spec = self.masked["spec"]
        owner, name = spec["forge"]["repository"].split("/")
        self.assertTrue(spec["remotes"][0].endswith(f"/{owner}/{name}.git"))
        self.assertTrue(spec["remotes"][1].endswith(f"/{owner}/{name}"))
        self.assertIn(spec["display_name"], spec["crew_by_role"])

    def test_a_host_and_port_is_not_read_as_an_address(self):
        self.assertNotIn("secret-host", self.masked["spec"]["endpoint"])

    def test_condition_tables_are_kept_whole(self):
        masked = self.masker.document({"exit": {"merged": "$cr.state == merged"}, "on": "$cr.mergeable == conflicting"})
        self.assertEqual(masked, {"exit": {"merged": "$cr.state == merged"}, "on": "$cr.mergeable == conflicting"})

    def test_another_capture_masks_differently(self):
        other = capture.Masker(b"another-salt!!!!").document(RECORD)
        self.assertNotEqual(other["spec"]["display_name"], self.masked["spec"]["display_name"])
        self.assertEqual(capture.Masker(b"salt-for-tests!!").document(RECORD), self.masked)


class DistinctTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.Masker(b"salt-for-tests!!")

    def record(self, name, phase, extra=None):
        spec = {"name": name, "count": 1}
        spec.update(extra or {})
        return self.masker.document({"apiVersion": "flotilla.work/v1", "kind": "Vessel", "spec": spec, "status": {"phase": phase}})

    def test_records_differing_only_in_masked_values_share_a_shape(self):
        kept = capture.distinct([self.record(f"vessel-{index}", "Running") for index in range(50)])
        self.assertEqual(len(kept), 1)

    def test_a_different_kept_value_or_field_is_a_different_shape(self):
        records = [
            self.record("a", "Running"),
            self.record("b", "Done"),
            self.record("c", "Running", {"pinned": True}),
            self.record("d", "Running", {"items": ["x", "y"]}),
            self.record("e", "Running", {"items": []}),
        ]
        self.assertEqual(capture.distinct(records), records)

    def test_list_length_does_not_make_a_new_shape(self):
        records = [self.record("a", "Running", {"items": ["x"]}), self.record("b", "Running", {"items": ["x", "y", "z"]})]
        self.assertEqual(len(capture.distinct(records)), 1)


class FakeDaemon(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


def serve(routes):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in routes:
                self.send_response(404)
                self.end_headers()
                return
            body = json.dumps(routes[self.path]).encode()
            self.send_response(200)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def address_string(self):
            return "unix"

        def log_message(self, *args):
            pass

    return Handler


class CaptureTest(unittest.TestCase):
    def test_capture_writes_masked_distinct_documents_for_every_served_kind(self):
        vessels = [
            {"apiVersion": "flotilla.work/v1", "kind": "Vessel", "metadata": {"name": f"secret-vessel-{index}"},
             "spec": {"name": f"secret-vessel-{index}"}, "status": {"phase": "Running"}}
            for index in range(3)
        ]
        hosts = [{"apiVersion": "flotilla.work/v1", "kind": "Host", "metadata": {"name": "secret-host"},
                  "spec": {"display_name": "secret-host"}}]
        routes = {
            capture.API: {"kinds": ["vessels", "hosts", "issues"], "namespaces": {"vessels": ["flotilla", "other"], "hosts": ["flotilla"], "issues": ["flotilla"]}},
            f"{capture.API}/namespaces/flotilla/vessels": {"items": vessels[:2]},
            f"{capture.API}/namespaces/other/vessels": {"items": vessels[2:]},
            f"{capture.API}/namespaces/flotilla/hosts": {"items": hosts},
            f"{capture.API}/namespaces/flotilla/issues": {"items": []},
        }
        with tempfile.TemporaryDirectory(dir="/tmp") as temp:
            socket_path = os.path.join(temp, "d.sock")
            server = FakeDaemon(socket_path, serve(routes))
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
            output = Path(temp) / "corpus"
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "r42", "--socket", socket_path, "--output", str(output)],
                capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Vessel: 1 shapes of 3 records", result.stderr)
            written = {path.name: json.loads(path.read_text()) for path in (output / "r42").iterdir()}
            self.assertEqual(sorted(written), ["Host.json", "Vessel.json"])
            self.assertEqual(len(written["Vessel.json"]), 1)
            self.assertEqual(set(written["Vessel.json"][0]), {"apiVersion", "kind", "spec", "status"})
            self.assertNotIn("secret", json.dumps(written))

            again = subprocess.run(
                [sys.executable, str(SCRIPT), "r42", "--socket", socket_path, "--output", str(output)],
                capture_output=True, text=True,
            )
            self.assertNotEqual(again.returncode, 0)
            self.assertIn("already exists", again.stderr)


if __name__ == "__main__":
    unittest.main()
