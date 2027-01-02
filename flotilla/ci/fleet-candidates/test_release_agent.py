"""A release ships the agent of the tools image published from its own commit, and names it (#5465)."""
import contextlib
import gzip
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import subprocess
import tarfile
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

import generation_validation as validation
import release_agent

ROOT = Path(__file__).parent
KEY = "c" * 64
AGENT = b"\x7fELF the agent"
SYMBOLS = b"\x7fELF its symbols"


def packed(agent):
    """`agent` packed, as far as anything here reads it: its digest at the end, in the 80-byte trailer."""
    return b"\x7fELF unpacker" + bytes(16) + hashlib.sha256(agent).digest() + bytes(16) + b"\0rigging-packed1"


def digest(content):
    return "sha256:" + hashlib.sha256(content).hexdigest()


class Registry:
    """An OCI registry that, like GHCR, gives anyone a token and redirects blobs to a host that takes none.

    The network is the boundary faked; the client under test speaks real HTTP to it."""

    def __init__(self, test):
        self.objects, self.tags = {}, {}
        self.token = "anyone"
        blobs = self.serve(test, self.blob)
        self.host = self.serve(test, self.answer)
        self.blobs = f"http://{blobs}"

    def serve(self, test, respond):
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                status, headers, body = respond(self)
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        test.addCleanup(server.server_close)
        test.addCleanup(server.shutdown)
        return f"127.0.0.1:{server.server_port}"

    def blob(self, request):
        if request.headers.get("Authorization"):
            return 400, {}, b"a signed URL takes no token"
        return 200, {}, self.objects[request.path.strip("/")]

    def answer(self, request):
        if request.path.startswith("/token?"):
            return (200, {}, json.dumps({"token": self.token}).encode()) if self.token else (403, {}, b"")
        if request.headers.get("Authorization") != "Bearer anyone":
            return 401, {"WWW-Authenticate": f'Bearer realm="http://{self.host}/token",service="s",scope="repository:team/tools:pull"'}, b""
        kind, reference = request.path.removeprefix("/v2/team/tools/").split("/")
        reference = self.tags.get(reference, reference)
        if reference not in self.objects:
            return 404, {}, b""
        if kind == "blobs":
            return 307, {"Location": f"{self.blobs}/{reference}"}, b""
        return 200, {}, self.objects[reference]

    @property
    def repository(self):
        return f"{self.host}/team/tools"

    def put(self, content):
        self.objects[digest(content)] = content
        return digest(content)

    def publish(self, agent=AGENT, platforms=("amd64", "arm64"), name=validation.TOOLS_IMAGE_AGENT, tag=None):
        entries = []
        for platform in platforms:
            layer = io.BytesIO()
            with tarfile.open(fileobj=layer, mode="w") as archive:
                member = tarfile.TarInfo(name)
                member.size = len(agent)
                archive.addfile(member, io.BytesIO(agent))
            blob = self.put(gzip.compress(layer.getvalue()))
            manifest = self.put(json.dumps({"layers": [{"digest": blob}], "platform": platform}).encode())
            entries.append({"digest": manifest, "platform": {"os": "linux", "architecture": platform}})
        index = self.put(json.dumps({"manifests": entries}).encode())
        if tag:
            self.tags[tag] = index
        return f"{self.repository}@{index}"

    def publish_sent(self, agent=AGENT, holds=None):
        """The packed agent and its symbols, as the publish workflow names them."""
        layer = io.BytesIO()
        with tarfile.open(fileobj=layer, mode="w") as archive:
            for name, content in (("drydock-agent", packed(holds or agent)), ("drydock-agent.symbols", SYMBOLS)):
                member = tarfile.TarInfo(name)
                member.size = len(content)
                archive.addfile(member, io.BytesIO(content))
        blob = self.put(gzip.compress(layer.getvalue()))
        self.tags["agent-" + hashlib.sha256(agent).hexdigest()] = self.put(json.dumps({"layers": [{"digest": blob}]}).encode())


class ReleaseAgentTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry(self)
        self.scratch = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(contextlib.redirect_stderr(io.StringIO()))
        self.repository = self.scratch / "origin"
        self.git("init", "-q", "-b", "main", str(self.repository), cwd=self.scratch)
        self.git("config", "uploadpack.allowFilter", "true")
        self.on_main = self.commit("first")
        self.commit("later")
        self.git("checkout", "-q", "-b", "staging")
        self.off_main = self.commit("batch")

    def git(self, *arguments, cwd=None):
        return subprocess.check_output(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments],
                                       cwd=cwd or self.repository, text=True).strip()

    def commit(self, message):
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def tree(self, script="import sys; assert '--key' in sys.argv; print('c' * 64)"):
        # tools_inputs.py has its own tests; here it is its command line.
        drydock = self.scratch / "tree/drydock"
        (drydock / "ci").mkdir(parents=True, exist_ok=True)
        (drydock / "crates/drydock").mkdir(parents=True, exist_ok=True)
        (drydock / "ci/tools_inputs.py").write_text(script)
        (drydock / "crates/drydock/tools-image.txt").write_text(f"{self.registry.repository}@sha256:{'0' * 64}\n")
        return self.scratch / "tree"

    def run_tool(self, commit, named=None, tree=None):
        output, printed = self.scratch / "output", io.StringIO()
        arguments = ["release_agent.py", "--tree", str(tree or self.tree()), "--commit", commit, "--repository", self.repository.as_uri(),
                     "--output", str(output)]
        with mock.patch("sys.argv", arguments), mock.patch.dict("os.environ", {"FLEET_TOOLS_IMAGE": named or ""}), \
                contextlib.redirect_stdout(printed):
            status = release_agent.main()
        agent = output / "drydock-agent"
        return status, printed.getvalue().strip(), agent.read_bytes() if agent.exists() else None

    def test_any_commit_ships_the_agent_of_the_image_with_its_inputs(self):
        image = self.registry.publish(tag=f"inputs-{KEY}")
        for commit in (self.on_main, self.off_main):
            with self.subTest(commit=commit):
                self.assertEqual(self.run_tool(commit), (0, image, AGENT))

    def test_the_agent_ships_packed_with_its_symbols_beside_the_bundle(self):
        image = self.registry.publish(tag=f"inputs-{KEY}")
        self.registry.publish_sent()
        self.assertEqual(self.run_tool(self.on_main), (0, image, packed(AGENT)))
        self.assertEqual((self.scratch / "output/drydock-agent.symbols").read_bytes(), SYMBOLS)
        # One packed from another build is never shipped for it.
        self.registry.publish_sent(holds=b"\x7fELF another")
        (self.scratch / "output/drydock-agent").unlink()
        self.assertEqual(self.run_tool(self.on_main), (1, "", None))

    def test_without_an_image_main_is_refused_and_any_other_commit_builds_its_own(self):
        self.assertEqual(self.run_tool(self.on_main), (1, "", None))
        self.assertEqual(self.run_tool(self.off_main), (0, "", None))

    def test_a_named_image_is_for_commits_off_main(self):
        self.registry.publish(tag=f"inputs-{KEY}")
        named = self.registry.publish(agent=b"\x7fELF another")
        self.assertEqual(self.run_tool(self.off_main, named), (0, named, b"\x7fELF another"))
        (self.scratch / "output/drydock-agent").unlink()
        self.assertEqual(self.run_tool(self.on_main, named), (1, "", None))

    def test_a_commit_from_before_keys_builds_its_own(self):
        # A rollback target on main has no image named by its inputs, and must still build.
        old = self.tree(script="print('older interface')")
        self.assertEqual(self.run_tool(self.on_main, tree=old), (0, "", None))
        self.assertEqual(self.run_tool(self.off_main, "registry.example/tools@sha256:" + "0" * 64, tree=old), (1, "", None))

    def test_only_the_named_two_platform_image_is_accepted(self):
        # Each way an address can fail to give a vessel the release's agent.
        good = self.registry.publish()
        self.assertEqual(validation.pull_tools_agent(good), AGENT)
        faults = {
            "a missing index": f"{self.registry.repository}@sha256:{'0' * 64}",
            "a missing platform": self.registry.publish(platforms=("amd64",)),
            "no agent in the layer": self.registry.publish(name="opt/other"),
            "a tag": f"{self.registry.repository}:latest",
        }
        for fault, reference in faults.items():
            with self.subTest(fault=fault), self.assertRaises(validation.ValidationError):
                validation.pull_tools_agent(reference)
        # Every object an address reaches is checked against the digest that names it.
        index = json.loads(self.registry.objects[good.split("@")[1]])
        amd64 = index["manifests"][0]["digest"]
        layer = json.loads(self.registry.objects[amd64])["layers"][0]["digest"]
        for name in (good.split("@")[1], amd64, index["manifests"][1]["digest"], layer):
            original = self.registry.objects[name]
            self.registry.objects[name] = original + b" "
            with self.subTest(changed=name), self.assertRaisesRegex(validation.ValidationError, "digest"):
                validation.pull_tools_agent(good)
            self.registry.objects[name] = original

    def test_a_private_image_is_refused(self):
        image = self.registry.publish()
        self.registry.token = None
        with self.assertRaisesRegex(validation.ValidationError, "without a login: HTTP 403"):
            validation.pull_tools_agent(image)

    def test_promotion_publishes_nothing_unless_the_image_holds_the_releases_agent(self):
        loader = importlib.machinery.SourceFileLoader("lab_fleet_promote", str(ROOT / "lab-fleet-promote"))
        promote = importlib.util.module_from_spec(importlib.util.spec_from_loader("lab_fleet_promote", loader))
        loader.exec_module(promote)
        image = self.registry.publish()
        sent = self.registry.publish(agent=b"\x7fELF sent packed")
        self.registry.publish_sent(agent=b"\x7fELF sent packed")
        gone = f"{self.registry.repository}@sha256:{'0' * 64}"
        for reference, agent, promoted in ((image, AGENT, True), (sent, packed(b"\x7fELF sent packed"), True),
                                           (sent, packed(AGENT), False), (image, b"another build", False), (gone, AGENT, False), (None, AGENT, True)):
            catalog = {"platforms": {validation.GUEST_TARGET: {"files": [
                {"path": "bin/drydock-agent", "sha256": hashlib.sha256(agent).hexdigest()}]}}}
            if reference:
                catalog["tools_image"] = reference
            with self.subTest(reference=reference, agent=agent), contextlib.redirect_stdout(io.StringIO()), \
                    mock.patch("sys.argv", ["promote", "1", "--server-url", "x", "--read-token-file", "x", "--package-token-file", "x",
                                            "--package-username", "x"]), \
                    mock.patch.multiple(promote, read_token=mock.DEFAULT, get_json=mock.DEFAULT, validate_run=mock.DEFAULT,
                                        validate_jobs=mock.DEFAULT, fetch_candidates=mock.Mock(return_value=[]),
                                        repackage_guest_tools=mock.Mock(return_value=catalog), generation_id=mock.Mock(return_value="g"),
                                        build_generation_manifest=mock.Mock(return_value={}), package_authorization=mock.DEFAULT,
                                        put_immutable=mock.DEFAULT) as doubles:
                with contextlib.nullcontext() if promoted else self.assertRaises(promote.PromotionError):
                    promote.main()
                self.assertEqual(doubles["put_immutable"].called, promoted)


if __name__ == "__main__":
    unittest.main()
