"""The tools image rebuilds only for changes to what it is built from."""
from contextlib import redirect_stdout
import io
import json
import random
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import tools_inputs as inputs

subprocess_check_output = subprocess.check_output


class ToolsInputs(unittest.TestCase):
    # The agent's and the init's own path dependencies count; crates that only depend on them don't.
    def test_inputs_follow_the_agents_path_dependencies(self):
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=inputs.ROOT))
        top, prefix = inputs.git_layout()
        crates = [i for i in inputs.agent_inputs(metadata, top, prefix) if i.startswith(prefix + "crates/")]
        self.assertEqual(crates, [prefix + c for c in ["crates/drydock-agent/", "crates/drydock-init/", "crates/drydock-protocol/", "crates/drydock-transport/"]])

    # Shared workspace files are named where they are: at drydock's own root
    # standalone, at the tree's root (beside, not inside, drydock/) in the tree.
    def test_shared_inputs_follow_the_workspace_root(self):
        top = Path("/repo")
        def metadata(workspace):
            return {"workspace_root": str(workspace), "packages": [{"name": "drydock-agent", "manifest_path": "/repo/drydock/crates/drydock-agent/Cargo.toml", "dependencies": []}]}
        tree = inputs.agent_inputs(metadata(top), top, "drydock/")
        for path in ["drydock/crates/drydock-agent/", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
                     "third-party/", "reindeer.toml", "drydock/BUCK",
                     "drydock/ci/tools-image/", "drydock/ci/tools_inputs.py", ".github/workflows/drydock-tools-image.yml"]:
            with self.subTest(layout="tree", path=path):
                self.assertIn(path, tree)
        self.assertNotIn("drydock/Cargo.lock", tree)
        top = Path("/repo/drydock")
        standalone = inputs.agent_inputs(metadata(top), top, "")
        for path in ["crates/drydock-agent/", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
                     "ci/tools-image/", "ci/tools_inputs.py", ".github/workflows/tools-image.yml"]:
            with self.subTest(layout="standalone", path=path):
                self.assertIn(path, standalone)

    # The real layout: the lock that cargo uses is an input, by its Git path.
    def test_the_lock_cargo_uses_is_an_input(self):
        workspace = Path(subprocess.check_output(["cargo", "locate-project", "--workspace", "--message-format", "plain"], cwd=inputs.ROOT, text=True).strip()).parent
        top, prefix = inputs.git_layout()
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=inputs.ROOT))
        lock = (workspace / "Cargo.lock").resolve().relative_to(top.resolve()).as_posix()
        self.assertIn(lock, inputs.agent_inputs(metadata, top, prefix))

    # Two commits share a key exactly when they hold the same input files with the same
    # contents. Generated histories edit, add and remove inputs, Markdown and other files, so a
    # revert finds its old image again and no change to an input keeps the old one.
    def test_a_key_follows_the_contents_of_the_inputs_alone(self):
        draw = random.Random(5465)
        inside = ["agent/src/main.rs", "agent/src/new.rs", "Cargo.lock"]
        outside = ["agent/README.md", "agent-extra/lib.rs", "host/lib.rs"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*arguments):
                return subprocess.check_output(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments], cwd=root, text=True)
            git("init", "-q")
            keys = {}
            (root / "Cargo.lock").write_text("0")
            for _ in range(40):
                path = root / draw.choice(inside + outside)
                if path.exists() and path.name != "Cargo.lock" and draw.random() < 0.3:
                    path.unlink()
                else:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(draw.choice("012"))
                git("add", "-A")
                git("commit", "-q", "--allow-empty", "-m", "step")
                contents = tuple((root / i).read_text() if (root / i).exists() else None for i in inside)
                with patch.object(inputs, "agent_inputs", return_value=["agent/", "Cargo.lock"]):
                    with patch.object(inputs.subprocess, "check_output", side_effect=lambda command, **options:
                                      "{}" if command[0] == "cargo" else subprocess_check_output(command, **options)):
                        key = inputs.key_of("HEAD", root)
                self.assertEqual(keys.setdefault(contents, key), key)
            self.assertGreater(len(keys), 5)
            self.assertEqual(len(set(keys.values())), len(keys))

    # A commit with no input files is a mistake, never a key that every such commit would share.
    def test_no_inputs_is_an_error(self):
        with self.assertRaises(ValueError):
            inputs.inputs_key("100644 blob 0\tREADME.md\0")

    # An image is built when none has these inputs, or by hand. The registry is the boundary faked.
    def test_builds_only_what_is_not_published(self):
        for exists, rebuild, build in [(True, False, False), (False, False, True), (True, True, True)]:
            with self.subTest(exists=exists, rebuild=rebuild):
                arguments = ["tools_inputs.py", "--head", "HEAD", "--registry", "host:5000/team"] + ["--rebuild"] * rebuild
                printed = io.StringIO()
                with patch.object(inputs, "key_of", return_value="a" * 64), patch.dict(inputs.os.environ, {"GITHUB_OUTPUT": ""}), \
                        patch.object(inputs, "published", side_effect=lambda tag: exists and tag == "host:5000/team/drydock-tools:inputs-" + "a" * 64), \
                        patch("sys.argv", arguments), redirect_stdout(printed):
                    inputs.main()
                self.assertEqual(printed.getvalue(), f"build={str(build).lower()}\nkey={'a' * 64}\n")


if __name__ == "__main__":
    unittest.main()
