"""Per-component digests of a generation's payload, and the install-time comparison they drive."""
import hashlib
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import generation_validation as validation  # noqa: E402

PAYLOAD = {
    "bin/flotilla": b"cli",
    "bin/flotillad": b"daemon",
    "bin/flotilla-table": b"table",
    "bin/flotilla-tui": b"tui",
    "bin/flotilla-vessel": b"vessel",
    "bin/tender": b"tender",
    "bin/fearnought": b"fearnought",
    "bin/cleat": b"cleat",
    "lib/libghostty-vt.so.0": b"vt",
    "share/terminfo/x/xterm-ghostty": b"terminfo",
    "bin/drydock-agent": b"agent",
    "bin/drydockd": b"drydockd",
    "bin/drydock-host": b"host",
    "bin/drydock-host-typescript": b"#!/bin/sh\n",
    "share/flotilla/drydock-host-typescript/dist/main.js": b"js",
    "share/flotilla/skills/.flotilla-sources.json": b"{}",
    "share/flotilla/codex-home/config.toml": b"# template\n",
    "share/flotilla/guest-tools/catalog.json": b"{}",
    "install.sh": b"#!/bin/sh\n",
    "generation_validation.py": b"# validator\n",
    "fleet-canary.py": b"# canary\n",
}
EXECUTABLE = {path for path in PAYLOAD if path.startswith("bin/") or path == "install.sh"}


def write_release(root, overrides=None, record=True):
    contents = {path: content for path, content in {**PAYLOAD, **(overrides or {})}.items() if content is not None}
    files = []
    for path, content in sorted(contents.items()):
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
        target.chmod(0o755 if path in EXECUTABLE else 0o644)
        files.append({"path": path, "sha256": hashlib.sha256(content).hexdigest(), "size_bytes": len(content)})
    manifest = {"files": files}
    if record:
        manifest["components"] = validation.component_digests(files)
    (root / "manifest.json").write_text(json.dumps(manifest))
    return manifest


class ComponentTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="components."))
        self.addCleanup(lambda: os.system(f"chmod -R u+w '{self.root}' && rm -rf '{self.root}'"))

    def test_every_path_has_one_component_and_flotilla_keeps_its_siblings(self):
        self.assertEqual({path: validation.component_of(path) for path in PAYLOAD}, {
            "bin/flotilla": "flotilla", "bin/flotillad": "flotilla", "bin/flotilla-table": "flotilla",
            "bin/flotilla-tui": "flotilla", "bin/flotilla-vessel": "flotilla",
            "bin/tender": "tender",
            "bin/fearnought": "fearnought",
            "bin/cleat": "cleat", "lib/libghostty-vt.so.0": "cleat", "share/terminfo/x/xterm-ghostty": "cleat",
            "bin/drydock-agent": "drydock-agent",
            "bin/drydockd": "drydockd",
            "bin/drydock-host": "drydock-host", "bin/drydock-host-typescript": "drydock-host",
            "share/flotilla/drydock-host-typescript/dist/main.js": "drydock-host",
            "share/flotilla/skills/.flotilla-sources.json": "skills",
            "share/flotilla/codex-home/config.toml": "codex-home",
            "share/flotilla/guest-tools/catalog.json": "guest-tools",
            "install.sh": "installer", "generation_validation.py": "installer", "fleet-canary.py": "installer",
        })
        self.assertEqual(validation.component_of("share/flotilla/something-new"), "other")

    def test_a_digest_moves_only_with_its_own_files(self):
        before = write_release(self.root / "a")
        after = write_release(self.root / "b", {"bin/flotillad": b"daemon 2", "lib/libghostty-vt.so.0": b"vt 2"})
        changed = {name for name in before["components"] if before["components"][name] != after["components"][name]}
        self.assertEqual(changed, {"flotilla", "cleat"})
        self.assertEqual(before["components"]["flotilla"]["files"], 5)

    def test_diff_reads_a_release_that_records_no_components(self):
        write_release(self.root / "old", record=False)
        write_release(self.root / "new", {"bin/flotilla": b"cli 2", "bin/drydock-agent": b"agent 2"})
        changed, unchanged = validation.component_diff(self.root / "old", self.root / "new")
        self.assertEqual(changed, ["flotilla", "drydock-agent"])
        self.assertIn("tender", unchanged)
        self.assertNotIn("other", changed + unchanged)

    def test_a_component_only_one_release_ships_is_changed(self):
        write_release(self.root / "old")
        write_release(self.root / "new")
        (self.root / "new/bin/tender").unlink()
        manifest = json.loads((self.root / "new/manifest.json").read_text())
        manifest["files"] = [entry for entry in manifest["files"] if entry["path"] != "bin/tender"]
        manifest["components"] = validation.component_digests(manifest["files"])
        (self.root / "new/manifest.json").write_text(json.dumps(manifest))
        changed, _ = validation.component_diff(self.root / "old", self.root / "new")
        self.assertEqual(changed, ["tender"])

    # Older releases recorded digests before drydockd shipped; its own component leaves theirs as
    # recorded, so a rollback target still validates and the roll to it reads drydockd as changed.
    def test_drydockd_is_its_own_component_and_older_releases_keep_their_digests(self):
        old = write_release(self.root / "old", {"bin/drydockd": None})
        self.assertNotIn("drydockd", validation.release_components(self.root / "old"))
        write_release(self.root / "new", {"bin/drydockd": b"drydockd 2"})
        changed, unchanged = validation.component_diff(self.root / "old", self.root / "new")
        self.assertEqual(changed, ["drydockd"])
        self.assertIn("drydock-host", unchanged)
        self.assertEqual(old["components"]["drydock-host"], validation.release_components(self.root / "new")["drydock-host"])

    def test_recorded_digests_that_disagree_with_the_files_refuse(self):
        manifest = write_release(self.root / "r")
        manifest["components"]["tender"]["sha256"] = "0" * 64
        (self.root / "r/manifest.json").write_text(json.dumps(manifest))
        with self.assertRaisesRegex(validation.ValidationError, "differ from its files"):
            validation.release_components(self.root / "r")

    def test_unchanged_components_are_hard_links_to_the_installed_release(self):
        write_release(self.root / "current")
        write_release(self.root / "incoming", {"bin/flotilla": b"cli 2"})
        os.chmod(self.root / "current/bin/tender", 0o555)
        output = io.StringIO()
        with redirect_stdout(output):
            validation.share_unchanged(self.root / "current", self.root / "incoming")
        shared = output.getvalue().split()
        self.assertIn("tender", shared)
        self.assertNotIn("flotilla", shared)
        self.assertEqual(os.stat(self.root / "incoming/bin/tender").st_ino, os.stat(self.root / "current/bin/tender").st_ino)
        self.assertNotEqual(os.stat(self.root / "incoming/bin/flotilla").st_ino, os.stat(self.root / "current/bin/flotilla").st_ino)
        self.assertEqual((self.root / "incoming/bin/tender").read_bytes(), b"tender")

    def test_an_installed_file_that_no_longer_matches_its_digest_is_not_shared(self):
        write_release(self.root / "current")
        write_release(self.root / "incoming")
        (self.root / "current/bin/tender").write_bytes(b"tampered")
        output = io.StringIO()
        with redirect_stdout(output):
            validation.share_unchanged(self.root / "current", self.root / "incoming")
        self.assertNotIn("tender", output.getvalue().split())
        self.assertEqual((self.root / "incoming/bin/tender").read_bytes(), b"tender")


class SourceDirectoryTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="source-dir."))

    def test_copy_reports_an_unchanged_channel_file_as_304(self):
        source = self.root / "staging.json"
        source.write_text('{"sequence": 1}')
        signature = validation.copy_channel(source, self.root / "copy.json")
        self.assertEqual((self.root / "copy.json").read_text(), '{"sequence": 1}')
        self.assertIsNone(validation.copy_channel(source, self.root / "copy.json", signature))
        replacement = self.root / "staging.json.new"
        replacement.write_text('{"sequence": 2}')
        replacement.replace(source)
        self.assertIsNotNone(validation.copy_channel(source, self.root / "copy.json", signature))
        self.assertEqual((self.root / "copy.json").read_text(), '{"sequence": 2}')

    def test_follow_config_accepts_a_source_directory_and_an_after_install_command(self):
        config = self.root / "fleet-follow.json"
        config.write_text(json.dumps({"source_dir": "~/lane/source", "after_install": "~/lane/scenario"}))
        values = validation.follow_config(config)
        self.assertEqual(values["source_dir"], os.path.expanduser("~/lane/source"))
        self.assertEqual(values["after_install"], os.path.expanduser("~/lane/scenario"))
        self.assertEqual(validation.follow_config(self.root / "absent.json")["source_dir"], "")


if __name__ == "__main__":
    unittest.main()
